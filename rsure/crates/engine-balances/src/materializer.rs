//! `Balance::Materializer`: calculates an account's daily balances, persists them, purges the
//! rows outside the calculated range and refreshes the account's cached balance.

use chrono::{Duration, NaiveDate};
use kernel::db::Db;
use kernel::hooks::TradeFallback;
use rust_decimal::Decimal;
use uuid::Uuid;

use crate::cache::HoldingsSource;
use crate::calc::{
    BalanceData, CalcError, Calculation, Strategy, calculate_forward_for, calculate_reverse_for,
};
use crate::facts::AccountFacts;

/// Rows per upsert statement, so the arrays of one statement stay bounded for multi-year histories.
pub const PERSIST_BATCH_SIZE: usize = 2_000;

/// One materialization of an account's balances.
#[derive(Debug, Clone)]
pub struct Materializer {
    pub account_id: Uuid,
    pub strategy: Strategy,
    /// The family's "today": scheduled entries and the current balance are judged against it.
    pub today: NaiveDate,
    /// Incremental forward sync: only recalculate from this date on.
    pub window_start_date: Option<NaiveDate>,
    pub holdings: HoldingsSource,
}

impl Materializer {
    pub fn new(account_id: Uuid, strategy: Strategy, today: NaiveDate) -> Self {
        Self {
            account_id,
            strategy,
            today,
            window_start_date: None,
            holdings: HoldingsSource::Table,
        }
    }

    pub fn window_start_date(mut self, date: Option<NaiveDate>) -> Self {
        self.window_start_date = date;
        self
    }

    pub fn holdings(mut self, holdings: HoldingsSource) -> Self {
        self.holdings = holdings;
        self
    }

    /// Runs inside one transaction that first locks the account row, so two materializations of
    /// an account serialise in one lock order instead of deadlocking on each other's rows.
    /// Diagnostics found on the way are written after the commit: their rows reference the
    /// locked account row, so inserting them from another connection would wait on the lock.
    pub async fn materialize_balances(self, db: &Db) -> Result<(), CalcError> {
        let mut tx = db.begin().await?;
        sqlx::query("SELECT id FROM accounts WHERE id = $1 FOR UPDATE")
            .bind(self.account_id)
            .fetch_optional(&mut *tx)
            .await?;

        let trade_fallback = match &self.holdings {
            HoldingsSource::Provided(values) => values.trade_fallback,
            HoldingsSource::Table => TradeFallback::default(),
        };
        let account = AccountFacts::load(db, self.account_id, self.today).await?;
        let mut calculation = match self.strategy {
            Strategy::Reverse => {
                calculate_reverse_for(db, &account, self.today, self.holdings.clone()).await?
            }
            Strategy::Forward => {
                calculate_forward_for(
                    db,
                    &account,
                    self.today,
                    self.window_start_date,
                    self.holdings.clone(),
                )
                .await?
            }
        };

        tracing::info!("Persisting {} balances", calculation.balances.len());
        persist_balances(&mut tx, &calculation.balances).await?;
        purge_stale_balances(
            &mut tx,
            &account,
            self.strategy,
            self.window_start_date,
            &calculation,
        )
        .await?;
        if self.strategy == Strategy::Forward {
            update_account_info(&mut tx, &account, self.today).await?;
        } else if trade_fallback.from_trades {
            update_cash_balance(&mut tx, &account, self.today, trade_fallback).await?;
        } else if trade_fallback.had_derived_position {
            set_cash_to_balance(&mut tx, account.id).await?;
        }
        tx.commit().await?;
        calculation.flush_diagnostics(db).await;
        Ok(())
    }
}

