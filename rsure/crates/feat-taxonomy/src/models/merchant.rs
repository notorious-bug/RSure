//! Family merchants (Sure's `FamilyMerchant`) and the synthetic "No merchant" filter.
//! Logos and provider merchants are out of scope.

use kernel::db::Db;
use kernel::i18n;
use kernel::models::{FamilyMerchant, Merchant, NO_MERCHANT_FILTER_VALUE};
use sqlx::PgConnection;
use uuid::Uuid;

use super::{Result, TaxonomyError, ValidationError, is_hex_color};

pub const NO_MERCHANT_NAME_KEY: &str = "models.merchant.no_merchant";

/// The attributes a merchant form submits. A missing or malformed color keeps the stored color on
/// update and takes a palette color on create.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MerchantForm<'a> {
    pub name: &'a str,
    pub color: Option<&'a str>,
    pub website_url: Option<&'a str>,
}

/// The translated name of the synthetic "No merchant" option, in the current locale.
pub fn no_merchant_name() -> String {
    i18n::t(NO_MERCHANT_NAME_KEY)
}

/// The value a filter submits for the synthetic "No merchant" option.
pub fn no_merchant_filter_value() -> &'static str {
    NO_MERCHANT_FILTER_VALUE
}

/// The value a filter submits for a real merchant: its name.
pub fn filter_value(merchant: &Merchant) -> &str {
    &merchant.name
}

/// The family's merchants, ordered by name.
pub async fn list(db: &Db, family_id: Uuid) -> Result<Vec<Merchant>> {
    let merchants: Vec<Merchant> = sqlx::query_as(
        "SELECT * FROM merchants WHERE family_id = $1 AND type = 'FamilyMerchant' ORDER BY name, id",
    )
    .bind(family_id)
    .fetch_all(db)
    .await?;
    Ok(merchants)
}

/// Creates a family merchant.
pub async fn create(db: &Db, family_id: Uuid, form: MerchantForm<'_>) -> Result<Merchant> {
    let mut connection = db.acquire().await?;
    validate(&mut connection, family_id, None, form.name).await?;
    drop(connection);
    // Sure's FamilyMerchant.create: a missing or malformed color takes a palette color.
    let color = form.color.filter(|color| is_hex_color(color));
    FamilyMerchant::create(db, family_id, form.name, color, form.website_url)
        .await
        .map_err(|error| TaxonomyError::Rejected(error.to_string()))
}

/// Updates a family merchant. A malformed color keeps the stored one. The website is written as
/// given (`None` clears it), so a caller that means "leave it alone" passes the stored value.
pub async fn update(
    db: &Db,
    family_id: Uuid,
    id: Uuid,
    form: MerchantForm<'_>,
) -> Result<Merchant> {
    let mut tx = db.begin().await?;
    validate(&mut tx, family_id, Some(id), form.name).await?;
    let color = form.color.filter(|color| is_hex_color(color));
    let merchant: Option<Merchant> = sqlx::query_as(
        "UPDATE merchants SET name = $1, color = COALESCE($2, color), website_url = $3, \
         updated_at = (now() AT TIME ZONE 'utc') \
         WHERE id = $4 AND family_id = $5 AND type = 'FamilyMerchant' RETURNING *",
    )
    .bind(form.name)
    .bind(color)
    .bind(form.website_url)
    .bind(id)
    .bind(family_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(merchant) = merchant else {
        return Err(TaxonomyError::NotFound);
    };
    tx.commit().await?;
    Ok(merchant)
}

/// Deletes a family merchant, clearing the merchant of its transactions.
pub async fn destroy(db: &Db, family_id: Uuid, id: Uuid) -> Result<()> {
    let mut tx = db.begin().await?;
    let owned: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM merchants WHERE id = $1 AND family_id = $2 \
         AND type = 'FamilyMerchant')",
    )
    .bind(id)
    .bind(family_id)
    .fetch_one(&mut *tx)
    .await?;
    if !owned {
        return Err(TaxonomyError::NotFound);
    }
    destroy_in(&mut tx, id).await?;
    tx.commit().await?;
    Ok(())
}

/// Clears the merchant of the transactions and recurring rows that use it, then deletes it.
pub(crate) async fn destroy_in(conn: &mut PgConnection, id: Uuid) -> sqlx::Result<()> {
    sqlx::query("UPDATE transactions SET merchant_id = NULL WHERE merchant_id = $1")
        .bind(id)
        .execute(&mut *conn)
        .await?;
    sqlx::query("DELETE FROM recurring_transactions WHERE merchant_id = $1")
        .bind(id)
        .execute(&mut *conn)
        .await?;
    sqlx::query("DELETE FROM merchants WHERE id = $1")
        .bind(id)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// The name must be present, not reserved, and not used by another family merchant.
async fn validate(
    conn: &mut PgConnection,
    family_id: Uuid,
    id: Option<Uuid>,
    name: &str,
) -> Result<()> {
    let mut errors = Vec::new();
    if name.trim().is_empty() {
        errors.push(ValidationError::new("name", "can't be blank"));
    }
    if name == NO_MERCHANT_FILTER_VALUE {
        errors.push(ValidationError::new("name", "is reserved"));
    }
    let taken: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM merchants WHERE family_id = $1 AND name = $2 \
         AND type = 'FamilyMerchant' AND id IS DISTINCT FROM $3)",
    )
    .bind(family_id)
    .bind(name)
    .bind(id)
    .fetch_one(&mut *conn)
    .await?;
    if taken {
        errors.push(ValidationError::new("name", "has already been taken"));
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(TaxonomyError::Invalid(errors))
    }
}
