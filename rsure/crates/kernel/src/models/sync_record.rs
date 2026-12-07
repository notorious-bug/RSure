//! Logic of the `syncs` row: its state machine, staleness, visibility and window widening.
//! What a sync does when it runs (the syncer) belongs to the balance engine.

use chrono::{Duration, NaiveDate, NaiveDateTime};
use uuid::Uuid;

use super::enums::SyncStatus;
use super::rows::SyncRecord;
use crate::db::Db;

/// A sync not resolved within this long is marked stale, as happens when a deploy restarts the
/// worker mid-sync.
pub const STALE_AFTER: Duration = Duration::hours(24);

/// How long a sync stays visible in the UI.
pub const VISIBLE_FOR: Duration = Duration::minutes(5);

/// Values for a new `syncs` row.
#[derive(Debug, Clone)]
pub struct NewSync {
    pub id: Option<Uuid>,
    pub syncable_type: String,
    pub syncable_id: Uuid,
    pub status: SyncStatus,
    pub created_at: NaiveDateTime,
    pub pending_at: Option<NaiveDateTime>,
    pub syncing_at: Option<NaiveDateTime>,
    pub cancel_requested_at: Option<NaiveDateTime>,
    pub window_start_date: Option<NaiveDate>,
    pub window_end_date: Option<NaiveDate>,
    pub parent_id: Option<Uuid>,
}

impl NewSync {
    /// A pending sync of an account or family created at `now`, covering the whole history.
    pub fn new(syncable_type: &str, syncable_id: Uuid, now: NaiveDateTime) -> Self {
        Self {
            id: None,
            syncable_type: syncable_type.to_string(),
            syncable_id,
            status: SyncStatus::Pending,
            created_at: now,
            pending_at: None,
            syncing_at: None,
            cancel_requested_at: None,
            window_start_date: None,
            window_end_date: None,
            parent_id: None,
        }
    }
}

impl SyncRecord {
    pub async fn find(db: &Db, id: Uuid) -> sqlx::Result<Option<SyncRecord>> {
        sqlx::query_as("SELECT * FROM syncs WHERE id = $1")
            .bind(id)
            .fetch_optional(db)
            .await
    }

    pub async fn insert(db: &Db, new: NewSync) -> sqlx::Result<SyncRecord> {
        Self::insert_in(&mut *db.acquire().await?, new).await
    }

    pub async fn insert_in(
        conn: &mut sqlx::PgConnection,
        new: NewSync,
    ) -> sqlx::Result<SyncRecord> {
        sqlx::query_as(
            "INSERT INTO syncs (id, syncable_type, syncable_id, status, created_at, updated_at, pending_at, \
               syncing_at, cancel_requested_at, window_start_date, window_end_date, parent_id) \
             VALUES (coalesce($1, gen_random_uuid()), $2, $3, $4, $5, $5, $6, $7, $8, $9, $10, $11) RETURNING *",
        )
        .bind(new.id)
        .bind(new.syncable_type)
        .bind(new.syncable_id)
        .bind(new.status)
        .bind(new.created_at)
        .bind(new.pending_at)
        .bind(new.syncing_at)
        .bind(new.cancel_requested_at)
        .bind(new.window_start_date)
        .bind(new.window_end_date)
        .bind(new.parent_id)
        .fetch_one(conn)
        .await
    }

    /// The given syncs, newest first; `id` breaks ties so the order is deterministic.
    pub async fn ordered(db: &Db, ids: &[Uuid]) -> sqlx::Result<Vec<SyncRecord>> {
        sqlx::query_as("SELECT * FROM syncs WHERE id = ANY($1) ORDER BY created_at DESC, id DESC")
            .bind(ids)
            .fetch_all(db)
            .await
    }

    /// Marks every incomplete sync older than [`STALE_AFTER`] as stale.
    pub async fn clean(db: &Db, now: NaiveDateTime) -> sqlx::Result<u64> {
        let result = sqlx::query(
            "UPDATE syncs SET status = 'stale', updated_at = $1 \
             WHERE status IN ('pending', 'syncing') AND created_at < $2",
        )
        .bind(now)
        .bind(now - STALE_AFTER)
        .execute(db)
        .await?;
        Ok(result.rows_affected())
    }

    pub fn incomplete(&self) -> bool {
        matches!(self.status, Some(SyncStatus::Pending | SyncStatus::Syncing))
    }

