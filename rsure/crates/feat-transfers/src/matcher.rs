//! Sure's `Transfer::Matcher`: links an existing transaction into a confirmed transfer, either with
//! an existing opposite transaction (one of its candidates) or with a new counterpart entry created
//! in a target account. Kinds and the Investment Contributions category come from `model::confirm`.
//! Single-user: the permission checks of the callers are gone, the data rules are kept.

use chrono::NaiveDate;
use kernel::db::Db;
use kernel::models::{Transfer, TransferStatus};
use rust_decimal::Decimal;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::candidates::{self, Candidate, CandidateError, CandidateOptions};
use crate::model::{self, TransferError};

/// The manual match dialog's window. Confirmed transfers may be up to 30 days apart.
pub const DATE_WINDOW: i32 = 30;

/// The codes of Sure's `Transfer::Matcher::Error`, plus `Database` for failures outside its rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorCode {
    NotACandidate,
    SameAccount,
    AccountNotFound,
    SplitTransaction,
    ExcludedTransaction,
    AlreadyLinked,
    InvalidTransfer,
    /// A database failure that is not one of Sure's codes.
    Database,
}

impl ErrorCode {
    /// Sure's symbol for the code.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotACandidate => "not_a_candidate",
            Self::SameAccount => "same_account",
            Self::AccountNotFound => "account_not_found",
            Self::SplitTransaction => "split_transaction",
            Self::ExcludedTransaction => "excluded_transaction",
            Self::AlreadyLinked => "already_linked",
            Self::InvalidTransfer => "invalid_transfer",
            Self::Database => "database",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct MatcherError {
    pub code: ErrorCode,
    pub message: String,
}

impl MatcherError {
    fn new(code: ErrorCode, message: &str) -> Self {
        Self {
            code,
            message: message.to_string(),
        }
    }
}

impl From<sqlx::Error> for MatcherError {
    fn from(error: sqlx::Error) -> Self {
        // Sure rescues RecordNotUnique as :invalid_transfer.
        let code = match error
            .as_database_error()
            .and_then(|database| database.code())
        {
            Some(code) if code == "23505" => ErrorCode::InvalidTransfer,
            _ => ErrorCode::Database,
        };
        Self {
            code,
            message: error.to_string(),
        }
    }
}

impl From<TransferError> for MatcherError {
    fn from(error: TransferError) -> Self {
        match error {
            TransferError::Db(error) => error.into(),
            other => Self {
                code: ErrorCode::InvalidTransfer,
                message: other.to_string(),
            },
        }
    }
}

impl From<CandidateError> for MatcherError {
    fn from(error: CandidateError) -> Self {
        match error {
            CandidateError::Db(error) => error.into(),
            other => Self {
                code: ErrorCode::Database,
                message: other.to_string(),
            },
        }
    }
}

/// What a match would create (dry run) or did create.
#[derive(Debug, Clone, PartialEq)]
pub enum Link {
    Saved(Transfer),
    Draft(TransferDraft),
}

/// A dry-run transfer. A `None` leg is the counterpart a `match_to_account` would create.
#[derive(Debug, Clone, PartialEq)]
pub struct TransferDraft {
    pub inflow_transaction_id: Option<Uuid>,
    pub outflow_transaction_id: Option<Uuid>,
    pub amount: Decimal,
    pub status: TransferStatus,
}

#[derive(Debug, sqlx::FromRow)]
struct EntryInfo {
    amount: Decimal,
    excluded: bool,
    account_id: Uuid,
    currency: Option<String>,
    date: Option<NaiveDate>,
    account_name: Option<String>,
    family_id: Uuid,
    is_split_child: bool,
    is_split_parent: bool,
}

/// `Transfer::Matcher`, for one transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Matcher {
    transaction_id: Uuid,
}

impl Matcher {
    pub fn new(transaction_id: Uuid) -> Self {
        Self { transaction_id }
    }

    /// The pairs `match_with` accepts for this transaction within `date_window` days. Split children
    /// and excluded entries yield none; split counterparts are dropped.
    pub async fn candidates(
        &self,
        conn: &mut PgConnection,
        date_window: i32,
    ) -> Result<Vec<Candidate>, MatcherError> {
        let entry = load_entry(&mut *conn, self.transaction_id).await?;
        if entry.excluded || entry.is_split_child {
            return Ok(Vec::new());
        }
        let (inflow, outflow) = draft_legs(entry.amount, self.transaction_id);
        let rows = candidates::transfer_match_candidates(
            &mut *conn,
            entry.family_id,
            &CandidateOptions {
                date_window,
                exchange_rate_tolerance: candidates::manual_match_exchange_rate_tolerance(),
                inflow_transaction_id: inflow,
                outflow_transaction_id: outflow,
                ..Default::default()
            },
        )
        .await?;

        let counterparts: Vec<Uuid> = rows
            .iter()
            .map(|row| counterpart_id_of(row, self.transaction_id))
            .collect();
        let split_children: Vec<(Uuid,)> = sqlx::query_as(
            "SELECT entryable_id FROM entries \
             WHERE entryable_type = 'Transaction' AND entryable_id = ANY($1) AND parent_entry_id IS NOT NULL",
        )
        .bind(&counterparts)
        .fetch_all(&mut *conn)
        .await?;
        Ok(rows
            .into_iter()
            .filter(|row| {
                let counterpart = counterpart_id_of(row, self.transaction_id);
                !split_children.iter().any(|(id,)| *id == counterpart)
            })
            .collect())
    }

