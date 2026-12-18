//! `SyncStats::Collector`: the figures a provider sync records in its `syncs.sync_stats` JSON.
//!
//! Each collector merges its own keys into the stored object under a row lock, so one collector
//! never drops another's keys. A failed merge is logged and does not fail the sync, as in Sure;
//! a failed read or a failed clear does. Counts come from `entries` alone, and times are written
//! the way Ruby's `Time#iso8601` writes a UTC time: whole seconds with a `Z` suffix.

use std::collections::BTreeMap;

use chrono::{NaiveDateTime, SecondsFormat};
use serde_json::{Map, Value, json};
use sqlx::{Connection, PgConnection};
use uuid::Uuid;

/// The stats one collector returns, as Sure's collectors return their hashes.
pub type Stats = Map<String, Value>;

/// At most this many skipped entries are recorded in `skip_details`.
const SKIP_DETAILS_LIMIT: usize = 20;

/// Errors that stop a read or a clear of the sync's stats.
#[derive(Debug, thiserror::Error)]
pub enum SyncStatsError {
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error("sync_stats holds JSON that is not an object")]
    NotAnObject,
}

/// Whether a provider account is linked to an account.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkState {
    Linked,
    Unlinked,
}

/// Whether the user chose to ignore a provider account.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IgnoreState {
    Ignored,
    NotIgnored,
}

/// The facts `collect_setup_stats` needs about one provider account.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderAccountSetup {
    pub link: LinkState,
    pub ignore: IgnoreState,
}

/// The sync window the transaction and trade counts use. A missing `start` is the sync's
/// `created_at`; a missing `end` is the `now` the caller passes in.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SyncWindow {
    pub start: Option<NaiveDateTime>,
    pub end: Option<NaiveDateTime>,
}

/// Which holdings count the sync records.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HoldingsCount {
    Found,
    Processed,
}

/// Whether the provider rate limited the sync, and when it did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RateLimit {
    NotLimited,
    Limited { at: Option<NaiveDateTime> },
}

/// An error the sync shows its user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncError {
    pub message: String,
    pub category: String,
}

/// A data quality notice, such as an entry that needs review.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataQualityDetail {
    pub message: String,
    pub severity: String,
}

/// An entry the sync left alone because it is protected from overwrites.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkippedEntry {
    pub id: Uuid,
    pub name: Option<String>,
    pub reason: String,
    pub account_name: Option<String>,
}

/// `collect_setup_stats`: counts the provider accounts, and records how many are unlinked.
///
/// An ignored account is not outstanding setup work, so the ignored count comes out of the
/// unlinked count. Sure takes it out of every account, linked or not, and so does this.
pub async fn collect_setup_stats(
    conn: &mut PgConnection,
    sync_id: Uuid,
    now: NaiveDateTime,
    accounts: &[ProviderAccountSetup],
) -> Stats {
    let total = to_count(accounts.len());
    let linked = to_count(
        accounts
            .iter()
            .filter(|account| account.link == LinkState::Linked)
            .count(),
    );
    let ignored = to_count(
        accounts
            .iter()
            .filter(|account| account.ignore == IgnoreState::Ignored)
            .count(),
    );

    let stats = stats([
        ("total_accounts", json!(total)),
        ("linked_accounts", json!(linked)),
        ("unlinked_accounts", json!(total - linked - ignored)),
    ]);
    merge_sync_stats(conn, sync_id, now, &stats).await;
    stats
}

