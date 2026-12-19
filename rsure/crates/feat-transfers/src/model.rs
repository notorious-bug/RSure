//! Sure's `Transfer` model. Seam shared by every other module of this crate: signatures here are
//! fixed, bodies are filled in by the models task. All functions take a connection so callers
//! compose them into one database transaction (Sure's `Transfer.transaction do ... end`).

use chrono::{NaiveDate, Utc};
use kernel::db::Db;
use kernel::models::{
    Account, Category, Classification, Entry, Transaction, TransactionKind, Transfer,
    TransferStatus,
};
use kernel::money::Money;
use kernel::sync;
use rust_decimal::Decimal;
use serde_json::Value;
use sqlx::{PgConnection, Postgres, Transaction as SqlxTransaction};
use uuid::Uuid;

/// Sure's `Transfer::EDIT_LOCK_TIMEOUT`: how long an edit waits for any row lock.
pub const EDIT_LOCK_TIMEOUT: &str = "5s";

/// Sure's `Transaction::UNCATEGORIZED_EXCLUDED_KINDS`.
pub const UNCATEGORIZED_EXCLUDED_KINDS: [TransactionKind; 2] =
    [TransactionKind::FundsMovement, TransactionKind::CcPayment];

const INVESTMENT_CONTRIBUTIONS_KEY: &str = "models.category.investment_contributions";
const INVESTMENT_CONTRIBUTIONS_COLOR: &str = "#0d9488";
const INVESTMENT_CONTRIBUTIONS_ICON: &str = "trending-up";
/// The colour and icon `categories` defaults to in Sure's schema.
pub(crate) const DEFAULT_CATEGORY_STYLE: (&str, &str) = ("#6172F3", "shapes");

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
    /// An edit waited longer than [`EDIT_LOCK_TIMEOUT`] for a row lock (`ActiveRecord::LockWaitTimeout`).
    #[error("timed out waiting for a lock on the transfer")]
    LockTimeout,
    #[error(transparent)]
    Db(#[from] sqlx::Error),
}

/// A transaction and its entry, with the entry's account.
#[derive(Debug, Clone)]
pub struct Leg {
    pub transaction: Transaction,
    pub entry: Entry,
    pub account: Account,
}

/// A transfer with its legs and fee transactions loaded, the way Sure's `Transfer` instance
/// reads them. The inflow or outflow is `None` when its transaction has no entry.
#[derive(Debug, Clone)]
pub struct TransferView {
    pub transfer: Transfer,
    pub inflow: Option<Leg>,
    pub outflow: Option<Leg>,
    pub fees: Vec<Leg>,
}

/// `Transfer.kind_for_account`: the outflow leg's kind for a transfer into `account`.
pub fn kind_for_account(account: &Account, from_account: Option<&Account>) -> TransactionKind {
    match account.accountable_type.as_deref() {
        Some("Loan") => TransactionKind::LoanPayment,
        Some("CreditCard") => TransactionKind::CcPayment,
        Some("Investment" | "Crypto") => {
            if from_account.is_some_and(is_investment_or_crypto) {
                TransactionKind::FundsMovement
            } else {
                TransactionKind::InvestmentContribution
            }
        }
        _ if is_liability(account) => TransactionKind::CcPayment,
        _ => TransactionKind::FundsMovement,
    }
}

fn is_investment_or_crypto(account: &Account) -> bool {
    matches!(
        account.accountable_type.as_deref(),
        Some("Investment" | "Crypto")
    )
}

fn is_liability(account: &Account) -> bool {
    account.classification == Some(Classification::Liability)
}

impl TransferView {
    /// Every leg and fee, for the sync and the lock helpers.
    pub fn legs(&self) -> impl Iterator<Item = &Leg> {
        self.inflow
            .iter()
            .chain(self.outflow.iter())
            .chain(self.fees.iter())
    }

    /// Sure's `from_account`: the outflow leg's account.
    pub fn from_account(&self) -> Option<&Account> {
        self.outflow.as_ref().map(|leg| &leg.account)
    }

    /// Sure's `to_account`: the inflow leg's account.
    pub fn to_account(&self) -> Option<&Account> {
        self.inflow.as_ref().map(|leg| &leg.account)
    }

    /// Sure's `date`: the inflow entry's date.
    pub fn date(&self) -> Option<NaiveDate> {
        self.inflow.as_ref().and_then(|leg| leg.entry.date)
    }

    /// Sure's `name`: "Payment to X" for a liability, "Transfer to X" otherwise.
    pub fn name(&self) -> String {
        match (self.payment(), self.to_account()) {
            (true, Some(account)) => {
                format!("Payment to {}", account.name.as_deref().unwrap_or(""))
            }
            (true, None) => "Payment".to_string(),
            (false, Some(account)) => {
                format!("Transfer to {}", account.name.as_deref().unwrap_or(""))
            }
            (false, None) => "Transfer".to_string(),
        }
    }

