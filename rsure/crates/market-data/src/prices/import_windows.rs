//! `Security::Price::ImportWindows`: the dates each security an account holds or traded needs
//! prices for.

use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::{Duration, NaiveDate, NaiveDateTime};
use kernel::db::Db;
use rust_decimal::Decimal;
use uuid::Uuid;

/// `ImportWindows::Window`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Window {
    pub start_date: NaiveDate,
    pub end_date: NaiveDate,
}

impl Window {
    /// `Window#merge`: the span covering both.
    pub fn merge(self, other: Option<Window>) -> Window {
        match other {
            None => self,
            Some(other) => Window {
                start_date: self.start_date.min(other.start_date),
                end_date: self.end_date.max(other.end_date),
            },
        }
    }
}

/// One row of the per-security trade summary (`account.trades.group(:security_id).pluck(...)`).
#[derive(sqlx::FromRow)]
struct TradeSummary {
    security_id: Uuid,
    first_date: Option<NaiveDate>,
    last_date: Option<NaiveDate>,
    last_buy_date: Option<NaiveDate>,
    trade_changed_at: Option<NaiveDateTime>,
    qty: Option<Decimal>,
}

/// One row of the per-security holding summary (`account.holdings.group(:security_id).pluck(...)`).
#[derive(sqlx::FromRow)]
struct HoldingSummary {
    security_id: Uuid,
    first_date: Option<NaiveDate>,
    last_date: Option<NaiveDate>,
    holding_date: NaiveDate,
    holding_updated_at: NaiveDateTime,
    provider_date: Option<NaiveDate>,
}

/// `Security::Price::ImportWindows.new(account, today:).to_h`: security id → window.
///
/// `today` is the family's "today"; it stands in for `Date.current` both as the end of an open
/// position and as the start-date fallback of an account without entries.
pub async fn for_account(
    db: &Db,
    account_id: Uuid,
    today: NaiveDate,
) -> anyhow::Result<BTreeMap<Uuid, Window>> {
    let currency: Option<String> =
        sqlx::query_scalar("SELECT currency FROM accounts WHERE id = $1")
            .bind(account_id)
            .fetch_one(db)
            .await?;
    let current_ids = current_holding_ids(db, account_id, currency.as_deref()).await?;

    let trades: Vec<TradeSummary> = sqlx::query_as(
        "SELECT t.security_id, \
                MIN(e.date) AS first_date, \
                MAX(e.date) FILTER (WHERE t.qty <> 0) AS last_date, \
                MAX(e.date) FILTER (WHERE t.qty > 0) AS last_buy_date, \
                MAX(GREATEST(e.updated_at, t.updated_at)) FILTER (WHERE t.qty <> 0) AS trade_changed_at, \
                SUM(t.qty) AS qty \
         FROM trades t \
         JOIN entries e ON e.entryable_type = 'Trade' AND e.entryable_id = t.id \
         WHERE e.account_id = $1 \
         GROUP BY t.security_id",
    )
    .bind(account_id)
    .fetch_all(db)
    .await?;

    let mut first_trade_dates: HashMap<Uuid, Option<NaiveDate>> = HashMap::new();
    let mut last_trade_dates: HashMap<Uuid, Option<NaiveDate>> = HashMap::new();
    let mut last_buy_dates: HashMap<Uuid, Option<NaiveDate>> = HashMap::new();
    let mut last_trade_changed_at: HashMap<Uuid, Option<NaiveDateTime>> = HashMap::new();
    let mut trade_quantities: HashMap<Uuid, Option<Decimal>> = HashMap::new();
    for row in trades {
        first_trade_dates.insert(row.security_id, row.first_date);
        last_trade_dates.insert(row.security_id, row.last_date);
        last_buy_dates.insert(row.security_id, row.last_buy_date);
        last_trade_changed_at.insert(row.security_id, row.trade_changed_at);
        trade_quantities.insert(row.security_id, row.qty);
    }

    let holdings: Vec<HoldingSummary> = sqlx::query_as(
        "SELECT h.security_id, \
                MIN(h.date) FILTER (WHERE h.qty > 0) AS first_date, \
                MAX(h.date) FILTER (WHERE h.qty > 0) AS last_date, \
                MAX(h.date) AS holding_date, \
                MAX(h.updated_at) AS holding_updated_at, \
                MAX(h.date) FILTER (WHERE h.account_provider_id IS NOT NULL) AS provider_date \
         FROM holdings h \
         WHERE h.account_id = $1 \
         GROUP BY h.security_id",
    )
    .bind(account_id)
    .fetch_all(db)
    .await?;

    let mut first_held_dates: HashMap<Uuid, NaiveDate> = HashMap::new();
    let mut last_held_dates: HashMap<Uuid, NaiveDate> = HashMap::new();
    let mut last_holding_dates: HashMap<Uuid, NaiveDate> = HashMap::new();
    let mut last_holding_updated_at: HashMap<Uuid, NaiveDateTime> = HashMap::new();
    let mut last_provider_dates: HashMap<Uuid, NaiveDate> = HashMap::new();
    let mut provider_holding_ids: HashSet<Uuid> = HashSet::new();
    for row in holdings {
        if let Some(date) = row.first_date {
            first_held_dates.insert(row.security_id, date);
        }
        if let Some(date) = row.last_date {
            last_held_dates.insert(row.security_id, date);
        }
        last_holding_dates.insert(row.security_id, row.holding_date);
        last_holding_updated_at.insert(row.security_id, row.holding_updated_at);
        if let Some(date) = row.provider_date {
            provider_holding_ids.insert(row.security_id);
            last_provider_dates.insert(row.security_id, date);
        }
    }

    // A manual position can reopen before holdings are rematerialized: a new
    // trade, a backdated one, or an edit to an existing one. Net quantity in
    // either direction counts, because the materializer writes holdings with
    // upsert_all, so a short is not stopped by Holding's qty >= 0 validation.
    // A zero holding written after every trade change is authoritative even
    // when raw trade quantities disagree (for example, after a reverse split).
    // A deleted trade leaves no row to compare, so deleting a closing trade is
    // picked up on the next sync, once holdings are rebuilt.
    let manual_open_ids: HashSet<Uuid> = trade_quantities
        .iter()
        .filter_map(|(&id, qty)| {
            let qty = (*qty)?;
            if qty.is_zero() || provider_holding_ids.contains(&id) {
                return None;
            }
            let reopened = match last_holding_dates.get(&id) {
                None => true,
                Some(&holding_date) => {
                    let trade_after_holding = matches!(
                        last_trade_dates.get(&id).copied().flatten(),
                        Some(trade_date) if trade_date > holding_date
                    );
                    let changed_after_holding = match (
                        last_trade_changed_at.get(&id).copied().flatten(),
                        last_holding_updated_at.get(&id),
                    ) {
                        (Some(changed_at), Some(&updated_at)) => changed_at > updated_at,
                        _ => false,
                    };
                    trade_after_holding || changed_after_holding
                }
            };
            reopened.then_some(id)
        })
        .collect();

    let provider_reopened_ids: HashSet<Uuid> = provider_holding_ids
        .iter()
        .copied()
        .filter(|id| {
            matches!(
                (
                    last_buy_dates.get(id).copied().flatten(),
                    last_provider_dates.get(id),
                ),
                (Some(buy_date), Some(&provider_date)) if buy_date > provider_date
            )
        })
        .collect();

    let mut ids: HashSet<Uuid> = current_ids.clone();
    ids.extend(&manual_open_ids);
    ids.extend(&provider_reopened_ids);
    ids.extend(first_trade_dates.keys().copied());
    ids.extend(first_held_dates.keys().copied());
    if ids.is_empty() {
        return Ok(BTreeMap::new());
    }

    let account_start_date = account_start_date(db, account_id, today).await?;

    let mut windows = BTreeMap::new();
    for security_id in ids {
        let start_date = [
            first_trade_dates.get(&security_id).copied().flatten(),
            first_held_dates.get(&security_id).copied(),
            provider_holding_ids
                .contains(&security_id)
                .then_some(account_start_date),
        ]
        .into_iter()
        .flatten()
        .min()
        .unwrap_or(account_start_date);

        let open = current_ids.contains(&security_id)
            || manual_open_ids.contains(&security_id)
            || provider_reopened_ids.contains(&security_id);
        let end_date = if open {
            Some(today)
        } else {
            [
                last_trade_dates.get(&security_id).copied().flatten(),
                last_held_dates.get(&security_id).copied(),
            ]
            .into_iter()
            .flatten()
            .max()
        };

        if let Some(end_date) = end_date {
            windows.insert(
                security_id,
                Window {
                    start_date,
                    end_date,
                },
            );
        }
    }
    Ok(windows)
}