/// `collect_transaction_stats`: counts the transactions `source` created or updated in the window.
///
/// Returns no stats, and writes nothing, when there are no accounts.
///
/// # Errors
///
/// Returns an error when a count query fails.
pub async fn collect_transaction_stats(
    conn: &mut PgConnection,
    sync_id: Uuid,
    now: NaiveDateTime,
    account_ids: &[Uuid],
    source: &str,
    window: SyncWindow,
) -> Result<Stats, SyncStatsError> {
    if account_ids.is_empty() {
        return Ok(Stats::new());
    }
    let (start, end) = window_bounds(&mut *conn, sync_id, now, window).await?;

    let imported =
        count_created(&mut *conn, account_ids, source, "Transaction", start, end).await?;
    let updated =
        count_updated_not_created(&mut *conn, account_ids, source, "Transaction", start, end)
            .await?;

    let stats = stats([
        ("tx_imported", json!(imported)),
        ("tx_updated", json!(updated)),
        ("tx_seen", json!(imported + updated)),
        ("window_start", json!(iso8601(start))),
        ("window_end", json!(iso8601(end))),
    ]);
    merge_sync_stats(conn, sync_id, now, &stats).await;
    Ok(stats)
}

/// `collect_holdings_stats`: records the holdings count under `holdings_found` or `holdings_processed`.
pub async fn collect_holdings_stats(
    conn: &mut PgConnection,
    sync_id: Uuid,
    now: NaiveDateTime,
    holdings_count: i64,
    label: HoldingsCount,
) -> Stats {
    let key = match label {
        HoldingsCount::Found => "holdings_found",
        HoldingsCount::Processed => "holdings_processed",
    };
    let stats = stats([(key, json!(holdings_count))]);
    merge_sync_stats(conn, sync_id, now, &stats).await;
    stats
}

/// `collect_trades_stats`: counts the trades `source` created in the window.
///
/// Returns no stats, and writes nothing, when there are no accounts.
///
/// # Errors
///
/// Returns an error when the count query fails.
pub async fn collect_trades_stats(
    conn: &mut PgConnection,
    sync_id: Uuid,
    now: NaiveDateTime,
    account_ids: &[Uuid],
    source: &str,
    window: SyncWindow,
) -> Result<Stats, SyncStatsError> {
    if account_ids.is_empty() {
        return Ok(Stats::new());
    }
    let (start, end) = window_bounds(&mut *conn, sync_id, now, window).await?;

    let imported = count_created(&mut *conn, account_ids, source, "Trade", start, end).await?;

    let stats = stats([("trades_imported", json!(imported))]);
    merge_sync_stats(conn, sync_id, now, &stats).await;
    Ok(stats)
}

/// `collect_health_stats`: marks the import as started and records the errors.
///
/// Without errors the stats say `total_errors` is 0 and leave any `errors` key already stored
/// alone, as Sure's merge does. Rate limit fields are only written when the sync was rate limited.
pub async fn collect_health_stats(
    conn: &mut PgConnection,
    sync_id: Uuid,
    now: NaiveDateTime,
    errors: &[SyncError],
    rate_limit: RateLimit,
) -> Stats {
    let mut stats = stats([("import_started", json!(true))]);

    if errors.is_empty() {
        stats.insert("total_errors".into(), json!(0));
    } else {
        let errors_json: Vec<Value> = errors
            .iter()
            .map(|error| json!({ "message": error.message, "category": error.category }))
            .collect();
        stats.insert("errors".into(), Value::Array(errors_json));
        stats.insert("total_errors".into(), json!(errors.len()));
    }

    if let RateLimit::Limited { at } = rate_limit {
        stats.insert("rate_limited".into(), json!(true));
        stats.insert(
            "rate_limited_at".into(),
            at.map_or(Value::Null, |at| json!(iso8601(at))),
        );
    }

    merge_sync_stats(conn, sync_id, now, &stats).await;
    stats
}

/// `collect_data_quality_stats`: records the data warning and notice counts, and the details when
/// there are any.
pub async fn collect_data_quality_stats(
    conn: &mut PgConnection,
    sync_id: Uuid,
    now: NaiveDateTime,
    warnings: i64,
    notices: i64,
    details: &[DataQualityDetail],
) -> Stats {
    let mut stats = stats([
        ("data_warnings", json!(warnings)),
        ("notices", json!(notices)),
    ]);

    if !details.is_empty() {
        let details_json: Vec<Value> = details
            .iter()
            .map(|detail| json!({ "message": detail.message, "severity": detail.severity }))
            .collect();
        stats.insert("data_quality_details".into(), Value::Array(details_json));
    }

    merge_sync_stats(conn, sync_id, now, &stats).await;
    stats
}