    /// Sure's `payment?`: the destination is a liability.
    pub fn payment(&self) -> bool {
        self.to_account().is_some_and(is_liability)
    }

    /// Sure's `loan_payment?`.
    pub fn loan_payment(&self) -> bool {
        self.outflow_kind() == Some(TransactionKind::LoanPayment)
    }

    /// Sure's `liability_payment?`.
    pub fn liability_payment(&self) -> bool {
        self.outflow_kind() == Some(TransactionKind::CcPayment)
    }

    /// Sure's `regular_transfer?`.
    pub fn regular_transfer(&self) -> bool {
        self.outflow_kind() == Some(TransactionKind::FundsMovement)
    }

    /// Sure's `transfer_type`.
    pub fn transfer_type(&self) -> &'static str {
        if self.loan_payment() {
            "loan_payment"
        } else if self.liability_payment() {
            "liability_payment"
        } else {
            "transfer"
        }
    }

    /// Sure's `kind_for_leg`: the kind the leg carries while this transfer exists. The inflow is
    /// always funds_movement; the outflow follows its destination unless the user chose otherwise.
    pub fn kind_for_leg(&self, transaction_id: Uuid) -> TransactionKind {
        if transaction_id == self.transfer.inflow_transaction_id {
            return TransactionKind::FundsMovement;
        }
        let leg = self.leg(transaction_id);
        if let Some(leg) = leg.filter(|leg| self.investment_contribution_chosen(leg)) {
            return leg.transaction.kind;
        }
        match self.to_account() {
            Some(to) => kind_for_account(to, self.from_account()),
            None => TransactionKind::FundsMovement,
        }
    }

    /// Sure's `investment_contribution_switchable?`.
    pub fn investment_contribution_switchable(&self) -> bool {
        self.transfer.status == TransferStatus::Confirmed && self.contribution_by_default()
    }

    /// Sure's `investment_contribution?`.
    pub fn investment_contribution(&self) -> bool {
        self.outflow.as_ref().is_some_and(|leg| {
            self.kind_for_leg(leg.transaction.id) == TransactionKind::InvestmentContribution
        })
    }

    /// Sure's `investment_contribution_choice`: the user's explicit choice, or `None` while the
    /// transfer follows the default for its destination account.
    pub fn investment_contribution_choice(&self) -> Option<bool> {
        let outflow = self.outflow.as_ref()?;
        self.investment_contribution_chosen(outflow)
            .then(|| self.investment_contribution())
    }

    /// Sure's `categorizable?`: keyed on the destination account, not on the outflow's stored kind.
    pub fn categorizable(&self) -> bool {
        let Some(outflow) = self.outflow.as_ref() else {
            return false;
        };
        if self.to_account().is_none() {
            return false;
        }
        !UNCATEGORIZED_EXCLUDED_KINDS.contains(&self.kind_for_leg(outflow.transaction.id))
    }

    /// Sure's `has_source_fee?`.
    pub fn has_source_fee(&self) -> bool {
        self.derived_source_fee_amount() > Decimal::ZERO
    }

    /// Sure's `has_destination_fee?`.
    pub fn has_destination_fee(&self) -> bool {
        self.derived_destination_fee_amount() > Decimal::ZERO
    }

    /// Sure's `has_fees?`.
    pub fn has_fees(&self) -> bool {
        self.has_source_fee() || self.has_destination_fee()
    }

    /// Sure's `total_fee`.
    pub fn total_fee(&self) -> Decimal {
        self.derived_source_fee_amount() + self.derived_destination_fee_amount()
    }

    /// Sure's `derived_source_fee_amount`: fee amounts booked in the source account.
    pub fn derived_source_fee_amount(&self) -> Decimal {
        self.fee_amount_in(self.from_account().map(|account| account.id))
    }

    /// Sure's `derived_destination_fee_amount`: fee amounts booked in the destination account.
    pub fn derived_destination_fee_amount(&self) -> Decimal {
        self.fee_amount_in(self.to_account().map(|account| account.id))
    }

    /// Sure's `amount_abs`: the inflow's absolute amount in its currency.
    pub fn amount_abs(&self) -> Money {
        let inflow = self.inflow.as_ref();
        let currency = inflow
            .and_then(|leg| leg.entry.currency.clone())
            .or_else(|| {
                self.from_account()
                    .and_then(|account| account.currency.clone())
            })
            .unwrap_or_else(|| "USD".to_string());
        let amount = inflow.map_or(Decimal::ZERO, |leg| leg.entry.amount.abs());
        Money::try_new(amount, &currency).unwrap_or_else(|_| Money::new(amount, "USD"))
    }

    fn outflow_kind(&self) -> Option<TransactionKind> {
        self.outflow.as_ref().map(|leg| leg.transaction.kind)
    }

    fn leg(&self, transaction_id: Uuid) -> Option<&Leg> {
        self.legs().find(|leg| leg.transaction.id == transaction_id)
    }

    fn fee_amount_in(&self, account_id: Option<Uuid>) -> Decimal {
        let Some(account_id) = account_id else {
            return Decimal::ZERO;
        };
        self.fees
            .iter()
            .filter(|leg| leg.account.id == account_id)
            .map(|leg| leg.entry.amount)
            .sum()
    }

    /// Sure's `contribution_by_default?`.
    fn contribution_by_default(&self) -> bool {
        self.to_account().is_some_and(|to| {
            kind_for_account(to, self.from_account()) == TransactionKind::InvestmentContribution
        })
    }

    /// Sure's `investment_contribution_chosen?`: the outflow kind was set by
    /// `update_investment_contribution` and locked.
    fn investment_contribution_chosen(&self, leg: &Leg) -> bool {
        is_locked(leg.transaction.locked_attributes.as_ref(), "kind")
            && matches!(
                leg.transaction.kind,
                TransactionKind::InvestmentContribution | TransactionKind::FundsMovement
            )
            && self.contribution_by_default()
    }
}

