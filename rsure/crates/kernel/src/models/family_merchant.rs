//! Merchants a family created itself (`merchants.type = 'FamilyMerchant'`).
//! Logos (uploads and Brandfetch URLs) are not part of v1.

use anyhow::{Result, bail};
use sqlx::PgConnection;
use uuid::Uuid;

use super::enums::MerchantType;
use super::rows::Merchant;
use crate::db::Db;

pub const COLORS: [&str; 10] = [
    "#e99537", "#4da568", "#6471eb", "#db5a54", "#df4e92", "#c44fe9", "#eb5429", "#61c9ea",
    "#805dee", "#6ad28a",
];

/// Stable, non-localized filter value for the synthetic "No merchant" option, which no real
/// merchant may be named.
pub const NO_MERCHANT_FILTER_VALUE: &str = "__no_merchant__";

fn valid_hex_color(color: &str) -> bool {
    color.len() == 7 && color.starts_with('#') && color[1..].chars().all(|c| c.is_ascii_hexdigit())
}

fn sample_color() -> &'static str {
    COLORS[usize::from(Uuid::new_v4().as_bytes()[0]) % COLORS.len()]
}

/// Namespace for the family merchant operations.
pub struct FamilyMerchant;

impl FamilyMerchant {
    /// Creates a merchant. A missing or malformed color is replaced by one of [`COLORS`]. A name
    /// the family already uses fails on the unique index.
    pub async fn create(
        db: &Db,
        family_id: Uuid,
        name: &str,
        color: Option<&str>,
        website_url: Option<&str>,
    ) -> Result<Merchant> {
        let mut connection = db.acquire().await?;
        Self::insert(&mut connection, family_id, name, color, website_url, false)
            .await?
            .ok_or_else(|| anyhow::anyhow!("merchant {name:?} already exists"))
    }

    /// With `skip_conflict`, a name already taken yields `None`, waiting for a concurrent
    /// transaction that holds the same name to finish first.
    async fn insert(
        connection: &mut PgConnection,
        family_id: Uuid,
        name: &str,
        color: Option<&str>,
        website_url: Option<&str>,
        skip_conflict: bool,
    ) -> Result<Option<Merchant>> {
        if name.trim().is_empty() || name == NO_MERCHANT_FILTER_VALUE {
            bail!("merchant name is not allowed: {name:?}");
        }
        let color = color
            .filter(|c| valid_hex_color(c))
            .map_or_else(|| sample_color().to_string(), str::to_string);
        let conflict = if skip_conflict {
            " ON CONFLICT (family_id, name) WHERE type::text = 'FamilyMerchant' DO NOTHING"
        } else {
            ""
        };
        let sql = format!(
            "INSERT INTO merchants (type, name, family_id, color, website_url, created_at, updated_at) \
             VALUES ('FamilyMerchant', $1, $2, $3, $4, (now() AT TIME ZONE 'utc'), (now() AT TIME ZONE 'utc')){conflict} \
             RETURNING *"
        );
        Ok(sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(name)
            .bind(family_id)
            .bind(color)
            .bind(website_url)
            .fetch_optional(connection)
            .await?)
    }

    pub async fn rename(db: &Db, family_id: Uuid, id: Uuid, name: &str) -> Result<()> {
        if name.trim().is_empty() || name == NO_MERCHANT_FILTER_VALUE {
            bail!("merchant name is not allowed: {name:?}");
        }
        sqlx::query(
            "UPDATE merchants SET name = $1, updated_at = (now() AT TIME ZONE 'utc') \
             WHERE id = $2 AND family_id = $3 AND type = 'FamilyMerchant'",
        )
        .bind(name)
        .bind(id)
        .bind(family_id)
        .execute(db)
        .await?;
        Ok(())
    }

    /// Reuses the family's merchant of this name instead of failing on the unique index, and
    /// survives a concurrent create of the same name. Returns the merchant and whether this call
    /// created it.
    pub async fn find_or_create_with_name(
        db: &Db,
        family_id: Uuid,
        name: &str,
        website_url: Option<&str>,
    ) -> Result<(Merchant, bool)> {
        let mut connection = db.acquire().await?;
        Self::find_or_create_with_name_in(&mut connection, family_id, name, website_url).await
    }

    /// [`Self::find_or_create_with_name`] inside the caller's transaction, which stays usable
    /// whatever the outcome.
    pub async fn find_or_create_with_name_in(
        connection: &mut PgConnection,
        family_id: Uuid,
        name: &str,
        website_url: Option<&str>,
    ) -> Result<(Merchant, bool)> {
        if let Some(existing) = Self::find_by_name(connection, family_id, name).await? {
            return Ok((existing, false));
        }
        if let Some(created) =
            Self::insert(connection, family_id, name, None, website_url, true).await?
        {
            return Ok((created, true));
        }
        let existing = Self::find_by_name(connection, family_id, name)
            .await?
            .ok_or_else(|| {
                anyhow::anyhow!("merchant {name:?} vanished after a conflicting insert")
            })?;
        Ok((existing, false))
    }

    async fn find_by_name(
        connection: &mut PgConnection,
        family_id: Uuid,
        name: &str,
    ) -> sqlx::Result<Option<Merchant>> {
        sqlx::query_as("SELECT * FROM merchants WHERE family_id = $1 AND name = $2 AND type = 'FamilyMerchant'")
            .bind(family_id)
            .bind(name)
            .fetch_optional(connection)
            .await
    }
}

impl Merchant {
    pub async fn find_family_merchant(
        db: &Db,
        family_id: Uuid,
        id: Uuid,
    ) -> sqlx::Result<Option<Merchant>> {
        sqlx::query_as(
            "SELECT * FROM merchants WHERE family_id = $1 AND id = $2 AND type = 'FamilyMerchant'",
        )
        .bind(family_id)
        .bind(id)
        .fetch_optional(db)
        .await
    }

    pub fn is_family_merchant(&self) -> bool {
        self.merchant_type == MerchantType::FamilyMerchant
    }
}
