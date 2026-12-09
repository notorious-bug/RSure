//! Family merchants (Sure's `FamilyMerchant`) and the synthetic "No merchant" filter.
//! Logos and provider merchants are out of scope.

use kernel::db::Db;
use kernel::models::{Merchant, NO_MERCHANT_FILTER_VALUE};
use uuid::Uuid;

use super::Result;

pub const NO_MERCHANT_NAME_KEY: &str = "models.merchant.no_merchant";

/// The attributes a merchant form submits. A missing or malformed color keeps the stored color on
/// update and takes a sampled palette color on create.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MerchantForm<'a> {
    pub name: &'a str,
    pub color: Option<&'a str>,
    pub website_url: Option<&'a str>,
}

/// The translated name of the synthetic "No merchant" option, in the current locale.
pub fn no_merchant_name() -> String {
    todo!()
}

/// The value a filter submits for the synthetic "No merchant" option.
pub fn no_merchant_filter_value() -> &'static str {
    NO_MERCHANT_FILTER_VALUE
}

/// The value a filter submits for a real merchant: its name.
pub fn filter_value(merchant: &Merchant) -> &str {
    todo!()
}

/// The family's merchants, ordered by name.
pub async fn list(db: &Db, family_id: Uuid) -> Result<Vec<Merchant>> {
    todo!()
}

/// Creates a family merchant.
pub async fn create(db: &Db, family_id: Uuid, form: MerchantForm<'_>) -> Result<Merchant> {
    todo!()
}

/// Updates a family merchant.
pub async fn update(
    db: &Db,
    family_id: Uuid,
    id: Uuid,
    form: MerchantForm<'_>,
) -> Result<Merchant> {
    todo!()
}

/// Deletes a family merchant, clearing the merchant of its transactions.
pub async fn destroy(db: &Db, family_id: Uuid, id: Uuid) -> Result<()> {
    todo!()
}
