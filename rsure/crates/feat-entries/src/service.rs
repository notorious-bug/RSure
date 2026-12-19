//! Entry service functions: every create, update and delete of a transaction or valuation.
//! Each one writes its rows, requests the account sync in the same database transaction and
//! fires `hooks::EntryChanged` once the write has committed.

use std::collections::BTreeSet;

use chrono::{NaiveDate, NaiveDateTime, Utc};
use kernel::AppState;
use kernel::hooks::{EntryChange, EntryChanged};
use kernel::models::TransactionKind;
use kernel::sync;
use rust_decimal::Decimal;
use serde_json::{Map, Value};
use sqlx::PgConnection;
use uuid::Uuid;

/// A rule of Sure's `Entry` validations the edit broke; the message is what the form shows.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct Invalid(pub String);

/// `Entry::SplitPartTransferredError`: a part of the split is a leg of a confirmed transfer.
#[derive(Debug, thiserror::Error)]
#[error("Remove the transfer on a split part before deleting the transaction")]
pub struct SplitPartTransferred;

/// `prevent_individual_child_deletion`: a part of a split goes only with its split.
#[derive(Debug, thiserror::Error)]
#[error("A part of a split cannot be deleted on its own; unsplit the transaction instead")]
pub struct SplitPartDeletion;

/// The direction of a manual transaction as the form shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Nature {
    Inflow,
    Outflow,
}

/// A manual transaction as the form submits it. `amount` is the positive figure the user typed.
#[derive(Debug, Clone)]
pub struct NewTransaction {
    pub account_id: Uuid,
    pub name: String,
    pub date: NaiveDate,
    pub amount: Decimal,
    pub nature: Nature,
    pub currency: String,
    pub kind: TransactionKind,
    pub category_id: Option<Uuid>,
    pub merchant_id: Option<Uuid>,
    pub notes: Option<String>,
    pub excluded: bool,
}

/// The stored amount: positive for outflows, negative for inflows (`entries.amount`).
pub fn signed_amount(amount: Decimal, nature: Nature) -> Decimal {
    match nature {
        Nature::Inflow => -amount,
        Nature::Outflow => amount,
    }
}

/// Creates a manual transaction and returns the entry id. Fails when the account does not
/// belong to `family_id`.
///
/// Like Sure's `transactions_controller#create`, the save locks the attributes it set and marks
/// the entry user modified.
pub async fn create_transaction(
    state: &AppState,
    family_id: Uuid,
    input: NewTransaction,
) -> anyhow::Result<Uuid> {
    create_transaction_with_tags(state, family_id, input, &[]).await
}

pub(crate) async fn create_transaction_with_tags(
    state: &AppState,
    family_id: Uuid,
    input: NewTransaction,
    tag_ids: &[Uuid],
) -> anyhow::Result<Uuid> {
    let now = Utc::now().naive_utc();
    let mut tx = state.db.begin().await?;

    let owned: Option<Uuid> =
        sqlx::query_scalar("SELECT id FROM accounts WHERE id = $1 AND family_id = $2")
            .bind(input.account_id)
            .bind(family_id)
            .fetch_optional(&mut *tx)
            .await?;
    anyhow::ensure!(
        owned.is_some(),
        "account {} is not in family {family_id}",
        input.account_id
    );

    // Sure's Rails `saved_changes` on create: a column counts when it holds a value other than
    // its default. `kind` defaults to "standard"; `excluded` defaults to false.
    let mut entry_changes = vec!["name", "date", "amount", "currency"];
    if input.notes.is_some() {
        entry_changes.push("notes");
    }
    if input.excluded {
        entry_changes.push("excluded");
    }
    let mut transaction_changes = Vec::new();
    if input.kind != TransactionKind::Standard {
        transaction_changes.push("kind");
    }
    if input.category_id.is_some() {
        transaction_changes.push("category_id");
    }
    if input.merchant_id.is_some() {
        transaction_changes.push("merchant_id");
    }

    let transaction_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO transactions (id, kind, category_id, merchant_id, locked_attributes, \
           created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $6)",
    )
    .bind(transaction_id)
    .bind(input.kind.to_string())
    .bind(input.category_id)
    .bind(input.merchant_id)
    .bind(lock_attributes(
        Value::Object(Map::new()),
        &transaction_changes,
        now,
    ))
    .bind(now)
    .execute(&mut *tx)
    .await?;

    let entry_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO entries (id, account_id, amount, currency, date, name, notes, excluded, \
           entryable_type, entryable_id, locked_attributes, user_modified, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'Transaction', $9, $10, TRUE, $11, $11)",
    )
    .bind(entry_id)
    .bind(input.account_id)
    .bind(signed_amount(input.amount, input.nature))
    .bind(&input.currency)
    .bind(input.date)
    .bind(&input.name)
    .bind(&input.notes)
    .bind(input.excluded)
    .bind(transaction_id)
    .bind(lock_attributes(
        Value::Object(Map::new()),
        &entry_changes,
        now,
    ))
    .bind(now)
    .execute(&mut *tx)
    .await?;

    if !tag_ids.is_empty() {
        replace_tags(&mut tx, family_id, transaction_id, tag_ids, now).await?;
    }

    sync::request_in(&mut tx, input.account_id, Some(input.date), now).await?;
    tx.commit().await?;

    publish(
        state,
        family_id,
        input.account_id,
        entry_id,
        EntryChange::Created,
        input.date,
    )
    .await;
    Ok(entry_id)
}

