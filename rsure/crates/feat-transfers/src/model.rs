//! Sure's `Transfer` model. Seam shared by every other module of this crate: signatures here are
//! fixed, bodies are filled in by the models task. All functions take a connection so callers
//! compose them into one database transaction (Sure's `Transfer.transaction do ... end`).

use kernel::models::{Account, Transfer, TransferStatus, TransactionKind};
use rust_decimal::Decimal;
use sqlx::PgConnection;
use uuid::Uuid;

/// What went wrong saving or changing a transfer. Messages come from Sure's locale keys
/// (`activerecord.errors.models.transfer.attributes.base.*`).
#[derive(Debug, thiserror::Error)]
pub enum TransferError {
    /// Sure's validations failed; each entry is a locale key suffix such as `different_accounts`,
    /// `same_family`, `opposite_amounts` or `within_days`, with an optional count.
    #[error("transfer is invalid: {0:?}")]
    Invalid(Vec<(String, Option<i64>)>),
    /// One of the two transactions already belongs to a transfer (Rails' `:taken`, or the unique index).
    #[error("transaction already in a transfer")]
    Taken,
    /// The transfer does not exist (any more): Sure's `RecordNotFound` / `Transfer::Removed`.
    #[error("transfer not found")]
    NotFound,
    #[error(transparent)]
    Db(#[from] sqlx::Error),
}

/// `Transfer.kind_for_account`: the outflow leg's kind for a transfer into `account`.
pub fn kind_for_account(_account: &Account, _from_account: Option<&Account>) -> TransactionKind {
    todo!("models task")
}

/// Validates (different accounts, same family, opposite amounts, 4 days pending / 30 confirmed)
/// and inserts a transfer row. Does not touch the legs' kinds.
pub async fn create(
    _conn: &mut PgConnection,
    _inflow_transaction_id: Uuid,
    _outflow_transaction_id: Uuid,
    _status: TransferStatus,
    _amount: Decimal,
) -> Result<Transfer, TransferError> {
    todo!("models task")
}

/// `Transfer.find_or_create_by!(inflow, outflow)` as the auto matcher calls it: returns the
/// transfer and whether it was newly created. The amount is the outflow entry's absolute amount.
pub async fn find_or_create_pending(
    _conn: &mut PgConnection,
    _inflow_transaction_id: Uuid,
    _outflow_transaction_id: Uuid,
) -> Result<(Transfer, bool), TransferError> {
    todo!("models task")
}

/// `Transfer#confirm!`: sets status confirmed and the legs' kinds (and the Investment
/// Contributions category).
pub async fn confirm(_conn: &mut PgConnection, _transfer_id: Uuid) -> Result<Transfer, TransferError> {
    todo!("models task")
}

/// `Transfer#reject!`: records a `rejected_transfers` row and destroys the transfer.
pub async fn reject(_conn: &mut PgConnection, _transfer_id: Uuid) -> Result<(), TransferError> {
    todo!("models task")
}

/// `Transfer#destroy`, including `release_transactions` and the fee transactions.
pub async fn destroy(_conn: &mut PgConnection, _transfer_id: Uuid) -> Result<(), TransferError> {
    todo!("models task")
}

/// `Transfer#sync_account_later`: requests an account sync for both legs and the fee transactions.
pub async fn sync_accounts_later(_conn: &mut PgConnection, _transfer_id: Uuid) -> sqlx::Result<()> {
    todo!("models task")
}