async fn persist_balances(
    tx: &mut sqlx::PgConnection,
    balances: &[BalanceData],
) -> sqlx::Result<()> {
    for slice in balances.chunks(PERSIST_BATCH_SIZE) {
        fn column<T>(slice: &[BalanceData], pick: impl Fn(&BalanceData) -> T) -> Vec<T> {
            slice.iter().map(pick).collect()
        }
        sqlx::query(
            "INSERT INTO balances (account_id, date, currency, balance, cash_balance, \
               start_cash_balance, start_non_cash_balance, cash_inflows, cash_outflows, \
               non_cash_inflows, non_cash_outflows, cash_adjustments, non_cash_adjustments, \
               net_market_flows, flows_factor, holdings_valued_at_parity, created_at, updated_at) \
             SELECT account_id, date, currency, balance, cash_balance, start_cash_balance, \
               start_non_cash_balance, cash_inflows, cash_outflows, non_cash_inflows, \
               non_cash_outflows, cash_adjustments, non_cash_adjustments, net_market_flows, \
               flows_factor, holdings_valued_at_parity, (now() AT TIME ZONE 'utc'), (now() AT TIME ZONE 'utc') \
             FROM UNNEST($1::uuid[], $2::date[], $3::varchar[], $4::numeric[], $5::numeric[], \
               $6::numeric[], $7::numeric[], $8::numeric[], $9::numeric[], $10::numeric[], \
               $11::numeric[], $12::numeric[], $13::numeric[], $14::numeric[], $15::int[], $16::bool[]) \
               AS t(account_id, date, currency, balance, cash_balance, start_cash_balance, \
               start_non_cash_balance, cash_inflows, cash_outflows, non_cash_inflows, \
               non_cash_outflows, cash_adjustments, non_cash_adjustments, net_market_flows, \
               flows_factor, holdings_valued_at_parity) \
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
               holdings_valued_at_parity = EXCLUDED.holdings_valued_at_parity, \
               updated_at = EXCLUDED.updated_at",
        )
        .bind(column(slice, |b| b.account_id))
        .bind(column(slice, |b| b.date))
        .bind(column(slice, |b| b.currency.clone()))
        .bind(column(slice, |b| b.balance))
        .bind(column(slice, |b| b.cash_balance))
        .bind(column(slice, |b| b.start_cash_balance))
        .bind(column(slice, |b| b.start_non_cash_balance))
        .bind(column(slice, |b| b.cash_inflows))
        .bind(column(slice, |b| b.cash_outflows))
        .bind(column(slice, |b| b.non_cash_inflows))
        .bind(column(slice, |b| b.non_cash_outflows))
        .bind(column(slice, |b| b.cash_adjustments))
        .bind(column(slice, |b| b.non_cash_adjustments))
        .bind(column(slice, |b| b.net_market_flows))
        .bind(column(slice, |b| b.flows_factor))
        .bind(column(slice, |b| b.holdings_valued_at_parity))
        .execute(&mut *tx)
        .await?;
    }
    Ok(())
}

async fn delete_outside(
    tx: &mut sqlx::PgConnection,
    account_id: Uuid,
    keep_from: NaiveDate,
    keep_through: NaiveDate,
) -> sqlx::Result<u64> {
    let result =
        sqlx::query("DELETE FROM balances WHERE account_id = $1 AND (date < $2 OR date > $3)")
            .bind(account_id)
            .bind(keep_from)
            .bind(keep_through)
            .execute(&mut *tx)
            .await?;
    Ok(result.rows_affected())
}

async fn purge_stale_balances(
    tx: &mut sqlx::PgConnection,
    account: &AccountFacts,
    strategy: Strategy,
    window_start_date: Option<NaiveDate>,
    calculation: &Calculation,
) -> sqlx::Result<()> {
    let incremental = strategy == Strategy::Forward && calculation.incremental;
    let deleted = match calculation
        .balances
        .iter()
        .map(|b| b.date)
        .min()
        .zip(calculation.balances.iter().map(|b| b.date).max())
    {
        None => {
            // An incremental window with nothing to calculate (it starts past the last entry)
            // still purges the tail that now lies beyond the prior balance's day.
            let Some(window_start) = window_start_date else {
                return Ok(());
            };
            if !(incremental
                && calculation.calculation_start_date <= window_start - Duration::days(1))
            {
                return Ok(());
            }
            delete_outside(
                tx,
                account.id,
                calculation.calculation_start_date,
                window_start - Duration::days(1),
            )
            .await?
        }
        Some((oldest, newest)) => {
            // An incremental forward sync recalculates only from the window start, so earlier
            // balances stay valid: keep everything from the calculation's lower bound, which
            // also spares balances of entries dated before the opening anchor.
            let oldest_valid = if incremental {
                calculation.calculation_start_date
            } else {
                oldest
            };
            delete_outside(tx, account.id, oldest_valid, newest).await?
        }
    };
    if deleted > 0 {
        tracing::info!("Purged {deleted} stale balances");
    }
    Ok(())
}

