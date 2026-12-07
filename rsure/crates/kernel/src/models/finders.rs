//! Finders that only ever return rows of the family they are given.
//!
//! Tables with a `family_id` filter on it. Entries, balances and holdings belong to a family
//! through their account, and transactions, valuations and trades through their entry.

use sqlx::Result;
use uuid::Uuid;

use super::rows::*;
use crate::db::Db;

macro_rules! family_owned {
    ($($ty:ident => $table:literal),+ $(,)?) => {$(
        impl $ty {
            pub async fn find(db: &Db, family_id: Uuid, id: Uuid) -> Result<Option<Self>> {
                sqlx::query_as(concat!("SELECT * FROM ", $table, " WHERE family_id = $1 AND id = $2"))
                    .bind(family_id)
                    .bind(id)
                    .fetch_optional(db)
                    .await
            }

            pub async fn for_family(db: &Db, family_id: Uuid) -> Result<Vec<Self>> {
                sqlx::query_as(concat!(
                    "SELECT * FROM ", $table, " WHERE family_id = $1 ORDER BY created_at, id"
                ))
                .bind(family_id)
                .fetch_all(db)
                .await
            }
        }
    )+};
}

family_owned! {
    User => "users",
    Account => "accounts",
    Category => "categories",
    Tag => "tags",
    Budget => "budgets",
    RecurringTransaction => "recurring_transactions",
    RecurringOccurrence => "recurring_occurrences",
    FamilyMerchantAssociation => "family_merchant_associations",
}

/// Tables whose rows are reached through an account.
macro_rules! account_owned {
    ($($ty:ident => $table:literal),+ $(,)?) => {$(
        impl $ty {
            pub async fn find(db: &Db, family_id: Uuid, id: Uuid) -> Result<Option<Self>> {
                sqlx::query_as(concat!(
                    "SELECT t.* FROM ", $table, " t JOIN accounts a ON a.id = t.account_id ",
                    "WHERE a.family_id = $1 AND t.id = $2"
                ))
                .bind(family_id)
                .bind(id)
                .fetch_optional(db)
                .await
            }

            pub async fn for_family(db: &Db, family_id: Uuid) -> Result<Vec<Self>> {
                sqlx::query_as(concat!(
                    "SELECT t.* FROM ", $table, " t JOIN accounts a ON a.id = t.account_id ",
                    "WHERE a.family_id = $1 ORDER BY t.created_at, t.id"
                ))
                .bind(family_id)
                .fetch_all(db)
                .await
            }

            pub async fn for_account(db: &Db, account_id: Uuid) -> Result<Vec<Self>> {
                sqlx::query_as(concat!(
                    "SELECT * FROM ", $table, " WHERE account_id = $1 ORDER BY created_at, id"
                ))
                .bind(account_id)
                .fetch_all(db)
                .await
            }
        }
    )+};
}

account_owned! {
    Entry => "entries",
    Balance => "balances",
    Holding => "holdings",
}

/// Tables whose rows belong to an entry as its `entryable`.
macro_rules! entryable_owned {
    ($($ty:ident => $table:literal : $class:literal),+ $(,)?) => {$(
        impl $ty {
            pub async fn find(db: &Db, family_id: Uuid, id: Uuid) -> Result<Option<Self>> {
                sqlx::query_as(concat!(
                    "SELECT t.* FROM ", $table, " t ",
                    "JOIN entries e ON e.entryable_type = '", $class, "' AND e.entryable_id = t.id ",
                    "JOIN accounts a ON a.id = e.account_id ",
                    "WHERE a.family_id = $1 AND t.id = $2"
                ))
                .bind(family_id)
                .bind(id)
                .fetch_optional(db)
                .await
            }
        }
    )+};
}

entryable_owned! {
    Transaction => "transactions": "Transaction",
    Valuation => "valuations": "Valuation",
    Trade => "trades": "Trade",
}

impl Family {
    pub async fn find(db: &Db, id: Uuid) -> Result<Option<Self>> {
        sqlx::query_as("SELECT * FROM families WHERE id = $1")
            .bind(id)
            .fetch_optional(db)
            .await
    }
}
