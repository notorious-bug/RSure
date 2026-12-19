//! `ExchangeRate::BalanceRefresh` and `ExchangeRateBalanceRefreshJob`. Rebuilds the balances a
//! stored or changed exchange rate would have fed.
//!
//! The balance engine converts each foreign-currency entry, holding and trade at the rate stored
//! then: the latest usable one up to `NEAREST_RATE_LOOKBACK_DAYS` before the date. With none, the
//! entry is dropped. Given the rates a write newly stored, this syncs every account with an entry,
//! a holding or a trade priced in that currency that had no usable rate before them, from the
//! earliest such date. Run from [`perform`] through the job, never inside the write, which can sit
//! in a sync's open transaction.

use std::collections::HashMap;

use chrono::{Days, NaiveDate, NaiveDateTime, Utc};
use kernel::db::Db;
use kernel::debug_log::{DebugLog, Level, capture};
use kernel::fx::NEAREST_RATE_LOOKBACK_DAYS;
use kernel::jobs;
use kernel::models::VISIBLE_FOR;
use kernel::sync;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

/// One rate a write newly stored: `{ from:, to:, date:, stored_at: }` (its `created_at`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredRate {
    pub from: String,
    pub to: String,
    pub date: NaiveDate,
    pub stored_at: Option<NaiveDateTime>,
}

/// The job that runs [`schedule`].
pub const JOB: &str = "exchange_rate_balance_refresh";

/// `ExchangeRate::BalanceRefresh.enqueue`: queues the refresh job for rates a write just stored.
/// Best-effort: a failure to queue is logged and written to the debug log, never returned.
pub async fn enqueue(db: &Db, rates: &[StoredRate], source: &str, provider: Option<&str>) {
    let Err(error) = queue(db, rates).await else {
        return;
    };
    tracing::error!(
        "Could not queue the balance refresh for {} exchange rate(s): {error}",
        rates.len()
    );
    let rate_refs: Vec<Value> = rates
        .iter()
        .map(|rate| json!({ "from": rate.from, "to": rate.to, "date": rate.date }))
        .collect();
    let mut entry = DebugLog::new(
        "exchange_rates",
        Level::Error,
        format!("Could not queue the balance refresh for newly stored exchange rates: {error}"),
        source,
    )
    .with_metadata(json!({ "rates": rate_refs }));
    if let Some(provider) = provider {
        entry = entry.with_provider_key(provider);
    }
    capture(db, entry).await;
}

async fn queue(db: &Db, rates: &[StoredRate]) -> anyhow::Result<()> {
    let args = serde_json::to_value(rates)?;
    jobs::enqueue(db, JOB, &args).await?;
    Ok(())
}

/// Runs the job: parses the queued rates and calls [`schedule`]. Task I registers this as the
/// handler of [`JOB`].
pub async fn perform(db: &Db, args: Value) -> anyhow::Result<()> {
    let rates: Vec<StoredRate> = serde_json::from_value(args)?;
    schedule(db, &rates).await
}

/// `ExchangeRate::BalanceRefresh.schedule`: syncs every visible account whose balances had no
/// usable rate before these rates, from the earliest such date.
pub async fn schedule(db: &Db, rates: &[StoredRate]) -> anyhow::Result<()> {
    let dates = earliest_dates(db, rates).await?;
    if dates.is_empty() {
        return Ok(());
    }

    // `Account::VISIBLE_STATUSES`: a pending deletion is not refreshed.
    let ids: Vec<Uuid> = dates.keys().copied().collect();
    let visible: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM accounts WHERE id = ANY($1) AND status IN ('draft', 'active')",
    )
    .bind(&ids)
    .fetch_all(db)
    .await?;
    for account_id in visible {
        refresh(db, account_id, dates[&account_id]).await?;
    }
    Ok(())
}

/// `{ account_id => earliest affected date }` across every changed pair.
async fn earliest_dates(db: &Db, rates: &[StoredRate]) -> anyhow::Result<HashMap<Uuid, NaiveDate>> {
    let mut pairs: Vec<((&str, &str), Vec<&StoredRate>)> = Vec::new();
    for rate in rates {
        let key = (rate.from.as_str(), rate.to.as_str());
        match pairs.iter_mut().find(|(pair, _)| *pair == key) {
            Some((_, rows)) => rows.push(rate),
            None => pairs.push((key, vec![rate])),
        }
    }

    let mut earliest: HashMap<Uuid, NaiveDate> = HashMap::new();
    for ((from, to), rows) in pairs {
        let mut dates: Vec<NaiveDate> = rows.iter().map(|rate| rate.date).collect();
        dates.sort();
        dates.dedup();
        for (account_id, date) in
            affected_accounts(db, from, to, &dates, min_stored_at(&rows)).await?
        {
            earliest
                .entry(account_id)
                .and_modify(|current| *current = (*current).min(date))
                .or_insert(date);
        }
    }
    Ok(earliest)
}