/// `mark_import_started`: sets the `import_started` flag the sync's health indicator reads.
pub async fn mark_import_started(
    conn: &mut PgConnection,
    sync_id: Uuid,
    now: NaiveDateTime,
) -> Stats {
    let stats = stats([("import_started", json!(true))]);
    merge_sync_stats(conn, sync_id, now, &stats).await;
    stats
}

/// `clear_sync_stats`: replaces everything the sync stored with a `cleared_at` time.
///
/// Unlike the merges, this replaces the whole object, and a failed write is returned.
///
/// # Errors
///
/// Returns an error when the update fails.
pub async fn clear_sync_stats(
    conn: &mut PgConnection,
    sync_id: Uuid,
    now: NaiveDateTime,
) -> Result<(), SyncStatsError> {
    let stats = stats([("cleared_at", json!(iso8601(now)))]);
    write_stats(conn, sync_id, now, &stats).await
}

/// `collect_skip_stats`: counts the skipped entries by reason and records the first 20 of them.
///
/// Returns no stats, and writes nothing, when no entry was skipped.
pub async fn collect_skip_stats(
    conn: &mut PgConnection,
    sync_id: Uuid,
    now: NaiveDateTime,
    skipped_entries: &[SkippedEntry],
) -> Stats {
    if skipped_entries.is_empty() {
        return Stats::new();
    }

    let mut by_reason: BTreeMap<&str, i64> = BTreeMap::new();
    for entry in skipped_entries {
        *by_reason.entry(entry.reason.as_str()).or_insert(0) += 1;
    }
    let skip_summary: Stats = by_reason
        .into_iter()
        .map(|(reason, count)| (reason.to_owned(), json!(count)))
        .collect();

    let skip_details: Vec<Value> = skipped_entries
        .iter()
        .take(SKIP_DETAILS_LIMIT)
        .map(|entry| {
            json!({
                "entry_id": entry.id.to_string(),
                "name": entry.name,
                "reason": entry.reason,
                "account_name": entry.account_name,
            })
        })
        .collect();

    let stats = stats([
        ("tx_skipped", json!(skipped_entries.len())),
        ("skip_summary", Value::Object(skip_summary)),
        ("skip_details", Value::Array(skip_details)),
    ]);
    merge_sync_stats(conn, sync_id, now, &stats).await;
    stats
}

/// `window_start`/`window_end` as the collectors use them: the sync's `created_at` and `now` unless
/// the caller gave a window.
async fn window_bounds(
    conn: &mut PgConnection,
    sync_id: Uuid,
    now: NaiveDateTime,
    window: SyncWindow,
) -> Result<(NaiveDateTime, NaiveDateTime), SyncStatsError> {
    let start = match window.start {
        Some(start) => start,
        None => {
            sqlx::query_scalar("SELECT created_at FROM syncs WHERE id = $1")
                .bind(sync_id)
                .fetch_one(conn)
                .await?
        }
    };
    Ok((start, window.end.unwrap_or(now)))
}

async fn count_created(
    conn: &mut PgConnection,
    account_ids: &[Uuid],
    source: &str,
    entryable_type: &str,
    start: NaiveDateTime,
    end: NaiveDateTime,
) -> Result<i64, SyncStatsError> {
    let count = sqlx::query_scalar(
        "SELECT COUNT(*) FROM entries \
         WHERE account_id = ANY($1) AND source = $2 AND entryable_type = $3 \
           AND created_at BETWEEN $4 AND $5",
    )
    .bind(account_ids)
    .bind(source)
    .bind(entryable_type)
    .bind(start)
    .bind(end)
    .fetch_one(conn)
    .await?;
    Ok(count)
}