/// Whether an attribute holds a lock (`locked?` in Sure: the key is present with a timestamp).
pub(crate) fn is_locked(locks: Option<&Value>, attr: &str) -> bool {
    locks
        .and_then(|locks| locks.get(attr))
        .is_some_and(|value| !value.is_null())
}

/// Loads a transfer with its legs and fees. `NotFound` when the transfer does not exist.
pub async fn load(
    conn: &mut PgConnection,
    transfer_id: Uuid,
) -> Result<TransferView, TransferError> {
    load_view(conn, transfer_id)
        .await?
        .ok_or(TransferError::NotFound)
}

/// Like [`load`], but `None` when the transfer does not exist.
pub(crate) async fn load_view(
    conn: &mut PgConnection,
    transfer_id: Uuid,
) -> sqlx::Result<Option<TransferView>> {
    let Some(transfer): Option<Transfer> = sqlx::query_as("SELECT * FROM transfers WHERE id = $1")
        .bind(transfer_id)
        .fetch_optional(&mut *conn)
        .await?
    else {
        return Ok(None);
    };
    let inflow = load_leg(conn, transfer.inflow_transaction_id).await?;
    let outflow = load_leg(conn, transfer.outflow_transaction_id).await?;
    let fee_ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM transactions WHERE transfer_id = $1 ORDER BY created_at, id",
    )
    .bind(transfer_id)
    .fetch_all(&mut *conn)
    .await?;
    let mut fees = Vec::with_capacity(fee_ids.len());
    for fee_id in fee_ids {
        if let Some(leg) = load_leg(conn, fee_id).await? {
            fees.push(leg);
        }
    }
    Ok(Some(TransferView {
        transfer,
        inflow,
        outflow,
        fees,
    }))
}

async fn load_leg(conn: &mut PgConnection, transaction_id: Uuid) -> sqlx::Result<Option<Leg>> {
    let Some(entry): Option<Entry> = sqlx::query_as(
        "SELECT * FROM entries WHERE entryable_type = 'Transaction' AND entryable_id = $1",
    )
    .bind(transaction_id)
    .fetch_optional(&mut *conn)
    .await?
    else {
        return Ok(None);
    };
    let transaction: Transaction = sqlx::query_as("SELECT * FROM transactions WHERE id = $1")
        .bind(transaction_id)
        .fetch_one(&mut *conn)
        .await?;
    let account: Account = sqlx::query_as("SELECT * FROM accounts WHERE id = $1")
        .bind(entry.account_id)
        .fetch_one(&mut *conn)
        .await?;
    Ok(Some(Leg {
        transaction,
        entry,
        account,
    }))
}

/// Sure's `Transfer` validations, run against the legs as they are stored.
pub(crate) fn validation_errors(
    inflow: &Leg,
    outflow: &Leg,
    status: TransferStatus,
) -> Vec<(String, Option<i64>)> {
    let mut errors = Vec::new();
    if inflow.account.id == outflow.account.id {
        errors.push(("different_accounts".to_string(), None));
    }
    if !(inflow.entry.amount < Decimal::ZERO && outflow.entry.amount > Decimal::ZERO) {
        errors.push(("opposite_amounts".to_string(), None));
    }
    if inflow.entry.currency == outflow.entry.currency
        && inflow.entry.amount + outflow.entry.amount != Decimal::ZERO
    {
        errors.push(("opposite_amounts".to_string(), None));
    }
    if let (Some(inflow_date), Some(outflow_date)) = (inflow.entry.date, outflow.entry.date) {
        let max_days: i64 = if status == TransferStatus::Confirmed {
            30
        } else {
            4
        };
        if (inflow_date - outflow_date).num_days().abs() > max_days {
            errors.push(("within_days".to_string(), Some(max_days)));
        }
    }
    if inflow.account.family_id != outflow.account.family_id {
        errors.push(("same_family".to_string(), None));
    }
    errors
}

