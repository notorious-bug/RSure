//! TODO(WS-31 Phase B): see the task brief. The signature below is the contract the item's
//! `process_accounts` calls; keep it.

use chrono::NaiveDateTime;
use kernel::db::Db;
use kernel::models::Account;

use crate::models::IbkrAccount;

/// `IbkrAccount::Processor#process`: holdings, activities, then the anchored current balance.
///
/// # Errors
///
/// A failure the item records as this account's failed processing.
pub async fn process(
    _db: &Db,
    _ibkr_account: &IbkrAccount,
    _account: &Account,
    _now: NaiveDateTime,
) -> anyhow::Result<()> {
    Ok(())
}
