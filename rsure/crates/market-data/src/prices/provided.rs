//! `Security::Provided`, without classification, fund constituents and brand logos. TASK F fills
//! this in.

use chrono::NaiveDate;
use kernel::db::Db;
use rust_decimal::Decimal;
use uuid::Uuid;

use crate::provider::Providers;

/// `Security#import_provider_prices`: `(rows upserted, provider error message)`. `(0, None)`
/// when the security has no provider.
pub async fn import_provider_prices(
    _db: &Db,
    _providers: &Providers,
    _security_id: Uuid,
    _start_date: NaiveDate,
    _end_date: NaiveDate,
    _clear_cache: bool,
) -> anyhow::Result<(usize, Option<String>)> {
    Ok((0, None))
}

/// `Security#import_provider_details`: name, logo, links, description and kind from the
/// provider, fetched once unless `clear_cache`. Failures are logged, not returned.
pub async fn import_provider_details(
    _db: &Db,
    _providers: &Providers,
    _security_id: Uuid,
    _clear_cache: bool,
) -> anyhow::Result<()> {
    Ok(())
}

/// A price found or fetched by [`find_or_fetch_price`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundPrice {
    pub date: NaiveDate,
    pub price: Decimal,
    pub currency: String,
}

/// `Security#find_or_fetch_price`.
pub async fn find_or_fetch_price(
    _db: &Db,
    _providers: &Providers,
    _security_id: Uuid,
    _date: NaiveDate,
    _cache: bool,
) -> anyhow::Result<Option<FoundPrice>> {
    Ok(None)
}