async fn count_updated_not_created(
    conn: &mut PgConnection,
    account_ids: &[Uuid],
    source: &str,
    entryable_type: &str,
    start: NaiveDateTime,
    end: NaiveDateTime,
) -> Result<i64, SyncStatsError> {
    let count = sqlx::query_scalar(
        "SELECT COUNT(*) FROM entries \
         WHERE account_id = ANY($1) AND source = $2 AND entryable_type = $3 \
           AND updated_at BETWEEN $4 AND $5 \
           AND NOT (created_at BETWEEN $4 AND $5)",
    )
    .bind(account_ids)
    .bind(source)
    .bind(entryable_type)
    .bind(start)
    .bind(end)
    .fetch_one(conn)
    .await?;
    Ok(count)
}

/// Merges `new_stats` into the stored stats, under a row lock so a concurrent writer's keys
/// are kept. A failure is logged and does not fail the sync, as Sure's `merge_sync_stats` does.
async fn merge_sync_stats(
    conn: &mut PgConnection,
    sync_id: Uuid,
    now: NaiveDateTime,
    new_stats: &Stats,
) {
    // A savepoint keeps a failed merge from aborting the caller's transaction, since the error
    // is logged and dropped.
    let result = match conn.begin().await {
        Ok(mut savepoint) => {
            match try_merge_sync_stats(&mut savepoint, sync_id, now, new_stats).await {
                Ok(()) => savepoint.commit().await.map_err(SyncStatsError::from),
                Err(error) => {
                    let _ = savepoint.rollback().await;
                    Err(error)
                }
            }
        }
        Err(error) => Err(error.into()),
    };
    if let Err(error) = result {
        tracing::warn!(%sync_id, %error, "SyncStats::Collector: merging sync stats failed");
    }
}

async fn try_merge_sync_stats(
    conn: &mut PgConnection,
    sync_id: Uuid,
    now: NaiveDateTime,
    new_stats: &Stats,
) -> Result<(), SyncStatsError> {
    let stored: Option<String> =
        sqlx::query_scalar("SELECT sync_stats FROM syncs WHERE id = $1 FOR UPDATE")
            .bind(sync_id)
            .fetch_one(&mut *conn)
            .await?;

    let existing = parse_stored(stored.as_deref())?;
    let mut merged = existing.clone();
    merged.extend(new_stats.clone());
    if merged == existing {
        // Sure's update! writes nothing when no value changed, so updated_at stays put.
        return Ok(());
    }
    write_stats(conn, sync_id, now, &merged).await
}

/// Reads the stored JSON the way Sure's JSON coder does: a missing, blank or `null` value is no stats.
fn parse_stored(text: Option<&str>) -> Result<Stats, SyncStatsError> {
    match text.map(str::trim).filter(|text| !text.is_empty()) {
        None => Ok(Stats::new()),
        Some(text) => match serde_json::from_str::<Value>(text)? {
            Value::Null => Ok(Stats::new()),
            Value::Object(stats) => Ok(stats),
            _ => Err(SyncStatsError::NotAnObject),
        },
    }
}

async fn write_stats(
    conn: &mut PgConnection,
    sync_id: Uuid,
    now: NaiveDateTime,
    stats: &Stats,
) -> Result<(), SyncStatsError> {
    let text = serde_json::to_string(stats)?;
    sqlx::query("UPDATE syncs SET sync_stats = $2, updated_at = $3 WHERE id = $1")
        .bind(sync_id)
        .bind(text)
        .bind(now)
        .execute(conn)
        .await?;
    Ok(())
}

fn stats<const N: usize>(entries: [(&str, Value); N]) -> Stats {
    entries
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value))
        .collect()
}

/// Ruby's `Time#iso8601` for a UTC time: whole seconds and a `Z` suffix.
fn iso8601(time: NaiveDateTime) -> String {
    time.and_utc().to_rfc3339_opts(SecondsFormat::Secs, true)
}

fn to_count(len: usize) -> i64 {
    i64::try_from(len).unwrap_or(i64::MAX)
}
