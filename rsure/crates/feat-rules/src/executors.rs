//! The action executors of a transaction rule (Sure's `Rule::ActionExecutor::*` and the action
//! half of `Rule::Registry::TransactionResource`).
//!
//! Every executor works on the transaction ids a rule matched when its turn started. Each change
//! goes through [`enrich`], which is Sure's `Enrichable#enrich_attribute`: it skips an attribute
//! the person locked (unless the run ignores locks), skips a value that is already set, writes
//! the change and records a `data_enrichments` row with the source `rule`.

use chrono::NaiveDateTime;
use kernel::db::Db;
use kernel::models::TransferStatus;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use sqlx::{PgConnection, Postgres, Transaction as SqlxTransaction};
use ui::i18n::t;
use uuid::Uuid;

use crate::filters;
use crate::model::Action;

/// `Transaction::ACTIVITY_LABELS`.
pub const ACTIVITY_LABELS: [&str; 13] = [
    "Buy",
    "Sell",
    "Sweep In",
    "Sweep Out",
    "Dividend",
    "Reinvestment",
    "Interest",
    "Fee",
    "Transfer",
    "Contribution",
    "Withdrawal",
    "Exchange",
    "Other",
];

/// `Entry::AUTO_EXCLUDED_PENDING_KEY`.
const AUTO_EXCLUDED_PENDING_KEY: &str = "auto_excluded_stale_pending";

/// `ACTION_EXECUTOR_CLASSES`, in the order the form lists them.
pub const ACTION_KEYS: [&str; 15] = [
    "set_transaction_category",
    "set_transaction_tags",
    "set_transaction_merchant",
    "set_transaction_name",
    "set_transaction_notes",
    "append_transaction_notes",
    "set_investment_activity_label",
    "exclude_transaction",
    "set_as_transfer_or_payment",
    "split_transaction",
    "send_email_notification",
    "fill_similar_merchants",
    "bayes_categorize",
    "auto_categorize",
    "auto_detect_merchants",
];

/// The action types that are valid but do nothing here: AI and classifier actions, the email
/// notification (needs WS-40) and the split (needs WS-45). A copied Sure database may hold them.
pub const INERT_KEYS: [&str; 6] = [
    "split_transaction",
    "send_email_notification",
    "fill_similar_merchants",
    "bayes_categorize",
    "auto_categorize",
    "auto_detect_merchants",
];

/// What a run needs from its caller.
#[derive(Clone, Copy)]
pub struct Ctx<'a> {
    pub db: &'a Db,
    pub family_id: Uuid,
    /// The timestamp written to `updated_at` and the enrichment rows.
    pub now: NaiveDateTime,
}

/// The input of an executor's value field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecutorType {
    Select,
    MultiSelect,
    Function,
    Text,
    Split,
}

impl ExecutorType {
    pub fn as_str(self) -> &'static str {
        match self {
            ExecutorType::Select => "select",
            ExecutorType::MultiSelect => "multi_select",
            ExecutorType::Function => "function",
            ExecutorType::Text => "text",
            ExecutorType::Split => "split",
        }
    }
}

/// One of Sure's executors, by its key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Executor(pub &'static str);

/// `registry.get_executor!(key)`: `None` for an action type no executor knows.
pub fn executor_for(action_type: &str) -> Option<Executor> {
    ACTION_KEYS
        .iter()
        .find(|key| **key == action_type)
        .map(|key| Executor(key))
}