/// The earliest `stored_at` of a pair's rows. Any row without one makes the whole pair `None`, so
/// the "stored after" check is left out rather than applied to a time that is not known.
fn min_stored_at(rows: &[&StoredRate]) -> Option<NaiveDateTime> {
    rows.iter()
        .map(|rate| rate.stored_at)
        .collect::<Option<Vec<_>>>()?
        .into_iter()
        .min()
}

/// `ExchangeRate::BalanceRefresh#affected_accounts`: what a balance converted from `from` into an
/// account kept in `to` could have had to do without, with the earliest such date per account.
///
/// Counts an entry already applied (a day of headroom past today, since a sync reads today in the
/// family's zone), a holding whose security is priced in `from`, or a trade priced in `from` with
/// shares in it. A valuation counts even at amount 0: it sets the balance.
async fn affected_accounts(
    db: &Db,
    from: &str,
    to: &str,
    dates: &[NaiveDate],
    stored_at: Option<NaiveDateTime>,
) -> sqlx::Result<Vec<(Uuid, NaiveDate)>> {
    let first_date = dates.first().copied().unwrap_or_default();
    let last_date = dates.last().copied().unwrap_or_default()
        + Days::new(NEAREST_RATE_LOOKBACK_DAYS.unsigned_abs());
    let today = Utc::now().date_naive() + Days::new(1);

    sqlx::query_as(
        "SELECT converted.account_id, MIN(converted.date)
        FROM (
          SELECT entries.account_id, entries.date FROM entries
          WHERE entries.currency = $1 AND (entries.amount <> 0 OR entries.entryable_type = 'Valuation')
            AND entries.date BETWEEN $7::date AND LEAST($8::date, $5::date)
          UNION ALL
          SELECT holdings.account_id, holdings.date FROM holdings
          WHERE holdings.amount <> 0
            AND holdings.date BETWEEN $7::date AND $8::date
            AND (holdings.currency = $1 OR EXISTS (
              SELECT 1 FROM security_prices sp WHERE sp.security_id = holdings.security_id AND sp.currency = $1))
          UNION ALL
          SELECT entries.account_id, entries.date FROM entries
          JOIN trades ON entries.entryable_type = 'Trade' AND trades.id = entries.entryable_id
          WHERE trades.currency = $1 AND trades.qty <> 0
            AND entries.date BETWEEN $7::date AND LEAST($8::date, $5::date)
        ) converted
        JOIN accounts ON accounts.id = converted.account_id AND accounts.currency = $2
        WHERE EXISTS (SELECT 1 FROM exchange_rates r
                      WHERE r.from_currency = $1 AND r.to_currency = $2 AND r.rate > 0
                        AND r.date BETWEEN converted.date - $6::int AND converted.date
                        AND r.date = ANY($3::date[]))
          AND NOT EXISTS (SELECT 1 FROM exchange_rates r
                          WHERE r.from_currency = $1 AND r.to_currency = $2 AND r.rate > 0
                            AND r.date BETWEEN converted.date - $6::int AND converted.date
                            AND NOT (r.date = ANY($3::date[])) AND r.created_at < $4::timestamp)
        GROUP BY converted.account_id",
    )
    .bind(from)
    .bind(to)
    .bind(dates)
    .bind(stored_at)
    .bind(today)
    .bind(NEAREST_RATE_LOOKBACK_DAYS as i32)
    .bind(first_date)
    .bind(last_date)
    .fetch_all(db)
    .await
}

/// `ExchangeRate::BalanceRefresh#refresh`: a running sync cannot widen its window, so it is asked
/// for a full resync once it finishes. Otherwise the account syncs from `date`, merged into any
/// sync still pending.
async fn refresh(db: &Db, account_id: Uuid, date: NaiveDate) -> anyhow::Result<()> {
    let running: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM syncs
         WHERE syncable_type = 'Account' AND syncable_id = $1 AND status = 'syncing'
           AND created_at > $2 AND cancel_requested_at IS NULL
         ORDER BY created_at DESC LIMIT 1",
    )
    .bind(account_id)
    .bind(Utc::now().naive_utc() - VISIBLE_FOR)
    .fetch_optional(db)
    .await?;

    let flagged = match running {
        Some(sync_id) => flag_if_still_syncing(db, sync_id).await?,
        None => false,
    };
    if !flagged {
        sync::request(db, account_id, Some(date)).await?;
    }
    Ok(())
}

/// `running.with_lock { running.syncing? && update!(full_resync_requested: true) }`: reads the sync
/// under its row lock, so a sync that finished meanwhile is not flagged after it read its flag.
/// Returns whether the sync is still running and has been flagged.
async fn flag_if_still_syncing(db: &Db, sync_id: Uuid) -> sqlx::Result<bool> {
    let mut tx = db.begin().await?;
    let status: Option<String> =
        sqlx::query_scalar("SELECT status FROM syncs WHERE id = $1 FOR UPDATE")
            .bind(sync_id)
            .fetch_optional(&mut *tx)
            .await?;
    let flagged = status.as_deref() == Some("syncing");
    if flagged {
        sqlx::query("UPDATE syncs SET full_resync_requested = true, updated_at = $2 WHERE id = $1")
            .bind(sync_id)
            .bind(Utc::now().naive_utc())
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(flagged)
}
