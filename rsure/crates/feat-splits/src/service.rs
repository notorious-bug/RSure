//! Splitting a transaction into parts: Sure's `Entry#split!`, `split_once!`, `resplit!`,
//! `unsplit!`, `unsplit_once!` and `destroy_unless_split_part_transferred!`, one service function
//! each. Every function runs in one database transaction that takes `FOR UPDATE` on the
//! transaction row and then the entry row (`with_split_lock`), requests the account sync and
//! fires `hooks::EntryChanged` once it committed.

use chrono::{Duration, NaiveDate, NaiveDateTime, Utc};
use kernel::AppState;
use kernel::hooks::{EntryChange, EntryChanged};
use kernel::sync;
use rust_decimal::Decimal;
use serde_json::{Map, Value};
use sqlx::PgConnection;
use uuid::Uuid;

/// One part of a split, in the entry's own sign convention (positive is money out).
#[derive(Debug, Clone)]
pub struct SplitPart {
    pub name: String,
    pub amount: Decimal,
    pub notes: Option<String>,
    pub category_id: Option<Uuid>,
    /// `None` falls back to the parent's merchant.
    pub merchant_id: Option<Uuid>,
    pub tag_ids: Vec<Uuid>,
    pub excluded: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum SplitError {
    /// `ActiveRecord::RecordInvalid`: the message is what Sure shows in the alert.
    #[error("{0}")]
    Invalid(String),
    /// `Entry::SplitPartTransferredError`: a part is a leg of a confirmed transfer.
    #[error("Remove the transfer on a split part before changing the split")]
    PartTransferred,
    /// The entry is not a transaction of the family.
    #[error("no transaction entry {0} in this family")]
    NotFound(Uuid),
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

impl From<sqlx::Error> for SplitError {
    fn from(error: sqlx::Error) -> Self {
        Self::Other(error.into())
    }
}

/// Entries hold `decimal(19,4)`: fifteen integer digits.
const AMOUNT_LIMIT: i64 = 1_000_000_000_000_000;

/// The entry a split works on, read under lock.
#[derive(Debug, Clone, sqlx::FromRow)]
struct Parent {
    id: Uuid,
    account_id: Uuid,
    amount: Decimal,
    currency: Option<String>,
    date: Option<NaiveDate>,
    excluded: bool,
    import_id: Option<Uuid>,
    import_locked: bool,
    parent_entry_id: Option<Uuid>,
    transaction_id: Uuid,
    kind: String,
    merchant_id: Option<Uuid>,
    investment_activity_label: Option<String>,
    pending: bool,
    split_parent: bool,
}

impl Parent {
    fn transfer(&self) -> bool {
        matches!(
            self.kind.as_str(),
            "funds_movement" | "cc_payment" | "loan_payment" | "investment_contribution"
        )
    }

    /// `Transaction#splittable?`.
    fn splittable(&self) -> bool {
        !self.transfer()
            && self.parent_entry_id.is_none()
            && !self.split_parent
            && !self.pending
            && !self.excluded
    }
}

/// Where an entry stands as a split, for the pages.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SplitState {
    pub parent: bool,
    pub child: bool,
    /// `Transaction#splittable?`.
    pub splittable: bool,
}

const PARENT_COLUMNS: &str = "e.id, e.account_id, e.amount, e.currency, e.date, e.excluded, \
     e.import_id, e.import_locked, e.parent_entry_id, t.id AS transaction_id, t.kind, \
     t.merchant_id, t.investment_activity_label, \
     EXISTS (SELECT 1 FROM entries c WHERE c.parent_entry_id = e.id) AS split_parent";

fn parent_query(lock: bool) -> String {
    format!(
        "SELECT {PARENT_COLUMNS}, {} AS pending FROM entries e \
         JOIN accounts a ON a.id = e.account_id \
         JOIN transactions t ON t.id = e.entryable_id AND e.entryable_type = 'Transaction' \
         WHERE e.id = $1 AND a.family_id = $2{}",
        engine_balances::sql::pending_check(),
        if lock { " FOR UPDATE OF e" } else { "" }
    )
}

async fn load_parent(
    conn: &mut PgConnection,
    family_id: Uuid,
    entry_id: Uuid,
    lock: bool,
) -> Result<Parent, SplitError> {
    sqlx::query_as(sqlx::AssertSqlSafe(parent_query(lock)))
        .bind(entry_id)
        .bind(family_id)
        .fetch_optional(conn)
        .await?
        .ok_or(SplitError::NotFound(entry_id))
}

/// `with_split_lock`: `FOR UPDATE` on the transaction row, then on the entry, always in that order
/// so the split functions cannot deadlock each other. Returns the entry as read under the lock.
async fn lock_parent(
    conn: &mut PgConnection,
    family_id: Uuid,
    entry_id: Uuid,
) -> Result<Parent, SplitError> {
    let found = load_parent(conn, family_id, entry_id, false).await?;
    sqlx::query("SELECT id FROM transactions WHERE id = $1 FOR UPDATE")
        .bind(found.transaction_id)
        .fetch_optional(&mut *conn)
        .await?;
    load_parent(conn, family_id, entry_id, true).await
}

/// How an entry stands as a split: parent, child, and whether it can be split.
pub async fn state_of(
    conn: &mut PgConnection,
    family_id: Uuid,
    entry_id: Uuid,
) -> Result<SplitState, SplitError> {
    let entry = load_parent(conn, family_id, entry_id, false).await?;
    Ok(SplitState {
        parent: entry.split_parent,
        child: entry.parent_entry_id.is_some(),
        splittable: entry.splittable(),
    })
}

/// Splits an entry unless it stopped being splittable: already split, excluded, a transfer or
/// pending. Returns whether it split. `lock_attributes` locks the category and merchant each part
/// sets, so rules further down and later runs leave them alone.
pub async fn split_once(
    state: &AppState,
    family_id: Uuid,
    entry_id: Uuid,
    parts: &[SplitPart],
    lock_attributes: bool,
) -> Result<bool, SplitError> {
    let now = Utc::now().naive_utc();
    let mut tx = state.db.begin().await?;
    let parent = lock_parent(&mut tx, family_id, entry_id).await?;
    if parent.split_parent || parent.excluded || parent.transfer() || parent.pending {
        return Ok(false);
    }
    let created = split(&mut tx, &parent, parts, lock_attributes, now).await?;
    let date = request_sync(&mut tx, &parent, now).await?;
    tx.commit().await?;
    announce(state, family_id, &parent, date, &created, &[]).await;
    Ok(true)
}

/// Replaces the parts of a split under the same lock. Returns false when the entry is no longer a
/// split parent. Refuses while a part is a leg of a confirmed transfer.
pub async fn resplit(
    state: &AppState,
    family_id: Uuid,
    entry_id: Uuid,
    parts: &[SplitPart],
) -> Result<bool, SplitError> {
    let now = Utc::now().naive_utc();
    let mut tx = state.db.begin().await?;
    let parent = lock_parent(&mut tx, family_id, entry_id).await?;
    if !parent.split_parent {
        return Ok(false);
    }
    let removed = unsplit(&mut tx, &parent).await?;
    // `unsplit!` leaves the parent included; it is the entry as stored now.
    let parent = Parent {
        excluded: false,
        split_parent: false,
        ..parent
    };
    let created = split(&mut tx, &parent, parts, false, now).await?;
    let date = request_sync(&mut tx, &parent, now).await?;
    tx.commit().await?;
    delete_files(state, &removed.file_keys).await;
    announce(
        state,
        family_id,
        &parent,
        date,
        &created,
        &removed.entry_ids,
    )
    .await;
    Ok(true)
}

/// Unsplits under the lock. Returns false when another caller already did.
pub async fn unsplit_once(
    state: &AppState,
    family_id: Uuid,
    entry_id: Uuid,
) -> Result<bool, SplitError> {
    let now = Utc::now().naive_utc();
    let mut tx = state.db.begin().await?;
    let parent = lock_parent(&mut tx, family_id, entry_id).await?;
    if !parent.split_parent {
        return Ok(false);
    }
    let removed = unsplit(&mut tx, &parent).await?;
    let date = request_sync(&mut tx, &parent, now).await?;
    tx.commit().await?;
    delete_files(state, &removed.file_keys).await;
    announce(state, family_id, &parent, date, &[], &removed.entry_ids).await;
    Ok(true)
}

/// Deletes a split parent and its parts (`destroy_unless_split_part_transferred!`), refusing while
/// a part is a leg of a confirmed transfer. Returns the keys of the files to delete once the
/// caller's transaction committed.
pub async fn delete_parts_of(
    conn: &mut PgConnection,
    entry_id: Uuid,
) -> Result<Vec<String>, SplitError> {
    refuse_while_part_transferred(conn, entry_id).await?;
    delete_children(conn, entry_id).await
}

/// Deletes the files of purged attachments, once the rows that named them are gone for good.
pub async fn delete_files(state: &AppState, keys: &[String]) {
    if !keys.is_empty() {
        file_storage::Storage::from_data_dir(&state.config.data_dir)
            .delete_all(keys)
            .await;
    }
}

async fn request_sync(
    conn: &mut PgConnection,
    parent: &Parent,
    now: NaiveDateTime,
) -> Result<NaiveDate, SplitError> {
    let date = parent
        .date
        .ok_or_else(|| anyhow::anyhow!("entry {} has no date", parent.id))?;
    sync::request_in(conn, parent.account_id, Some(date), now).await?;
    Ok(date)
}

async fn announce(
    state: &AppState,
    family_id: Uuid,
    parent: &Parent,
    date: NaiveDate,
    created: &[Uuid],
    removed: &[Uuid],
) {
    let events = std::iter::once((parent.id, EntryChange::Updated))
        .chain(created.iter().map(|id| (*id, EntryChange::Created)))
        .chain(removed.iter().map(|id| (*id, EntryChange::Deleted)));
    for (entry_id, change) in events {
        let errors = state
            .hooks
            .fire_entry_changed(
                state,
                EntryChanged {
                    family_id,
                    account_id: parent.account_id,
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
}

/// `Entry#split!`: creates the child entries and excludes and user-modifies the parent. Returns
/// the new entries' ids in the order they were entered.
async fn split(
    conn: &mut PgConnection,
    parent: &Parent,
    parts: &[SplitPart],
    lock_attributes: bool,
    now: NaiveDateTime,
) -> Result<Vec<Uuid>, SplitError> {
    let total: Decimal = parts.iter().map(|part| part.amount).sum();
    if total != parent.amount {
        return Err(SplitError::Invalid(format!(
            "Split amounts must sum to parent amount (expected {}, got {})",
            ruby_decimal(parent.amount),
            ruby_decimal(total)
        )));
    }
    for part in parts {
        if part.name.trim().is_empty() {
            return Err(SplitError::Invalid(
                "Validation failed: Name can't be blank".into(),
            ));
        }
        if part.amount.abs() >= Decimal::from(AMOUNT_LIMIT) {
            return Err(SplitError::Invalid(
                "Validation failed: Amount is out of range".into(),
            ));
        }
    }

    let mut created = Vec::with_capacity(parts.len());
    for (index, part) in parts.iter().enumerate() {
        // Parts are listed in the order they were created, and `created_at` is all that records it.
        let at = now + Duration::microseconds(i64::try_from(index).unwrap_or(0));
        let merchant_id = part.merchant_id.or(parent.merchant_id);
        let locks = if lock_attributes {
            let mut locks = Map::new();
            if part.category_id.is_some() {
                locks.insert("category_id".into(), Value::String(at.to_string()));
            }
            if part.merchant_id.is_some() {
                locks.insert("merchant_id".into(), Value::String(at.to_string()));
            }
            Value::Object(locks)
        } else {
            Value::Object(Map::new())
        };

        let transaction_id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO transactions (id, kind, category_id, merchant_id, \
               investment_activity_label, locked_attributes, created_at, updated_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $7)",
        )
        .bind(transaction_id)
        .bind(&parent.kind)
        .bind(part.category_id)
        .bind(merchant_id)
        .bind(&parent.investment_activity_label)
        .bind(locks)
        .bind(at)
        .execute(&mut *conn)
        .await?;

        if !part.tag_ids.is_empty() {
            sqlx::query(
                "INSERT INTO taggings (tag_id, taggable_type, taggable_id, created_at, updated_at) \
                 SELECT id, 'Transaction', $1, $2, $2 FROM unnest($3::uuid[]) AS id \
                 ON CONFLICT DO NOTHING",
            )
            .bind(transaction_id)
            .bind(at)
            .bind(&part.tag_ids)
            .execute(&mut *conn)
            .await?;
        }

        let entry_id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO entries (id, account_id, amount, currency, date, name, notes, excluded, \
               import_id, import_locked, parent_entry_id, entryable_type, entryable_id, \
               locked_attributes, created_at, updated_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, 'Transaction', $12, '{}', $13, $13)",
        )
        .bind(entry_id)
        .bind(parent.account_id)
        .bind(part.amount)
        .bind(&parent.currency)
        .bind(parent.date)
        .bind(&part.name)
        .bind(&part.notes)
        .bind(part.excluded)
        .bind(parent.import_id)
        .bind(parent.import_locked)
        .bind(parent.id)
        .bind(transaction_id)
        .bind(at)
        .execute(&mut *conn)
        .await?;
        created.push(entry_id);
    }

    // `update!(excluded: true)` then `mark_user_modified!`.
    sqlx::query(
        "UPDATE entries SET excluded = TRUE, user_modified = TRUE, updated_at = $2 WHERE id = $1",
    )
    .bind(parent.id)
    .bind(now)
    .execute(&mut *conn)
    .await?;
    // The excluded flag is the user's now, not the sync's.
    sqlx::query(
        "UPDATE transactions SET extra = extra - 'auto_excluded_stale_pending' \
         WHERE id = $1 AND extra ->> 'auto_excluded_stale_pending' IS NOT NULL",
    )
    .bind(parent.transaction_id)
    .execute(&mut *conn)
    .await?;
    Ok(created)
}

/// A decimal the way Rails prints a `BigDecimal`: no trailing zeros, at least one decimal.
fn ruby_decimal(value: Decimal) -> String {
    let text = value.normalize().to_string();
    if text.contains('.') {
        text
    } else {
        format!("{text}.0")
    }
}

/// The parts an unsplit removed, and the keys of their files to delete after the commit.
struct Removed {
    entry_ids: Vec<Uuid>,
    file_keys: Vec<String>,
}

/// `Entry#unsplit!`: removes the parts and includes the parent again.
async fn unsplit(conn: &mut PgConnection, parent: &Parent) -> Result<Removed, SplitError> {
    refuse_while_part_transferred(conn, parent.id).await?;
    let entry_ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM entries WHERE parent_entry_id = $1 ORDER BY created_at, id",
    )
    .bind(parent.id)
    .fetch_all(&mut *conn)
    .await?;
    let file_keys = delete_children(conn, parent.id).await?;
    sqlx::query("UPDATE entries SET excluded = FALSE, updated_at = $2 WHERE id = $1")
        .bind(parent.id)
        .bind(Utc::now().naive_utc())
        .execute(&mut *conn)
        .await?;
    Ok(Removed {
        entry_ids,
        file_keys,
    })
}

/// Locks the parts' transfers and then the parts (the order `Transfer#confirm!` and
/// `Transfer#destroy!` take them in), so a transfer created, confirmed or removed on a part at the
/// same time waits and the check sees it.
async fn refuse_while_part_transferred(
    conn: &mut PgConnection,
    parent_id: Uuid,
) -> Result<(), SplitError> {
    let part_ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT entryable_id FROM entries \
         WHERE parent_entry_id = $1 AND entryable_type = 'Transaction'",
    )
    .bind(parent_id)
    .fetch_all(&mut *conn)
    .await?;
    sqlx::query(
        "SELECT id FROM transfers \
         WHERE outflow_transaction_id = ANY($1) OR inflow_transaction_id = ANY($1) \
         ORDER BY id FOR UPDATE",
    )
    .bind(&part_ids)
    .fetch_all(&mut *conn)
    .await?;
    sqlx::query("SELECT id FROM transactions WHERE id = ANY($1) ORDER BY id FOR UPDATE")
        .bind(&part_ids)
        .fetch_all(&mut *conn)
        .await?;
    let confirmed: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM transfers WHERE status = 'confirmed' \
           AND (outflow_transaction_id = ANY($1) OR inflow_transaction_id = ANY($1)))",
    )
    .bind(&part_ids)
    .fetch_one(&mut *conn)
    .await?;
    if confirmed {
        return Err(SplitError::PartTransferred);
    }
    Ok(())
}

