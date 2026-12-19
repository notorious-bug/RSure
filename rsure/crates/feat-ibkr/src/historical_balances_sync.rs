//! Port of `IbkrAccount::HistoricalBalancesSync`: daily balances from the statement's equity summary.
//!
//! The materialiser has already written each day's cash. This keeps that cash split and replaces
//! the total with the one IBKR reports, filling the days IBKR does not report with the last total,
//! and records the trades' value so the period's market movement is what is left over.

use std::collections::HashMap;

use anyhow::Context;
use chrono::{NaiveDate, NaiveDateTime};
use kernel::db::Db;
use kernel::models::Account;
use kernel::money::{ExchangeError, Money};
use provider_core::encrypted::EncryptedJson;
use rust_decimal::Decimal;
use serde_json::Value;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::data_helpers::{field, parse_date, parse_decimal};
use crate::models::IbkrAccount;

/// The `currency` of an equity summary row that aggregates every currency, so it is no balance of
/// this account.
const BASE_SUMMARY: &str = "BASE_SUMMARY";

/// Rows per upsert statement, as the materialiser writes them.
const WRITE_BATCH_SIZE: usize = 2_000;

/// One day of the equity: IBKR's total, the cash the materialiser holds for it and the rest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Day {
    date: NaiveDate,
    total: Decimal,
    cash: Decimal,
    non_cash: Decimal,
}

/// The cash the materialiser wrote per date. `None` is a NULL cash balance.
type CashByDate = HashMap<NaiveDate, Option<Decimal>>;

/// The `balances` row a day becomes. The generated `end_*` columns follow from these.
#[derive(Debug, Clone, PartialEq, Eq)]
struct BalanceWrite {
    date: NaiveDate,
    balance: Decimal,
    cash_balance: Decimal,
    start_cash_balance: Decimal,
    start_non_cash_balance: Decimal,
    cash_adjustments: Decimal,
    non_cash_adjustments: Decimal,
    net_market_flows: Decimal,
}

/// Trade value per date in the IBKR currency, and the dates whose trades could not be converted.
#[derive(Debug, Default)]
struct TradeFlows {
    by_date: HashMap<NaiveDate, Decimal>,
    failed_fx_dates: Vec<NaiveDate>,
}

/// `IbkrAccount::HistoricalBalancesSync#sync!`: daily balances from the statement's equity summary.
///
/// Runs in one transaction. Days whose trades cannot be converted keep the balance they had.
///
/// # Errors
///
/// Any failure; the caller logs it and the account sync carries on, as Sure does.
pub async fn sync(
    db: &Db,
    ibkr_account: &IbkrAccount,
    account: &Account,
    now: NaiveDateTime,
) -> anyhow::Result<()> {
    let mut tx = db.begin().await?;
    let account_currency = ibkr_account
        .currency
        .as_deref()
        .unwrap_or_default()
        .to_uppercase();

    let cash = cash_by_date(&mut tx, account).await?;
    let payload = EncryptedJson::from_column(&ibkr_account.raw_equity_summary_payload);
    let reported = reported_days(&payload, account.id, &account_currency, &cash);
    if reported.is_empty() {
        tx.commit().await?;
        return Ok(());
    }

    let today = today_for(&mut tx, account.family_id).await?;
    let current_anchor = current_anchor_date(&mut tx, account.id, today).await?;
    let days = fill_gaps(&reported, &cash, current_anchor, today);

    let flows = trade_flows(&mut tx, account.id, &account_currency).await?;
    let writes = balance_writes(&days, &flows);
    if !writes.is_empty() {
        let currency = account
            .currency
            .as_deref()
            .context("account has no currency to write balances in")?;
        write_balances(&mut tx, account.id, currency, &writes, now).await?;
    }
    tx.commit().await?;
    Ok(())
}

/// The cash balances the materialiser wrote, by date, in the account's currency.
async fn cash_by_date(conn: &mut PgConnection, account: &Account) -> sqlx::Result<CashByDate> {
    let Some(currency) = account.currency.as_deref() else {
        return Ok(HashMap::new());
    };
    let rows: Vec<(NaiveDate, Option<Decimal>)> = sqlx::query_as(
        "SELECT date, cash_balance FROM balances WHERE account_id = $1 AND currency = $2",
    )
    .bind(account.id)
    .bind(currency)
    .fetch_all(conn)
    .await?;
    Ok(rows.into_iter().collect())
}

