//! Port of the parts of `test/models/sync_test.rb` that are about the `syncs` row: staleness,
//! ordering, visibility and window widening. The syncer itself (perform, nested syncs,
//! cancellation, follow-ups) is the balance engine's (WS-12), and the provider-item and API
//! tests are backlog.

use chrono::{Duration, NaiveDate, NaiveDateTime};
use kernel::models::{NewSync, SyncRecord, SyncStatus, VISIBLE_FOR};
use kernel::test_support::{self, TestDb, identify};
use uuid::Uuid;

fn now() -> NaiveDateTime {
    NaiveDate::from_ymd_opt(2026, 12, 7)
        .unwrap()
        .and_hms_opt(10, 30, 0)
        .unwrap()
}

async fn fixture_db() -> TestDb {
    let db = test_support::test_db().await;
    test_support::fixtures_at(&db, now()).await.unwrap();
    db
}

fn account_sync(label: &str) -> NewSync {
    NewSync::new("Account", identify(label), now())
}

#[tokio::test]
async fn clean_marks_stale_incomplete_rows() {
    let db = fixture_db().await;
    let stale_pending = SyncRecord::insert(
        &db,
        NewSync {
            status: SyncStatus::Pending,
            created_at: now() - Duration::hours(25),
            ..account_sync("depository")
        },
    )
    .await
    .unwrap();
    let stale_syncing = SyncRecord::insert(
        &db,
        NewSync {
            status: SyncStatus::Syncing,
            created_at: now() - Duration::hours(25),
            pending_at: Some(now() - Duration::hours(24)),
            syncing_at: Some(now() - Duration::hours(23)),
            ..account_sync("depository")
        },
    )
    .await
    .unwrap();

    SyncRecord::clean(&db, now()).await.unwrap();

    for id in [stale_pending.id, stale_syncing.id] {
        let sync = SyncRecord::find(&db, id).await.unwrap().unwrap();
        assert_eq!(sync.status, Some(SyncStatus::Stale));
    }
}

