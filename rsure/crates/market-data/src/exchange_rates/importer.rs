//! `ExchangeRate::Importer` and `ExchangeRate.import_provider_rates`. TASK B fills this in.

use chrono::NaiveDate;
use kernel::db::Db;

use crate::provider::Providers;

/// `ExchangeRate.import_provider_rates`: imports `from`→`to` rates for the dates, with Sure's
/// per-pair lock, gap filling and inverse backfill. Returns the number of rates synced (0 when no
/// provider is configured or another import of the same pair and start date is running).
pub async fn import_provider_rates(
    _db: &Db,
    _providers: &Providers,
    _from: &str,
    _to: &str,
    _start_date: NaiveDate,
    _end_date: NaiveDate,
    _clear_cache: bool,
) -> anyhow::Result<usize> {
    Ok(0)
}