fn is_unique_violation(error: &sqlx::Error) -> bool {
    error
        .as_database_error()
        .is_some_and(|db| db.code().as_deref() == Some("23505"))
}

fn is_lock_timeout(error: &sqlx::Error) -> bool {
    error
        .as_database_error()
        .is_some_and(|db| db.code().as_deref() == Some("55P03"))
}

fn map_db(error: sqlx::Error) -> TransferError {
    if is_lock_timeout(&error) {
        TransferError::LockTimeout
    } else {
        TransferError::Db(error)
    }
}

/// Validates (different accounts, same family, opposite amounts, 4 days pending / 30 confirmed)
/// and inserts a transfer row. Does not touch the legs' kinds.
pub async fn create(
    conn: &mut PgConnection,
    inflow_transaction_id: Uuid,
    outflow_transaction_id: Uuid,
    status: TransferStatus,
    amount: Decimal,
) -> Result<Transfer, TransferError> {
    let taken: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM transfers \
         WHERE inflow_transaction_id = $1 OR outflow_transaction_id = $2)",
    )
    .bind(inflow_transaction_id)
    .bind(outflow_transaction_id)
    .fetch_one(&mut *conn)
    .await?;
    if taken {
        return Err(TransferError::Taken);
    }

    if let (Some(inflow), Some(outflow)) = (
        load_leg(conn, inflow_transaction_id).await?,
        load_leg(conn, outflow_transaction_id).await?,
    ) {
        let errors = validation_errors(&inflow, &outflow, status);
        if !errors.is_empty() {
            return Err(TransferError::Invalid(errors));
        }
    }

    let now = Utc::now().naive_utc();
    sqlx::query_as(
        "INSERT INTO transfers (amount, created_at, inflow_transaction_id, outflow_transaction_id, \
         status, updated_at) VALUES ($1, $2, $3, $4, $5, $2) RETURNING *",
    )
    .bind(amount)
    .bind(now)
    .bind(inflow_transaction_id)
    .bind(outflow_transaction_id)
    .bind(status)
    .fetch_one(&mut *conn)
    .await
    .map_err(|error| {
        if is_unique_violation(&error) {
            TransferError::Taken
        } else {
            TransferError::Db(error)
        }
    })
}

/// `Transfer.find_or_create_by!(inflow, outflow)` as the auto matcher calls it: returns the
/// transfer and whether it was newly created. The amount is the outflow entry's absolute amount.
pub async fn find_or_create_pending(
    conn: &mut PgConnection,
    inflow_transaction_id: Uuid,
    outflow_transaction_id: Uuid,
) -> Result<(Transfer, bool), TransferError> {
    let existing: Option<Transfer> = sqlx::query_as(
        "SELECT * FROM transfers WHERE inflow_transaction_id = $1 AND outflow_transaction_id = $2",
    )
    .bind(inflow_transaction_id)
    .bind(outflow_transaction_id)
    .fetch_optional(&mut *conn)
    .await?;
    if let Some(transfer) = existing {
        return Ok((transfer, false));
    }

    let outflow_amount: Decimal = sqlx::query_scalar(
        "SELECT amount FROM entries WHERE entryable_type = 'Transaction' AND entryable_id = $1",
    )
    .bind(outflow_transaction_id)
    .fetch_one(&mut *conn)
    .await?;
    let transfer = create(
        conn,
        inflow_transaction_id,
        outflow_transaction_id,
        TransferStatus::Pending,
        outflow_amount.abs(),
    )
    .await?;
    Ok((transfer, true))
}

