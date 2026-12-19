//! Sure's `Transfer::Creator`: builds the two legs (and fee transactions) of a new confirmed
//! transfer in one database transaction.
//!
//! Differences from Sure, all about the caller's transaction: `create` takes the pool and opens
//! its own transaction, so the savepoint Sure uses to survive a unique violation inside a caller's
//! transaction is not needed; the account lookup runs in `create` rather than `new`.

use chrono::{Duration, NaiveDate, NaiveDateTime, Utc};
use kernel::db::Db;
use kernel::fx::NEAREST_RATE_LOOKBACK_DAYS;
use kernel::models::{Account, Classification, TransactionKind, TransferStatus};
use kernel::money::{ConversionError, ExchangeError, Money};
use kernel::sync;
use rust_decimal::Decimal;
use sqlx::{PgConnection, Postgres, Transaction};
use uuid::Uuid;

use crate::model::{self, DEFAULT_CATEGORY_STYLE, TransferError, TransferView};

/// `models.category.defaults.fees`: the category of the fee transactions.
const FEES_CATEGORY_KEY: &str = "models.category.defaults.fees";

#[derive(Debug, thiserror::Error)]
pub enum CreatorError {
    /// The idempotency key already belongs to an entry whose transfer does not match this
    /// request: a stale key from a cached form, not a double submit (Sure's
    /// `StaleIdempotencyKeyError`).
    #[error("idempotency key belongs to a different transfer")]
    StaleIdempotencyKey,
    /// One of Sure's `ArgumentError` messages.
    #[error("{0}")]
    InvalidArgument(&'static str),
    /// The family has no such account (Sure's `RecordNotFound` from `family.accounts.find`).
    #[error("account not found")]
    AccountNotFound,
    /// No usable exchange rate between the two currencies on the date (Sure's `Money::ConversionError`).
    #[error("{0}")]
    ExchangeRateUnavailable(ConversionError),
    #[error("unknown currency {0}")]
    UnknownCurrency(String),
    #[error(transparent)]
    Transfer(#[from] TransferError),
    #[error(transparent)]
    Db(#[from] sqlx::Error),
}

/// A request to move money between two accounts of a family.
#[derive(Debug, Clone)]
pub struct Creator {
    pub family_id: Uuid,
    pub source_account_id: Uuid,
    pub destination_account_id: Uuid,
    pub date: NaiveDate,
    pub amount: Decimal,
    /// Units of the destination currency per unit of the source; `None` looks up the stored rate.
    pub exchange_rate: Option<Decimal>,
    pub source_fee_amount: Decimal,
    pub destination_fee_amount: Decimal,
    pub tag_ids: Vec<Uuid>,
    pub idempotency_key: Option<String>,
}

/// Which leg an idempotency key is derived for.
#[derive(Clone, Copy)]
enum LegRole {
    Outflow,
    Inflow,
    SourceFee,
    DestinationFee,
}

/// A leg's entry as the creator writes it.
struct NewEntry {
    account_id: Uuid,
    amount: Decimal,
    currency: String,
    date: NaiveDate,
    name: String,
    idempotency_key: Option<String>,
    user_modified: bool,
    transaction_id: Uuid,
}

impl Creator {
    /// A transfer of `amount` from one account to another with no fees, tags or rate.
    pub fn new(
        family_id: Uuid,
        source_account_id: Uuid,
        destination_account_id: Uuid,
        date: NaiveDate,
        amount: Decimal,
    ) -> Self {
        Self {
            family_id,
            source_account_id,
            destination_account_id,
            date,
            amount,
            exchange_rate: None,
            source_fee_amount: Decimal::ZERO,
            destination_fee_amount: Decimal::ZERO,
            tag_ids: Vec::new(),
            idempotency_key: None,
        }
    }

    /// Sure's `Transfer::Creator#create`: returns the transfer, or the existing one when the same
    /// request was already submitted with the same idempotency key.
    pub async fn create(&self, db: &Db) -> Result<TransferView, CreatorError> {
        self.check_arguments()?;
        let source = self.account(db, self.source_account_id).await?;
        let destination = self.account(db, self.destination_account_id).await?;

        // Sequential double-submit guard: the first request already committed.
        if let Some(existing) = self.find_existing(db, &source, &destination).await? {
            return Ok(existing);
        }

        match self.insert(db, &source, &destination).await {
            Ok(view) => Ok(view),
            // Concurrent backstop: the partial unique index on entries(account_id, idempotency_key)
            // let exactly one of two racing requests commit.
            Err(CreatorError::Db(error)) if is_unique_violation(&error) => {
                match self.find_existing(db, &source, &destination).await? {
                    Some(existing) => Ok(existing),
                    None => Err(CreatorError::StaleIdempotencyKey),
                }
            }
            Err(error) => Err(error),
        }
    }

    fn check_arguments(&self) -> Result<(), CreatorError> {
        if self.source_fee_amount < Decimal::ZERO {
            return Err(CreatorError::InvalidArgument(
                "source_fee_amount must be non-negative",
            ));
        }
        if self.destination_fee_amount < Decimal::ZERO {
            return Err(CreatorError::InvalidArgument(
                "destination_fee_amount must be non-negative",
            ));
        }
        if self.exchange_rate.is_some_and(|rate| rate <= Decimal::ZERO) {
            return Err(CreatorError::InvalidArgument(
                "exchange_rate must be greater than 0",
            ));
        }
        Ok(())
    }

    async fn account(&self, db: &Db, account_id: Uuid) -> Result<Account, CreatorError> {
        sqlx::query_as("SELECT * FROM accounts WHERE id = $1 AND family_id = $2")
            .bind(account_id)
            .bind(self.family_id)
            .fetch_optional(db)
            .await?
            .ok_or(CreatorError::AccountNotFound)
    }

    /// Sure's `find_existing_transfer`: the transfer whose outflow carries this request's key, when
    /// it matches the request.
    async fn find_existing(
        &self,
        db: &Db,
        source: &Account,
        destination: &Account,
    ) -> Result<Option<TransferView>, CreatorError> {
        let Some(key) = self.idempotency_key.as_deref() else {
            return Ok(None);
        };
        let mut conn = db.acquire().await?;
        let transaction_id: Option<Option<Uuid>> = sqlx::query_scalar(
            "SELECT entryable_id FROM entries \
             WHERE account_id = $1 AND idempotency_key = $2 AND entryable_type = 'Transaction'",
        )
        .bind(source.id)
        .bind(key)
        .fetch_optional(&mut *conn)
        .await?;
        let Some(Some(transaction_id)) = transaction_id else {
            return Ok(None);
        };
        let transfer_id: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM transfers WHERE outflow_transaction_id = $1 OR inflow_transaction_id = $1",
        )
        .bind(transaction_id)
        .fetch_optional(&mut *conn)
        .await?;
        let Some(transfer_id) = transfer_id else {
            return Ok(None);
        };
        let Some(view) = model::load_view(&mut conn, transfer_id).await? else {
            return Ok(None);
        };
        if self
            .matches_request(&mut conn, &view, source, destination)
            .await
        {
            Ok(Some(view))
        } else {
            Ok(None)
        }
    }

    /// Sure's `matches_request?`: every persisted effect of the request must match, not only the
    /// accounts and amounts. A rate no longer available means this is no retry of the request.
    async fn matches_request(
        &self,
        conn: &mut PgConnection,
        view: &TransferView,
        source: &Account,
        destination: &Account,
    ) -> bool {
        let (Some(outflow), Some(inflow)) = (view.outflow.as_ref(), view.inflow.as_ref()) else {
            return false;
        };
        let Ok(converted) = self.inflow_amount(conn, source, destination).await else {
            return false;
        };
        outflow.account.id == source.id
            && inflow.account.id == destination.id
            && outflow.entry.date == Some(self.date)
            && outflow.entry.amount == self.amount
            && inflow.entry.amount == -converted
            && view.derived_source_fee_amount() == self.source_fee_amount
            && view.derived_destination_fee_amount() == self.destination_fee_amount
    }

    /// The idempotency key a leg's entry carries: the bare key for the outflow, a role suffix for
    /// the rest (the unique index is per account, and a fee can share its leg's account).
    fn entry_key(&self, role: LegRole) -> Option<String> {
        let key = self.idempotency_key.as_deref()?;
        Some(match role {
            LegRole::Outflow => key.to_string(),
            LegRole::Inflow => format!("{key}-inflow"),
            LegRole::SourceFee => format!("{key}-source_fee"),
            LegRole::DestinationFee => format!("{key}-destination_fee"),
        })
    }

    /// Writes the legs, fees, transfer, tags and syncs in one transaction and returns the transfer.
    async fn insert(
        &self,
        db: &Db,
        source: &Account,
        destination: &Account,
    ) -> Result<TransferView, CreatorError> {
        let mut tx = db.begin().await?;
        let now = Utc::now().naive_utc();
        let inflow_amount = self.inflow_amount(&mut tx, source, destination).await?;
        let prefix = name_prefix(destination);

        let outflow_kind = model::kind_for_account(destination, Some(source));
        let outflow_category = if outflow_kind == TransactionKind::InvestmentContribution {
            Some(
                model::investment_contributions_category(&mut tx, source.family_id)
                    .await?
                    .id,
            )
        } else {
            None
        };
        let outflow_transaction =
            insert_transaction(&mut tx, outflow_kind, outflow_category, now).await?;
        insert_entry(
            &mut tx,
            NewEntry {
                account_id: source.id,
                amount: self.amount,
                currency: currency_of(source),
                date: self.date,
                name: format!("{prefix} to {}", name_of(destination)),
                idempotency_key: self.entry_key(LegRole::Outflow),
                user_modified: true,
                transaction_id: outflow_transaction,
            },
            now,
        )
        .await?;

        let inflow_transaction =
            insert_transaction(&mut tx, TransactionKind::FundsMovement, None, now).await?;
        insert_entry(
            &mut tx,
            NewEntry {
                account_id: destination.id,
                amount: -inflow_amount,
                currency: currency_of(destination),
                date: self.date,
                name: format!("{prefix} from {}", name_of(source)),
                idempotency_key: self.entry_key(LegRole::Inflow),
                user_modified: true,
                transaction_id: inflow_transaction,
            },
            now,
        )
        .await?;

        // (fee transaction, its account) for each fee the request has.
        let mut fees: Vec<(Uuid, Uuid)> = Vec::new();
        if self.source_fee_amount > Decimal::ZERO {
            let name = format!("Transfer fee — {prefix} to {}", name_of(destination));
            let fee = self
                .fee_transaction(
                    &mut tx,
                    source,
                    self.source_fee_amount,
                    name,
                    LegRole::SourceFee,
                    now,
                )
                .await?;
            fees.push((fee, source.id));
        }
        if self.destination_fee_amount > Decimal::ZERO {
            let name = format!("Transfer fee — {prefix} from {}", name_of(source));
            let fee = self
                .fee_transaction(
                    &mut tx,
                    destination,
                    self.destination_fee_amount,
                    name,
                    LegRole::DestinationFee,
                    now,
                )
                .await?;
            fees.push((fee, destination.id));
        }

        let transfer = model::create(
            &mut tx,
            inflow_transaction,
            outflow_transaction,
            TransferStatus::Confirmed,
            self.amount,
        )
        .await?;
        for (fee, _) in &fees {
            sqlx::query("UPDATE transactions SET transfer_id = $2 WHERE id = $1")
                .bind(fee)
                .bind(transfer.id)
                .execute(&mut *tx)
                .await?;
        }

        self.apply_tags(&mut tx, &[outflow_transaction, inflow_transaction], now)
            .await?;

        let synced = [source.id, destination.id]
            .into_iter()
            .chain(fees.iter().map(|(_, account_id)| *account_id));
        for account_id in synced {
            sync::request_in(&mut tx, account_id, Some(self.date), now).await?;
        }

        let view = model::load(&mut tx, transfer.id).await?;
        tx.commit().await?;
        Ok(view)
    }

    async fn fee_transaction(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        account: &Account,
        amount: Decimal,
        name: String,
        role: LegRole,
        now: NaiveDateTime,
    ) -> Result<Uuid, CreatorError> {
        let fees = model::find_or_create_category(
            tx,
            account.family_id,
            &kernel::i18n::t(FEES_CATEGORY_KEY),
            DEFAULT_CATEGORY_STYLE,
        )
        .await?;
        let transaction =
            insert_transaction(tx, TransactionKind::Standard, Some(fees.id), now).await?;
        insert_entry(
            tx,
            NewEntry {
                account_id: account.id,
                amount,
                currency: currency_of(account),
                date: self.date,
                name,
                idempotency_key: self.entry_key(role),
                user_modified: false,
                transaction_id: transaction,
            },
            now,
        )
        .await?;
        Ok(transaction)
    }

    /// Applies the family's tags among `tag_ids` to each transaction.
    async fn apply_tags(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        transactions: &[Uuid],
        now: NaiveDateTime,
    ) -> sqlx::Result<()> {
        if self.tag_ids.is_empty() {
            return Ok(());
        }
        let resolved: Vec<Uuid> = sqlx::query_scalar(
            "SELECT id FROM tags WHERE family_id = $1 AND id = ANY($2) ORDER BY id",
        )
        .bind(self.family_id)
        .bind(&self.tag_ids)
        .fetch_all(&mut **tx)
        .await?;
        for transaction in transactions {
            for tag in &resolved {
                sqlx::query(
                    "INSERT INTO taggings (tag_id, taggable_type, taggable_id, created_at, updated_at) \
                     VALUES ($1, 'Transaction', $2, $3, $3) \
                     ON CONFLICT DO NOTHING",
                )
                .bind(tag)
                .bind(transaction)
                .bind(now)
                .execute(&mut **tx)
                .await?;
            }
        }
        Ok(())
    }

    /// The inflow amount: the outflow's absolute amount converted into the destination currency,
    /// at the custom rate when given, else at the stored rate for the date.
    async fn inflow_amount(
        &self,
        conn: &mut PgConnection,
        source: &Account,
        destination: &Account,
    ) -> Result<Decimal, CreatorError> {
        let amount = self.amount.abs();
        let from = currency_of(source);
        let to = currency_of(destination);
        if from == to {
            return Ok(amount);
        }
        let rate = match self.exchange_rate {
            Some(rate) => Some(rate),
            None => stored_rate(conn, &from, &to, self.date).await?,
        };
        let money = Money::try_new(amount, &from)
            .map_err(|error| CreatorError::UnknownCurrency(error.0))?;
        let converted = money
            .exchange_with(&to, rate, self.date)
            .map_err(|error| match error {
                ExchangeError::Conversion(conversion) => {
                    CreatorError::ExchangeRateUnavailable(conversion)
                }
                ExchangeError::UnknownCurrency(unknown) => CreatorError::UnknownCurrency(unknown.0),
                ExchangeError::Database(error) => CreatorError::Db(error),
            })?;
        Ok(converted.amount())
    }
}

/// `Money::exchange_to`'s stored-rate lookup, inside the caller's connection: the rate for the
/// day, or the nearest earlier one within the lookback window (`kernel::fx::find_rate`).
pub(crate) async fn stored_rate(
    conn: &mut PgConnection,
    from: &str,
    to: &str,
    date: NaiveDate,
) -> sqlx::Result<Option<Decimal>> {
    sqlx::query_scalar(
        "SELECT rate FROM exchange_rates \
         WHERE from_currency = $1 AND to_currency = $2 AND rate > 0 AND date BETWEEN $3 AND $4 \
         ORDER BY date DESC LIMIT 1",
    )
    .bind(from)
    .bind(to)
    .bind(date - Duration::days(NEAREST_RATE_LOOKBACK_DAYS))
    .bind(date)
    .fetch_optional(conn)
    .await
}

async fn insert_transaction(
    conn: &mut PgConnection,
    kind: TransactionKind,
    category_id: Option<Uuid>,
    now: NaiveDateTime,
) -> sqlx::Result<Uuid> {
    sqlx::query_scalar(
        "INSERT INTO transactions (kind, category_id, created_at, updated_at) \
         VALUES ($1, $2, $3, $3) RETURNING id",
    )
    .bind(kind.as_str())
    .bind(category_id)
    .bind(now)
    .fetch_one(conn)
    .await
}

async fn insert_entry(
    conn: &mut PgConnection,
    entry: NewEntry,
    now: NaiveDateTime,
) -> sqlx::Result<Uuid> {
    sqlx::query_scalar(
        "INSERT INTO entries (account_id, amount, currency, date, name, user_modified, idempotency_key, \
           entryable_type, entryable_id, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, 'Transaction', $8, $9, $9) RETURNING id",
    )
    .bind(entry.account_id)
    .bind(entry.amount)
    .bind(entry.currency)
    .bind(entry.date)
    .bind(entry.name)
    .bind(entry.user_modified)
    .bind(entry.idempotency_key)
    .bind(entry.transaction_id)
    .bind(now)
    .fetch_one(conn)
    .await
}

fn name_prefix(destination: &Account) -> &'static str {
    if destination.classification == Some(Classification::Liability) {
        "Payment"
    } else {
        "Transfer"
    }
}

fn name_of(account: &Account) -> String {
    account.name.clone().unwrap_or_default()
}

fn currency_of(account: &Account) -> String {
    account
        .currency
        .clone()
        .unwrap_or_else(|| "USD".to_string())
}

fn is_unique_violation(error: &sqlx::Error) -> bool {
    error
        .as_database_error()
        .is_some_and(|db| db.code().as_deref() == Some("23505"))
}
