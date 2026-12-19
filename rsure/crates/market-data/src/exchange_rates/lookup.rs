//! `ExchangeRate.find_or_fetch_rate`: the stored rate, else a recent one, else the provider's.
//! TASK E fills this in.

use chrono::NaiveDate;
use kernel::db::Db;

use crate::provider::{Providers, Rate};

/// `ExchangeRate.find_or_fetch_rate`. `fail_fast` is Sure's `Current.session.present?`: a request
/// thread asking a fallback provider gets one short try, and skips it for a minute after it was
/// unreachable. Returns `None` when no rate can be found or fetched.
pub async fn find_or_fetch_rate(
    _db: &Db,
    _providers: &Providers,
    _from: &str,
    _to: &str,
    _date: NaiveDate,
    _cache: bool,
    _fail_fast: bool,
) -> anyhow::Result<Option<Rate>> {
    Ok(None)
}