fn humanize(key: &str) -> String {
    let text = key.replace('_', " ");
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

impl Executor {
    pub fn key(self) -> &'static str {
        self.0
    }

    pub fn inert(self) -> bool {
        INERT_KEYS.contains(&self.0)
    }

    pub fn label(self) -> String {
        match self.0 {
            "set_transaction_notes" => t("rules.action_executors.set_transaction_notes"),
            "append_transaction_notes" => t("rules.action_executors.append_transaction_notes"),
            "exclude_transaction" => "Exclude from budgeting and reports".to_string(),
            "set_investment_activity_label" => "Set investment activity label".to_string(),
            "send_email_notification" => "Send email notification".to_string(),
            "fill_similar_merchants" => {
                "Fill missing merchants from similar transactions (no AI)".to_string()
            }
            "bayes_categorize" => "Categorize with the classifier (no AI)".to_string(),
            "auto_categorize" => "Auto-categorize transactions with AI".to_string(),
            "auto_detect_merchants" => "Auto-detect merchants".to_string(),
            key => humanize(key),
        }
    }

    pub fn kind(self) -> ExecutorType {
        match self.0 {
            "set_transaction_category"
            | "set_transaction_merchant"
            | "set_investment_activity_label"
            | "set_as_transfer_or_payment" => ExecutorType::Select,
            "set_transaction_tags" => ExecutorType::MultiSelect,
            "set_transaction_name" | "set_transaction_notes" | "append_transaction_notes" => {
                ExecutorType::Text
            }
            "split_transaction" => ExecutorType::Split,
            _ => ExecutorType::Function,
        }
    }

    /// Attributes this action sets. When several rules set the same attribute on a transaction,
    /// the rule highest in the list wins, so an action skips transactions a rule above claimed.
    pub fn claimed_attributes(self) -> &'static [&'static str] {
        match self.0 {
            "set_transaction_category" => &["category_id"],
            "set_transaction_merchant" => &["merchant_id"],
            "set_transaction_name" => &["name"],
            "set_transaction_notes" => &["notes"],
            "append_transaction_notes" => &["appended_notes"],
            "set_investment_activity_label" => &["investment_activity_label"],
            "exclude_transaction" => &["excluded"],
            "set_as_transfer_or_payment" => &["transfer"],
            _ => &[],
        }
    }

    /// Attributes whose claims keep this action away from a transaction.
    pub fn blocking_attributes(self) -> &'static [&'static str] {
        match self.0 {
            // A line appended by a rule above must not be overwritten.
            "set_transaction_notes" => &["notes", "appended_notes"],
            "append_transaction_notes" => &["notes"],
            _ => self.claimed_attributes(),
        }
    }

    /// Whether matching this action keeps rules further down from setting its claimed attributes.
    pub fn reserves_claimed_attributes(self) -> bool {
        !self.inert()
    }

    /// Whether this action can change anything with the given value. One that cannot (its
    /// category was deleted) claims nothing, so it does not keep the rules below from the field.
    pub async fn actionable(self, ctx: Ctx<'_>, value: Option<&str>) -> sqlx::Result<bool> {
        let value = value.unwrap_or_default();
        Ok(match self.0 {
            "set_transaction_category" => find_category(ctx, value).await?.is_some(),
            "set_transaction_merchant" => assignable_merchant(ctx, value).await?.is_some(),
            "set_transaction_name" => !value.is_empty(),
            "set_transaction_notes" | "append_transaction_notes" => !value.trim().is_empty(),
            "set_investment_activity_label" => ACTIVITY_LABELS.contains(&value),
            "set_as_transfer_or_payment" => find_account(ctx, value).await?.is_some(),
            _ => true,
        })
    }

    /// The select options of the value field, `(label, value)`; `None` for a text or function
    /// action.
    pub async fn options(
        self,
        db: &Db,
        family_id: Uuid,
    ) -> sqlx::Result<Option<Vec<(String, String)>>> {
        Ok(match self.0 {
            "set_transaction_category" => Some(filters::categories(db, family_id).await?),
            "set_transaction_tags" => Some(filters::tags(db, family_id).await?),
            "set_transaction_merchant" => Some(filters::merchants(db, family_id).await?),
            "set_investment_activity_label" => Some(
                ACTIVITY_LABELS
                    .iter()
                    .map(|label| ((*label).to_string(), (*label).to_string()))
                    .collect(),
            ),
            "set_as_transfer_or_payment" => Some(filters::accounts(db, family_id).await?),
            _ => None,
        })
    }

    /// The option for a saved merchant the options leave out, so editing the rule keeps the value
    /// instead of silently switching to the first option.
    pub async fn option_for(
        self,
        db: &Db,
        family_id: Uuid,
        value: &str,
    ) -> sqlx::Result<Option<(String, String)>> {
        if self.0 != "set_transaction_merchant" || value.is_empty() {
            return Ok(None);
        }
        let ctx = Ctx {
            db,
            family_id,
            now: NaiveDateTime::default(),
        };
        let label = if assignable_merchant(ctx, value).await?.is_some() {
            t("rule.actions.set_transaction_merchant.not_accessible")
        } else if let Some(name) = unlinked_merchant_name(db, family_id, value).await? {
            kernel::i18n::t_with(
                "rule.actions.set_transaction_merchant.unassigned",
                &[("name", &name)],
            )
        } else {
            t("rule.actions.set_transaction_merchant.unavailable")
        };
        Ok(Some((label, value.to_string())))
    }

    /// Runs the action on `ids` and returns how many transactions it changed.
    pub async fn execute(
        self,
        ctx: Ctx<'_>,
        ids: &[Uuid],
        action: &Action,
        ignore_attribute_locks: bool,
    ) -> sqlx::Result<i32> {
        let value = action.value.as_deref().unwrap_or_default();
        let locks = ignore_attribute_locks;
        match self.0 {
            "set_transaction_category" => set_category(ctx, ids, value, locks).await,
            "set_transaction_tags" => set_tags(ctx, ids, &action.values(), locks).await,
            "set_transaction_merchant" => set_merchant(ctx, ids, value, locks).await,
            "set_transaction_name" => set_name(ctx, ids, value, locks).await,
            "set_transaction_notes" => set_notes(ctx, ids, value, locks).await,
            "append_transaction_notes" => append_notes(ctx, ids, value, locks).await,
            "set_investment_activity_label" => set_activity_label(ctx, ids, value, locks).await,
            "exclude_transaction" => exclude(ctx, ids, locks).await,
            "set_as_transfer_or_payment" => set_transfer(ctx, ids, value).await,
            // Inert actions change nothing, as Sure's AI actions do without a provider.
            _ => Ok(0),
        }
    }
}

