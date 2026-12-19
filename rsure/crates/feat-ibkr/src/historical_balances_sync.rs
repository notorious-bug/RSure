//! TODO(WS-31 Phase B): see the task brief. The signature below is the contract the account sync
//! calls after the balance materialiser; keep it.

use chrono::NaiveDateTime;
use kernel::db::Db;
use kernel::models::Account;

use crate::models::IbkrAccount;

/// `IbkrAccount::HistoricalBalancesSync#sync!`: daily balances from the statement's equity summary.
///
/// # Errors
///
/// Any failure; the caller logs it and the account sync carries on, as Sure does.
pub async fn sync(
    _db: &Db,
    _ibkr_account: &IbkrAccount,
    _account: &Account,
    _now: NaiveDateTime,
) -> anyhow::Result<()> {
    Ok(())
}
