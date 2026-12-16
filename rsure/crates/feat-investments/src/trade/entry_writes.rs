//! Writes that create, change, unlock and delete trade entries. Sure saves a trade's entry and its
//! trade through ActiveRecord callbacks; here each action is one database transaction that writes
//! both rows, requests the account sync from the entry's date, and fires `EntryChanged` once the
//! write has committed.

use chrono::{NaiveDate, NaiveDateTime, Utc};
use kernel::AppState;
use kernel::hooks::{EntryChange, EntryChanged};
use kernel::sync;
use rust_decimal::Decimal;
use serde_json::{Map, Value};
use sqlx::PgConnection;
use uuid::Uuid;

/// A trade entry to insert, as `Trade::CreateForm` builds it. `amount` is stored as signed: positive
/// for money out, negative for money in.
#[derive(Debug, Clone)]
pub struct NewTradeEntry {
    pub account_id: Uuid,
    pub name: String,
    pub date: NaiveDate,
    pub amount: Decimal,
    pub currency: String,
    pub security_id: Uuid,
    pub qty: Decimal,
    pub price: Decimal,
    pub fee: Decimal,
    pub label: String,
    pub notes: Option<String>,
}

/// The full state a trade entry is saved with. `update` compares it with the stored row and locks
/// the attributes that changed.
#[derive(Debug, Clone)]
pub struct TradeEntryState {
    pub name: String,
    pub date: NaiveDate,
    pub amount: Decimal,
    pub currency: String,
    pub excluded: bool,
    pub notes: Option<String>,
    pub qty: Option<Decimal>,
    pub price: Option<Decimal>,
    pub fee: Decimal,
    pub label: Option<String>,
    pub lot_source_entry_id: Option<Uuid>,
}

/// A plain transaction entry booked on an investment account, such as an unlinked deposit.
#[derive(Debug, Clone)]
pub struct NewTransactionEntry {
    pub account_id: Uuid,
    pub name: String,
    pub date: NaiveDate,
    /// The stored amount: positive for money out, negative for money in.
    pub amount: Decimal,
    pub currency: String,
}

/// Why a trade entry write was refused.
#[derive(Debug, thiserror::Error)]
pub enum WriteError {
    /// The entry or account is not the family's.
    #[error("trade entry not found")]
    NotFound,
    /// A security or another step failed for a reason the form reports as text.
    #[error("{0}")]
    Other(String),
    /// A named lot is not one of the sale's lot choices.
    #[error("lot source entry must be a lot choice")]
    LotSourceEntryInvalid,
    #[error(transparent)]
    Db(#[from] sqlx::Error),
}

/// The stored trade entry a write works on.
struct Stored {
    account_id: Uuid,
    trade_id: Uuid,
    date: Option<NaiveDate>,
}

/// Inserts a trade entry and its trade, locks the entry attributes Sure's `lock_saved_attributes!`
/// locks after a create, and requests the account sync. Returns the entry id.
pub async fn create(
    state: &AppState,
    family_id: Uuid,
    new: NewTradeEntry,
) -> Result<Uuid, WriteError> {
    let now = Utc::now().naive_utc();
    let mut tx = state.db.begin().await?;
    ensure_account(&mut tx, family_id, new.account_id).await?;
    let entry_id = insert(&mut tx, &new, now).await?;
    sync::request_in(&mut tx, new.account_id, Some(new.date), now).await?;
    tx.commit().await?;
    publish(
        state,
        family_id,
        new.account_id,
        entry_id,
        EntryChange::Created,
        new.date,
    )
    .await;
    Ok(entry_id)
}

/// Inserts a plain transaction entry on an account the family owns, and requests the account sync.
pub async fn create_transaction(
    state: &AppState,
    family_id: Uuid,
    new: NewTransactionEntry,
) -> Result<Uuid, WriteError> {
    let now = Utc::now().naive_utc();
    let mut tx = state.db.begin().await?;
    ensure_account(&mut tx, family_id, new.account_id).await?;

    let transaction_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO transactions (id, kind, locked_attributes, created_at, updated_at) \
         VALUES ($1, 'standard', '{}', $2, $2)",
    )
    .bind(transaction_id)
    .bind(now)
    .execute(&mut *tx)
    .await?;