/// Replaces the fields of a manual transaction. `input.account_id` must be the entry's account.
///
/// Like Sure's `transactions_controller#update`, the save locks the attributes it changed and
/// marks the entry user modified. Attributes the edit left as they were keep their locks.
/// The sync covers the earlier of the old and the new date, so a moved entry resyncs both.
pub async fn update_transaction(
    state: &AppState,
    family_id: Uuid,
    entry_id: Uuid,
    input: NewTransaction,
) -> anyhow::Result<()> {
    update_transaction_with_tags(state, family_id, entry_id, input, None).await
}

pub(crate) async fn update_transaction_with_tags(
    state: &AppState,
    family_id: Uuid,
    entry_id: Uuid,
    input: NewTransaction,
    tag_ids: Option<&[Uuid]>,
) -> anyhow::Result<()> {
    let now = Utc::now().naive_utc();
    let mut tx = state.db.begin().await?;
    let stored = lock_transaction_entry(&mut tx, family_id, entry_id).await?;
    anyhow::ensure!(
        stored.account_id == input.account_id,
        "entry {entry_id} belongs to account {}, not {}",
        stored.account_id,
        input.account_id
    );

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
    let (old_kind, old_category_id, old_merchant_id, old_transaction_locks): (
        String,
        Option<Uuid>,
        Option<Uuid>,
        Value,
    ) = sqlx::query_as(
        "SELECT kind, category_id, merchant_id, locked_attributes FROM transactions WHERE id = $1",
    )
    .bind(stored.transaction_id)
    .fetch_one(&mut *tx)
    .await?;

    // `cannot_unexclude_split_parent` and `split_child_date_matches_parent`.
    let (split_parent, split_child_date): (bool, Option<NaiveDate>) = sqlx::query_as(
        "SELECT EXISTS (SELECT 1 FROM entries c WHERE c.parent_entry_id = e.id), p.date \
         FROM entries e LEFT JOIN entries p ON p.id = e.parent_entry_id WHERE e.id = $1",
    )
    .bind(entry_id)
    .fetch_one(&mut *tx)
    .await?;
    if split_parent && old_excluded && !input.excluded {
        return Err(
            Invalid("Excluded cannot be toggled off for a split transaction".into()).into(),
        );
    }
    if let Some(parent_date) = split_child_date
        && old_date != Some(input.date)
        && input.date != parent_date
    {
        return Err(Invalid(
            "Date must match the parent transaction date for split children".into(),
        )
        .into());
    }

    let amount = signed_amount(input.amount, input.nature);
    let entry_changes: Vec<&str> = [
        ("name", old_name != input.name),
        ("date", old_date != Some(input.date)),
        ("amount", old_amount != amount),
        (
            "currency",
            old_currency.as_deref() != Some(input.currency.as_str()),
        ),
        ("notes", old_notes != input.notes),
        ("excluded", old_excluded != input.excluded),
    ]
    .into_iter()
    .filter_map(|(attr, changed)| changed.then_some(attr))
    .collect();
    let transaction_changes: Vec<&str> = [
        ("kind", old_kind != input.kind.to_string()),
        ("category_id", old_category_id != input.category_id),
        ("merchant_id", old_merchant_id != input.merchant_id),
    ]
    .into_iter()
    .filter_map(|(attr, changed)| changed.then_some(attr))
    .collect();

    sqlx::query(
        "UPDATE entries SET amount = $2, currency = $3, date = $4, name = $5, notes = $6, \
           excluded = $7, user_modified = TRUE, locked_attributes = $8, updated_at = $9 \
         WHERE id = $1",
    )
    .bind(entry_id)
    .bind(amount)
    .bind(&input.currency)
    .bind(input.date)
    .bind(&input.name)
    .bind(&input.notes)
    .bind(input.excluded)
    .bind(lock_attributes(old_entry_locks, &entry_changes, now))
    .bind(now)
    .execute(&mut *tx)
    .await?;

    sqlx::query(
        "UPDATE transactions SET kind = $2, category_id = $3, merchant_id = $4, \
           locked_attributes = $5, updated_at = $6 WHERE id = $1",
    )
    .bind(stored.transaction_id)
    .bind(input.kind.to_string())
    .bind(input.category_id)
    .bind(input.merchant_id)
    .bind(lock_attributes(
        old_transaction_locks,
        &transaction_changes,
        now,
    ))
    .bind(now)
    .execute(&mut *tx)
    .await?;

    if let Some(tag_ids) = tag_ids {
        replace_tags(&mut tx, family_id, stored.transaction_id, tag_ids, now).await?;
    }

    let earliest = stored.date.min(input.date);
    sync::request_in(&mut tx, stored.account_id, Some(earliest), now).await?;
    tx.commit().await?;

    publish(
        state,
        family_id,
        stored.account_id,
        entry_id,
        EntryChange::Updated,
        input.date,
    )
    .await;
    Ok(())
}

