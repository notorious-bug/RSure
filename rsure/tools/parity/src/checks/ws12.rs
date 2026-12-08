//! WS-12: the balance engine's daily balances against the rows Sure persisted.
//!
//! Runs the forward and reverse calculators over a copy of Sure's data and compares every
//! component of every day with the stored `balances` row.

use chrono::NaiveDate;
use engine_balances::parity::{Difference, compare_account};
use kernel::db::Db;
use uuid::Uuid;

/// What differs for one account.
#[allow(dead_code)]
#[derive(Debug)]
pub struct AccountReport {
    pub account_id: Uuid,
    pub differences: Vec<Difference>,
}

/// Compares every account of the family (or of the whole database when `family_id` is `None`).
/// Only accounts with differences appear in the result.
#[allow(dead_code)]
pub async fn run(
    db: &Db,
    family_id: Option<Uuid>,
    today: NaiveDate,
) -> anyhow::Result<Vec<AccountReport>> {
    let accounts: Vec<Uuid> = sqlx_ids(db, family_id).await?;
    let mut reports = Vec::new();
    for account_id in accounts {
        let differences = compare_account(db, account_id, today).await?;
        if !differences.is_empty() {
            reports.push(AccountReport {
                account_id,
                differences,
            });
        }
    }
    Ok(reports)
}

async fn sqlx_ids(db: &Db, family_id: Option<Uuid>) -> anyhow::Result<Vec<Uuid>> {
    Ok(engine_balances::parity::account_ids(db, family_id).await?)
}
