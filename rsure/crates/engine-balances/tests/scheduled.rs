#![allow(clippy::too_many_arguments)]
//! Port of Sure's `test/jobs/entry_scheduled_sync_job_test.rb`.

mod support;

use chrono::{DateTime, NaiveDateTime, Utc};
use engine_balances::scheduled;
use kernel::test_support::app_state;
use serde_json::json;
use support::*;
use uuid::Uuid;

fn clock() -> DateTime<Utc> {
    today().and_hms_opt(12, 0, 0).unwrap().and_utc()
}

async fn set_zone(w: &World, zone: &str) {
    sqlx::query("UPDATE families SET timezone = $1 WHERE id = $2")
        .bind(zone)
        .bind(w.family_id)
        .execute(&*w.db)
        .await
        .unwrap();
}

async fn scheduled_jobs(w: &World) -> Vec<(serde_json::Value, NaiveDateTime)> {
    sqlx::query_as(
        "SELECT args, run_at FROM rsure_jobs WHERE name = 'entry_scheduled_sync' ORDER BY run_at, id",
    )
    .fetch_all(&*w.db)
    .await
    .unwrap()
}

async fn syncs_of(w: &World, account: Uuid) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM syncs WHERE syncable_id = $1")
        .bind(account)
        .fetch_one(&*w.db)
        .await
        .unwrap()
}

#[tokio::test]
async fn schedule_for_enqueues_a_job_for_the_entrys_date_when_scheduled() {
    let w = world().await;
    let account = w.bare_account("Depository", "USD").await;
    let entry = w.entry(account, "USD", &txn(days_from_now(3), 10)).await;

    assert!(
        scheduled::schedule_for_at(&w.db, entry, clock())
            .await
            .unwrap()
    );

    let jobs = scheduled_jobs(&w).await;
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].0["entry_id"], json!(entry));
    assert_eq!(jobs[0].0["account_id"], json!(account));
}

#[tokio::test]
async fn schedule_for_runs_just_after_midnight_in_the_familys_timezone() {
    let w = world().await;
    set_zone(&w, "America/New_York").await;
    let account = w.bare_account("Depository", "USD").await;
    let date = days_from_now(3);
    let entry = w.entry(account, "USD", &txn(date, 10)).await;

    scheduled::schedule_for_at(&w.db, entry, clock())
        .await
        .unwrap();

    // 2026-03-13 is on US daylight time (UTC-4): 00:05 local is 04:05 UTC.
    let expected = date.and_hms_opt(4, 5, 0).unwrap();
    assert_eq!(scheduled_jobs(&w).await[0].1, expected);
}

#[tokio::test]
async fn schedule_for_enqueues_when_the_entry_is_tomorrow_in_the_familys_zone() {
    let w = world().await;
    set_zone(&w, "America/Los_Angeles").await;
    let account = w.bare_account("Depository", "USD").await;
    // 04:00 UTC on the 11th is 21:00 on the 10th in Los Angeles (UTC-7): the app calls the 11th
    // today, the family still calls it tomorrow.
    let date = chrono::NaiveDate::from_ymd_opt(2026, 3, 11).unwrap();
    let entry = w.entry(account, "USD", &txn(date, 10)).await;
    let now = date.and_hms_opt(4, 0, 0).unwrap().and_utc();

    assert!(scheduled::schedule_for_at(&w.db, entry, now).await.unwrap());

    // 00:05 on the 11th in Los Angeles.
    assert_eq!(
        scheduled_jobs(&w).await[0].1,
        date.and_hms_opt(7, 5, 0).unwrap()
    );
}

#[tokio::test]
async fn schedule_for_does_nothing_for_a_non_scheduled_entry() {
    let w = world().await;
    let account = w.bare_account("Depository", "USD").await;
    let entry = w.entry(account, "USD", &txn(today(), 10)).await;

    assert!(
        !scheduled::schedule_for_at(&w.db, entry, clock())
            .await
            .unwrap()
    );
    assert!(scheduled_jobs(&w).await.is_empty());
}

#[tokio::test]
async fn schedule_for_entries_enqueues_one_job_per_account_and_date() {
    let w = world().await;
    let account = w.bare_account("Depository", "USD").await;
    let date = days_from_now(3);
    let first = w.entry(account, "USD", &txn(date, 1)).await;
    let second = w.entry(account, "USD", &txn(date, 2)).await;
    let later = w
        .entry(account, "USD", &txn(date + chrono::Days::new(1), 3))
        .await;
    let current = w.entry(account, "USD", &txn(today(), 4)).await;

    let count =
        scheduled::schedule_for_entries_at(&w.db, &[first, second, later, current], clock())
            .await
            .unwrap();

    assert_eq!(count, 2);
    assert_eq!(scheduled_jobs(&w).await.len(), 2);
}