/// Changes the taggings inside the same transaction as the entry. Hold the tag rows against
/// concurrent deletion because the Sure schema has no foreign key from taggings to tags.
async fn replace_tags(
    conn: &mut PgConnection,
    family_id: Uuid,
    transaction_id: Uuid,
    tag_ids: &[Uuid],
    now: NaiveDateTime,
) -> anyhow::Result<()> {
    let owned: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM tags WHERE family_id = $1 AND id = ANY($2) ORDER BY id FOR UPDATE",
    )
    .bind(family_id)
    .bind(tag_ids)
    .fetch_all(&mut *conn)
    .await?;
    if owned.len() != tag_ids.len() {
        return Err(TagNotFound.into());
    }
    sqlx::query(
        "DELETE FROM taggings WHERE taggable_type = 'Transaction' AND taggable_id = $1
           AND NOT (tag_id = ANY($2))",
    )
    .bind(transaction_id)
    .bind(&owned)
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        "INSERT INTO taggings (tag_id, taggable_type, taggable_id, created_at, updated_at)
         SELECT id, 'Transaction', $1, $2, $2 FROM unnest($3::uuid[]) AS id ON CONFLICT DO NOTHING",
    )
    .bind(transaction_id)
    .bind(now)
    .bind(&owned)
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        "UPDATE transactions SET locked_attributes = COALESCE(locked_attributes, '{}'::jsonb)
            || jsonb_build_object('tag_ids', $2::text), updated_at = $3 WHERE id = $1",
    )
    .bind(transaction_id)
    .bind(now.to_string())
    .bind(now)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

pub(crate) enum TagEdit {
    Replace(BTreeSet<Uuid>),
    Merge {
        selected: BTreeSet<Uuid>,
        previous: BTreeSet<Uuid>,
    },
    Toggle(Uuid),
}

