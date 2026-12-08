//! `DebugLogEntry.capture` for the balance engine: support-relevant warnings go to
//! `debug_log_entries`, and a failure to write one never fails the sync.

use kernel::db::Db;
use serde_json::Value;
use uuid::Uuid;

/// A row for `debug_log_entries`.
#[derive(Debug, Clone)]
pub struct DebugLog<'a> {
    pub category: &'a str,
    pub level: &'a str,
    pub source: &'a str,
    pub message: String,
    pub account_id: Option<Uuid>,
    pub family_id: Option<Uuid>,
    pub provider_key: Option<String>,
    pub metadata: Value,
}

/// Writes the entry; errors are logged and dropped, as in Sure.
pub async fn capture(db: &Db, entry: DebugLog<'_>) {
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