async fn unlinked_merchant_name(
    db: &Db,
    family_id: Uuid,
    value: &str,
) -> sqlx::Result<Option<String>> {
    let Ok(id) = Uuid::parse_str(value) else {
        return Ok(None);
    };
    sqlx::query_scalar(
        "SELECT m.name FROM family_merchant_associations fma \
         JOIN merchants m ON m.id = fma.merchant_id \
         WHERE fma.family_id = $1 AND fma.merchant_id = $2 LIMIT 1",
    )
    .bind(family_id)
    .bind(id)
    .fetch_optional(db)
    .await
}

async fn find_category(ctx: Ctx<'_>, value: &str) -> sqlx::Result<Option<Uuid>> {
    let Ok(id) = Uuid::parse_str(value) else {
        return Ok(None);
    };
    sqlx::query_scalar("SELECT id FROM categories WHERE id = $1 AND family_id = $2")
        .bind(id)
        .bind(ctx.family_id)
        .fetch_optional(ctx.db)
        .await
}

async fn find_account(ctx: Ctx<'_>, value: &str) -> sqlx::Result<Option<Uuid>> {
    let Ok(id) = Uuid::parse_str(value) else {
        return Ok(None);
    };
    sqlx::query_scalar("SELECT id FROM accounts WHERE id = $1 AND family_id = $2")
        .bind(id)
        .bind(ctx.family_id)
        .fetch_optional(ctx.db)
        .await
}

/// A merchant of the family, or a provider merchant that is still on one of its transactions.
/// Rules run in the background without a user, so this checks the whole family.
async fn assignable_merchant(ctx: Ctx<'_>, value: &str) -> sqlx::Result<Option<(Uuid, bool)>> {
    let Ok(id) = Uuid::parse_str(value) else {
        return Ok(None);
    };
    let row: Option<(Uuid, Option<String>)> = sqlx::query_as(
        "SELECT m.id, m.type FROM merchants m WHERE m.id = $1 AND (m.family_id = $2 OR ( \
           m.type = 'ProviderMerchant' AND EXISTS ( \
             SELECT 1 FROM transactions t \
             JOIN entries e ON e.entryable_type = 'Transaction' AND e.entryable_id = t.id \
             JOIN accounts a ON a.id = e.account_id \
             WHERE a.family_id = $2 AND t.merchant_id = m.id)))",
    )
    .bind(id)
    .bind(ctx.family_id)
    .fetch_optional(ctx.db)
    .await?;
    Ok(row.map(|(id, kind)| (id, kind.as_deref() == Some("ProviderMerchant"))))
}

/// `locked?(attr)`: the attribute has a lock timestamp.
fn locked(locked_attributes: &Option<Value>, attribute: &str) -> bool {
    locked_attributes
        .as_ref()
        .and_then(|value| value.get(attribute))
        .is_some_and(|value| match value {
            Value::Null => false,
            Value::String(text) => !text.trim().is_empty(),
            Value::Array(items) => !items.is_empty(),
            Value::Object(map) => !map.is_empty(),
            Value::Bool(flag) => *flag,
            Value::Number(_) => true,
        })
}