pub(crate) async fn update_tags(
    state: &AppState,
    family_id: Uuid,
    entry_id: Uuid,
    edit: TagEdit,
) -> anyhow::Result<Option<Vec<Uuid>>> {
    let mut tx = state.db.begin().await?;
    let Some(stored) = find_transaction_entry(&mut tx, family_id, entry_id).await? else {
        return Ok(None);
    };
    let current: Vec<Uuid> = sqlx::query_scalar(
        "SELECT g.tag_id FROM taggings g JOIN tags ON tags.id = g.tag_id
         WHERE g.taggable_type = 'Transaction' AND g.taggable_id = $1 AND tags.family_id = $2",
    )
    .bind(stored.transaction_id)
    .bind(family_id)
    .fetch_all(&mut *tx)
    .await?;
    let mut tags: BTreeSet<_> = current.into_iter().collect();
    match edit {
        TagEdit::Replace(selected) => tags = selected,
        TagEdit::Merge { selected, previous } => {
            tags.retain(|tag| !previous.contains(tag) || selected.contains(tag));
            tags.extend(selected.difference(&previous));
        }
        TagEdit::Toggle(tag) => {
            if !tags.remove(&tag) {
                tags.insert(tag);
            }
        }
    }
    let tags: Vec<_> = tags.into_iter().collect();
    let now = Utc::now().naive_utc();
    replace_tags(&mut tx, family_id, stored.transaction_id, &tags, now).await?;
    sqlx::query("UPDATE entries SET user_modified = TRUE, updated_at = $2 WHERE id = $1")
        .bind(entry_id)
        .bind(now)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    publish(
        state,
        family_id,
        stored.account_id,
        entry_id,
        EntryChange::Updated,
        stored.date,
    )
    .await;
    Ok(Some(tags))
}

