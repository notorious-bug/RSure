//! The accounts a family sees in the sidebar and on the index page. Only `draft` and `active`
//! accounts are listed, as Sure's `Account.visible` does.

use kernel::db::Db;
use rust_decimal::Decimal;
use uuid::Uuid;

/// One row of the sidebar: what a group line and an account link need.
#[derive(Debug, Clone, PartialEq)]
pub struct AccountSummary {
    pub id: Uuid,
    pub name: String,
    pub accountable_type: String,
    /// `asset` or `liability`, from the generated `accounts.classification` column.
    pub classification: String,
    pub balance: Decimal,
    pub currency: String,
}

/// The visible accounts of a family, by name. Balances are the cached `accounts.balance`; the
/// balance engine (WS-12) owns the figures the balance sheet shows.
pub async fn visible_for_family(db: &Db, family_id: Uuid) -> sqlx::Result<Vec<AccountSummary>> {
    let rows: Vec<(Uuid, String, String, String, Decimal, String)> = sqlx::query_as(
        "SELECT id, COALESCE(name, ''), COALESCE(accountable_type, ''), \
                COALESCE(classification, 'asset'), COALESCE(balance, 0), COALESCE(currency, '') \
           FROM accounts \
          WHERE family_id = $1 AND status IN ('active', 'draft') \
          ORDER BY name ASC, id ASC",
    )
    .bind(family_id)
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(
            |(id, name, accountable_type, classification, balance, currency)| AccountSummary {
                id,
                name,
                accountable_type,
                classification,
                balance,
                currency,
            },
        )
        .collect())
}

/// One account's row as its page and actions read it.
#[derive(Debug, Clone, PartialEq)]
pub struct AccountDetail {
    pub id: Uuid,
    pub name: String,
    pub accountable_type: String,
    pub balance: Decimal,
    pub currency: String,
    pub status: String,
    pub exclude_from_reports: bool,
}

/// The account with `id` if it belongs to `family_id`. Other families' accounts read as absent.
pub async fn find_for_family(
    db: &Db,
    family_id: Uuid,
    id: Uuid,
) -> sqlx::Result<Option<AccountDetail>> {
    let row: Option<(Uuid, String, String, Decimal, String, String, bool)> = sqlx::query_as(
        "SELECT id, COALESCE(name, ''), COALESCE(accountable_type, ''), COALESCE(balance, 0), \
                COALESCE(currency, ''), COALESCE(status, 'active'), exclude_from_reports \
           FROM accounts WHERE family_id = $1 AND id = $2",
    )
    .bind(family_id)
    .bind(id)
    .fetch_optional(db)
    .await?;
    Ok(row.map(
        |(id, name, accountable_type, balance, currency, status, exclude_from_reports)| {
            AccountDetail {
                id,
                name,
                accountable_type,
                balance,
                currency,
                status,
                exclude_from_reports,
            }
        },
    ))
}