/// The ids of `ids` whose `attribute` is not locked: `scope.enrichable(attribute)`. A row whose
/// `locked_attributes` is NULL drops out, as it does in Sure's `NOT (locked_attributes ?| …)`.
async fn unlocked_transactions(
    db: &Db,
    ids: &[Uuid],
    attribute: &str,
    ignore_locks: bool,
) -> sqlx::Result<Vec<Uuid>> {
    if ignore_locks {
        return Ok(ids.to_vec());
    }
    sqlx::query_scalar(
        "SELECT id FROM transactions WHERE id = ANY($1) \
         AND NOT (locked_attributes ?| array[$2]) ORDER BY created_at, id",
    )
    .bind(ids)
    .bind(attribute)
    .fetch_all(db)
    .await
}

/// The entries of the transactions in `ids` whose `attribute` is not locked, as
/// `(entry id, transaction id)`.
async fn unlocked_entries(
    db: &Db,
    ids: &[Uuid],
    attribute: &str,
    ignore_locks: bool,
) -> sqlx::Result<Vec<(Uuid, Uuid)>> {
    let sql = if ignore_locks {
        "SELECT e.id, e.entryable_id FROM entries e \
         WHERE e.entryable_type = 'Transaction' AND e.entryable_id = ANY($1) \
         AND $2::text IS NOT NULL ORDER BY e.created_at, e.id"
    } else {
        "SELECT e.id, e.entryable_id FROM entries e \
         WHERE e.entryable_type = 'Transaction' AND e.entryable_id = ANY($1) \
         AND NOT (e.locked_attributes ? $2) ORDER BY e.created_at, e.id"
    };
    sqlx::query_as(sql)
        .bind(ids)
        .bind(attribute)
        .fetch_all(db)
        .await
}

/// `DataEnrichment.find_or_create_by(...)` then set the value and an empty metadata.
async fn log_enrichment(
    conn: &mut PgConnection,
    enrichable_type: &str,
    enrichable_id: Uuid,
    attribute: &str,
    value: Value,
    now: NaiveDateTime,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO data_enrichments \
         (enrichable_type, enrichable_id, attribute_name, value, source, metadata, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, 'rule', '{}', $5, $5) \
         ON CONFLICT (enrichable_id, enrichable_type, source, attribute_name) \
         DO UPDATE SET value = EXCLUDED.value, metadata = '{}', updated_at = EXCLUDED.updated_at",
    )
    .bind(enrichable_type)
    .bind(enrichable_id)
    .bind(attribute)
    .bind(value)
    .bind(now)
    .execute(conn)
    .await?;
    Ok(())
}

/// `has_one :entry, touch: true`: a change to a transaction bumps its entry, which busts the
/// report caches keyed on `Family#entries_cache_version`.
async fn touch_entry(
    conn: &mut PgConnection,
    transaction_id: Uuid,
    now: NaiveDateTime,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE entries SET updated_at = $2 WHERE entryable_type = 'Transaction' AND entryable_id = $1",
    )
    .bind(transaction_id)
    .bind(now)
    .execute(conn)
    .await?;
    Ok(())
}

/// A transaction column an executor sets, with the value it sets.
enum Column {
    CategoryId(Uuid),
    MerchantId(Uuid),
    ActivityLabel(String),
}

impl Column {
    fn name(&self) -> &'static str {
        match self {
            Column::CategoryId(_) => "category_id",
            Column::MerchantId(_) => "merchant_id",
            Column::ActivityLabel(_) => "investment_activity_label",
        }
    }

    fn json(&self) -> Value {
        match self {
            Column::CategoryId(id) | Column::MerchantId(id) => json!(id.to_string()),
            Column::ActivityLabel(label) => json!(label),
        }
    }
}

