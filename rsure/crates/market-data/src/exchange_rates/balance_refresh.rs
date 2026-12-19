//! `ExchangeRate::BalanceRefresh` and `ExchangeRateBalanceRefreshJob`. TASK E fills this in.

use chrono::{NaiveDate, NaiveDateTime};
use kernel::db::Db;
use serde::{Deserialize, Serialize};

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
pub async fn enqueue(_db: &Db, _rates: &[StoredRate], _source: &str, _provider: Option<&str>) {}

/// `ExchangeRate::BalanceRefresh.schedule`: syncs every account whose balances had no usable rate
/// before these rates, from the earliest such date.
pub async fn schedule(_db: &Db, _rates: &[StoredRate]) -> anyhow::Result<()> {
    Ok(())
}