#[tokio::test]
async fn clean_leaves_recent_and_completed_syncs_alone() {
    let db = fixture_db().await;
    let recent = SyncRecord::insert(
        &db,
        NewSync {
            status: SyncStatus::Syncing,
            ..account_sync("depository")
        },
    )
    .await
    .unwrap();
    let old_completed = SyncRecord::insert(
        &db,
        NewSync {
            status: SyncStatus::Completed,
            created_at: now() - Duration::hours(30),
            ..account_sync("depository")
        },
    )
    .await
    .unwrap();

    SyncRecord::clean(&db, now()).await.unwrap();

    let recent = SyncRecord::find(&db, recent.id).await.unwrap().unwrap();
    let old_completed = SyncRecord::find(&db, old_completed.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(recent.status, Some(SyncStatus::Syncing));
    assert_eq!(old_completed.status, Some(SyncStatus::Completed));
}

#[tokio::test]
async fn ordered_uses_id_as_deterministic_tie_breaker() {
    let db = fixture_db().await;
    let mut ids = [Uuid::new_v4(), Uuid::new_v4()];
    ids.sort();
    let [older_id, newer_id] = ids;
    for (id, account) in [(older_id, "depository"), (newer_id, "connected")] {
        SyncRecord::insert(
            &db,
            NewSync {
                id: Some(id),
                status: SyncStatus::Completed,
                ..account_sync(account)
            },
        )
        .await
        .unwrap();
    }

    let ordered = SyncRecord::ordered(&db, &[older_id, newer_id])
        .await
        .unwrap();

    assert_eq!(
        ordered.iter().map(|s| s.id).collect::<Vec<_>>(),
        [newer_id, older_id]
    );
}

#[tokio::test]
async fn visible_matches_visible_scope_for_in_progress_syncs() {
    let db = fixture_db().await;
    let sync = SyncRecord::insert(
        &db,
        NewSync {
            status: SyncStatus::Syncing,
            ..account_sync("depository")
        },
    )
    .await
    .unwrap();

    assert!(sync.visible(now()));
    let visible = SyncRecord::visible_syncs(&db, now()).await.unwrap();
    assert!(visible.iter().any(|s| s.id == sync.id));
}

#[tokio::test]
async fn visible_excludes_stale_in_progress_syncs_outside_visible_for_window() {
    let db = fixture_db().await;
    let sync = SyncRecord::insert(
        &db,
        NewSync {
            status: SyncStatus::Syncing,
            created_at: now() - VISIBLE_FOR - Duration::minutes(1),
            ..account_sync("depository")
        },
    )
    .await
    .unwrap();

    assert!(!sync.visible(now()));
    let visible = SyncRecord::visible_syncs(&db, now()).await.unwrap();
    assert!(!visible.iter().any(|s| s.id == sync.id));
}

#[tokio::test]
async fn cancel_requested_syncs_are_not_visible() {
    let db = fixture_db().await;
    let sync = SyncRecord::insert(
        &db,
        NewSync {
            status: SyncStatus::Syncing,
            cancel_requested_at: Some(now()),
            ..account_sync("depository")
        },
    )
    .await
    .unwrap();

    assert!(!sync.visible(now()));
    assert!(
        !SyncRecord::visible_syncs(&db, now())
            .await
            .unwrap()
            .iter()
            .any(|s| s.id == sync.id)
    );
}

#[tokio::test]
async fn any_incomplete_for_fires_on_a_sync_against_the_family_itself() {
    let db = fixture_db().await;
    let family = identify("dylan_family");
    assert!(
        !SyncRecord::any_incomplete_for_family(&db, family)
            .await
            .unwrap()
    );

    SyncRecord::insert(
        &db,
        NewSync {
            status: SyncStatus::Syncing,
            ..NewSync::new("Family", family, now())
        },
    )
    .await
    .unwrap();

    assert!(
        SyncRecord::any_incomplete_for_family(&db, family)
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn any_incomplete_for_fires_on_a_sync_against_one_of_the_familys_accounts_and_only_its_own() {
    let db = fixture_db().await;
    SyncRecord::insert(
        &db,
        NewSync {
            status: SyncStatus::Pending,
            ..account_sync("depository")
        },
    )
    .await
    .unwrap();

    assert!(
        SyncRecord::any_incomplete_for_family(&db, identify("dylan_family"))
            .await
            .unwrap()
    );
    assert!(
        !SyncRecord::any_incomplete_for_family(&db, identify("empty"))
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn expand_window_if_needed_widens_start_and_end_dates_on_a_pending_sync() {
    let db = fixture_db().await;
    let day = |d: u32| NaiveDate::from_ymd_opt(2026, 12, d).unwrap();
    let sync = SyncRecord::insert(
        &db,
        NewSync {
            window_start_date: Some(day(6)),
            window_end_date: Some(day(6)),
            ..account_sync("depository")
        },
    )
    .await
    .unwrap();

    SyncRecord::expand_window_if_needed(&db, sync.id, Some(day(2)), Some(day(7)))
        .await
        .unwrap();

    let sync = SyncRecord::find(&db, sync.id).await.unwrap().unwrap();
    assert_eq!(sync.window_start_date, Some(day(2)));
    assert_eq!(sync.window_end_date, Some(day(7)));
}

#[tokio::test]
async fn expand_window_if_needed_makes_a_window_unbounded_when_either_side_is() {
    let db = fixture_db().await;
    let day = |d: u32| NaiveDate::from_ymd_opt(2026, 12, d).unwrap();
    let sync = SyncRecord::insert(
        &db,
        NewSync {
            window_start_date: Some(day(6)),
            window_end_date: Some(day(6)),
            ..account_sync("depository")
        },
    )
    .await
    .unwrap();

    // A request for the whole history widens the pending sync to the whole history.
    SyncRecord::expand_window_if_needed(&db, sync.id, None, None)
        .await
        .unwrap();

    let sync = SyncRecord::find(&db, sync.id).await.unwrap().unwrap();
    assert_eq!(sync.window_start_date, None);
    assert_eq!(sync.window_end_date, None);
}

#[tokio::test]
async fn expand_window_if_needed_leaves_a_sync_that_already_started_alone() {
    let db = fixture_db().await;
    let day = |d: u32| NaiveDate::from_ymd_opt(2026, 12, d).unwrap();
    let sync = SyncRecord::insert(
        &db,
        NewSync {
            status: SyncStatus::Syncing,
            window_start_date: Some(day(6)),
            window_end_date: Some(day(6)),
            ..account_sync("depository")
        },
    )
    .await
    .unwrap();

    SyncRecord::expand_window_if_needed(&db, sync.id, Some(day(1)), Some(day(7)))
        .await
        .unwrap();

    let sync = SyncRecord::find(&db, sync.id).await.unwrap().unwrap();
    assert_eq!(sync.window_start_date, Some(day(6)));
}

#[tokio::test]
async fn transitions_follow_the_sync_state_machine() {
    let db = fixture_db().await;
    let sync = SyncRecord::insert(&db, account_sync("depository"))
        .await
        .unwrap();

    assert!(
        !SyncRecord::complete(&db, sync.id, now()).await.unwrap(),
        "pending cannot complete"
    );
    assert!(SyncRecord::start(&db, sync.id, now()).await.unwrap());
    assert!(
        !SyncRecord::start(&db, sync.id, now()).await.unwrap(),
        "already syncing"
    );
    assert!(SyncRecord::complete(&db, sync.id, now()).await.unwrap());

    let sync = SyncRecord::find(&db, sync.id).await.unwrap().unwrap();
    assert_eq!(sync.status, Some(SyncStatus::Completed));
    assert_eq!(sync.syncing_at, Some(now()));
    assert_eq!(sync.completed_at, Some(now()));
    assert!(
        !SyncRecord::fail(&db, sync.id, "late", now()).await.unwrap(),
        "completed cannot fail"
    );
}