/// Deletes a manual transaction together with its entry, and requests a sync from its date.
pub async fn delete_transaction(
    state: &AppState,
    family_id: Uuid,
    entry_id: Uuid,
) -> anyhow::Result<()> {
    let now = Utc::now().naive_utc();
    let mut tx = state.db.begin().await?;
    let stored = lock_transaction_entry(&mut tx, family_id, entry_id).await?;

    // `prevent_individual_child_deletion`.
    let split_part: bool =
        sqlx::query_scalar("SELECT parent_entry_id IS NOT NULL FROM entries WHERE id = $1")
            .bind(entry_id)
            .fetch_one(&mut *tx)
            .await?;
    if split_part {
        return Err(SplitPartDeletion.into());
    }
    // `has_many :child_entries, dependent: :destroy`, refused while a part is a confirmed transfer.
    let mut file_keys = match feat_splits::service::delete_parts_of(&mut tx, entry_id).await {
        Ok(keys) => keys,
        Err(feat_splits::service::SplitError::PartTransferred) => {
            return Err(SplitPartTransferred.into());
        }
        Err(error) => return Err(error.into()),
    };

    // Sure's `has_one :transfer_as_inflow/outflow, dependent: :destroy`: the transfer goes with
    // the leg and the surviving leg gets its standalone kind back.
    feat_transfers::model::destroy_for_deleted_leg(&mut tx, stored.transaction_id).await?;
    // `has_one :rejected_transfer_as_inflow/outflow, dependent: :destroy`.
    sqlx::query(
        "DELETE FROM rejected_transfers WHERE inflow_transaction_id = $1 OR outflow_transaction_id = $1",
    )
    .bind(stored.transaction_id)
    .execute(&mut *tx)
    .await?;

    sqlx::query("DELETE FROM entries WHERE id = $1")
        .bind(entry_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM taggings WHERE taggable_type = 'Transaction' AND taggable_id = $1")
        .bind(stored.transaction_id)
        .execute(&mut *tx)
        .await?;
    // `has_many_attached :attachments`, purged with the record.
    file_keys
        .extend(file_storage::purge_record(&mut tx, "Transaction", stored.transaction_id).await?);
    sqlx::query("DELETE FROM transactions WHERE id = $1")
        .bind(stored.transaction_id)
        .execute(&mut *tx)
        .await?;

    sync::request_in(&mut tx, stored.account_id, Some(stored.date), now).await?;
    tx.commit().await?;
    feat_splits::service::delete_files(state, &file_keys).await;

    publish(
        state,
        family_id,
        stored.account_id,
        entry_id,
        EntryChange::Deleted,
        stored.date,
    )
    .await;
    Ok(())
}

/// A bulk edit from the transactions index. `None` leaves that field as it is.
#[derive(Debug, Default, Clone)]
pub struct BulkChanges {
    pub category_id: Option<Uuid>,
    pub merchant_id: Option<Uuid>,
    pub notes: Option<String>,
    pub name: Option<String>,
    pub date: Option<NaiveDate>,
    pub tag_ids: Option<Vec<Uuid>>,
    /// `unreconciled`, `cleared` or `reconciled`. Applies to manual accounts only.
    pub reconciled_status: Option<String>,
}

impl BulkChanges {
    fn is_empty(&self) -> bool {
        self.category_id.is_none()
            && self.merchant_id.is_none()
            && self.reconciled_status.is_none()
            && self.notes.is_none()
            && self.name.is_none()
            && self.date.is_none()
            && self.tag_ids.is_none()
    }
}

/// The ids among `entry_ids` that are transactions of `family_id`. Anything else is dropped, so
/// a batch can never reach another family's rows.
async fn family_transaction_ids(
    state: &AppState,
    family_id: Uuid,
    entry_ids: &[Uuid],
) -> anyhow::Result<Vec<Uuid>> {
    Ok(sqlx::query_scalar(
        "SELECT e.id FROM entries e \
         JOIN accounts a ON a.id = e.account_id \
         WHERE e.id = ANY($1) AND a.family_id = $2 AND e.entryable_type = 'Transaction'
         ORDER BY e.id",
    )
    .bind(entry_ids)
    .bind(family_id)
    .fetch_all(&state.db)
    .await?)
}

/// Like [`family_transaction_ids`], without the parts of a split (`where(parent_entry_id: nil)`).
async fn family_root_transaction_ids(
    state: &AppState,
    family_id: Uuid,
    entry_ids: &[Uuid],
) -> anyhow::Result<Vec<Uuid>> {
    Ok(sqlx::query_scalar(
        "SELECT e.id FROM entries e \
         JOIN accounts a ON a.id = e.account_id \
         WHERE e.id = ANY($1) AND a.family_id = $2 AND e.entryable_type = 'Transaction' \
           AND e.parent_entry_id IS NULL
         ORDER BY e.id",
    )
    .bind(entry_ids)
    .bind(family_id)
    .fetch_all(&state.db)
    .await?)
}

/// Applies `changes` to every transaction of the family in `entry_ids`, in one database
/// transaction. Returns how many were updated.
pub async fn bulk_update_transactions(
    state: &AppState,
    family_id: Uuid,
    entry_ids: &[Uuid],
    changes: &BulkChanges,
) -> anyhow::Result<usize> {
    let ids = family_transaction_ids(state, family_id, entry_ids).await?;
    if ids.is_empty() || changes.is_empty() {
        return Ok(0);
    }

    let now = Utc::now().naive_utc();
    let mut tx = state.db.begin().await?;
    let mut changed = Vec::with_capacity(ids.len());
    for entry_id in ids {
        let stored = lock_transaction_entry(&mut tx, family_id, entry_id).await?;
        if let Some(tag_ids) = &changes.tag_ids {
            replace_tags(&mut tx, family_id, stored.transaction_id, tag_ids, now).await?;
        }
        if changes.category_id.is_some() || changes.merchant_id.is_some() {
            sqlx::query(
                "UPDATE transactions \
                 SET category_id = COALESCE($2, category_id), merchant_id = COALESCE($3, merchant_id) \
                 WHERE id = $1",
            )
            .bind(stored.transaction_id)
            .bind(changes.category_id)
            .bind(changes.merchant_id)
            .execute(&mut *tx)
            .await?;
        }
        if let Some(notes) = &changes.notes {
            sqlx::query("UPDATE entries SET notes = $2 WHERE id = $1")
                .bind(entry_id)
                .bind(notes)
                .execute(&mut *tx)
                .await?;
        }
        if let Some(name) = &changes.name {
            sqlx::query("UPDATE entries SET name = $2 WHERE id = $1")
                .bind(entry_id)
                .bind(name)
                .execute(&mut *tx)
                .await?;
        }
        if let Some(status) = &changes.reconciled_status {
            // Sure's bulk update: reconciliation is only for manual accounts. A synced account's
            // entries keep their status, so the row matches nothing here.
            sqlx::query(
                "UPDATE entries SET reconciled_status = $2 WHERE id = $1 \
                 AND account_id IN (SELECT a.id FROM accounts a \
                     WHERE a.plaid_account_id IS NULL AND a.simplefin_account_id IS NULL \
                     AND NOT EXISTS (SELECT 1 FROM account_providers ap WHERE ap.account_id = a.id))",
            )
            .bind(entry_id)
            .bind(status)
            .execute(&mut *tx)
            .await?;
        }
        // A moved date syncs from the earlier of the old and new dates, as Sure's bulk update.
        let earliest = changes
            .date
            .map_or(stored.date, |date| date.min(stored.date));
        if let Some(date) = changes.date {
            sqlx::query("UPDATE entries SET date = $2 WHERE id = $1")
                .bind(entry_id)
                .bind(date)
                .execute(&mut *tx)
                .await?;
        }
        sync::request_in(&mut tx, stored.account_id, Some(earliest), now).await?;
        changed.push((entry_id, stored, earliest));
    }
    tx.commit().await?;

    let count = changed.len();
    for (entry_id, stored, earliest) in changed {
        publish(
            state,
            family_id,
            stored.account_id,
            entry_id,
            EntryChange::Updated,
            earliest,
        )
        .await;
    }
    Ok(count)
}

/// Deletes every transaction of the family in `entry_ids`. Returns how many were deleted.
pub async fn bulk_delete_transactions(
    state: &AppState,
    family_id: Uuid,
    entry_ids: &[Uuid],
) -> anyhow::Result<usize> {
    Ok(bulk_delete_keeping_transferred(state, family_id, entry_ids)
        .await?
        .deleted)
}

/// What a bulk delete did: the transactions it deleted, and the split ones it kept because a part
/// is a leg of a confirmed transfer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BulkDeleted {
    pub deleted: usize,
    pub kept: usize,
}

