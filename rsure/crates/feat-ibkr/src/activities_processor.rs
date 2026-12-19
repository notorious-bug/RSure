//! TODO(WS-31 Phase B): see the task brief. The signature below is the contract
//! [`crate::processor`] calls; keep it.

use chrono::NaiveDateTime;
use kernel::db::Db;
use kernel::models::Account;

use crate::models::IbkrAccount;

/// Writes the statement's trades and cash transactions as entries onto `account`.
///
/// # Errors
///
/// Any failure; the processor reports it and skips the balance anchor, as Sure does.
pub async fn process(
    _db: &Db,
    _ibkr_account: &IbkrAccount,
    _account: &Account,
    _now: NaiveDateTime,
) -> anyhow::Result<()> {
    Ok(())
}