#[tokio::test]
async fn schedule_for_entries_includes_entries_dated_tomorrow_in_the_familys_zone() {
    let w = world().await;
    set_zone(&w, "America/Los_Angeles").await;
    let account = w.bare_account("Depository", "USD").await;
    let date = chrono::NaiveDate::from_ymd_opt(2026, 3, 11).unwrap();
    let entry = w.entry(account, "USD", &txn(date, 10)).await;
    let now = date.and_hms_opt(4, 0, 0).unwrap().and_utc();

    let count = scheduled::schedule_for_entries_at(&w.db, &[entry], now)
        .await
        .unwrap();

    assert_eq!(count, 1);
}

#[tokio::test]
async fn schedule_for_entries_does_not_touch_entries_dated_before_yesterday() {
    let w = world().await;
    let account = w.bare_account("Depository", "USD").await;
    let recent = w.entry(account, "USD", &txn(days_from_now(3), 1)).await;
    let old = w.entry(account, "USD", &txn(days_ago(30), 2)).await;
    let older = w.entry(account, "USD", &txn(days_ago(700), 3)).await;

    let count = scheduled::schedule_for_entries_at(&w.db, &[recent, old, older], clock())
        .await
        .unwrap();

    assert_eq!(count, 1);
    assert_eq!(scheduled_jobs(&w).await[0].0["entry_id"], json!(recent));
}

#[tokio::test]
async fn perform_syncs_the_entrys_account() {
    let w = world().await;
    let state = app_state(&w.db);
    let account = w.bare_account("Depository", "USD").await;
    let entry = w.entry(account, "USD", &txn(days_from_now(3), 10)).await;

    scheduled::perform(&state, json!({ "entry_id": entry }))
        .await
        .unwrap();

    assert_eq!(syncs_of(&w, account).await, 1);
}

#[tokio::test]
async fn perform_still_syncs_the_account_when_the_representative_entry_was_deleted() {
    let w = world().await;
    let state = app_state(&w.db);
    let account = w.bare_account("Depository", "USD").await;
    let entry = w.entry(account, "USD", &txn(days_from_now(3), 10)).await;
    sqlx::query("DELETE FROM entries WHERE id = $1")
        .bind(entry)
        .execute(&*w.db)
        .await
        .unwrap();

    scheduled::perform(&state, json!({ "entry_id": entry, "account_id": account }))
        .await
        .unwrap();

    assert_eq!(syncs_of(&w, account).await, 1);
}

#[tokio::test]
async fn perform_is_a_no_op_when_the_entry_no_longer_exists() {
    let w = world().await;
    let state = app_state(&w.db);

    scheduled::perform(&state, json!({ "entry_id": Uuid::new_v4() }))
        .await
        .unwrap();

    let syncs: i64 = sqlx::query_scalar("SELECT count(*) FROM syncs")
        .fetch_one(&*w.db)
        .await
        .unwrap();
    assert_eq!(syncs, 0);
}

/// The hook uses the real clock, unlike the fixed `today()` of the other tests.
fn real_today() -> chrono::NaiveDate {
    Utc::now().date_naive()
}

async fn fire(w: &World, entry: Uuid, account: Uuid, change: kernel::hooks::EntryChange) {
    let mut hooks = kernel::hooks::Hooks::default();
    engine_balances::register_hooks(&mut hooks);
    let errors = hooks
        .fire_entry_changed(
            &app_state(&w.db),
            kernel::hooks::EntryChanged {
                family_id: w.family_id,
                account_id: account,
                entry_id: entry,
                change,
                date: real_today(),
            },
        )
        .await;
    assert!(errors.is_empty(), "{errors:?}");
}

#[tokio::test]
async fn a_written_future_dated_entry_schedules_its_sync_through_the_hook() {
    let w = world().await;
    let account = w.bare_account("Depository", "USD").await;
    let entry = w
        .entry(
            account,
            "USD",
            &txn(real_today() + chrono::Duration::days(3), 10),
        )
        .await;

    fire(&w, entry, account, kernel::hooks::EntryChange::Created).await;

    assert_eq!(scheduled_jobs(&w).await.len(), 1);
}

#[tokio::test]
async fn a_written_past_dated_entry_schedules_nothing_through_the_hook() {
    let w = world().await;
    let account = w.bare_account("Depository", "USD").await;
    let entry = w
        .entry(
            account,
            "USD",
            &txn(real_today() - chrono::Duration::days(3), 10),
        )
        .await;

    fire(&w, entry, account, kernel::hooks::EntryChange::Updated).await;

    assert!(scheduled_jobs(&w).await.is_empty());
}

#[tokio::test]
async fn a_deleted_entry_schedules_nothing_through_the_hook() {
    let w = world().await;
    let account = w.bare_account("Depository", "USD").await;
    let entry = w
        .entry(
            account,
            "USD",
            &txn(real_today() + chrono::Duration::days(3), 10),
        )
        .await;

    fire(&w, entry, account, kernel::hooks::EntryChange::Deleted).await;

    assert!(scheduled_jobs(&w).await.is_empty());
}
