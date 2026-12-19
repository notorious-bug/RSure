//! `DebugLogEntry.log!` and `DebugLogEntry.capture`: support-relevant events written to
//! `debug_log_entries`, shared by every provider crate. The family, account and user of an entry are resolved from whichever ids
//! the caller knows, as Sure does, so a row written from an account page still shows its family.

use crate::db::Db;
use chrono::NaiveDateTime;
use serde_json::{Value, json};
use sqlx::PgConnection;
use uuid::Uuid;

/// `DebugLogEntry::LEVELS`, as stored in `debug_log_entries.level`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Debug,
    Info,
    Warn,
    Error,
}

impl Level {
    /// The string stored in `debug_log_entries.level`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Debug => "debug",
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Error => "error",
        }
    }
}

/// A `debug_log_entries` row before the ids are resolved. Build it with [`DebugLog::new`] and the
/// `with_*` methods.
#[derive(Debug, Clone, PartialEq)]
pub struct DebugLog {
    pub category: String,
    pub level: Level,
    pub message: String,
    pub source: String,
    pub metadata: Value,
    pub family_id: Option<Uuid>,
    pub account_id: Option<Uuid>,
    pub user_id: Option<Uuid>,
    pub account_provider_id: Option<Uuid>,
    pub provider_key: Option<String>,
}

impl DebugLog {
    /// An entry with no ids and empty metadata.
    pub fn new(
        category: impl Into<String>,
        level: Level,
        message: impl Into<String>,
        source: impl Into<String>,
    ) -> Self {
        Self {
            category: category.into(),
            level,
            message: message.into(),
            source: source.into(),
            metadata: json!({}),
            family_id: None,
            account_id: None,
            user_id: None,
            account_provider_id: None,
            provider_key: None,
        }
    }

    /// Sets the metadata. A non-object value is stored as `{"value": "<text>"}`, and null or blank
    /// values as `{}`, when the entry is written.
    pub fn with_metadata(mut self, metadata: Value) -> Self {
        self.metadata = metadata;
        self
    }

    pub fn with_family_id(mut self, family_id: Uuid) -> Self {
        self.family_id = Some(family_id);
        self
    }

    pub fn with_account_id(mut self, account_id: Uuid) -> Self {
        self.account_id = Some(account_id);
        self
    }

    pub fn with_user_id(mut self, user_id: Uuid) -> Self {
        self.user_id = Some(user_id);
        self
    }

    pub fn with_account_provider_id(mut self, account_provider_id: Uuid) -> Self {
        self.account_provider_id = Some(account_provider_id);
        self
    }

    pub fn with_provider_key(mut self, provider_key: impl Into<String>) -> Self {
        self.provider_key = Some(provider_key.into());
        self
    }
}

/// `DebugLogEntry.log!`: writes the entry in the caller's transaction and returns its id.
///
/// Each id that does not match a row is stored as NULL, as Sure's `find_by(id:)` lookups do. The
/// family falls back to the account's family, then the user's. The account falls back to the
/// account of `account_provider_id`.
///
/// # Errors
///
/// Returns the database error when the insert fails, for example when the message holds a NUL byte,
/// which PostgreSQL text cannot store.
pub async fn log(
    conn: &mut PgConnection,
    entry: &DebugLog,
    now: NaiveDateTime,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        "WITH ap AS ( \
           SELECT id, account_id FROM account_providers WHERE id = $9 \
         ), acct AS ( \
           SELECT id, family_id FROM accounts \
           WHERE id = COALESCE((SELECT id FROM accounts WHERE id = $7), (SELECT account_id FROM ap)) \
         ), usr AS ( \
           SELECT id, family_id FROM users WHERE id = $8 \
         ) \
         INSERT INTO debug_log_entries \
           (category, level, message, source, metadata, family_id, account_id, user_id, \
            account_provider_id, provider_key, created_at, updated_at) \
         SELECT $1, $2, $3, $4, $5::jsonb, \
           COALESCE((SELECT id FROM families WHERE id = $6), (SELECT family_id FROM acct), (SELECT family_id FROM usr)), \
           (SELECT id FROM acct), \
           (SELECT id FROM usr), \
           (SELECT id FROM ap), \
           $10, $11, $11 \
         RETURNING id",
    )
    .bind(&entry.category)
    .bind(entry.level.as_str())
    .bind(&entry.message)
    .bind(&entry.source)
    .bind(normalize_metadata(&entry.metadata))
    .bind(entry.family_id)
    .bind(entry.account_id)
    .bind(entry.user_id)
    .bind(entry.account_provider_id)
    .bind(entry.provider_key.as_deref().filter(|key| !key.trim().is_empty()))
    .bind(now)
    .fetch_one(conn)
    .await
}

/// `DebugLogEntry.capture`: writes the entry on a pooled connection and logs a failure instead of
/// returning it, so a support log never fails the operation it describes.
///
/// Call it only while no transaction of the caller holds a lock on the account row: the entry
/// references that row, and the insert would wait on the lock forever.
pub async fn capture(db: &Db, entry: DebugLog) {
    let now = chrono::Utc::now().naive_utc();
    let result = match db.acquire().await {
        Ok(mut conn) => log(&mut conn, &entry, now).await,
        Err(error) => Err(error),
    };
    if let Err(error) = result {
        tracing::error!("DebugLogEntry.capture failed: {error}");
    }
}

/// `DebugLogEntry.normalize_metadata`. Blank values (null, false, empty or whitespace text, empty
/// arrays) become `{}`, and an object is kept as it is. Any other value is stored as its text
/// under `"value"`.
fn normalize_metadata(metadata: &Value) -> Value {
    match metadata {
        Value::Object(_) => metadata.clone(),
        Value::Null | Value::Bool(false) => json!({}),
        Value::String(text) if text.trim().is_empty() => json!({}),
        Value::Array(items) if items.is_empty() => json!({}),
        Value::String(text) => json!({ "value": text }),
        other => json!({ "value": other.to_string() }),
    }
}
