//! `DebugLogEntry.capture` for the balance engine: support-relevant warnings go to
//! `debug_log_entries`, and a failure to write one never fails the sync.

use kernel::db::Db;
use serde_json::Value;
use uuid::Uuid;

/// A row for `debug_log_entries`.
#[derive(Debug, Clone)]
pub struct DebugLog {
    pub category: &'static str,
    pub level: &'static str,
    pub source: &'static str,
    pub message: String,
    pub account_id: Option<Uuid>,
    pub family_id: Option<Uuid>,
    pub provider_key: Option<String>,
    pub metadata: Value,
}

/// Writes the entries one by one.
pub async fn capture_all(db: &Db, entries: Vec<DebugLog>) {
    for entry in entries {
        capture(db, entry).await;
    }
}

/// Writes the entry on its own pooled connection, so call it only while no transaction of the
/// caller holds a lock on the account row: `debug_log_entries.account_id` references that row,
/// and the insert would wait on the lock forever. Errors are logged and dropped, as in Sure.
pub async fn capture(db: &Db, entry: DebugLog) {
    let result = sqlx::query(
        "INSERT INTO debug_log_entries \
           (category, level, message, source, metadata, family_id, account_id, provider_key, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, (now() AT TIME ZONE 'utc'), (now() AT TIME ZONE 'utc'))",
    )
    .bind(entry.category)
    .bind(entry.level)
    .bind(&entry.message)
    .bind(entry.source)
    .bind(&entry.metadata)
    .bind(entry.family_id)
    .bind(entry.account_id)
    .bind(&entry.provider_key)
    .execute(db)
    .await;
    if let Err(error) = result {
        tracing::error!("DebugLogEntry.capture failed: {error}");
    }
}