/// `txn.enrich_attribute(column, value, source: "rule")` for a column of `transactions`.
async fn enrich_transaction(
    ctx: Ctx<'_>,
    transaction_id: Uuid,
    column: &Column,
    ignore_locks: bool,
) -> sqlx::Result<bool> {
    let mut tx = ctx.db.begin().await?;
    let name = column.name();
    let sql = format!(
        "SELECT {name}::text, locked_attributes FROM transactions WHERE id = $1 FOR UPDATE"
    );
    let row: Option<(Option<String>, Option<Value>)> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(transaction_id)
        .fetch_optional(&mut *tx)
        .await?;
    let Some((current, locks)) = row else {
        return Ok(false);
    };
    if locked(&locks, name) && !ignore_locks {
        return Ok(false);
    }
    let wanted = match column {
        Column::CategoryId(id) | Column::MerchantId(id) => id.to_string(),
        Column::ActivityLabel(label) => label.clone(),
    };
    if current.as_deref() == Some(wanted.as_str()) {
        return Ok(false);
    }

    let update = format!("UPDATE transactions SET {name} = $2, updated_at = $3 WHERE id = $1");
    let query = sqlx::query(sqlx::AssertSqlSafe(update)).bind(transaction_id);
    match column {
        Column::CategoryId(id) | Column::MerchantId(id) => query.bind(*id),
        Column::ActivityLabel(label) => query.bind(label.clone()),
    }
    .bind(ctx.now)
    .execute(&mut *tx)
    .await?;
    log_enrichment(
        &mut tx,
        "Transaction",
        transaction_id,
        name,
        column.json(),
        ctx.now,
    )
    .await?;
    touch_entry(&mut tx, transaction_id, ctx.now).await?;
    after_transaction_change(&mut tx, ctx, transaction_id, column).await?;
    tx.commit().await?;
    Ok(true)
}

/// The callbacks Sure runs after a saved category or merchant change.
async fn after_transaction_change(
    conn: &mut PgConnection,
    ctx: Ctx<'_>,
    transaction_id: Uuid,
    column: &Column,
) -> sqlx::Result<()> {
    match column {
        // `supersede_automatic_category_claims`: a change someone else makes ends the AI's and
        // Bayes' claim on the category.
        Column::CategoryId(_) => {
            sqlx::query(
                "UPDATE data_enrichments SET metadata = COALESCE(metadata, '{}'::jsonb) || '{\"superseded\": true}'::jsonb \
                 WHERE enrichable_type = 'Transaction' AND enrichable_id = $1 \
                 AND attribute_name = 'category_id' AND source IN ('ai', 'bayes')",
            )
            .bind(transaction_id)
            .execute(conn)
            .await?;
        }
        // `clear_merchant_unlinked_association`: assigning a provider merchant ends the family's
        // record of having unlinked it.
        Column::MerchantId(merchant_id) => {
            sqlx::query(
                "DELETE FROM family_merchant_associations \
                 WHERE family_id = $1 AND merchant_id = $2 \
                 AND EXISTS (SELECT 1 FROM merchants m WHERE m.id = $2 AND m.type = 'ProviderMerchant')",
            )
            .bind(ctx.family_id)
            .bind(merchant_id)
            .execute(conn)
            .await?;
        }
        Column::ActivityLabel(_) => {}
    }
    Ok(())
}

async fn set_category(
    ctx: Ctx<'_>,
    ids: &[Uuid],
    value: &str,
    ignore_locks: bool,
) -> sqlx::Result<i32> {
    // Read once, so a category deleted before the rule runs is not applied or claimed.
    let Some(category_id) = find_category(ctx, value).await? else {
        return Ok(0);
    };
    let mut modified = 0;
    for id in unlocked_transactions(ctx.db, ids, "category_id", ignore_locks).await? {
        if enrich_transaction(ctx, id, &Column::CategoryId(category_id), ignore_locks).await? {
            modified += 1;
        }
    }
    Ok(modified)
}

async fn set_merchant(
    ctx: Ctx<'_>,
    ids: &[Uuid],
    value: &str,
    ignore_locks: bool,
) -> sqlx::Result<i32> {
    let Some((merchant_id, _)) = assignable_merchant(ctx, value).await? else {
        return Ok(0);
    };
    let mut modified = 0;
    for id in unlocked_transactions(ctx.db, ids, "merchant_id", ignore_locks).await? {
        if enrich_transaction(ctx, id, &Column::MerchantId(merchant_id), ignore_locks).await? {
            modified += 1;
        }
    }
    Ok(modified)
}

async fn set_activity_label(
    ctx: Ctx<'_>,
    ids: &[Uuid],
    value: &str,
    ignore_locks: bool,
) -> sqlx::Result<i32> {
    if !ACTIVITY_LABELS.contains(&value) {
        return Ok(0);
    }
    let mut modified = 0;
    for id in unlocked_transactions(ctx.db, ids, "investment_activity_label", ignore_locks).await? {
        let column = Column::ActivityLabel(value.to_string());
        if enrich_transaction(ctx, id, &column, ignore_locks).await? {
            modified += 1;
        }
    }
    Ok(modified)
}