/// `Transfer#confirm!`: sets status confirmed and the legs' kinds (and the Investment
/// Contributions category). Skips RecurringTransaction detection (WS-23).
pub async fn confirm(
    conn: &mut PgConnection,
    transfer_id: Uuid,
) -> Result<Transfer, TransferError> {
    // Locks the row first, so a removal waits for this confirm and the legs read below are current.
    let locked: Option<Uuid> =
        sqlx::query_scalar("SELECT id FROM transfers WHERE id = $1 FOR UPDATE")
            .bind(transfer_id)
            .fetch_optional(&mut *conn)
            .await?;
    if locked.is_none() {
        return Err(TransferError::NotFound);
    }

    let view = load(conn, transfer_id).await?;
    if let (Some(inflow), Some(outflow)) = (view.inflow.as_ref(), view.outflow.as_ref()) {
        let errors = validation_errors(inflow, outflow, TransferStatus::Confirmed);
        if !errors.is_empty() {
            return Err(TransferError::Invalid(errors));
        }
    }

    let now = Utc::now().naive_utc();
    let transfer: Transfer = sqlx::query_as(
        "UPDATE transfers SET status = 'confirmed', updated_at = $2 WHERE id = $1 RETURNING *",
    )
    .bind(transfer_id)
    .bind(now)
    .fetch_one(&mut *conn)
    .await?;

    if let (Some(inflow), Some(outflow)) = (view.inflow.as_ref(), view.outflow.as_ref()) {
        // The kind is determined by the DESTINATION account (inflow), matching Transfer::Creator logic.
        let outflow_kind = kind_for_account(&inflow.account, Some(&outflow.account));
        let mut category = None;
        if outflow_kind == TransactionKind::InvestmentContribution
            && outflow.transaction.category_id.is_none()
        {
            let investment =
                investment_contributions_category(conn, inflow.account.family_id).await?;
            category = Some(Some(investment.id));
        }
        write_kind(
            conn,
            inflow.transaction.id,
            TransactionKind::FundsMovement,
            None,
        )
        .await?;
        write_kind(conn, outflow.transaction.id, outflow_kind, category).await?;
    }
    Ok(transfer)
}

/// `Transfer#reject!`: records a `rejected_transfers` row and destroys the transfer.
pub async fn reject(conn: &mut PgConnection, transfer_id: Uuid) -> Result<(), TransferError> {
    let legs: Option<(Uuid, Uuid)> = sqlx::query_as(
        "SELECT inflow_transaction_id, outflow_transaction_id FROM transfers WHERE id = $1",
    )
    .bind(transfer_id)
    .fetch_optional(&mut *conn)
    .await?;
    let (inflow, outflow) = legs.ok_or(TransferError::NotFound)?;

    let now = Utc::now().naive_utc();
    sqlx::query(
        "INSERT INTO rejected_transfers (inflow_transaction_id, outflow_transaction_id, created_at, updated_at) \
         SELECT $1, $2, $3, $3 WHERE NOT EXISTS (\
           SELECT 1 FROM rejected_transfers WHERE inflow_transaction_id = $1 AND outflow_transaction_id = $2)",
    )
    .bind(inflow)
    .bind(outflow)
    .bind(now)
    .execute(&mut *conn)
    .await?;
    destroy(conn, transfer_id).await
}

/// `Transfer#destroy`, including `release_transactions` and the fee transactions.
pub async fn destroy(conn: &mut PgConnection, transfer_id: Uuid) -> Result<(), TransferError> {
    destroy_inner(conn, transfer_id, None).await.map_err(map_db)
}

/// Sure's `Transaction` `dependent: :destroy` on a leg: destroys the transfers the leg belongs to,
/// skipping the leg itself when giving the other leg back its kind. Call it before the leg's entry
/// and transaction are deleted.
pub async fn destroy_for_deleted_leg(
    conn: &mut PgConnection,
    transaction_id: Uuid,
) -> Result<(), TransferError> {
    let transfer_ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM transfers WHERE inflow_transaction_id = $1 OR outflow_transaction_id = $1",
    )
    .bind(transaction_id)
    .fetch_all(&mut *conn)
    .await?;
    for transfer_id in transfer_ids {
        destroy_inner(conn, transfer_id, Some(transaction_id))
            .await
            .map_err(map_db)?;
    }
    Ok(())
}

