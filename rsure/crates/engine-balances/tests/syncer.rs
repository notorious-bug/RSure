#![allow(clippy::too_many_arguments)]
//! Port of the orchestration behavior of Sure's `test/models/sync_test.rb` and the account and
//! family syncers: a sync runs through `syncer::perform`, finalizes up its parent chain, and fires
//! the post-sync hooks.

mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use chrono::Utc;
use engine_balances::syncer;
use kernel::AppState;
use kernel::hooks::Hooks;
use kernel::models::{NewSync, SyncRecord, SyncStatus};
use kernel::test_support::app_state;
use support::*;
use uuid::Uuid;

async fn new_sync(
    w: &World,
    syncable_type: &str,
    syncable_id: Uuid,
    status: SyncStatus,
    parent: Option<Uuid>,
) -> Uuid {
    let mut new = NewSync::new(syncable_type, syncable_id, Utc::now().naive_utc());
    new.status = status;
    new.parent_id = parent;
    SyncRecord::insert(&w.db, new).await.unwrap().id
}

/// 2026-03-10 noon UTC: the same fixed "today" as the other tests.
fn clock() -> chrono::DateTime<Utc> {
    today().and_hms_opt(12, 0, 0).unwrap().and_utc()
}

async fn status(w: &World, id: Uuid) -> SyncStatus {
    SyncRecord::find(&w.db, id)
        .await
        .unwrap()
        .unwrap()
        .status
        .unwrap()
}

#[derive(Clone, Default)]
struct Counters {
    accounts: Arc<AtomicUsize>,
    families: Arc<AtomicUsize>,
}