/// Destroys the parts the way `has_many :child_entries, dependent: :destroy` does: a pending
/// transfer suggestion goes with its leg, then the entry, its taggings, its files and its
/// transaction. Returns the keys of the files to delete after the commit.
async fn delete_children(
    conn: &mut PgConnection,
    parent_id: Uuid,
) -> Result<Vec<String>, SplitError> {
    let children: Vec<(Uuid, Uuid)> = sqlx::query_as(
        "SELECT id, entryable_id FROM entries \
         WHERE parent_entry_id = $1 AND entryable_type = 'Transaction' ORDER BY created_at, id",
    )
    .bind(parent_id)
    .fetch_all(&mut *conn)
    .await?;
    let mut keys = Vec::new();
    for (entry_id, transaction_id) in children {
        feat_transfers::model::destroy_for_deleted_leg(&mut *conn, transaction_id)
            .await
            .map_err(anyhow::Error::from)?;
        sqlx::query(
            "DELETE FROM rejected_transfers \
             WHERE inflow_transaction_id = $1 OR outflow_transaction_id = $1",
        )
        .bind(transaction_id)
        .execute(&mut *conn)
        .await?;
        sqlx::query("DELETE FROM entries WHERE id = $1")
            .bind(entry_id)
            .execute(&mut *conn)
            .await?;
        sqlx::query(
            "DELETE FROM taggings WHERE taggable_type = 'Transaction' AND taggable_id = $1",
        )
        .bind(transaction_id)
        .execute(&mut *conn)
        .await?;
        keys.extend(file_storage::purge_record(&mut *conn, "Transaction", transaction_id).await?);
        sqlx::query("DELETE FROM transactions WHERE id = $1")
            .bind(transaction_id)
            .execute(&mut *conn)
            .await?;
    }
    Ok(keys)
}