/// Sure's `Transfer#destroy` with `lock_row` first: the row is locked, then the legs are read
/// under that lock. `deleted_leg` is the leg whose deletion caused the destroy, if any.
async fn destroy_inner(
    conn: &mut PgConnection,
    transfer_id: Uuid,
    deleted_leg: Option<Uuid>,
) -> sqlx::Result<()> {
    let locked: Option<Uuid> =
        sqlx::query_scalar("SELECT id FROM transfers WHERE id = $1 FOR UPDATE")
            .bind(transfer_id)
            .fetch_optional(&mut *conn)
            .await?;
    if locked.is_none() {
        return Ok(());
    }
    let Some(view) = load_view(conn, transfer_id).await? else {
        return Ok(());
    };
    let pending = view.transfer.status == TransferStatus::Pending;

    // The fee transactions go with the transfer (has_many :fee_transactions, dependent: :destroy).
    for fee in &view.fees {
        sqlx::query(
            "DELETE FROM entries WHERE entryable_type = 'Transaction' AND entryable_id = $1",
        )
        .bind(fee.transaction.id)
        .execute(&mut *conn)
        .await?;
        sqlx::query("DELETE FROM transactions WHERE id = $1")
            .bind(fee.transaction.id)
            .execute(&mut *conn)
            .await?;
    }

    for leg in [view.inflow.as_ref(), view.outflow.as_ref()]
        .into_iter()
        .flatten()
    {
        if Some(leg.transaction.id) == deleted_leg {
            continue;
        }
        if leg.transaction.kind.is_transfer() && !pending {
            write_kind(conn, leg.transaction.id, TransactionKind::Standard, None).await?;
            if is_locked(leg.transaction.locked_attributes.as_ref(), "kind") {
                unlock_attribute(conn, leg.transaction.id, "kind").await?;
            }
        }
        // A key of a confirmed transfer's entry must not outlive the transfer: a retry of the
        // original create request would find the stale entry and fail on the unique index.
        if !pending && leg.entry.idempotency_key.is_some() {
            sqlx::query("UPDATE entries SET idempotency_key = NULL, updated_at = $2 WHERE id = $1")
                .bind(leg.entry.id)
                .bind(Utc::now().naive_utc())
                .execute(&mut *conn)
                .await?;
        }
    }

    // A principal-only loan replays a linked payment as principal and an unlinked one as a full
    // instalment, so its balance changes when the link goes. A leg whose entry went with this
    // transfer has nothing to sync.
    let mut principal_only_legs: Vec<(Uuid, NaiveDate)> = Vec::new();
    for leg in [view.inflow.as_ref(), view.outflow.as_ref()]
        .into_iter()
        .flatten()
    {
        if Some(leg.transaction.id) == deleted_leg {
            continue;
        }
        if let Some(date) = leg.entry.date
            && is_principal_only_loan(conn, leg.account.id).await?
        {
            principal_only_legs.push((leg.account.id, date));
        }
    }

    sqlx::query("DELETE FROM transfers WHERE id = $1")
        .bind(transfer_id)
        .execute(&mut *conn)
        .await?;
    let now = Utc::now().naive_utc();
    for (account_id, date) in principal_only_legs {
        sync::request_in(conn, account_id, Some(date), now).await?;
    }
    Ok(())
}

/// Sure's `Transfer#principal_only_loan?(account)`: the account is an amortizable loan that
/// replays linked transfers as principal only. `amortizable?` is Sure's: a rate type, a rate, a
/// term the simulator takes and a positive original balance (the recorded principal, else the
/// first valuation, else the account's balance).
async fn is_principal_only_loan(conn: &mut PgConnection, account_id: Uuid) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS ( \
           SELECT 1 FROM accounts a \
             JOIN loans l ON a.accountable_type = 'Loan' AND a.accountable_id = l.id \
            WHERE a.id = $1 \
              AND l.principal_only_transfers \
              AND COALESCE(l.rate_type, '') <> '' \
              AND l.interest_rate IS NOT NULL \
              AND l.term_months BETWEEN 1 AND 1200 \
              AND COALESCE( \
                    CASE WHEN l.initial_balance > 0 THEN l.initial_balance END, \
                    (SELECT e.amount FROM entries e \
                      WHERE e.account_id = a.id AND e.entryable_type = 'Valuation' \
                      ORDER BY e.date, e.created_at LIMIT 1), \
                    a.balance, 0) > 0)",
    )
    .bind(account_id)
    .fetch_one(conn)
    .await
}