fn state_with_counters(w: &World) -> (AppState, Counters) {
    let counters = Counters::default();
    let mut hooks = Hooks::default();
    let c = counters.accounts.clone();
    hooks.on_account_synced(move |_, _| {
        let c = c.clone();
        async move {
            c.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    });
    let c = counters.families.clone();
    hooks.on_family_synced(move |_, _| {
        let c = c.clone();
        async move {
            c.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    });
    let state = app_state(&w.db);
    (
        AppState {
            hooks: Arc::new(hooks),
            ..state
        },
        counters,
    )
}

#[tokio::test]
async fn an_account_sync_materializes_balances_and_completes() {
    let w = world().await;
    let (state, counters) = state_with_counters(&w);
    let account = w
        .account(
            "Depository",
            "USD",
            Ledger {
                entries: vec![opening_anchor(days_ago(3), 100), txn(days_ago(2), -50)],
                ..Default::default()
            },
        )
        .await;
    let sync = kernel::sync::request(&w.db, account, None)
        .await
        .unwrap()
        .sync_id;

    syncer::perform_at(&state, sync, clock()).await.unwrap();

    assert_eq!(status(&w, sync).await, SyncStatus::Completed);
    // The range runs from the opening anchor to the newest entry.
    assert_eq!(balance_count(&w, account).await, 2);
    assert_eq!(counters.accounts.load(Ordering::SeqCst), 1);
    assert_eq!(counters.families.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_sync_that_is_not_pending_does_not_run() {
    let w = world().await;
    let (state, counters) = state_with_counters(&w);
    let account = w.bare_account("Depository", "USD").await;
    let sync = new_sync(&w, "Account", account, SyncStatus::Completed, None).await;

    syncer::perform(&state, sync).await.unwrap();

    assert_eq!(status(&w, sync).await, SyncStatus::Completed);
    assert_eq!(counters.accounts.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_sync_of_a_deleted_account_fails() {
    let w = world().await;
    let state = app_state(&w.db);
    let sync = new_sync(&w, "Account", Uuid::new_v4(), SyncStatus::Pending, None).await;

    syncer::perform(&state, sync).await.unwrap();

    let record = SyncRecord::find(&w.db, sync).await.unwrap().unwrap();
    assert_eq!(record.status, Some(SyncStatus::Failed));
    assert_eq!(record.error.as_deref(), Some("Syncable record was deleted"));
}

#[tokio::test]
async fn a_sync_of_an_account_scheduled_for_deletion_fails() {
    let w = world().await;
    let state = app_state(&w.db);
    let account = w.bare_account("Depository", "USD").await;
    sqlx::query("UPDATE accounts SET status = 'pending_deletion' WHERE id = $1")
        .bind(account)
        .execute(&*w.db)
        .await
        .unwrap();
    let sync = new_sync(&w, "Account", account, SyncStatus::Pending, None).await;

    syncer::perform(&state, sync).await.unwrap();

    let record = SyncRecord::find(&w.db, sync).await.unwrap().unwrap();
    assert_eq!(record.status, Some(SyncStatus::Failed));
    assert_eq!(
        record.error.as_deref(),
        Some("Syncable record is scheduled for deletion")
    );
}

#[tokio::test]
async fn a_family_sync_fans_out_to_manual_accounts_and_completes_after_them() {
    let w = world().await;
    let (state, counters) = state_with_counters(&w);
    let a = w.bare_account("Depository", "USD").await;
    let b = w.bare_account("Property", "USD").await;
    let family_sync = kernel::sync::request_family(&w.db, w.family_id)
        .await
        .unwrap()
        .sync_id;

    syncer::perform(&state, family_sync).await.unwrap();

    // Children exist and the family sync waits for them.
    let children: Vec<Uuid> =
        sqlx::query_scalar("SELECT id FROM syncs WHERE parent_id = $1 ORDER BY created_at")
            .bind(family_sync)
            .fetch_all(&*w.db)
            .await
            .unwrap();
    assert_eq!(children.len(), 2);
    assert_eq!(status(&w, family_sync).await, SyncStatus::Syncing);

    for child in &children {
        syncer::perform(&state, *child).await.unwrap();
    }

    assert_eq!(status(&w, family_sync).await, SyncStatus::Completed);
    assert_eq!(counters.accounts.load(Ordering::SeqCst), 2);
    assert_eq!(counters.families.load(Ordering::SeqCst), 1);
    let _ = (a, b);
}

#[tokio::test]
async fn a_failing_child_fails_the_parents() {
    let w = world().await;
    let (state, counters) = state_with_counters(&w);
    let family_sync = new_sync(&w, "Family", w.family_id, SyncStatus::Pending, None).await;
    // The child's account does not exist, so it fails.
    let child = new_sync(
        &w,
        "Account",
        Uuid::new_v4(),
        SyncStatus::Pending,
        Some(family_sync),
    )
    .await;
    SyncRecord::start(&w.db, family_sync, Utc::now().naive_utc())
        .await
        .unwrap();

    syncer::perform(&state, child).await.unwrap();

    assert_eq!(status(&w, child).await, SyncStatus::Failed);
    assert_eq!(status(&w, family_sync).await, SyncStatus::Failed);
    assert_eq!(counters.families.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_failed_parent_stays_failed_when_a_child_succeeds() {
    let w = world().await;
    let (state, _) = state_with_counters(&w);
    let account = w.bare_account("Depository", "USD").await;
    let family_sync = new_sync(&w, "Family", w.family_id, SyncStatus::Pending, None).await;
    let child = new_sync(
        &w,
        "Account",
        account,
        SyncStatus::Pending,
        Some(family_sync),
    )
    .await;
    let now = Utc::now().naive_utc();
    SyncRecord::start(&w.db, family_sync, now).await.unwrap();
    SyncRecord::fail(&w.db, family_sync, "boom", now)
        .await
        .unwrap();

    syncer::perform(&state, child).await.unwrap();

    assert_eq!(status(&w, child).await, SyncStatus::Completed);
    assert_eq!(status(&w, family_sync).await, SyncStatus::Failed);
}

#[tokio::test]
async fn a_sync_staled_mid_run_does_not_fire_post_sync() {
    let w = world().await;
    let (state, counters) = state_with_counters(&w);
    let account = w.bare_account("Depository", "USD").await;
    let sync = new_sync(&w, "Account", account, SyncStatus::Pending, None).await;
    // The cleaner marks the sync stale while it is running: simulate it by staling after start.
    let now = Utc::now().naive_utc();
    SyncRecord::start(&w.db, sync, now).await.unwrap();
    SyncRecord::mark_stale(&w.db, sync, now).await.unwrap();

    syncer::finalize_if_all_children_finalized(&state, sync)
        .await
        .unwrap();

    assert_eq!(status(&w, sync).await, SyncStatus::Stale);
    assert_eq!(counters.accounts.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn cancelling_a_pending_sync_resolves_it_and_the_queued_job_no_ops() {
    let w = world().await;
    let (state, counters) = state_with_counters(&w);
    let account = w.bare_account("Depository", "USD").await;
    let sync = new_sync(&w, "Account", account, SyncStatus::Pending, None).await;

    assert!(syncer::request_cancel(&state, sync).await.unwrap());
    assert_eq!(status(&w, sync).await, SyncStatus::Stale);

    syncer::perform(&state, sync).await.unwrap();
    assert_eq!(status(&w, sync).await, SyncStatus::Stale);
    assert_eq!(counters.accounts.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn cancelling_a_pending_child_finalizes_its_waiting_parent() {
    let w = world().await;
    let (state, counters) = state_with_counters(&w);
    let account = w.bare_account("Depository", "USD").await;
    let parent = new_sync(&w, "Family", w.family_id, SyncStatus::Syncing, None).await;
    let child = new_sync(&w, "Account", account, SyncStatus::Pending, Some(parent)).await;

    assert!(syncer::request_cancel(&state, child).await.unwrap());

    assert_eq!(status(&w, child).await, SyncStatus::Stale);
    assert_eq!(status(&w, parent).await, SyncStatus::Completed);
    assert_eq!(counters.families.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn cancelling_a_terminal_sync_returns_false() {
    let w = world().await;
    let state = app_state(&w.db);
    let account = w.bare_account("Depository", "USD").await;
    let sync = new_sync(&w, "Account", account, SyncStatus::Completed, None).await;

    assert!(!syncer::request_cancel(&state, sync).await.unwrap());
    assert_eq!(status(&w, sync).await, SyncStatus::Completed);
}

#[tokio::test]
async fn cancelling_a_running_tree_stales_pending_children_and_the_root_without_post_sync() {
    let w = world().await;
    let (state, counters) = state_with_counters(&w);
    let account = w.bare_account("Depository", "USD").await;
    let root = new_sync(&w, "Family", w.family_id, SyncStatus::Syncing, None).await;
    let running = new_sync(&w, "Account", account, SyncStatus::Pending, Some(root)).await;
    SyncRecord::start(&w.db, running, Utc::now().naive_utc())
        .await
        .unwrap();
    let account2 = w.bare_account("Property", "USD").await;
    let pending = new_sync(&w, "Account", account2, SyncStatus::Pending, Some(running)).await;

    assert!(syncer::request_cancel(&state, root).await.unwrap());

    assert_eq!(status(&w, pending).await, SyncStatus::Stale);
    assert_eq!(status(&w, running).await, SyncStatus::Syncing);
    assert_eq!(status(&w, root).await, SyncStatus::Syncing);

    syncer::finalize_if_all_children_finalized(&state, running)
        .await
        .unwrap();

    assert_eq!(status(&w, running).await, SyncStatus::Completed);
    assert_eq!(status(&w, root).await, SyncStatus::Stale);
    assert_eq!(counters.accounts.load(Ordering::SeqCst), 1);
    assert_eq!(counters.families.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn the_family_syncer_stops_scheduling_children_once_cancel_is_requested() {
    let w = world().await;
    let (state, _) = state_with_counters(&w);
    w.bare_account("Depository", "USD").await;
    let sync = new_sync(&w, "Family", w.family_id, SyncStatus::Pending, None).await;
    sqlx::query("UPDATE syncs SET cancel_requested_at = now() WHERE id = $1")
        .bind(sync)
        .execute(&*w.db)
        .await
        .unwrap();

    syncer::perform(&state, sync).await.unwrap();

    let children: i64 = sqlx::query_scalar("SELECT count(*) FROM syncs WHERE parent_id = $1")
        .bind(sync)
        .fetch_one(&*w.db)
        .await
        .unwrap();
    assert_eq!(children, 0);
}

#[tokio::test]
async fn a_cancel_requested_sync_does_not_swallow_new_sync_requests() {
    let w = world().await;
    let account = w.bare_account("Depository", "USD").await;
    let old = new_sync(&w, "Account", account, SyncStatus::Syncing, None).await;
    sqlx::query("UPDATE syncs SET cancel_requested_at = now() WHERE id = $1")
        .bind(old)
        .execute(&*w.db)
        .await
        .unwrap();

    let requested = kernel::sync::request(&w.db, account, None).await.unwrap();

    assert!(requested.created);
    assert_ne!(requested.sync_id, old);
}

#[tokio::test]
async fn an_investment_sync_records_the_cost_basis_method() {
    let w = world().await;
    let (state, _) = state_with_counters(&w);
    let account = w.bare_account("Investment", "USD").await;
    let sync = kernel::sync::request(&w.db, account, None)
        .await
        .unwrap()
        .sync_id;

    syncer::perform(&state, sync).await.unwrap();

    let method: Option<String> =
        sqlx::query_scalar("SELECT data->>'cost_basis_method' FROM syncs WHERE id = $1")
            .bind(sync)
            .fetch_one(&*w.db)
            .await
            .unwrap();
    assert!(method.is_some());
}

#[tokio::test]
async fn clean_marks_old_incomplete_syncs_stale() {
    let w = world().await;
    let state = app_state(&w.db);
    let account = w.bare_account("Depository", "USD").await;
    let old = new_sync(&w, "Account", account, SyncStatus::Pending, None).await;
    sqlx::query("UPDATE syncs SET created_at = now() - interval '25 hours' WHERE id = $1")
        .bind(old)
        .execute(&*w.db)
        .await
        .unwrap();
    let fresh = new_sync(&w, "Account", account, SyncStatus::Pending, None).await;

    syncer::clean(&state).await.unwrap();

    assert_eq!(status(&w, old).await, SyncStatus::Stale);
    assert_eq!(status(&w, fresh).await, SyncStatus::Pending);
}

async fn count_syncs(w: &World, account: Uuid) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM syncs WHERE syncable_id = $1")
        .bind(account)
        .fetch_one(&*w.db)
        .await
        .unwrap()
}

async fn request_full_resync(w: &World, sync: Uuid) {
    sqlx::query("UPDATE syncs SET full_resync_requested = true WHERE id = $1")
        .bind(sync)
        .execute(&*w.db)
        .await
        .unwrap();
}

async fn full_resync_requested(w: &World, sync: Uuid) -> bool {
    sqlx::query_scalar("SELECT full_resync_requested FROM syncs WHERE id = $1")
        .bind(sync)
        .fetch_one(&*w.db)
        .await
        .unwrap()
}

#[tokio::test]
async fn a_completed_sync_queues_a_full_follow_up_when_requested() {
    let w = world().await;
    let (state, _) = state_with_counters(&w);
    let account = w.bare_account("Loan", "USD").await;
    let sync = new_sync(&w, "Account", account, SyncStatus::Pending, None).await;
    request_full_resync(&w, sync).await;

    syncer::perform_at(&state, sync, clock()).await.unwrap();

    assert_eq!(status(&w, sync).await, SyncStatus::Completed);
    assert!(!full_resync_requested(&w, sync).await);
    assert_eq!(count_syncs(&w, account).await, 2);
    let (start, end, follow_status): (Option<chrono::NaiveDate>, Option<chrono::NaiveDate>, String) =
        sqlx::query_as(
            "SELECT window_start_date, window_end_date, status FROM syncs              WHERE syncable_id = $1 AND id <> $2",
        )
        .bind(account)
        .bind(sync)
        .fetch_one(&*w.db)
        .await
        .unwrap();
    assert_eq!(
        (start, end, follow_status.as_str()),
        (None, None, "pending")
    );
}

#[tokio::test]
async fn a_follow_up_marks_a_running_partial_sync_instead_of_reusing_it() {
    let w = world().await;
    let (state, _) = state_with_counters(&w);
    let account = w.bare_account("Loan", "USD").await;
    let sync = new_sync(&w, "Account", account, SyncStatus::Pending, None).await;
    request_full_resync(&w, sync).await;
    let running = new_sync(&w, "Account", account, SyncStatus::Syncing, None).await;

    syncer::perform_at(&state, sync, clock()).await.unwrap();

    assert_eq!(count_syncs(&w, account).await, 2);
    assert!(!full_resync_requested(&w, sync).await);
    assert!(full_resync_requested(&w, running).await);
    assert_eq!(status(&w, running).await, SyncStatus::Syncing);
}

#[tokio::test]
async fn a_stale_sync_still_queues_the_full_follow_up() {
    let w = world().await;
    let state = app_state(&w.db);
    let account = w.bare_account("Loan", "USD").await;
    let sync = new_sync(&w, "Account", account, SyncStatus::Syncing, None).await;
    request_full_resync(&w, sync).await;

    SyncRecord::mark_stale(&w.db, sync, Utc::now().naive_utc())
        .await
        .unwrap();
    syncer::queue_full_resync(&state, sync).await;

    assert_eq!(count_syncs(&w, account).await, 2);
    assert!(!full_resync_requested(&w, sync).await);
}

#[tokio::test]
async fn a_cancelled_sync_still_queues_the_full_follow_up() {
    let w = world().await;
    let state = app_state(&w.db);
    let account = w.bare_account("Loan", "USD").await;
    let sync = new_sync(&w, "Account", account, SyncStatus::Syncing, None).await;
    request_full_resync(&w, sync).await;
    sqlx::query("UPDATE syncs SET cancel_requested_at = now() WHERE id = $1")
        .bind(sync)
        .execute(&*w.db)
        .await
        .unwrap();

    syncer::finalize_if_all_children_finalized(&state, sync)
        .await
        .unwrap();

    assert_eq!(status(&w, sync).await, SyncStatus::Stale);
    assert_eq!(count_syncs(&w, account).await, 2);
}

#[tokio::test]
async fn a_stale_sync_without_a_request_queues_nothing() {
    let w = world().await;
    let state = app_state(&w.db);
    let account = w.bare_account("Loan", "USD").await;
    let sync = new_sync(&w, "Account", account, SyncStatus::Syncing, None).await;

    SyncRecord::mark_stale(&w.db, sync, Utc::now().naive_utc())
        .await
        .unwrap();
    syncer::queue_full_resync(&state, sync).await;

    assert_eq!(count_syncs(&w, account).await, 1);
}

#[tokio::test]
async fn a_completed_sync_renders_the_sync_complete_streams_for_its_family() {
    let w = world().await;
    let rendered = Arc::new(AtomicUsize::new(0));
    let mut hooks = Hooks::default();
    let counter = rendered.clone();
    let family_id = w.family_id;
    hooks.add_sync_complete_stream(move |_, context| {
        let counter = counter.clone();
        async move {
            assert_eq!(context.family_id, family_id);
            counter.fetch_add(1, Ordering::SeqCst);
            Ok("<turbo-stream></turbo-stream>".to_string())
        }
    });
    let state = AppState {
        hooks: Arc::new(hooks),
        ..app_state(&w.db)
    };
    let account = w.bare_account("Depository", "USD").await;
    let sync = new_sync(&w, "Account", account, SyncStatus::Pending, None).await;

    syncer::perform_at(&state, sync, clock()).await.unwrap();

    assert_eq!(rendered.load(Ordering::SeqCst), 1);
}
