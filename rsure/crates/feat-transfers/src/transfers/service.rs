//! The writes behind the transfers pages. An edit runs in one database transaction that locks the
//! transfer row first (Sure's `with_edit_lock`), then writes its legs, so a concurrent edit or
//! removal waits for it instead of interleaving.

use chrono::{NaiveDate, Utc};
use kernel::db::Db;
use kernel::models::Account;
use kernel::money::{ConversionError, ExchangeError, Money};
use rust_decimal::Decimal;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::creator::stored_rate;
use crate::model::{self, DEFAULT_CATEGORY_STYLE, TransferError, TransferView};

/// The fields a transfer form submitted. `None` means the form did not send the field.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Edit {
    /// `status: "confirmed"`.
    pub confirm: bool,
    pub amount: Option<Decimal>,
    pub source_fee: Option<Decimal>,
    pub destination_fee: Option<Decimal>,
    /// `category_id`; `Some(None)` clears the category.
    pub category_id: Option<Option<Uuid>>,
    pub notes: Option<String>,
    pub investment_contribution: Option<bool>,
}

/// What an edit or a rejection can fail with.
#[derive(Debug, thiserror::Error)]
pub enum EditError {
    #[error(transparent)]
    Transfer(#[from] TransferError),
    #[error("exchange rate unavailable")]
    ExchangeRate(ConversionError),
    #[error("unknown currency {0}")]
    Currency(String),
    #[error(transparent)]
    Db(#[from] sqlx::Error),
}

impl EditError {
    /// The transfer was replaced or removed before its row lock was taken.
    pub fn removed(&self) -> bool {
        matches!(self, Self::Transfer(TransferError::NotFound))
    }

    /// The row lock waited past its timeout, or the transaction was chosen as a deadlock victim.
    pub fn busy(&self) -> bool {
        match self {
            Self::Transfer(TransferError::LockTimeout) => true,
            Self::Transfer(TransferError::Db(error)) | Self::Db(error) => is_deadlock(error),
            _ => false,
        }
    }
}

fn is_deadlock(error: &sqlx::Error) -> bool {
    error
        .as_database_error()
        .is_some_and(|db| db.code().as_deref() == Some("40P01"))
}

/// Applies an edit to a transfer and its legs in one transaction.
pub async fn edit(db: &Db, transfer_id: Uuid, edit: &Edit) -> Result<(), EditError> {
    let mut tx = model::begin_edit(db, transfer_id).await?;

    // Confirming first, so the fee and amount steps below see the confirmed transfer.
    if edit.confirm {
        model::confirm(&mut tx, transfer_id).await?;
    }
    let view = model::load(&mut tx, transfer_id).await?;
    let mut synced = update_amount_and_fees(&mut tx, &view, edit).await?;
    if let Some(category) = edit.category_id {
        set_category(&mut tx, &view, category).await?;
    }
    if let Some(notes) = &edit.notes {
        sqlx::query("UPDATE transfers SET notes = $2, updated_at = $3 WHERE id = $1")
            .bind(transfer_id)
            .bind(notes)
            .bind(Utc::now().naive_utc())
            .execute(&mut *tx)
            .await?;
    }
    if let Some(enabled) = edit.investment_contribution {
        model::update_investment_contribution(&mut tx, transfer_id, enabled).await?;
        synced = true;
    }
    if synced {
        model::sync_accounts_later(&mut tx, transfer_id).await?;
    }
    tx.commit().await?;
    Ok(())
}

/// Rejects a transfer: its pair is recorded as rejected and the transfer goes, with its fees.
/// Sure's `Transfer#reject!`, which `destroy` also calls.
pub async fn reject(db: &Db, transfer_id: Uuid) -> Result<(), EditError> {
    let mut tx = model::begin_edit(db, transfer_id).await?;
    model::reject(&mut tx, transfer_id).await?;
    tx.commit().await?;
    Ok(())
}

/// Replaces the tags of both legs with the family's tags among `requested`, and locks them as the
/// user's choice (Sure's `update_tags`). Returns the outflow's tags after the write.
pub async fn update_tags(
    db: &Db,
    family_id: Uuid,
    transfer_id: Uuid,
    requested: &[Uuid],
) -> Result<Vec<Uuid>, TransferError> {
    let mut tx = db.begin().await?;
    let view = model::load(&mut tx, transfer_id).await?;
    let resolved: Vec<Uuid> =
        sqlx::query_scalar("SELECT id FROM tags WHERE family_id = $1 AND id = ANY($2) ORDER BY id")
            .bind(family_id)
            .bind(requested.to_vec())
            .fetch_all(&mut *tx)
            .await?;
    let now = Utc::now().naive_utc();
    for leg in [view.outflow.as_ref(), view.inflow.as_ref()]
        .into_iter()
        .flatten()
    {
        sqlx::query(
            "DELETE FROM taggings WHERE taggable_type = 'Transaction' AND taggable_id = $1",
        )
        .bind(leg.transaction.id)
        .execute(&mut *tx)
        .await?;
        for tag_id in &resolved {
            sqlx::query(
                "INSERT INTO taggings (tag_id, taggable_type, taggable_id, created_at, updated_at) \
                 VALUES ($1, 'Transaction', $2, $3, $3) \
                     ON CONFLICT DO NOTHING",
            )
            .bind(tag_id)
            .bind(leg.transaction.id)
            .bind(now)
            .execute(&mut *tx)
            .await?;
        }
        model::lock_attribute(&mut tx, leg.transaction.id, "tag_ids").await?;
    }
    let applied = match view.outflow.as_ref() {
        Some(outflow) => sqlx::query_scalar(
            "SELECT tag_id FROM taggings WHERE taggable_type = 'Transaction' AND taggable_id = $1 \
                 ORDER BY tag_id",
        )
        .bind(outflow.transaction.id)
        .fetch_all(&mut *tx)
        .await?,
        None => Vec::new(),
    };
    tx.commit().await?;
    Ok(applied)
}

/// Sure's `update_transfer_fees_and_amount`. Returns whether a fee or amount changed, which requests
/// a sync of both accounts.
async fn update_amount_and_fees(
    conn: &mut PgConnection,
    view: &TransferView,
    edit: &Edit,
) -> Result<bool, EditError> {
    let current_source = view.derived_source_fee_amount();
    let current_destination = view.derived_destination_fee_amount();
    let source_changed = edit.source_fee.is_some_and(|fee| fee != current_source);
    let destination_changed = edit
        .destination_fee
        .is_some_and(|fee| fee != current_destination);
    let amount = edit.amount.filter(|amount| *amount != view.transfer.amount);
    if amount.is_none() && !source_changed && !destination_changed {
        return Ok(false);
    }

    if let (Some(amount), Some(outflow), Some(inflow)) =
        (amount, view.outflow.as_ref(), view.inflow.as_ref())
    {
        set_entry_amount(conn, outflow.entry.id, amount).await?;
        let converted =
            converted_amount(conn, amount, &outflow.account, &inflow.account, view.date()).await?;
        set_entry_amount(conn, inflow.entry.id, -converted).await?;
    }
    if amount.is_some() {
        sqlx::query("UPDATE transfers SET amount = $2, updated_at = $3 WHERE id = $1")
            .bind(view.transfer.id)
            .bind(amount.unwrap_or(view.transfer.amount))
            .bind(Utc::now().naive_utc())
            .execute(&mut *conn)
            .await?;
    }

    if let (true, Some(fee), Some(account)) = (source_changed, edit.source_fee, view.from_account())
    {
        update_fee(conn, view, account, current_source, fee).await?;
    }
    if let (true, Some(fee), Some(account)) =
        (destination_changed, edit.destination_fee, view.to_account())
    {
        update_fee(conn, view, account, current_destination, fee).await?;
    }
    Ok(true)
}

/// The fee of one account: edited, removed or added, as its old and new amounts call for.
async fn update_fee(
    conn: &mut PgConnection,
    view: &TransferView,
    account: &Account,
    old: Decimal,
    new: Decimal,
) -> Result<(), EditError> {
    let existing = view.fees.iter().find(|fee| fee.account.id == account.id);
    if old > Decimal::ZERO && new > Decimal::ZERO {
        if let Some(fee) = existing {
            set_entry_amount(conn, fee.entry.id, new).await?;
        }
    } else if old > Decimal::ZERO && new == Decimal::ZERO {
        if let Some(fee) = existing {
            delete_transaction(conn, fee.transaction.id).await?;
        }
    } else if old == Decimal::ZERO && new > Decimal::ZERO {
        create_fee(conn, view, account, new).await?;
    }
    Ok(())
}

/// Sure's `update_fee_transaction` for a new fee: a standard transaction in the fees category,
/// attached to the transfer.
async fn create_fee(
    conn: &mut PgConnection,
    view: &TransferView,
    account: &Account,
    amount: Decimal,
) -> Result<(), EditError> {
    let Some(date) = view.date() else {
        return Ok(());
    };
    let category = model::find_or_create_category(
        conn,
        account.family_id,
        &kernel::i18n::t("models.category.defaults.fees"),
        DEFAULT_CATEGORY_STYLE,
    )
    .await?;
    let now = Utc::now().naive_utc();
    let transaction_id: Uuid = sqlx::query_scalar(
        "INSERT INTO transactions (kind, category_id, transfer_id, created_at, updated_at) \
         VALUES ('standard', $1, $2, $3, $3) RETURNING id",
    )
    .bind(category.id)
    .bind(view.transfer.id)
    .bind(now)
    .fetch_one(&mut *conn)
    .await?;
    sqlx::query(
        "INSERT INTO entries (account_id, amount, currency, date, name, user_modified, \
           entryable_type, entryable_id, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, false, 'Transaction', $6, $7, $7)",
    )
    .bind(account.id)
    .bind(amount)
    .bind(
        account
            .currency
            .clone()
            .unwrap_or_else(|| "USD".to_string()),
    )
    .bind(date)
    .bind(format!("Transfer fee — {}", view.name()))
    .bind(transaction_id)
    .bind(now)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Sets the category of the outflow and locks it as the user's choice (Sure's `lock_attr!`).
async fn set_category(
    conn: &mut PgConnection,
    view: &TransferView,
    category: Option<Uuid>,
) -> Result<(), EditError> {
    let Some(outflow) = view.outflow.as_ref() else {
        return Ok(());
    };
    // Locked before the write, so a cleanup clearing the category meanwhile cannot race it.
    sqlx::query_scalar::<_, Uuid>("SELECT id FROM transactions WHERE id = $1 FOR UPDATE")
        .bind(outflow.transaction.id)
        .fetch_optional(&mut *conn)
        .await?;
    sqlx::query("UPDATE transactions SET category_id = $2, updated_at = $3 WHERE id = $1")
        .bind(outflow.transaction.id)
        .bind(category)
        .bind(Utc::now().naive_utc())
        .execute(&mut *conn)
        .await?;
    model::lock_attribute(conn, outflow.transaction.id, "category_id").await?;
    Ok(())
}

async fn set_entry_amount(
    conn: &mut PgConnection,
    entry_id: Uuid,
    amount: Decimal,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE entries SET amount = $2, updated_at = $3 WHERE id = $1")
        .bind(entry_id)
        .bind(amount)
        .bind(Utc::now().naive_utc())
        .execute(conn)
        .await?;
    Ok(())
}

/// Removes a fee transaction and its entry.
async fn delete_transaction(conn: &mut PgConnection, transaction_id: Uuid) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM entries WHERE entryable_type = 'Transaction' AND entryable_id = $1")
        .bind(transaction_id)
        .execute(&mut *conn)
        .await?;
    sqlx::query("DELETE FROM transactions WHERE id = $1")
        .bind(transaction_id)
        .execute(conn)
        .await?;
    Ok(())
}

/// The inflow amount for an outflow of `amount` between two accounts on `date`: the stored rate
/// (Sure's `Money#exchange_to`), unchanged within one currency.
async fn converted_amount(
    conn: &mut PgConnection,
    amount: Decimal,
    from: &Account,
    to: &Account,
    date: Option<NaiveDate>,
) -> Result<Decimal, EditError> {
    let from_code = from.currency.clone().unwrap_or_else(|| "USD".to_string());
    let to_code = to.currency.clone().unwrap_or_else(|| "USD".to_string());
    let Some(date) = date else {
        return Ok(amount);
    };
    if from_code == to_code {
        return Ok(amount);
    }
    let rate = stored_rate(conn, &from_code, &to_code, date).await?;
    let money = Money::try_new(amount, &from_code).map_err(|error| EditError::Currency(error.0))?;
    let converted = money
        .exchange_with(&to_code, rate, date)
        .map_err(|error| match error {
            ExchangeError::Conversion(conversion) => EditError::ExchangeRate(conversion),
            ExchangeError::UnknownCurrency(unknown) => EditError::Currency(unknown.0),
            ExchangeError::Database(error) => EditError::Db(error),
        })?;
    Ok(converted.amount())
}