/// Adds the selected tags to each transaction; never removes one, so the tags a person or an
/// earlier rule set stay. The row lock closes the read-modify-write window between two runs.
async fn set_tags(
    ctx: Ctx<'_>,
    ids: &[Uuid],
    values: &[String],
    ignore_locks: bool,
) -> sqlx::Result<i32> {
    let wanted: Vec<Uuid> = values
        .iter()
        .filter_map(|value| Uuid::parse_str(value).ok())
        .collect();
    let selected: Vec<Uuid> =
        sqlx::query_scalar("SELECT id FROM tags WHERE family_id = $1 AND id = ANY($2) ORDER BY id")
            .bind(ctx.family_id)
            .bind(&wanted)
            .fetch_all(ctx.db)
            .await?;
    if selected.is_empty() {
        return Ok(0);
    }

    let mut modified = 0;
    for id in unlocked_transactions(ctx.db, ids, "tag_ids", ignore_locks).await? {
        let mut tx = ctx.db.begin().await?;
        let row: Option<Option<Value>> = sqlx::query_scalar(
            "SELECT locked_attributes FROM transactions WHERE id = $1 FOR UPDATE",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(locks) = row else { continue };
        if locked(&locks, "tag_ids") && !ignore_locks {
            continue;
        }
        let existing: Vec<Uuid> = sqlx::query_scalar(
            "SELECT tag_id FROM taggings WHERE taggable_type = 'Transaction' AND taggable_id = $1",
        )
        .bind(id)
        .fetch_all(&mut *tx)
        .await?;
        let missing: Vec<Uuid> = selected
            .iter()
            .filter(|tag| !existing.contains(tag))
            .copied()
            .collect();
        if missing.is_empty() {
            continue;
        }
        for tag_id in &missing {
            sqlx::query(
                "INSERT INTO taggings (tag_id, taggable_type, taggable_id, created_at, updated_at) \
                 VALUES ($1, 'Transaction', $2, $3, $3) ON CONFLICT DO NOTHING",
            )
            .bind(tag_id)
            .bind(id)
            .bind(ctx.now)
            .execute(&mut *tx)
            .await?;
        }
        let mut merged: Vec<String> = existing
            .iter()
            .chain(&missing)
            .map(ToString::to_string)
            .collect();
        merged.sort();
        merged.dedup();
        log_enrichment(
            &mut tx,
            "Transaction",
            id,
            "tag_ids",
            json!(merged),
            ctx.now,
        )
        .await?;
        touch_entry(&mut tx, id, ctx.now).await?;
        tx.commit().await?;
        modified += 1;
    }
    Ok(modified)
}

/// An entry attribute an executor sets.
enum EntryAttribute {
    Name(String),
    Notes(String),
    Excluded,
}

impl EntryAttribute {
    fn name(&self) -> &'static str {
        match self {
            EntryAttribute::Name(_) => "name",
            EntryAttribute::Notes(_) => "notes",
            EntryAttribute::Excluded => "excluded",
        }
    }
}