/// The equity rows that name a day in this account's currency, in date order. Rows that are not
/// objects, name another currency, or carry no usable date or total are left out.
fn reported_days(
    payload: &Value,
    account_id: Uuid,
    account_currency: &str,
    cash: &CashByDate,
) -> Vec<Day> {
    let mut days: Vec<Day> = payload
        .as_array()
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .filter_map(|item| {
            let Value::Object(row) = item else {
                return None;
            };

            // An absent or blank currency is the account's own: some Flex configurations omit it.
            let currency = field(row, "currency")
                .filter(|currency| !currency.trim().is_empty())
                .map(str::to_uppercase);
            if currency.as_deref() == Some(BASE_SUMMARY) {
                return None;
            }
            if currency
                .as_deref()
                .is_some_and(|currency| currency != account_currency)
            {
                return None;
            }

            let date = parse_date(field(row, "report_date"))?;
            let Some(total) = decimal_of(row.get("total")) else {
                tracing::warn!(
                    date = ?field(row, "report_date"),
                    account = %account_id,
                    "IbkrAccount::HistoricalBalancesSync - skipping equity summary row with missing or unparseable total"
                );
                return None;
            };

            let cash = cash_of(cash, date);
            Some(Day {
                date,
                total,
                cash,
                non_cash: total - cash,
            })
        })
        .collect();
    days.sort_by_key(|day| day.date);
    days
}

/// A decimal written as a JSON string or number, read the way the statement's strings are.
fn decimal_of(value: Option<&Value>) -> Option<Decimal> {
    match value? {
        Value::String(text) => parse_decimal(Some(text)),
        Value::Number(number) => parse_decimal(Some(&number.to_string())),
        _ => None,
    }
}

fn cash_of(cash: &CashByDate, date: NaiveDate) -> Decimal {
    cash.get(&date).copied().flatten().unwrap_or(Decimal::ZERO)
}

/// IBKR sends no row for weekends or some holidays. Every calendar day from the first reported one
/// to the account's current anchor is given the last reported total, paired with the cash the
/// materialiser holds for that day. Stopping at the anchor keeps the days after the last row (a
/// sync on a Saturday with a payload that ends on Friday) from keeping the materialiser's stale
/// total. The anchor is never later than today.
fn fill_gaps(
    reported: &[Day],
    cash: &CashByDate,
    current_anchor: NaiveDate,
    today: NaiveDate,
) -> Vec<Day> {
    let (Some(first), Some(last)) = (reported.first(), reported.last()) else {
        return Vec::new();
    };
    let by_date: HashMap<NaiveDate, Day> = reported.iter().map(|day| (day.date, *day)).collect();
    let last_date = last.date.max(current_anchor.min(today));

    let mut days = Vec::new();
    let mut last_total = None;
    let mut date = Some(first.date);
    while let Some(current) = date.filter(|current| *current <= last_date) {
        if let Some(day) = by_date.get(&current) {
            last_total = Some(day.total);
            days.push(*day);
        } else if let Some(total) = last_total {
            let cash = cash_of(cash, current);
            days.push(Day {
                date: current,
                total,
                cash,
                non_cash: total - cash,
            });
        }
        date = current.succ_opt();
    }
    days
}

/// The family's "today", in its time zone.
async fn today_for(conn: &mut PgConnection, family_id: Uuid) -> sqlx::Result<NaiveDate> {
    let timezone: Option<Option<String>> =
        sqlx::query_scalar("SELECT timezone FROM families WHERE id = $1")
            .bind(family_id)
            .fetch_optional(conn)
            .await?;
    Ok(kernel::period::today_in(
        timezone.flatten().as_deref().unwrap_or("UTC"),
    ))
}