    /// `match_with!`: links this transaction with `counterpart_id`. With `dry_run`, runs every
    /// check and returns the draft without saving anything.
    pub async fn match_with(
        &self,
        db: &Db,
        counterpart_id: Uuid,
        dry_run: bool,
    ) -> Result<Link, MatcherError> {
        let mut tx = db.begin().await?;
        if !dry_run {
            lock_and_reload(&mut tx, &[self.transaction_id, counterpart_id]).await?;
        }
        ensure_matchable(&mut tx, self.transaction_id).await?;
        ensure_matchable(&mut tx, counterpart_id).await?;

        let candidates = self.candidates(&mut tx, DATE_WINDOW).await?;
        if !candidates
            .iter()
            .any(|row| counterpart_id_of(row, self.transaction_id) == counterpart_id)
        {
            return Err(MatcherError::new(
                ErrorCode::NotACandidate,
                "The two transactions cannot form a transfer: they need opposite, matching amounts in different accounts of the same family, at most 30 days apart.",
            ));
        }

        let entry = load_entry(&mut tx, self.transaction_id).await?;
        let (inflow, outflow) = ordered_legs(entry.amount, self.transaction_id, counterpart_id);
        let amount = outflow_amount(&mut tx, outflow).await?.abs();

        self.finish(db, tx, inflow, outflow, amount, dry_run).await
    }

    /// `match_to_account!`: links this transaction with a new counterpart in `account_id`.
    pub async fn match_to_account(
        &self,
        db: &Db,
        account_id: Uuid,
        dry_run: bool,
    ) -> Result<Link, MatcherError> {
        let mut tx = db.begin().await?;
        if !dry_run {
            lock_and_reload(&mut tx, &[self.transaction_id]).await?;
        }
        ensure_matchable(&mut tx, self.transaction_id).await?;

        let entry = load_entry(&mut tx, self.transaction_id).await?;
        if account_id == entry.account_id {
            return Err(MatcherError::new(
                ErrorCode::SameAccount,
                "The target account must differ from the transaction's account.",
            ));
        }
        let target: Option<(Uuid, Option<String>)> =
            sqlx::query_as("SELECT family_id, name FROM accounts WHERE id = $1")
                .bind(account_id)
                .fetch_optional(&mut *tx)
                .await?;
        let target_name = match target {
            Some((family_id, name)) if family_id == entry.family_id => name,
            _ => {
                return Err(MatcherError::new(
                    ErrorCode::AccountNotFound,
                    "The target account must belong to the same family.",
                ));
            }
        };

        let amount = entry.amount.abs();
        if dry_run {
            let (inflow, outflow) = draft_legs(entry.amount, self.transaction_id);
            tx.rollback().await?;
            return Ok(Link::Draft(TransferDraft {
                inflow_transaction_id: inflow,
                outflow_transaction_id: outflow,
                amount,
                status: TransferStatus::Confirmed,
            }));
        }

        let name = if entry.amount < Decimal::ZERO {
            entry.account_name.clone().unwrap_or_default()
        } else {
            target_name.unwrap_or_default()
        };
        let counterpart = insert_counterpart(
            &mut tx,
            account_id,
            -entry.amount,
            entry.currency,
            entry.date,
            &format!("Transfer to {name}"),
        )
        .await?;
        let (inflow, outflow) = ordered_legs(entry.amount, self.transaction_id, counterpart);
        self.finish(db, tx, inflow, outflow, amount, false).await
    }

    /// Creates and confirms the transfer, or stops at a draft for a dry run.
    async fn finish(
        &self,
        db: &Db,
        mut tx: sqlx::Transaction<'_, sqlx::Postgres>,
        inflow: Uuid,
        outflow: Uuid,
        amount: Decimal,
        dry_run: bool,
    ) -> Result<Link, MatcherError> {
        let transfer =
            model::create(&mut tx, inflow, outflow, TransferStatus::Confirmed, amount).await?;
        if dry_run {
            tx.rollback().await?;
            return Ok(Link::Draft(TransferDraft {
                inflow_transaction_id: Some(inflow),
                outflow_transaction_id: Some(outflow),
                amount,
                status: TransferStatus::Confirmed,
            }));
        }
        let transfer = model::confirm(&mut tx, transfer.id).await?;
        tx.commit().await?;

        let mut conn = db.acquire().await?;
        model::sync_accounts_later(&mut conn, transfer.id).await?;
        Ok(Link::Saved(transfer))
    }
}

/// The other transaction of a candidate row.
fn counterpart_id_of(row: &Candidate, transaction_id: Uuid) -> Uuid {
    if row.inflow_transaction_id == transaction_id {
        row.outflow_transaction_id
    } else {
        row.inflow_transaction_id
    }
}

