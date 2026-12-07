//! `sync::request`, Sure's `Syncable#sync_later`.

use chrono::{Duration, NaiveDate, NaiveDateTime};
use kernel::models::SyncRecord;
use kernel::sync;
use kernel::test_support::{self, TestDb, identify};
use uuid::Uuid;

fn now() -> NaiveDateTime {
    NaiveDate::from_ymd_opt(2026, 12, 7)
        .unwrap()
        .and_hms_opt(10, 0, 0)
        .unwrap()
}

fn day(m: u32, d: u32) -> Option<NaiveDate> {
    NaiveDate::from_ymd_opt(2026, m, d)
}

async fn fixture_db() -> TestDb {
    let db = test_support::test_db().await;
    test_support::fixtures_at(&db, now()).await.unwrap();
    // Start every test with no syncs of its own, whatever the fixtures hold.
    sqlx::query("DELETE FROM syncs")
        .execute(&*db)
        .await
        .unwrap();
    db
}

fn account() -> Uuid {
    identify("depository")
}

async fn request_at(db: &TestDb, at: NaiveDateTime, start: Option<NaiveDate>) -> sync::Requested {
    let mut tx = db.begin().await.unwrap();
    let requested = sync::request_in(&mut tx, account(), start, at)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    requested
}

async fn jobs(db: &TestDb) -> Vec<(String, Option<String>, serde_json::Value)> {
    sqlx::query_as("SELECT name, unique_key, args FROM rsure_jobs ORDER BY created_at")
        .fetch_all(&**db)
        .await
        .unwrap()
}

#[tokio::test]
async fn requesting_a_sync_records_it_and_enqueues_sync_account_keyed_by_the_account() {
    let db = fixture_db().await;

    let requested = request_at(&db, now(), day(3, 1)).await;

    assert!(requested.created);
    let sync = SyncRecord::find(&db, requested.sync_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(sync.syncable_type, "Account");
    assert_eq!(sync.syncable_id, account());
    assert_eq!(sync.window_start_date, day(3, 1));
    assert_eq!(sync.window_end_date, None);
    let jobs = jobs(&db).await;
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].0, "sync_account");
    assert_eq!(jobs[0].1.as_deref(), Some(account().to_string().as_str()));
    assert_eq!(jobs[0].2["sync_id"], requested.sync_id.to_string());
    assert_eq!(jobs[0].2["account_id"], account().to_string());
}

#[tokio::test]
async fn a_second_request_reuses_the_recent_sync_and_merges_the_window_to_the_earliest_start() {
    let db = fixture_db().await;
    let first = request_at(&db, now(), day(3, 1)).await;

    let earlier = request_at(&db, now() + Duration::minutes(1), day(1, 15)).await;
    let later = request_at(&db, now() + Duration::minutes(2), day(6, 1)).await;

    assert_eq!(
        earlier,
        sync::Requested {
            sync_id: first.sync_id,
            created: false
        }
    );
    assert_eq!(later.sync_id, first.sync_id);
    let sync = SyncRecord::find(&db, first.sync_id).await.unwrap().unwrap();
    assert_eq!(sync.window_start_date, day(1, 15));
    assert_eq!(jobs(&db).await.len(), 1, "one job, not three");
}

#[tokio::test]
async fn a_request_for_the_whole_history_opens_the_window() {
    let db = fixture_db().await;
    let first = request_at(&db, now(), day(3, 1)).await;

    request_at(&db, now() + Duration::minutes(1), None).await;

    let sync = SyncRecord::find(&db, first.sync_id).await.unwrap().unwrap();
    assert_eq!(sync.window_start_date, None);
}

#[tokio::test]
async fn a_sync_that_already_started_keeps_its_window_and_no_second_one_is_made() {
    let db = fixture_db().await;
    let first = request_at(&db, now(), day(3, 1)).await;
    SyncRecord::start(&db, first.sync_id, now()).await.unwrap();

    let again = request_at(&db, now() + Duration::minutes(1), day(1, 1)).await;

    assert!(!again.created);
    let sync = SyncRecord::find(&db, first.sync_id).await.unwrap().unwrap();
    assert_eq!(sync.window_start_date, day(3, 1));
}

#[tokio::test]
async fn a_sync_older_than_five_minutes_is_taken_for_lost_and_replaced() {
    let db = fixture_db().await;
    let first = request_at(&db, now(), day(3, 1)).await;

    let later = request_at(&db, now() + Duration::minutes(6), day(3, 1)).await;

    assert!(later.created);
    assert_ne!(later.sync_id, first.sync_id);
    assert_eq!(
        jobs(&db).await.len(),
        1,
        "the unique key still holds the pending job"
    );
}

#[tokio::test]
async fn a_request_in_a_transaction_that_rolls_back_leaves_nothing() {
    let db = fixture_db().await;
    let mut tx = db.begin().await.unwrap();
    sync::request_in(&mut tx, account(), None, now())
        .await
        .unwrap();

    tx.rollback().await.unwrap();

    assert!(jobs(&db).await.is_empty());
    let syncs: i64 = sqlx::query_scalar("SELECT count(*) FROM syncs")
        .fetch_one(&*db)
        .await
        .unwrap();
    assert_eq!(syncs, 0);
}

#[tokio::test]
async fn requests_made_at_the_same_moment_make_one_sync() {
    let db = fixture_db().await;
    let state = test_support::app_state(&db);

    let results =
        futures::future::join_all((0..5).map(|_| sync::request(&state.db, account(), day(3, 1))))
            .await;

    let created = results
        .iter()
        .filter(|r| r.as_ref().unwrap().created)
        .count();
    assert_eq!(created, 1);
    assert_eq!(jobs(&db).await.len(), 1);
}

#[tokio::test]
async fn an_unknown_account_is_an_error() {
    let db = fixture_db().await;

    let result = sync::request(&db, Uuid::new_v4(), None).await;

    assert!(result.is_err());
}

#[tokio::test]
async fn a_family_sync_enqueues_sync_family_keyed_by_the_family() {
    let db = fixture_db().await;
    let family = identify("dylan_family");
    let mut tx = db.begin().await.unwrap();

    let requested = sync::request_family_in(&mut tx, family, now())
        .await
        .unwrap();
    tx.commit().await.unwrap();

    assert!(requested.created);
    let jobs = jobs(&db).await;
    assert_eq!(jobs[0].0, "sync_family");
    assert_eq!(jobs[0].1.as_deref(), Some(family.to_string().as_str()));
}