/// The date of the account's current anchor valuation, or today when it has none
/// (`Account#current_anchor_date`).
async fn current_anchor_date(
    conn: &mut PgConnection,
    account_id: Uuid,
    today: NaiveDate,
) -> sqlx::Result<NaiveDate> {
    let date: Option<Option<NaiveDate>> = sqlx::query_scalar(
        "SELECT e.date FROM entries e \
         JOIN valuations v ON v.id = e.entryable_id AND e.entryable_type = 'Valuation' \
         WHERE e.account_id = $1 AND v.kind = 'current_anchor' \
         ORDER BY e.date DESC, e.created_at DESC, e.id DESC LIMIT 1",
    )
    .bind(account_id)
    .fetch_optional(conn)
    .await?;
    Ok(date.flatten().unwrap_or(today))
}

/// Net value of the account's trades on each date, in the IBKR currency. A trade converts at the
/// rate it carries, else the stored rate of its day. Positive is a net buy (cash out), negative a
/// net sell. A date with a trade that cannot be converted is listed as failed.
async fn trade_flows(
    conn: &mut PgConnection,
    account_id: Uuid,
    target_currency: &str,
) -> anyhow::Result<TradeFlows> {
    let entries: Vec<(Option<NaiveDate>, Decimal, Option<String>, Value)> = sqlx::query_as(
        "SELECT e.date, e.amount, e.currency, t.extra FROM entries e \
         JOIN trades t ON t.id = e.entryable_id AND e.entryable_type = 'Trade' \
         WHERE e.account_id = $1 AND t.qty <> 0",
    )
    .bind(account_id)
    .fetch_all(&mut *conn)
    .await?;

    let mut flows = TradeFlows::default();
    for (date, amount, currency, extra) in entries {
        let Some(date) = date else {
            continue;
        };
        let money = Money::try_new(amount, currency.as_deref().unwrap_or_default())?;
        match money
            .exchange_to_in(&mut *conn, target_currency, date, custom_rate(&extra))
            .await
        {
            Ok(converted) => {
                *flows.by_date.entry(date).or_insert(Decimal::ZERO) += converted.amount();
            }
            Err(ExchangeError::Conversion(error)) => {
                tracing::warn!(
                    from = %error.from_currency,
                    to = %error.to_currency,
                    %date,
                    "IbkrAccount::HistoricalBalancesSync - no FX rate; balance row for this date is not persisted"
                );
                flows.failed_fx_dates.push(date);
            }
            Err(error) => return Err(error.into()),
        }
    }
    Ok(flows)
}

/// The rate a trade carries in `extra`, which converts its entry in place of the stored rate. A
/// stored value that is not a number converts nothing (zero), as Sure's `to_d` reads it.
fn custom_rate(extra: &Value) -> Option<Decimal> {
    match extra.get("exchange_rate")? {
        Value::Number(number) => Some(number.to_string().parse().unwrap_or(Decimal::ZERO)),
        Value::String(text) => {
            let text = text.trim();
            (!text.is_empty()).then(|| text.parse().unwrap_or(Decimal::ZERO))
        }
        _ => None,
    }
}

/// One `balances` row per day, with the flows that explain the change from the day before.
///
/// The first day has no earlier day to measure from, so its flows are zero. A day whose trades
/// could not be converted is not written.
fn balance_writes(days: &[Day], flows: &TradeFlows) -> Vec<BalanceWrite> {
    days.iter()
        .enumerate()
        .filter(|(_, day)| !flows.failed_fx_dates.contains(&day.date))
        .map(|(index, day)| {
            let previous = index.checked_sub(1).map(|previous| days[previous]);
            let (start_cash_balance, start_non_cash_balance) =
                previous.map_or((day.cash, day.non_cash), |p| (p.cash, p.non_cash));
            let (net_market_flows, non_cash_adjustments) = if previous.is_some() {
                // The trades' value is removed from the holdings' change, so what is left is
                // the market's movement.
                let net_buy_sell = flows
                    .by_date
                    .get(&day.date)
                    .copied()
                    .unwrap_or(Decimal::ZERO);
                (
                    day.non_cash - start_non_cash_balance - net_buy_sell,
                    net_buy_sell,
                )
            } else {
                (Decimal::ZERO, Decimal::ZERO)
            };
            BalanceWrite {
                date: day.date,
                balance: day.total,
                cash_balance: day.cash,
                start_cash_balance,
                start_non_cash_balance,
                cash_adjustments: day.cash - start_cash_balance,
                non_cash_adjustments,
                net_market_flows,
            }
        })
        .collect()
}