/// Sure's `Transactions::BulkDeletionsController#create`: split parts are left out (they go with
/// their parent), and a split with a transferred part is kept and counted.
pub async fn bulk_delete_keeping_transferred(
    state: &AppState,
    family_id: Uuid,
    entry_ids: &[Uuid],
) -> anyhow::Result<BulkDeleted> {
    let ids = family_root_transaction_ids(state, family_id, entry_ids).await?;
    let mut result = BulkDeleted {
        deleted: 0,
        kept: 0,
    };
    for entry_id in ids {
        match delete_transaction(state, family_id, entry_id).await {
            Ok(()) => result.deleted += 1,
            Err(error) if error.is::<SplitPartTransferred>() => result.kept += 1,
            Err(error) => return Err(error),
        }
    }
    Ok(result)
}

/// A balance update: the account's balance on `date`.
#[derive(Debug, Clone)]
pub struct NewValuation {
    pub account_id: Uuid,
    pub date: NaiveDate,
    pub amount: Decimal,
    pub currency: String,
}

/// The persisted English name of a reconciliation valuation, which depends on the account's type
/// (Sure's `Valuation::Name#recon_name`). The display text is looked up through the translation
/// key of the same name (`valuations.names.*`).
pub fn reconciliation_name(accountable_type: Option<&str>) -> &'static str {
    match accountable_type {
        Some("Property" | "Investment" | "Vehicle" | "Crypto" | "OtherAsset") => {
            "Manual value update"
        }
        Some("Loan") => "Manual principal update",
        _ => "Manual balance update",
    }
}

/// The account already has a valuation on the date. Sure's entry validation is a uniqueness check
/// on the date, scoped to the account and the entry type, and its message reads the same.
#[derive(Debug)]
pub struct DateTaken;

impl std::fmt::Display for DateTaken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Date has already been taken")
    }
}

impl std::error::Error for DateTaken {}

/// A tag id that is not one of the family's tags, or was deleted meanwhile. Sure's tag lookup
/// through the family raises `RecordNotFound`, which is a 404.
#[derive(Debug)]
pub struct TagNotFound;

impl std::fmt::Display for TagNotFound {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Tag not found")
    }
}

impl std::error::Error for TagNotFound {}