/// Sure's `Transfer#principal_only_loan_transfer?`: either account is a principal-only loan.
pub async fn principal_only_loan_transfer(
    conn: &mut PgConnection,
    transfer_id: Uuid,
) -> sqlx::Result<bool> {
    let Some(view) = load_view(conn, transfer_id).await? else {
        return Ok(false);
    };
    for leg in [view.inflow.as_ref(), view.outflow.as_ref()]
        .into_iter()
        .flatten()
    {
        if is_principal_only_loan(conn, leg.account.id).await? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Sure's `Transfer#sync_account_later`: requests an account sync for both legs and the fee
/// transactions, from each entry's date on.
pub async fn sync_accounts_later(conn: &mut PgConnection, transfer_id: Uuid) -> sqlx::Result<()> {
    let Some(view) = load_view(conn, transfer_id).await? else {
        return Ok(());
    };
    let now = Utc::now().naive_utc();
    for leg in view.legs() {
        if let Some(date) = leg.entry.date {
            sync::request_in(conn, leg.account.id, Some(date), now).await?;
        }
    }
    Ok(())
}

/// Sure's `with_edit_lock` in its own transaction: sets the lock timeout, locks the transfer row
/// and returns the transaction for the caller to write in and commit. `NotFound` when the transfer
/// was removed first; `LockTimeout` when the row lock waited past [`EDIT_LOCK_TIMEOUT`].
pub async fn begin_edit(
    db: &Db,
    transfer_id: Uuid,
) -> Result<SqlxTransaction<'_, Postgres>, TransferError> {
    let mut tx = db.begin().await.map_err(map_db)?;
    sqlx::query("SELECT set_config('lock_timeout', $1, true)")
        .bind(EDIT_LOCK_TIMEOUT)
        .fetch_one(&mut *tx)
        .await
        .map_err(map_db)?;
    let locked: Option<Uuid> =
        sqlx::query_scalar("SELECT id FROM transfers WHERE id = $1 FOR UPDATE")
            .bind(transfer_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_db)?;
    if locked.is_none() {
        return Err(TransferError::NotFound);
    }
    Ok(tx)
}

/// `Transfer#update_investment_contribution!`: switches the outflow between investment_contribution
/// and funds_movement and locks the kind. Returns false when the transfer cannot be switched.
pub async fn update_investment_contribution(
    conn: &mut PgConnection,
    transfer_id: Uuid,
    enabled: bool,
) -> Result<bool, TransferError> {
    let view = load(conn, transfer_id).await?;
    if !view.investment_contribution_switchable() {
        return Ok(false);
    }
    let (Some(outflow), Some(to)) = (view.outflow.as_ref(), view.to_account()) else {
        return Ok(false);
    };
    let family_id = to.family_id;

    // Lock before reading the category, so a concurrent category change is not overwritten.
    let (category_id,): (Option<Uuid>,) =
        sqlx::query_as("SELECT category_id FROM transactions WHERE id = $1 FOR UPDATE")
            .bind(outflow.transaction.id)
            .fetch_one(&mut *conn)
            .await?;

    let category = if enabled && category_id.is_none() {
        let investment = investment_contributions_category(conn, family_id).await?;
        Some(Some(investment.id))
    } else if !enabled {
        match category_id {
            Some(category_id) => {
                let name: String = sqlx::query_scalar("SELECT name FROM categories WHERE id = $1")
                    .bind(category_id)
                    .fetch_one(&mut *conn)
                    .await?;
                all_investment_contributions_names()
                    .contains(&name)
                    .then_some(None)
            }
            None => None,
        }
    } else {
        None
    };

    let kind = if enabled {
        TransactionKind::InvestmentContribution
    } else {
        TransactionKind::FundsMovement
    };
    write_kind(conn, outflow.transaction.id, kind, category).await?;
    lock_attribute(conn, outflow.transaction.id, "kind").await?;
    Ok(true)
}

/// `Family#investment_contributions_category`: the family's Investment Contributions category,
/// merging duplicates a legacy locale left behind and renaming to the current locale's name.
pub async fn investment_contributions_category(
    conn: &mut PgConnection,
    family_id: Uuid,
) -> Result<Category, TransferError> {
    let names = all_investment_contributions_names();
    let legacy: Vec<Category> = sqlx::query_as(
        "SELECT * FROM categories WHERE family_id = $1 AND name = ANY($2) ORDER BY created_at, id",
    )
    .bind(family_id)
    .bind(&names)
    .fetch_all(&mut *conn)
    .await?;

    if let Some((keeper, duplicates)) = legacy.split_first() {
        if !duplicates.is_empty() {
            let duplicate_ids: Vec<Uuid> = duplicates.iter().map(|category| category.id).collect();
            sqlx::query("UPDATE categories SET parent_id = $1 WHERE parent_id = ANY($2)")
                .bind(keeper.id)
                .bind(&duplicate_ids)
                .execute(&mut *conn)
                .await?;
            sqlx::query("UPDATE transactions SET category_id = $1 WHERE category_id = ANY($2)")
                .bind(keeper.id)
                .bind(&duplicate_ids)
                .execute(&mut *conn)
                .await?;
            sqlx::query("DELETE FROM categories WHERE id = ANY($1)")
                .bind(&duplicate_ids)
                .execute(&mut *conn)
                .await?;
        }
        let current = kernel::i18n::t(INVESTMENT_CONTRIBUTIONS_KEY);
        let mut keeper = keeper.clone();
        if keeper.name != current {
            sqlx::query("UPDATE categories SET name = $2, updated_at = $3 WHERE id = $1")
                .bind(keeper.id)
                .bind(&current)
                .bind(Utc::now().naive_utc())
                .execute(&mut *conn)
                .await?;
            keeper.name = current;
        }
        return Ok(keeper);
    }

    let category = find_or_create_category(
        conn,
        family_id,
        &kernel::i18n::t(INVESTMENT_CONTRIBUTIONS_KEY),
        (
            INVESTMENT_CONTRIBUTIONS_COLOR,
            INVESTMENT_CONTRIBUTIONS_ICON,
        ),
    )
    .await?;
    Ok(category)
}

/// Sure's `Category.all_investment_contributions_names`: the name in every supported locale.
pub fn all_investment_contributions_names() -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for locale in kernel::localize::SUPPORTED_LOCALES {
        let name = kernel::i18n::t_in(locale, INVESTMENT_CONTRIBUTIONS_KEY);
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

/// `family.categories.find_or_create_by!(name:)`. Categories created here take Sure's default
/// colour and icon unless `style` gives them.
pub(crate) async fn find_or_create_category(
    conn: &mut PgConnection,
    family_id: Uuid,
    name: &str,
    style: (&str, &str),
) -> sqlx::Result<Category> {
    if let Some(category) = sqlx::query_as(
        "SELECT * FROM categories WHERE family_id = $1 AND name = $2 ORDER BY created_at, id LIMIT 1",
    )
    .bind(family_id)
    .bind(name)
    .fetch_optional(&mut *conn)
    .await?
    {
        return Ok(category);
    }
    let now = Utc::now().naive_utc();
    sqlx::query_as(
        "INSERT INTO categories (family_id, name, color, lucide_icon, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $5) RETURNING *",
    )
    .bind(family_id)
    .bind(name)
    .bind(style.0)
    .bind(style.1)
    .bind(now)
    .fetch_one(&mut *conn)
    .await
}

/// Sets a transaction's kind (and optionally its category, `Some(None)` clears it). When the
/// kind changes to one that is uncategorized, the Investment Contributions category it leaves
/// behind goes (Sure's `drop_stale_contribution_category` after_save callback).
pub(crate) async fn write_kind(
    conn: &mut PgConnection,
    transaction_id: Uuid,
    kind: TransactionKind,
    category: Option<Option<Uuid>>,
) -> sqlx::Result<()> {
    let previous: TransactionKind =
        sqlx::query_scalar("SELECT kind FROM transactions WHERE id = $1")
            .bind(transaction_id)
            .fetch_one(&mut *conn)
            .await?;
    let now = Utc::now().naive_utc();
    match category {
        Some(category_id) => {
            sqlx::query(
                "UPDATE transactions SET kind = $2, category_id = $3, updated_at = $4 WHERE id = $1",
            )
            .bind(transaction_id)
            .bind(kind.as_str())
            .bind(category_id)
            .bind(now)
            .execute(&mut *conn)
            .await?;
        }
        None => {
            sqlx::query("UPDATE transactions SET kind = $2, updated_at = $3 WHERE id = $1")
                .bind(transaction_id)
                .bind(kind.as_str())
                .bind(now)
                .execute(&mut *conn)
                .await?;
        }
    }
    if previous != kind && UNCATEGORIZED_EXCLUDED_KINDS.contains(&kind) && category.is_none() {
        drop_stale_contribution_categories(conn, &[transaction_id]).await?;
    }
    Ok(())
}

/// Sure's `Transaction.drop_stale_contribution_categories!`: clears the Investment Contributions
/// category from plain-transfer legs (funds_movement, cc_payment) that still carry it without a
/// lock of the user's. Returns how many it cleared.
pub(crate) async fn drop_stale_contribution_categories(
    conn: &mut PgConnection,
    transaction_ids: &[Uuid],
) -> sqlx::Result<u64> {
    let names = all_investment_contributions_names();
    let result = sqlx::query(
        "UPDATE transactions AS t SET category_id = NULL, \
           locked_attributes = t.locked_attributes - 'category_id', updated_at = $3 \
         FROM categories AS c \
         WHERE c.id = t.category_id AND t.id = ANY($1) \
           AND t.kind IN ('funds_movement', 'cc_payment') \
           AND c.name = ANY($2) \
           AND t.locked_attributes ->> 'category_id' IS NULL",
    )
    .bind(transaction_ids)
    .bind(&names)
    .bind(Utc::now().naive_utc())
    .execute(&mut *conn)
    .await?;
    Ok(result.rows_affected())
}

/// Sure's `lock_attr!`: records a lock on a transaction attribute.
pub(crate) async fn lock_attribute(
    conn: &mut PgConnection,
    transaction_id: Uuid,
    attr: &str,
) -> sqlx::Result<()> {
    // The lock holds the save's timestamp as text, as feat-entries writes it.
    let now = Utc::now().naive_utc();
    sqlx::query(
        "UPDATE transactions SET locked_attributes = \
           COALESCE(locked_attributes, '{}'::jsonb) || jsonb_build_object($2::text, $4::text), \
           updated_at = $3 WHERE id = $1",
    )
    .bind(transaction_id)
    .bind(attr)
    .bind(now)
    .bind(now.to_string())
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Sure's `unlock_attr!`: drops a lock from a transaction attribute.
pub(crate) async fn unlock_attribute(
    conn: &mut PgConnection,
    transaction_id: Uuid,
    attr: &str,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE transactions SET locked_attributes = COALESCE(locked_attributes, '{}'::jsonb) - $2::text, \
           updated_at = $3 WHERE id = $1",
    )
    .bind(transaction_id)
    .bind(attr)
    .bind(Utc::now().naive_utc())
    .execute(&mut *conn)
    .await?;
    Ok(())
}