    /// Whether the UI shows this sync: in progress, recent and not being cancelled.
    pub fn visible(&self, now: NaiveDateTime) -> bool {
        self.incomplete()
            && self.created_at > now - VISIBLE_FOR
            && self.cancel_requested_at.is_none()
    }

    pub async fn visible_syncs(db: &Db, now: NaiveDateTime) -> sqlx::Result<Vec<SyncRecord>> {
        sqlx::query_as(
            "SELECT * FROM syncs WHERE status IN ('pending', 'syncing') \
             AND created_at > $1 AND cancel_requested_at IS NULL ORDER BY created_at DESC, id DESC",
        )
        .bind(now - VISIBLE_FOR)
        .fetch_all(db)
        .await
    }

    /// Whether a sync of the family or of one of its accounts is pending or running.
    pub async fn any_incomplete_for_family(db: &Db, family_id: Uuid) -> sqlx::Result<bool> {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM syncs WHERE status IN ('pending', 'syncing') AND ( \
               (syncable_type = 'Family' AND syncable_id = $1) OR \
               (syncable_type = 'Account' AND syncable_id IN (SELECT id FROM accounts WHERE family_id = $1))))",
        )
        .bind(family_id)
        .fetch_one(db)
        .await
    }

    /// Widens a pending sync's window to also cover the new one. An open side (no date) means
    /// the whole history, and stays open. Syncs that already started are left alone.
    pub async fn expand_window_if_needed(
        db: &Db,
        id: Uuid,
        new_start: Option<NaiveDate>,
        new_end: Option<NaiveDate>,
    ) -> sqlx::Result<()> {
        Self::expand_window_in(&mut *db.acquire().await?, id, new_start, new_end).await
    }

    pub async fn expand_window_in(
        conn: &mut sqlx::PgConnection,
        id: Uuid,
        new_start: Option<NaiveDate>,
        new_end: Option<NaiveDate>,
    ) -> sqlx::Result<()> {
        sqlx::query(
            "UPDATE syncs SET \
               window_start_date = CASE WHEN window_start_date IS NOT NULL AND $2::date IS NOT NULL \
                 THEN least(window_start_date, $2::date) END, \
               window_end_date = CASE WHEN window_end_date IS NOT NULL AND $3::date IS NOT NULL \
                 THEN greatest(window_end_date, $3::date) END, \
               updated_at = (now() AT TIME ZONE 'utc') \
             WHERE id = $1 AND status = 'pending' \
               AND NOT (window_start_date IS NULL AND window_end_date IS NULL)",
        )
        .bind(id)
        .bind(new_start)
        .bind(new_end)
        .execute(conn)
        .await?;
        Ok(())
    }

    async fn transition(
        db: &Db,
        id: Uuid,
        from: &[&str],
        to: &'static str,
        stamp_column: Option<&'static str>,
        now: NaiveDateTime,
    ) -> sqlx::Result<bool> {
        let stamp = stamp_column.map_or(String::new(), |c| format!(", {c} = $4"));
        let sql = format!(
            "UPDATE syncs SET status = $3, updated_at = $4{stamp} WHERE id = $1 AND status = ANY($2)"
        );
        let from: Vec<String> = from.iter().map(|s| s.to_string()).collect();
        let result = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .bind(from)
            .bind(to)
            .bind(now)
            .execute(db)
            .await?;
        Ok(result.rows_affected() == 1)
    }

    /// pending -> syncing. `false` when the sync is not pending.
    pub async fn start(db: &Db, id: Uuid, now: NaiveDateTime) -> sqlx::Result<bool> {
        Self::transition(db, id, &["pending"], "syncing", Some("syncing_at"), now).await
    }

    /// syncing -> completed.
    pub async fn complete(db: &Db, id: Uuid, now: NaiveDateTime) -> sqlx::Result<bool> {
        Self::transition(db, id, &["syncing"], "completed", Some("completed_at"), now).await
    }

    /// syncing -> failed, keeping the error text.
    pub async fn fail(db: &Db, id: Uuid, error: &str, now: NaiveDateTime) -> sqlx::Result<bool> {
        let result = sqlx::query(
            "UPDATE syncs SET status = 'failed', failed_at = $2, updated_at = $2, error = $3 \
             WHERE id = $1 AND status = 'syncing'",
        )
        .bind(id)
        .bind(now)
        .bind(error)
        .execute(db)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    /// pending or syncing -> stale.
    pub async fn mark_stale(db: &Db, id: Uuid, now: NaiveDateTime) -> sqlx::Result<bool> {
        Self::transition(db, id, &["pending", "syncing"], "stale", None, now).await
    }
}