/// Upserts the rows on `(account_id, date, currency)`. The generated `end_*` columns and the
/// `holdings_valued_at_parity` flag are left alone: Sure's upsert does not name them either.
async fn write_balances(
    conn: &mut PgConnection,
    account_id: Uuid,
    currency: &str,
    writes: &[BalanceWrite],
    now: NaiveDateTime,
) -> sqlx::Result<()> {
    for slice in writes.chunks(WRITE_BATCH_SIZE) {
        fn column<T>(slice: &[BalanceWrite], pick: impl Fn(&BalanceWrite) -> T) -> Vec<T> {
            slice.iter().map(pick).collect()
        }
        let count = slice.len();
        sqlx::query(
            "INSERT INTO balances (account_id, date, currency, balance, cash_balance, \
               start_cash_balance, start_non_cash_balance, cash_inflows, cash_outflows, \
               non_cash_inflows, non_cash_outflows, cash_adjustments, non_cash_adjustments, \
               net_market_flows, flows_factor, created_at, updated_at) \
             SELECT account_id, date, currency, balance, cash_balance, start_cash_balance, \
               start_non_cash_balance, cash_inflows, cash_outflows, non_cash_inflows, \
               non_cash_outflows, cash_adjustments, non_cash_adjustments, net_market_flows, \
               flows_factor, created_at, updated_at \
             FROM UNNEST($1::uuid[], $2::date[], $3::varchar[], $4::numeric[], $5::numeric[], \
               $6::numeric[], $7::numeric[], $8::numeric[], $9::numeric[], $10::numeric[], \
               $11::numeric[], $12::numeric[], $13::numeric[], $14::numeric[], $15::int[], \
               $16::timestamp[], $17::timestamp[]) \
               AS t(account_id, date, currency, balance, cash_balance, start_cash_balance, \
               start_non_cash_balance, cash_inflows, cash_outflows, non_cash_inflows, \
               non_cash_outflows, cash_adjustments, non_cash_adjustments, net_market_flows, \
               flows_factor, created_at, updated_at) \
             ON CONFLICT (account_id, date, currency) DO UPDATE SET \
               balance = EXCLUDED.balance, cash_balance = EXCLUDED.cash_balance, \
               start_cash_balance = EXCLUDED.start_cash_balance, \
               start_non_cash_balance = EXCLUDED.start_non_cash_balance, \
               cash_inflows = EXCLUDED.cash_inflows, cash_outflows = EXCLUDED.cash_outflows, \
               non_cash_inflows = EXCLUDED.non_cash_inflows, \
               non_cash_outflows = EXCLUDED.non_cash_outflows, \
               cash_adjustments = EXCLUDED.cash_adjustments, \
               non_cash_adjustments = EXCLUDED.non_cash_adjustments, \
               net_market_flows = EXCLUDED.net_market_flows, \
               flows_factor = EXCLUDED.flows_factor, \
               updated_at = EXCLUDED.updated_at",
        )
        .bind(vec![account_id; count])
        .bind(column(slice, |w| w.date))
        .bind(vec![currency.to_string(); count])
        .bind(column(slice, |w| w.balance))
        .bind(column(slice, |w| w.cash_balance))
        .bind(column(slice, |w| w.start_cash_balance))
        .bind(column(slice, |w| w.start_non_cash_balance))
        .bind(vec![Decimal::ZERO; count])
        .bind(vec![Decimal::ZERO; count])
        .bind(vec![Decimal::ZERO; count])
        .bind(vec![Decimal::ZERO; count])
        .bind(column(slice, |w| w.cash_balance - w.start_cash_balance))
        .bind(column(slice, |w| w.non_cash_adjustments))
        .bind(column(slice, |w| w.net_market_flows))
        .bind(vec![1_i32; count])
        .bind(vec![now; count])
        .bind(vec![now; count])
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}
