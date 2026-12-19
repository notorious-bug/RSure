#![allow(clippy::too_many_arguments)]
//! Provider item syncs and balance overrides through the sync engine: a family sync starts a
//! child sync for each item a registered provider type lists, an item sync runs its performer,
//! and provider balance overrides run after an account's balances are materialized.

mod support;

use std::sync::{Arc, Mutex};

use anyhow::anyhow;
use chrono::{NaiveDate, Utc};
use engine_balances::syncer;
use kernel::AppState;
use kernel::hooks::{BalanceOverrideRequest, Hooks, ItemSyncRequest, ProviderItemKind};
use kernel::models::{SyncRecord, SyncStatus};
use kernel::test_support::app_state;
use support::*;
use uuid::Uuid;

/// The provider item type under test: the table and `syncs.syncable_type` that `IbkrItem` uses.
const ITEM: ProviderItemKind = ProviderItemKind {
    syncable_type: "IbkrItem",
    table: "ibkr_items",
};

/// 2026-03-10 noon UTC: the same fixed "today" as the other sync tests.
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

async fn sync_record(w: &World, id: Uuid) -> SyncRecord {
    SyncRecord::find(&w.db, id).await.unwrap().unwrap()
}

async fn ibkr_item(w: &World, scheduled_for_deletion: bool) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO ibkr_items (family_id, name, status, scheduled_for_deletion, created_at, updated_at) \
         VALUES ($1, 'Interactive Brokers', 'good', $2, $3, $3) RETURNING id",
    )
    .bind(w.family_id)
    .bind(scheduled_for_deletion)
    .bind(Utc::now().naive_utc())
    .fetch_one(&*w.db)
    .await
    .unwrap()
}

type Performed = Arc<Mutex<Vec<ItemSyncRequest>>>;

/// App state whose `IbkrItem` type lists `listed` for a family sync and records each performed
/// item sync. The performer fails with `fail_with` when it is set.
fn item_state(
    w: &World,
    listed: Vec<Uuid>,
    performed: Performed,
    fail_with: Option<&'static str>,
) -> AppState {
    let mut hooks = Hooks::default();
    hooks.add_provider_item(
        ITEM,
        move |_, _family_id| {
            let listed = listed.clone();
            async move { Ok(listed) }
        },
        move |_, request| {
            performed.lock().unwrap().push(request);
            async move {
                match fail_with {
                    Some(message) => Err(anyhow!(message)),
                    None => Ok(()),
                }
            }
        },
    );
    AppState {
        hooks: Arc::new(hooks),
        ..app_state(&w.db)
    }
}

/// `(account_id, sync_id, balances present when the override ran)` for each override call.
type Overrides = Arc<Mutex<Vec<(Uuid, Uuid, i64)>>>;

fn override_state(w: &World, failing: bool, recorded: Overrides) -> AppState {
    let mut hooks = Hooks::default();
    hooks.add_balance_override(move |state: AppState, request: BalanceOverrideRequest| {
        let recorded = recorded.clone();
        async move {
            let balances: i64 =
                sqlx::query_scalar("SELECT count(*) FROM balances WHERE account_id = $1")
                    .bind(request.account_id)
                    .fetch_one(&state.db)
                    .await?;
            recorded
                .lock()
                .unwrap()
                .push((request.account_id, request.sync_id, balances));
            if failing {
                return Err(anyhow!("provider rejected the override"));
            }
            Ok(())
        }
    });
    AppState {
        hooks: Arc::new(hooks),
        ..app_state(&w.db)
    }
}

#[tokio::test]
async fn family_sync_starts_a_child_sync_for_each_listed_item_with_the_parent_set() {
    let w = world().await;
    let item = ibkr_item(&w, false).await;
    let performed = Performed::default();
    let state = item_state(&w, vec![item], performed, None);
    let family_sync = kernel::sync::request_family(&w.db, w.family_id)
        .await
        .unwrap()
        .sync_id;
    sqlx::query("UPDATE syncs SET window_start_date = $2, window_end_date = $3 WHERE id = $1")
        .bind(family_sync)
        .bind(days_ago(10))
        .bind(today())
        .execute(&*w.db)
        .await
        .unwrap();

    syncer::perform_at(&state, family_sync, clock())
        .await
        .unwrap();

    let children: Vec<(String, Uuid, Option<NaiveDate>, Option<NaiveDate>)> = sqlx::query_as(
        "SELECT syncable_type, syncable_id, window_start_date, window_end_date \
         FROM syncs WHERE parent_id = $1",
    )
    .bind(family_sync)
    .fetch_all(&*w.db)
    .await
    .unwrap();
    assert_eq!(
        children,
        vec![(
            "IbkrItem".to_string(),
            item,
            Some(days_ago(10)),
            Some(today()),
        )]
    );
    assert_eq!(status(&w, family_sync).await, SyncStatus::Syncing);
}