/// Creates a reconciliation valuation and returns the entry id. An account can hold one valuation
/// per date (Sure's entry validation). The amount is the balance itself, not a flow, so it is
/// stored as given. A second valuation on the same date fails with `DateTaken`.
pub async fn create_valuation(
    state: &AppState,
    family_id: Uuid,
    input: NewValuation,
) -> anyhow::Result<Uuid> {
    let now = Utc::now().naive_utc();
    let mut tx = state.db.begin().await?;

    let owner: Option<Option<String>> = sqlx::query_scalar(
        "SELECT accountable_type FROM accounts WHERE id = $1 AND family_id = $2 FOR UPDATE",
    )
    .bind(input.account_id)
    .bind(family_id)
    .fetch_optional(&mut *tx)
    .await?;
    let accountable_type = owner.ok_or_else(|| {
        anyhow::anyhow!("account {} is not in family {family_id}", input.account_id)
    })?;

    let taken: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM entries WHERE account_id = $1 AND date = $2 AND entryable_type = 'Valuation'",
    )
    .bind(input.account_id)
    .bind(input.date)
    .fetch_optional(&mut *tx)
    .await?;
    if taken.is_some() {
        return Err(DateTaken.into());
    }

    let valuation_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO valuations (id, kind, locked_attributes, created_at, updated_at) \
         VALUES ($1, 'reconciliation', '{}', $2, $2)",
    )
    .bind(valuation_id)
    .bind(now)
    .execute(&mut *tx)
    .await?;

    let entry_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO entries (id, account_id, amount, currency, date, name, excluded, \
           entryable_type, entryable_id, locked_attributes, user_modified, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, FALSE, 'Valuation', $7, '{}', FALSE, $8, $8)",
    )
    .bind(entry_id)
    .bind(input.account_id)
    .bind(input.amount)
    .bind(&input.currency)
    .bind(input.date)
    .bind(reconciliation_name(accountable_type.as_deref()))
    .bind(valuation_id)
    .bind(now)
    .execute(&mut *tx)
    .await?;

    sync::request_in(&mut tx, input.account_id, Some(input.date), now).await?;
    tx.commit().await?;

    publish(
        state,
        family_id,
        input.account_id,
        entry_id,
        EntryChange::Created,
        input.date,
    )
    .await;
    Ok(entry_id)
}

/// Sure's `lock_saved_attributes!`: each attribute the save changed gets a lock timestamp, and
/// the locks already on the row stay.
fn lock_attributes(existing: Value, changed: &[&str], at: NaiveDateTime) -> Value {
    let mut locks = match existing {
        Value::Object(map) => map,
        _ => Map::new(),
    };
    for attr in changed {
        locks.insert((*attr).to_string(), Value::String(at.to_string()));
    }
    Value::Object(locks)
}

/// The fields of a stored transaction entry that the service functions need.
struct StoredEntry {
    account_id: Uuid,
    transaction_id: Uuid,
    date: NaiveDate,
}

/// Locks the entry row (`FOR UPDATE`) and returns it, but only when it is a transaction of
/// `family_id`. Another family's entry is reported as not found.
async fn lock_transaction_entry(
    conn: &mut PgConnection,
    family_id: Uuid,
    entry_id: Uuid,
) -> anyhow::Result<StoredEntry> {
    find_transaction_entry(conn, family_id, entry_id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("no transaction entry {entry_id} in family {family_id}"))
}

async fn find_transaction_entry(
    conn: &mut PgConnection,
    family_id: Uuid,
    entry_id: Uuid,
) -> anyhow::Result<Option<StoredEntry>> {
    let row: Option<(Uuid, Option<Uuid>, Option<NaiveDate>)> = sqlx::query_as(
        "SELECT e.account_id, e.entryable_id, e.date FROM entries e \
         JOIN accounts a ON a.id = e.account_id \
         WHERE e.id = $1 AND a.family_id = $2 AND e.entryable_type = 'Transaction' \
         FOR UPDATE OF e",
    )
    .bind(entry_id)
    .bind(family_id)
    .fetch_optional(&mut *conn)
    .await?;
    let Some((account_id, transaction_id, date)) = row else {
        return Ok(None);
    };
    Ok(Some(StoredEntry {
        account_id,
        transaction_id: transaction_id
            .ok_or_else(|| anyhow::anyhow!("entry {entry_id} has no transaction"))?,
        date: date.ok_or_else(|| anyhow::anyhow!("entry {entry_id} has no date"))?,
    }))
}