/// Refreshes `accounts.balance` and `cash_balance` from the newest persisted balance not dated
/// after today. Read back from the table to get the generated `end_*` values; a scheduled
/// (future-dated) row that survived a race must never surface as the current balance.
pub async fn update_account_info(
    tx: &mut sqlx::PgConnection,
    account: &AccountFacts,
    today: NaiveDate,
) -> sqlx::Result<()> {
    let current: Option<(Option<Decimal>, Option<Decimal>)> = sqlx::query_as(
        "SELECT end_balance, end_cash_balance FROM balances \
         WHERE account_id = $1 AND currency = $2 AND date <= $3 ORDER BY date DESC LIMIT 1",
    )
    .bind(account.id)
    .bind(&account.currency)
    .bind(today)
    .fetch_optional(&mut *tx)
    .await?;
    let (balance, cash_balance) = current
        .map(|(balance, cash)| (balance.unwrap_or_default(), cash.unwrap_or_default()))
        .unwrap_or_default();
    tracing::info!("Balance update: cash={cash_balance}, total={balance}");

    sqlx::query(
        "UPDATE accounts SET balance = $2, cash_balance = $3, updated_at = (now() AT TIME ZONE 'utc') \
         WHERE id = $1",
    )
    .bind(account.id)
    .bind(balance)
    .bind(cash_balance)
    .execute(&mut *tx)
    .await?;
    Ok(())
}

/// The provider set `cash_balance` to the whole balance, as it sent no holdings. Once holdings come
/// from trades, cash is what they leave of the provider's balance. Only cash is written: the
/// balance stays the provider's. When the last trade goes, the purge has cleared the position it
/// built, so cash is the provider's whole balance again. An account that never had a calculated
/// holding keeps the provider's cash untouched.
async fn update_cash_balance(
    tx: &mut sqlx::PgConnection,
    account: &AccountFacts,
    today: NaiveDate,
    fallback: TradeFallback,
) -> sqlx::Result<()> {
    if !fallback.has_trades {
        if fallback.had_derived_position || fallback.had_calculated_position {
            set_cash_to_balance(tx, account.id).await?;
        }
        return Ok(());
    }

    let current: Option<Option<Decimal>> = sqlx::query_scalar(
        "SELECT end_cash_balance FROM balances \
         WHERE account_id = $1 AND currency = $2 AND date <= $3 ORDER BY date DESC LIMIT 1",
    )
    .bind(account.id)
    .bind(&account.currency)
    .bind(today)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(cash) = current else {
        return Ok(());
    };
    tracing::info!(
        "Cash balance set from trade-derived holdings for account {}",
        account.id
    );
    sqlx::query(
        "UPDATE accounts SET cash_balance = $2, updated_at = (now() AT TIME ZONE 'utc') WHERE id = $1",
    )
    .bind(account.id)
    .bind(cash.unwrap_or_default())
    .execute(&mut *tx)
    .await?;
    Ok(())
}

async fn set_cash_to_balance(tx: &mut sqlx::PgConnection, account_id: Uuid) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE accounts SET cash_balance = balance, updated_at = (now() AT TIME ZONE 'utc') WHERE id = $1",
    )
    .bind(account_id)
    .execute(&mut *tx)
    .await?;
    Ok(())
}