#[tokio::test]
async fn an_item_sync_runs_its_performer_and_completes() {
    let w = world().await;
    let item = ibkr_item(&w, false).await;
    let performed = Performed::default();
    let state = item_state(&w, vec![], performed.clone(), None);
    let sync = kernel::sync::request_item(&w.db, ITEM, item, None)
        .await
        .unwrap()
        .sync_id;

    syncer::perform_at(&state, sync, clock()).await.unwrap();

    assert_eq!(status(&w, sync).await, SyncStatus::Completed);
    let performed = performed.lock().unwrap();
    assert_eq!(performed.len(), 1);
    assert_eq!(performed[0].sync_id, sync);
    assert_eq!(performed[0].item_id, item);
    assert_eq!(performed[0].family_id, w.family_id);
    assert_eq!(performed[0].today, today());
    assert_eq!(performed[0].window_start, None);
}

#[tokio::test]
async fn a_failing_item_sync_fails_with_the_error_text() {
    let w = world().await;
    let item = ibkr_item(&w, false).await;
    let state = item_state(
        &w,
        vec![],
        Performed::default(),
        Some("ibkr gateway timed out"),
    );
    let sync = kernel::sync::request_item(&w.db, ITEM, item, None)
        .await
        .unwrap()
        .sync_id;

    syncer::perform_at(&state, sync, clock()).await.unwrap();

    let record = sync_record(&w, sync).await;
    assert_eq!(record.status, Some(SyncStatus::Failed));
    assert_eq!(record.error.as_deref(), Some("ibkr gateway timed out"));
}

#[tokio::test]
async fn an_item_scheduled_for_deletion_fails_without_running() {
    let w = world().await;
    let item = ibkr_item(&w, true).await;
    let performed = Performed::default();
    let state = item_state(&w, vec![], performed.clone(), None);
    let sync = kernel::sync::request_item(&w.db, ITEM, item, None)
        .await
        .unwrap()
        .sync_id;

    syncer::perform_at(&state, sync, clock()).await.unwrap();

    let record = sync_record(&w, sync).await;
    assert_eq!(record.status, Some(SyncStatus::Failed));
    assert_eq!(
        record.error.as_deref(),
        Some("Syncable record is scheduled for deletion")
    );
    assert!(performed.lock().unwrap().is_empty());
}

#[tokio::test]
async fn an_account_sync_runs_balance_overrides_after_the_balances_exist() {
    let w = world().await;
    let recorded = Overrides::default();
    let state = override_state(&w, false, recorded.clone());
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
    let balances_after_sync = balance_count(&w, account).await;
    let recorded = recorded.lock().unwrap().clone();
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].0, account);
    assert_eq!(recorded[0].1, sync);
    // The materialized range is already in place when the override runs.
    assert_eq!(recorded[0].2, balances_after_sync);
    assert!(recorded[0].2 > 0);
}

#[tokio::test]
async fn a_failing_balance_override_is_logged_and_does_not_fail_the_sync() {
    let w = world().await;
    let recorded = Overrides::default();
    let state = override_state(&w, true, recorded.clone());
    let account = w
        .account(
            "Depository",
            "USD",
            Ledger {
                entries: vec![opening_anchor(days_ago(3), 100)],
                ..Default::default()
            },
        )
        .await;
    let sync = kernel::sync::request(&w.db, account, None)
        .await
        .unwrap()
        .sync_id;

    syncer::perform_at(&state, sync, clock()).await.unwrap();

    let record = sync_record(&w, sync).await;
    assert_eq!(record.status, Some(SyncStatus::Completed));
    assert_eq!(record.error, None);
    assert_eq!(recorded.lock().unwrap().len(), 1);
}