/// `entry.enrich_attribute(attribute, value, source: "rule")` inside the caller's transaction.
async fn enrich_entry(
    tx: &mut SqlxTransaction<'_, Postgres>,
    ctx: Ctx<'_>,
    entry_id: Uuid,
    transaction_id: Uuid,
    attribute: &EntryAttribute,
    ignore_locks: bool,
) -> sqlx::Result<bool> {
    let locks: Option<Option<Value>> =
        sqlx::query_scalar("SELECT locked_attributes FROM entries WHERE id = $1")
            .bind(entry_id)
            .fetch_optional(&mut **tx)
            .await?;
    let Some(locks) = locks else { return Ok(false) };
    if locked(&locks, attribute.name()) && !ignore_locks {
        return Ok(false);
    }
    let (changed, value): (bool, Value) = match attribute {
        EntryAttribute::Name(name) => {
            let current: String = sqlx::query_scalar("SELECT name FROM entries WHERE id = $1")
                .bind(entry_id)
                .fetch_one(&mut **tx)
                .await?;
            if current == *name {
                return Ok(false);
            }
            sqlx::query("UPDATE entries SET name = $2, updated_at = $3 WHERE id = $1")
                .bind(entry_id)
                .bind(name)
                .bind(ctx.now)
                .execute(&mut **tx)
                .await?;
            (true, json!(name))
        }
        EntryAttribute::Notes(notes) => {
            let current: Option<String> =
                sqlx::query_scalar("SELECT notes FROM entries WHERE id = $1")
                    .bind(entry_id)
                    .fetch_one(&mut **tx)
                    .await?;
            if current.as_deref() == Some(notes.as_str()) {
                return Ok(false);
            }
            sqlx::query("UPDATE entries SET notes = $2, updated_at = $3 WHERE id = $1")
                .bind(entry_id)
                .bind(notes)
                .bind(ctx.now)
                .execute(&mut **tx)
                .await?;
            (true, json!(notes))
        }
        EntryAttribute::Excluded => {
            let current: bool = sqlx::query_scalar("SELECT excluded FROM entries WHERE id = $1")
                .bind(entry_id)
                .fetch_one(&mut **tx)
                .await?;
            if current {
                return Ok(false);
            }
            sqlx::query("UPDATE entries SET excluded = TRUE, updated_at = $2 WHERE id = $1")
                .bind(entry_id)
                .bind(ctx.now)
                .execute(&mut **tx)
                .await?;
            // `clear_auto_excluded_pending_mark`: a person's or rule's exclusion replaces the mark
            // the stale-pending sweep left.
            sqlx::query(
                "UPDATE transactions SET extra = extra - $2::text WHERE id = $1 AND extra ->> $2 IS NOT NULL",
            )
            .bind(transaction_id)
            .bind(AUTO_EXCLUDED_PENDING_KEY)
            .execute(&mut **tx)
            .await?;
            (true, json!(true))
        }
    };
    log_enrichment(
        &mut *tx,
        "Entry",
        entry_id,
        attribute.name(),
        value,
        ctx.now,
    )
    .await?;
    Ok(changed)
}

async fn set_entry_attribute(
    ctx: Ctx<'_>,
    ids: &[Uuid],
    attribute: EntryAttribute,
    ignore_locks: bool,
) -> sqlx::Result<i32> {
    let mut modified = 0;
    for (entry_id, transaction_id) in
        unlocked_entries(ctx.db, ids, attribute.name(), ignore_locks).await?
    {
        let mut tx = ctx.db.begin().await?;
        if enrich_entry(
            &mut tx,
            ctx,
            entry_id,
            transaction_id,
            &attribute,
            ignore_locks,
        )
        .await?
        {
            tx.commit().await?;
            modified += 1;
        }
    }
    Ok(modified)
}

async fn set_name(
    ctx: Ctx<'_>,
    ids: &[Uuid],
    value: &str,
    ignore_locks: bool,
) -> sqlx::Result<i32> {
    if value.is_empty() {
        return Ok(0);
    }
    set_entry_attribute(
        ctx,
        ids,
        EntryAttribute::Name(value.to_string()),
        ignore_locks,
    )
    .await
}

async fn set_notes(
    ctx: Ctx<'_>,
    ids: &[Uuid],
    value: &str,
    ignore_locks: bool,
) -> sqlx::Result<i32> {
    let text = value.trim();
    if text.is_empty() {
        return Ok(0);
    }
    set_entry_attribute(
        ctx,
        ids,
        EntryAttribute::Notes(text.to_string()),
        ignore_locks,
    )
    .await
}

async fn exclude(ctx: Ctx<'_>, ids: &[Uuid], ignore_locks: bool) -> sqlx::Result<i32> {
    set_entry_attribute(ctx, ids, EntryAttribute::Excluded, ignore_locks).await
}