    let entry_id = Uuid::new_v4();
    let locks = lock_attributes(
        Value::Object(Map::new()),
        &["name", "date", "amount", "currency"],
        now,
    );
    sqlx::query(
        "INSERT INTO entries (id, account_id, amount, currency, date, name, excluded, \
           entryable_type, entryable_id, locked_attributes, user_modified, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, FALSE, 'Transaction', $7, $8, TRUE, $9, $9)",
    )
    .bind(entry_id)
    .bind(new.account_id)
    .bind(new.amount)
    .bind(&new.currency)
    .bind(new.date)
    .bind(&new.name)
    .bind(transaction_id)
    .bind(locks)
    .bind(now)
    .execute(&mut *tx)
    .await?;

    sync::request_in(&mut tx, new.account_id, Some(new.date), now).await?;
    tx.commit().await?;
    publish(
        state,
        family_id,
        new.account_id,
        entry_id,
        EntryChange::Created,
        new.date,
    )
    .await;
    Ok(entry_id)
}

/// Writes a trade entry's changed state, locks the attributes that changed, marks the entry user
/// modified and requests a sync from the earlier of the old and the new date.
///
/// Like Sure's `TradesController#update`, a named lot must be one of the sale's lot choices. The
/// choices are read before the write, as the stored sale is judged.
pub async fn update(
    state: &AppState,
    family_id: Uuid,
    entry_id: Uuid,
    next: TradeEntryState,
) -> Result<(), WriteError> {
    let now = Utc::now().naive_utc();
    let stored_lot = stored_lot(&state.db, family_id, entry_id).await?;
    if let Some(lot) = next.lot_source_entry_id
        && Some(lot) != stored_lot
    {
        let record = crate::trade::TradeRecord::find(&state.db, entry_id)
            .await
            .map_err(|_| WriteError::NotFound)?;
        if !record.lot_choices(&state.db).await?.contains(&lot) {
            return Err(WriteError::LotSourceEntryInvalid);
        }
    }

    let mut tx = state.db.begin().await?;
    let stored = lock(&mut tx, family_id, entry_id).await?;

    let (old_name, old_date, old_amount, old_currency, old_notes, old_excluded, old_entry_locks): (
        String,
        Option<NaiveDate>,
        Decimal,
        Option<String>,
        Option<String>,
        bool,
        Value,
    ) = sqlx::query_as(
        "SELECT name, date, amount, currency, notes, excluded, locked_attributes \
         FROM entries WHERE id = $1",
    )
    .bind(entry_id)
    .fetch_one(&mut *tx)
    .await?;
    let (old_qty, old_price, old_fee, old_label, old_lot, old_trade_locks): (
        Option<Decimal>,
        Option<Decimal>,
        Decimal,
        Option<String>,
        Option<Uuid>,
        Value,
    ) = sqlx::query_as(
        "SELECT qty, price, fee, investment_activity_label, lot_source_entry_id, locked_attributes \
         FROM trades WHERE id = $1",
    )
    .bind(stored.trade_id)
    .fetch_one(&mut *tx)
    .await?;

    let entry_changes = changed(&[
        ("name", old_name != next.name),
        ("date", old_date != Some(next.date)),
        ("amount", old_amount != next.amount),
        (
            "currency",
            old_currency.as_deref() != Some(next.currency.as_str()),
        ),
        ("notes", old_notes != next.notes),
        ("excluded", old_excluded != next.excluded),
    ]);
    let trade_changes = changed(&[
        ("qty", old_qty != next.qty),
        ("price", old_price != next.price),
        ("fee", old_fee != next.fee),
        ("investment_activity_label", old_label != next.label),
        ("lot_source_entry_id", old_lot != next.lot_source_entry_id),
    ]);

    sqlx::query(
        "UPDATE entries SET name = $2, date = $3, amount = $4, currency = $5, notes = $6, \
           excluded = $7, user_modified = TRUE, locked_attributes = $8, updated_at = $9 \
         WHERE id = $1",
    )
    .bind(entry_id)
    .bind(&next.name)
    .bind(next.date)
    .bind(next.amount)
    .bind(&next.currency)
    .bind(&next.notes)
    .bind(next.excluded)
    .bind(lock_attributes(old_entry_locks, &entry_changes, now))
    .bind(now)
    .execute(&mut *tx)
    .await?;

    sqlx::query(
        "UPDATE trades SET qty = $2, price = $3, fee = $4, investment_activity_label = $5, \
           lot_source_entry_id = $6, locked_attributes = $7, updated_at = $8 WHERE id = $1",
    )
    .bind(stored.trade_id)
    .bind(next.qty)
    .bind(next.price)
    .bind(next.fee)
    .bind(&next.label)
    .bind(next.lot_source_entry_id)
    .bind(lock_attributes(old_trade_locks, &trade_changes, now))
    .bind(now)
    .execute(&mut *tx)
    .await?;

    let earliest = old_date.unwrap_or(next.date).min(next.date);
    sync::request_in(&mut tx, stored.account_id, Some(earliest), now).await?;
    tx.commit().await?;

    publish(
        state,
        family_id,
        stored.account_id,
        entry_id,
        EntryChange::Updated,
        next.date,
    )
    .await;
    Ok(())
}