/// `Account#current_holdings`, reduced to the security ids: the holdings of the latest date among
/// the provider-linked rows, or else the latest row per security in the account currency, with a
/// zero quantity left out.
async fn current_holding_ids(
    db: &Db,
    account_id: Uuid,
    currency: Option<&str>,
) -> anyhow::Result<HashSet<Uuid>> {
    let has_provider_holdings: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM holdings WHERE account_id = $1 AND account_provider_id IS NOT NULL)",
    )
    .bind(account_id)
    .fetch_one(db)
    .await?;

    let ids: Vec<Uuid> = if has_provider_holdings {
        // A SimpleFIN account whose last holdings payload was empty is closed, so its rows are left out.
        sqlx::query_scalar(
            "WITH eligible AS ( \
               SELECT h.security_id, h.date, h.qty \
               FROM holdings h \
               WHERE h.account_id = $1 \
                 AND h.account_provider_id IS NOT NULL \
                 AND h.account_provider_id NOT IN ( \
                   SELECT ap.id FROM account_providers ap \
                   JOIN simplefin_accounts sa ON sa.id = ap.provider_id \
                   WHERE ap.account_id = $1 \
                     AND ap.provider_type = 'SimplefinAccount' \
                     AND sa.raw_holdings_payload = '[]'::jsonb) \
             ) \
             SELECT DISTINCT security_id FROM eligible \
             WHERE date = (SELECT MAX(date) FROM eligible) AND qty <> 0",
        )
        .bind(account_id)
        .fetch_all(db)
        .await?
    } else {
        sqlx::query_scalar(
            "SELECT h.security_id FROM holdings h \
             WHERE h.account_id = $1 \
               AND h.currency = $2 \
               AND h.qty <> 0 \
               AND h.id IN ( \
                 SELECT DISTINCT ON (security_id) id FROM holdings \
                 WHERE account_id = $1 AND currency = $2 \
                 ORDER BY security_id, date DESC)",
        )
        .bind(account_id)
        .bind(currency)
        .fetch_all(db)
        .await?
    };
    Ok(ids.into_iter().collect())
}

/// `Account#start_date`: the day before the account's first entry, or before `today` when it has
/// none.
async fn account_start_date(
    db: &Db,
    account_id: Uuid,
    today: NaiveDate,
) -> anyhow::Result<NaiveDate> {
    let first_entry_date: Option<NaiveDate> =
        sqlx::query_scalar("SELECT MIN(date) FROM entries WHERE account_id = $1")
            .bind(account_id)
            .fetch_one(db)
            .await?;
    Ok(first_entry_date.unwrap_or(today) - Duration::days(1))
}