/// Adds the text as a new line of the notes. Rules run again on every sync, so a line is only
/// added when no line of the notes already equals it; the notes would grow every night otherwise.
/// A value with several lines is checked line by line.
async fn append_notes(
    ctx: Ctx<'_>,
    ids: &[Uuid],
    value: &str,
    ignore_locks: bool,
) -> sqlx::Result<i32> {
    let mut lines: Vec<String> = Vec::new();
    for line in value.lines().map(str::trim).filter(|line| !line.is_empty()) {
        if !lines.iter().any(|seen| seen == line) {
            lines.push(line.to_string());
        }
    }
    if lines.is_empty() {
        return Ok(0);
    }

    let mut modified = 0;
    for (entry_id, transaction_id) in unlocked_entries(ctx.db, ids, "notes", ignore_locks).await? {
        let mut tx = ctx.db.begin().await?;
        // The new notes are built from the current ones, so read, compare and save under a row
        // lock: an edit committed in between is seen instead of overwritten.
        let notes: Option<Option<String>> =
            sqlx::query_scalar("SELECT notes FROM entries WHERE id = $1 FOR UPDATE")
                .bind(entry_id)
                .fetch_optional(&mut *tx)
                .await?;
        let Some(notes) = notes else { continue };
        let notes = notes.unwrap_or_default();
        let present: Vec<&str> = notes.lines().map(str::trim).collect();
        let missing: Vec<&String> = lines
            .iter()
            .filter(|line| !present.contains(&line.as_str()))
            .collect();
        if missing.is_empty() {
            continue;
        }
        let text = missing
            .iter()
            .map(|line| line.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let combined = if notes.trim().is_empty() {
            text
        } else {
            format!("{}\n{text}", notes.trim_end())
        };
        let attribute = EntryAttribute::Notes(combined);
        if enrich_entry(
            &mut tx,
            ctx,
            entry_id,
            transaction_id,
            &attribute,
            ignore_locks,
        )
        .await?
        {
            tx.commit().await?;
            modified += 1;
        }
    }
    Ok(modified)
}

/// `Rule::ActionExecutor::SetAsTransferOrPayment`: pairs each matched transaction that is not
/// already a transfer with a new counterpart in the target account and confirms the transfer.
async fn set_transfer(ctx: Ctx<'_>, ids: &[Uuid], value: &str) -> sqlx::Result<i32> {
    let Some(target_id) = find_account(ctx, value).await? else {
        return Ok(0);
    };
    let (target_name, liability): (String, bool) =
        sqlx::query_as("SELECT name, classification = 'liability' FROM accounts WHERE id = $1")
            .bind(target_id)
            .fetch_one(ctx.db)
            .await?;

    let rows: Vec<EntryRow> = sqlx::query_as(
        "SELECT e.id AS entry_id, e.entryable_id AS transaction_id, e.amount, e.currency, e.date, \
                a.name AS account_name, t.kind \
         FROM entries e JOIN accounts a ON a.id = e.account_id \
         JOIN transactions t ON t.id = e.entryable_id \
         WHERE e.entryable_type = 'Transaction' AND e.entryable_id = ANY($1) \
         ORDER BY e.created_at, e.id",
    )
    .bind(ids)
    .fetch_all(ctx.db)
    .await?;

    let mut modified = 0;
    for row in rows {
        if filters::TRANSFER_KINDS.contains(&row.kind.as_str()) {
            continue;
        }
        let name = format!(
            "{} {}",
            if liability { "Payment" } else { "Transfer" },
            if row.amount.is_sign_negative() && !row.amount.is_zero() {
                format!("to {target_name}")
            } else {
                format!("from {}", row.account_name)
            }
        );
        let mut tx = ctx.db.begin().await?;
        let missing_id: Uuid = sqlx::query_scalar(
            "INSERT INTO transactions (created_at, updated_at) VALUES ($1, $1) RETURNING id",
        )
        .bind(ctx.now)
        .fetch_one(&mut *tx)
        .await?;
        sqlx::query(
            "INSERT INTO entries (account_id, amount, currency, date, name, entryable_type, entryable_id, \
             user_modified, created_at, updated_at) \
             VALUES ($1, $2, $3, $4, $5, 'Transaction', $6, TRUE, $7, $7)",
        )
        .bind(target_id)
        .bind(-row.amount)
        .bind(&row.currency)
        .bind(row.date)
        .bind(name)
        .bind(missing_id)
        .bind(ctx.now)
        .execute(&mut *tx)
        .await?;

        let outflow = row.amount > Decimal::ZERO;
        let (inflow_id, outflow_id) = if outflow {
            (missing_id, row.transaction_id)
        } else {
            (row.transaction_id, missing_id)
        };
        let transfer = feat_transfers::model::create(
            &mut tx,
            inflow_id,
            outflow_id,
            TransferStatus::Confirmed,
            row.amount.abs(),
        )
        .await
        .map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
        feat_transfers::model::confirm(&mut tx, transfer.id)
            .await
            .map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
        feat_transfers::model::sync_accounts_later(&mut tx, transfer.id).await?;
        tx.commit().await?;
        modified += 1;
    }
    Ok(modified)
}

#[derive(sqlx::FromRow)]
struct EntryRow {
    #[allow(dead_code)]
    entry_id: Uuid,
    transaction_id: Uuid,
    amount: Decimal,
    currency: Option<String>,
    date: Option<chrono::NaiveDate>,
    account_name: String,
    kind: String,
}