/// `Entry#unlock_for_sync!`: clears the user-modified flag and every lock on the entry and its trade,
/// so the next sync may update them again.
pub async fn unlock(state: &AppState, family_id: Uuid, trade_id: Uuid) -> Result<(), WriteError> {
    let now = Utc::now().naive_utc();
    let mut tx = state.db.begin().await?;
    let entry_id: Option<Uuid> = sqlx::query_scalar(
        "SELECT e.id FROM entries e JOIN accounts a ON a.id = e.account_id \
         WHERE e.entryable_type = 'Trade' AND e.entryable_id = $1 AND a.family_id = $2 FOR UPDATE OF e",
    )
    .bind(trade_id)
    .bind(family_id)
    .fetch_optional(&mut *tx)
    .await?;
    let entry_id = entry_id.ok_or(WriteError::NotFound)?;
    sqlx::query(
        "UPDATE entries SET user_modified = FALSE, import_locked = FALSE, locked_attributes = '{}', \
           updated_at = $2 WHERE id = $1",
    )
    .bind(entry_id)
    .bind(now)
    .execute(&mut *tx)
    .await?;
    sqlx::query("UPDATE trades SET locked_attributes = '{}', updated_at = $2 WHERE id = $1")
        .bind(trade_id)
        .bind(now)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

/// Deletes a trade entry and its trade, and requests a sync from its date.
pub async fn destroy(state: &AppState, family_id: Uuid, entry_id: Uuid) -> Result<(), WriteError> {
    let now = Utc::now().naive_utc();
    let mut tx = state.db.begin().await?;
    let stored = lock(&mut tx, family_id, entry_id).await?;
    sqlx::query("DELETE FROM entries WHERE id = $1")
        .bind(entry_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM trades WHERE id = $1")
        .bind(stored.trade_id)
        .execute(&mut *tx)
        .await?;
    sync::request_in(&mut tx, stored.account_id, stored.date, now).await?;
    tx.commit().await?;
    let date = stored.date.unwrap_or_else(|| Utc::now().date_naive());
    publish(
        state,
        family_id,
        stored.account_id,
        entry_id,
        EntryChange::Deleted,
        date,
    )
    .await;
    Ok(())
}

/// Inserts a trade and its entry, in the caller's transaction. Used by the creates above and by the
/// transaction conversion, which also excludes its source transaction in the same transaction.
pub async fn insert(
    conn: &mut PgConnection,
    new: &NewTradeEntry,
    now: NaiveDateTime,
) -> Result<Uuid, WriteError> {
    let trade_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO trades (id, security_id, qty, price, fee, currency, \
           investment_activity_label, extra, locked_attributes, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, '{}', '{}', $8, $8)",
    )
    .bind(trade_id)
    .bind(new.security_id)
    .bind(new.qty)
    .bind(new.price)
    .bind(new.fee)
    .bind(&new.currency)
    .bind(&new.label)
    .bind(now)
    .execute(&mut *conn)
    .await?;

    let entry_id = Uuid::new_v4();
    let mut entry_changes = vec!["name", "date", "amount", "currency"];
    if new.notes.is_some() {
        entry_changes.push("notes");
    }
    sqlx::query(
        "INSERT INTO entries (id, account_id, amount, currency, date, name, notes, excluded, \
           entryable_type, entryable_id, locked_attributes, user_modified, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, FALSE, 'Trade', $8, $9, TRUE, $10, $10)",
    )
    .bind(entry_id)
    .bind(new.account_id)
    .bind(new.amount)
    .bind(&new.currency)
    .bind(new.date)
    .bind(&new.name)
    .bind(&new.notes)
    .bind(trade_id)
    .bind(lock_attributes(
        Value::Object(Map::new()),
        &entry_changes,
        now,
    ))
    .bind(now)
    .execute(&mut *conn)
    .await?;
    Ok(entry_id)
}

/// Sure's `lock_saved_attributes!` stores the time each saved attribute was locked, keyed by name.
pub fn lock_attributes(existing: Value, changed: &[&str], at: NaiveDateTime) -> Value {
    let mut locks = match existing {
        Value::Object(map) => map,
        _ => Map::new(),
    };
    for attr in changed {
        locks.insert((*attr).to_string(), Value::String(at.to_string()));
    }
    Value::Object(locks)
}

fn changed<'a>(pairs: &[(&'a str, bool)]) -> Vec<&'a str> {
    pairs
        .iter()
        .filter_map(|(attr, changed)| changed.then_some(*attr))
        .collect()
}

