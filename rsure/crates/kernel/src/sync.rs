//! `sync::request`: records a sync and enqueues `sync_account`. Every entry mutation calls it.
//!
//! This is Sure's `Syncable#sync_later`. While the account has a recent sync in progress (created
//! less than five minutes ago, so a sync lost with a dead worker doesn't block new ones), no second
//! sync is made: a pending one has its window widened to the earliest start requested, and a sync
//! that already started is left alone. Otherwise a `syncs` row is inserted and a job enqueued with
//! the account id as unique key. WS-12 registers the `sync_account` and `sync_family` handlers; the
//! job arguments are `{"sync_id", "account_id"}` and `{"sync_id", "family_id"}`.

use chrono::{NaiveDate, NaiveDateTime, Utc};
use serde_json::json;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::db::Db;
use crate::hooks::ProviderItemKind;
use crate::jobs::{self, JobOptions};
use crate::models::{NewSync, SyncRecord, VISIBLE_FOR};

pub const SYNC_ACCOUNT_JOB: &str = "sync_account";
pub const SYNC_FAMILY_JOB: &str = "sync_family";
/// The job of a provider item sync; its arguments are `{"sync_id", "item_id"}`.
pub const SYNC_PROVIDER_ITEM_JOB: &str = "sync_provider_item";

/// The sync that will cover the request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Requested {
    pub sync_id: Uuid,
    /// `false` when a recent sync was reused.
    pub created: bool,
}

/// Requests a sync of an account from `window_start` on (`None`: its whole history).
pub async fn request(
    db: &Db,
    account_id: Uuid,
    window_start: Option<NaiveDate>,
) -> sqlx::Result<Requested> {
    let mut tx = db.begin().await?;
    let requested = request_in(&mut tx, account_id, window_start, Utc::now().naive_utc()).await?;
    tx.commit().await?;
    Ok(requested)
}

/// Like [`request`], inside the caller's transaction: the sync and its job exist only if the
/// entry change commits.
pub async fn request_in(
    conn: &mut PgConnection,
    account_id: Uuid,
    window_start: Option<NaiveDate>,
    now: NaiveDateTime,
) -> sqlx::Result<Requested> {
    request_syncable(
        conn,
        Syncable {
            kind: "Account",
            table: "accounts",
            id: account_id,
            job: SYNC_ACCOUNT_JOB,
            id_arg: "account_id",
        },
        window_start,
        now,
    )
    .await
}

/// Requests a sync of the whole family: every account, then `hooks::FamilySynced`.
pub async fn request_family(db: &Db, family_id: Uuid) -> sqlx::Result<Requested> {
    let mut tx = db.begin().await?;
    let requested = request_family_in(&mut tx, family_id, Utc::now().naive_utc()).await?;
    tx.commit().await?;
    Ok(requested)
}

pub async fn request_family_in(
    conn: &mut PgConnection,
    family_id: Uuid,
    now: NaiveDateTime,
) -> sqlx::Result<Requested> {
    request_syncable(
        conn,
        Syncable {
            kind: "Family",
            table: "families",
            id: family_id,
            job: SYNC_FAMILY_JOB,
            id_arg: "family_id",
        },
        None,
        now,
    )
    .await
}

/// Requests a sync of a provider item (`<Item>#sync_later`), as [`request`] does for an account.
pub async fn request_item(
    db: &Db,
    kind: ProviderItemKind,
    item_id: Uuid,
    window_start: Option<NaiveDate>,
) -> sqlx::Result<Requested> {
    let mut tx = db.begin().await?;
    let requested =
        request_item_in(&mut tx, kind, item_id, window_start, Utc::now().naive_utc()).await?;
    tx.commit().await?;
    Ok(requested)
}

/// Like [`request_item`], inside the caller's transaction.
pub async fn request_item_in(
    conn: &mut PgConnection,
    kind: ProviderItemKind,
    item_id: Uuid,
    window_start: Option<NaiveDate>,
    now: NaiveDateTime,
) -> sqlx::Result<Requested> {
    request_syncable(
        conn,
        Syncable {
            kind: kind.syncable_type,
            table: kind.table,
            id: item_id,
            job: SYNC_PROVIDER_ITEM_JOB,
            id_arg: "item_id",
        },
        window_start,
        now,
    )
    .await
}

struct Syncable {
    kind: &'static str,
    table: &'static str,
    id: Uuid,
    job: &'static str,
    id_arg: &'static str,
}

async fn request_syncable(
    conn: &mut PgConnection,
    syncable: Syncable,
    window_start: Option<NaiveDate>,
    now: NaiveDateTime,
) -> sqlx::Result<Requested> {
    // `with_lock`: concurrent requests for the same record queue up here.
    // The table is a `'static` name: the account and family tables, or a registered item kind's.
    let lock = format!("SELECT id FROM {} WHERE id = $1 FOR UPDATE", syncable.table);
    sqlx::query_scalar::<_, Uuid>(sqlx::AssertSqlSafe(lock))
        .bind(syncable.id)
        .fetch_one(&mut *conn)
        .await?;

    let existing: Option<SyncRecord> = sqlx::query_as(
        "SELECT * FROM syncs WHERE syncable_type = $1 AND syncable_id = $2 \
           AND status IN ('pending', 'syncing') AND created_at > $3 AND cancel_requested_at IS NULL \
         ORDER BY created_at DESC, id DESC LIMIT 1",
    )
    .bind(syncable.kind)
    .bind(syncable.id)
    .bind(now - VISIBLE_FOR)
    .fetch_optional(&mut *conn)
    .await?;
    if let Some(sync) = existing {
        SyncRecord::expand_window_in(&mut *conn, sync.id, window_start, None).await?;
        return Ok(Requested {
            sync_id: sync.id,
            created: false,
        });
    }

    let mut new = NewSync::new(syncable.kind, syncable.id, now);
    new.window_start_date = window_start;
    let sync = SyncRecord::insert_in(&mut *conn, new).await?;
    jobs::enqueue_with(
        &mut *conn,
        syncable.job,
        &json!({ "sync_id": sync.id, syncable.id_arg: syncable.id }),
        &JobOptions {
            unique_key: Some(syncable.id.to_string()),
            run_at: None,
        },
    )
    .await?;
    Ok(Requested {
        sync_id: sync.id,
        created: true,
    })
}