/// Moves a valuation and changes its amount while preserving its type. Sync from the older
/// date so the balance engine rebuilds both the removed and the new balance anchor.
pub(crate) async fn update_valuation(
    state: &AppState,
    family_id: Uuid,
    entry_id: Uuid,
    date: NaiveDate,
    amount: Decimal,
    notes: Option<Option<String>>,
) -> anyhow::Result<Option<Uuid>> {
    let mut tx = state.db.begin().await?;
    let previous: Option<(Uuid, NaiveDate, String, Option<String>, String)> = sqlx::query_as(
        "SELECT a.id, e.date, a.currency, a.accountable_type, v.kind FROM entries e
         JOIN accounts a ON a.id = e.account_id
         JOIN valuations v ON v.id = e.entryable_id
         WHERE e.id = $1 AND e.entryable_type = 'Valuation' AND a.family_id = $2
         FOR UPDATE OF a, e",
    )
    .bind(entry_id)
    .bind(family_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((account_id, previous_date, currency, kind, valuation_kind)) = previous else {
        return Ok(None);
    };
    if date != previous_date {
        let taken: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM entries WHERE account_id = $1 AND date = $2
                            AND entryable_type = 'Valuation' AND id <> $3)",
        )
        .bind(account_id)
        .bind(date)
        .bind(entry_id)
        .fetch_one(&mut *tx)
        .await?;
        if taken {
            return Err(DateTaken.into());
        }
    }

    let name = (valuation_kind == "reconciliation").then(|| reconciliation_name(kind.as_deref()));
    let now = Utc::now().naive_utc();
    sqlx::query(
        "UPDATE entries SET date = $2, amount = $3, currency = $4, name = COALESCE($5, name),
             notes = CASE WHEN $6 THEN $7 ELSE notes END, user_modified = TRUE,
             locked_attributes = COALESCE(locked_attributes, '{}'::jsonb)
                 || jsonb_build_object('date', $8::text, 'amount', $8::text),
             updated_at = $8 WHERE id = $1",
    )
    .bind(entry_id)
    .bind(date)
    .bind(amount)
    .bind(currency)
    .bind(name)
    .bind(notes.is_some())
    .bind(notes.flatten())
    .bind(now)
    .execute(&mut *tx)
    .await?;
    kernel::sync::request_in(&mut tx, account_id, Some(date.min(previous_date)), now).await?;
    tx.commit().await?;
    publish(
        state,
        family_id,
        account_id,
        entry_id,
        EntryChange::Updated,
        date,
    )
    .await;
    Ok(Some(account_id))
}

/// Sets the notes of a valuation of `family_id`: `Some(None)` clears them, and `None` leaves them
/// alone. Notes do not move balances, so no sync is requested. Returns the account of the
/// valuation, or `None` when `entry_id` is not one of the family's valuations.
pub async fn update_valuation_notes(
    state: &AppState,
    family_id: Uuid,
    entry_id: Uuid,
    notes: Option<Option<String>>,
) -> anyhow::Result<Option<Uuid>> {
    let row: Option<(Uuid, NaiveDate)> = sqlx::query_as(
        "SELECT e.account_id, e.date FROM entries e \
         JOIN accounts a ON a.id = e.account_id \
         WHERE e.id = $1 AND a.family_id = $2 AND e.entryable_type = 'Valuation'",
    )
    .bind(entry_id)
    .bind(family_id)
    .fetch_optional(&state.db)
    .await?;
    let Some((account_id, date)) = row else {
        return Ok(None);
    };

    let Some(notes) = notes else {
        return Ok(Some(account_id));
    };
    sqlx::query("UPDATE entries SET notes = $2 WHERE id = $1")
        .bind(entry_id)
        .bind(notes)
        .execute(&state.db)
        .await?;
    publish(
        state,
        family_id,
        account_id,
        entry_id,
        EntryChange::Updated,
        date,
    )
    .await;
    Ok(Some(account_id))
}

/// Deletes a valuation of `family_id` and requests a sync of its account from its date. Returns
/// the account, or `None` when `entry_id` is not one of the family's valuations.
pub async fn delete_valuation(
    state: &AppState,
    family_id: Uuid,
    entry_id: Uuid,
) -> anyhow::Result<Option<Uuid>> {
    let now = Utc::now().naive_utc();
    let mut tx = state.db.begin().await?;
    let row: Option<(Uuid, NaiveDate)> = sqlx::query_as(
        "SELECT e.account_id, e.date FROM entries e \
         JOIN accounts a ON a.id = e.account_id \
         WHERE e.id = $1 AND a.family_id = $2 AND e.entryable_type = 'Valuation' \
         FOR UPDATE OF e",
    )
    .bind(entry_id)
    .bind(family_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((account_id, date)) = row else {
        return Ok(None);
    };

    sqlx::query("DELETE FROM entries WHERE id = $1")
        .bind(entry_id)
        .execute(&mut *tx)
        .await?;
    sync::request_in(&mut tx, account_id, Some(date), now).await?;
    tx.commit().await?;

    publish(
        state,
        family_id,
        account_id,
        entry_id,
        EntryChange::Deleted,
        date,
    )
    .await;
    Ok(Some(account_id))
}

/// Fires `EntryChanged` after a commit. Hook failures are logged, not returned: the write has
/// already happened.
async fn publish(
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