async fn ensure_account(
    conn: &mut PgConnection,
    family_id: Uuid,
    account_id: Uuid,
) -> Result<(), WriteError> {
    let owned: Option<Uuid> =
        sqlx::query_scalar("SELECT id FROM accounts WHERE id = $1 AND family_id = $2")
            .bind(account_id)
            .bind(family_id)
            .fetch_optional(&mut *conn)
            .await?;
    owned.map(|_| ()).ok_or(WriteError::NotFound)
}

/// Locks the trade entry of the family (`FOR UPDATE`) and returns what the writes need.
async fn lock(
    conn: &mut PgConnection,
    family_id: Uuid,
    entry_id: Uuid,
) -> Result<Stored, WriteError> {
    let row: Option<(Uuid, Uuid, Option<Uuid>, Option<NaiveDate>)> = sqlx::query_as(
        "SELECT e.id, e.account_id, e.entryable_id, e.date FROM entries e \
           JOIN accounts a ON a.id = e.account_id \
         WHERE e.id = $1 AND a.family_id = $2 AND e.entryable_type = 'Trade' \
         FOR UPDATE OF e",
    )
    .bind(entry_id)
    .bind(family_id)
    .fetch_optional(&mut *conn)
    .await?;
    let (_entry_id, account_id, trade_id, date) = row.ok_or(WriteError::NotFound)?;
    Ok(Stored {
        account_id,
        trade_id: trade_id.ok_or(WriteError::NotFound)?,
        date,
    })
}

async fn stored_lot(
    db: &kernel::db::Db,
    family_id: Uuid,
    entry_id: Uuid,
) -> Result<Option<Uuid>, WriteError> {
    let lot: Option<Option<Uuid>> = sqlx::query_scalar(
        "SELECT t.lot_source_entry_id FROM trades t JOIN entries e ON e.entryable_id = t.id \
           JOIN accounts a ON a.id = e.account_id \
         WHERE e.id = $1 AND a.family_id = $2 AND e.entryable_type = 'Trade'",
    )
    .bind(entry_id)
    .bind(family_id)
    .fetch_optional(db)
    .await?;
    Ok(lot.flatten())
}

/// Fires `EntryChanged` after a commit. A hook failure is logged, not returned: the write has
/// already happened.
pub(crate) async fn publish(
    state: &AppState,
    family_id: Uuid,
    account_id: Uuid,
    entry_id: Uuid,
    change: EntryChange,
    date: NaiveDate,
) {
    let errors = state
        .hooks
        .fire_entry_changed(
            state,
            EntryChanged {
                family_id,
                account_id,
                entry_id,
                change,
                date,
            },
        )
        .await;
    for error in errors {
        tracing::warn!(%error, %entry_id, "entry_changed hook failed");
    }
}