/// The (inflow, outflow) legs when `counterpart` is the other transaction: the transaction is the
/// inflow when its amount is negative (Sure's `entry.amount.negative? ? [transaction, counterpart]`).
fn ordered_legs(amount: Decimal, transaction_id: Uuid, counterpart: Uuid) -> (Uuid, Uuid) {
    if amount < Decimal::ZERO {
        (transaction_id, counterpart)
    } else {
        (counterpart, transaction_id)
    }
}

/// The legs of a dry-run draft whose counterpart does not exist yet.
fn draft_legs(amount: Decimal, transaction_id: Uuid) -> (Option<Uuid>, Option<Uuid>) {
    if amount < Decimal::ZERO {
        (Some(transaction_id), None)
    } else {
        (None, Some(transaction_id))
    }
}

async fn load_entry(
    conn: &mut PgConnection,
    transaction_id: Uuid,
) -> Result<EntryInfo, MatcherError> {
    sqlx::query_as(
        "SELECT entries.amount, entries.excluded, entries.account_id, entries.currency, entries.date, \
                accounts.name AS account_name, accounts.family_id, \
                entries.parent_entry_id IS NOT NULL AS is_split_child, \
                EXISTS (SELECT 1 FROM entries children WHERE children.parent_entry_id = entries.id) AS is_split_parent \
         FROM entries JOIN accounts ON accounts.id = entries.account_id \
         WHERE entries.entryable_type = 'Transaction' AND entries.entryable_id = $1",
    )
    .bind(transaction_id)
    .fetch_optional(conn)
    .await?
    .ok_or_else(|| MatcherError::new(ErrorCode::Database, "transaction has no entry"))
}

async fn outflow_amount(
    conn: &mut PgConnection,
    outflow_transaction_id: Uuid,
) -> Result<Decimal, MatcherError> {
    let amount: Decimal = sqlx::query_scalar(
        "SELECT amount FROM entries WHERE entryable_type = 'Transaction' AND entryable_id = $1",
    )
    .bind(outflow_transaction_id)
    .fetch_one(conn)
    .await?;
    Ok(amount)
}

/// `ensure_matchable!`: not a split part, not excluded, not already in a transfer.
async fn ensure_matchable(
    conn: &mut PgConnection,
    transaction_id: Uuid,
) -> Result<(), MatcherError> {
    let entry = load_entry(&mut *conn, transaction_id).await?;
    if entry.is_split_parent || entry.is_split_child {
        return Err(MatcherError::new(
            ErrorCode::SplitTransaction,
            "Split transactions cannot be matched as transfers.",
        ));
    }
    if entry.excluded {
        return Err(MatcherError::new(
            ErrorCode::ExcludedTransaction,
            "Excluded transactions cannot be matched as transfers.",
        ));
    }
    let linked: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM transfers \
         WHERE inflow_transaction_id = $1 OR outflow_transaction_id = $1)",
    )
    .bind(transaction_id)
    .fetch_one(conn)
    .await?;
    if linked {
        return Err(MatcherError::new(
            ErrorCode::AlreadyLinked,
            "The transaction is already part of a transfer.",
        ));
    }
    Ok(())
}

/// `lock_and_reload!`: locks the transactions, then their entries, in id order, so the checks see
/// what is committed now.
async fn lock_and_reload(
    conn: &mut PgConnection,
    transaction_ids: &[Uuid],
) -> Result<(), MatcherError> {
    let mut ids = transaction_ids.to_vec();
    ids.sort();
    ids.dedup();
    sqlx::query("SELECT id FROM transactions WHERE id = ANY($1) ORDER BY id FOR UPDATE")
        .bind(&ids)
        .fetch_all(&mut *conn)
        .await?;
    sqlx::query(
        "SELECT id FROM entries WHERE entryable_type = 'Transaction' AND entryable_id = ANY($1) \
         ORDER BY id FOR UPDATE",
    )
    .bind(&ids)
    .fetch_all(&mut *conn)
    .await?;
    Ok(())
}

/// Builds the counterpart transaction and its entry in `account_id`, as `match_to_account!` does.
async fn insert_counterpart(
    conn: &mut PgConnection,
    account_id: Uuid,
    amount: Decimal,
    currency: Option<String>,
    date: Option<NaiveDate>,
    name: &str,
) -> Result<Uuid, MatcherError> {
    let now = chrono::Utc::now().naive_utc();
    let transaction_id = Uuid::new_v4();
    sqlx::query("INSERT INTO transactions (id, created_at, updated_at) VALUES ($1, $2, $2)")
        .bind(transaction_id)
        .bind(now)
        .execute(&mut *conn)
        .await?;
    sqlx::query(
        "INSERT INTO entries (id, account_id, amount, currency, date, name, entryable_type, entryable_id, user_modified, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, 'Transaction', $7, TRUE, $8, $8)",
    )
    .bind(Uuid::new_v4())
    .bind(account_id)
    .bind(amount)
    .bind(currency)
    .bind(date)
    .bind(name)
    .bind(transaction_id)
    .bind(now)
    .execute(&mut *conn)
    .await?;
    Ok(transaction_id)
}
