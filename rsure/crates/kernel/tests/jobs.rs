//! Durable jobs: uniqueness, retries with backoff, cron, and the transactional enqueue of Sure's
//! `ApplicationJob` (`test/jobs/application_job_test.rb`).

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use chrono::{Duration as Span, NaiveDate, NaiveDateTime, TimeZone, Utc};
use kernel::jobs::{
    self, CRON_GRACE, CronEntry, Enqueued, JobOptions, MAX_ATTEMPTS, Registry, Runner,
    RunnerSettings,
};
use kernel::test_support::{self, TestDb};
use serde_json::json;

fn at(h: u32, m: u32) -> NaiveDateTime {
    NaiveDate::from_ymd_opt(2026, 12, 7)
        .unwrap()
        .and_hms_opt(h, m, 0)
        .unwrap()
}

async fn db() -> TestDb {
    test_support::test_db().await
}

fn counting(registry: &mut Registry, name: &str) -> Arc<AtomicUsize> {
    let runs = Arc::new(AtomicUsize::new(0));
    let counter = runs.clone();
    registry.register(name, move |_state, _args| {
        let counter = counter.clone();
        async move {
            counter.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    });
    runs
}

async fn count(db: &TestDb, state: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM rsure_jobs WHERE state = $1")
        .bind(state)
        .fetch_one(&**db)
        .await
        .unwrap()
}

async fn run_all(db: &TestDb, registry: &Registry, now: NaiveDateTime) -> usize {
    let state = test_support::app_state(db);
    let mut ran = 0;
    while jobs::run_next(&state, registry, now).await.unwrap() {
        ran += 1;
    }
    ran
}

fn keyed(key: &str) -> JobOptions {
    JobOptions {
        unique_key: Some(key.to_string()),
        run_at: None,
    }
}

#[tokio::test]
async fn a_job_runs_with_its_arguments_and_is_marked_done() {
    let db = db().await;
    let seen = Arc::new(std::sync::Mutex::new(None));
    let mut registry = Registry::default();
    let sink = seen.clone();
    registry.register("greet", move |_state, args| {
        let sink = sink.clone();
        async move {
            *sink.lock().unwrap() = Some(args);
            Ok(())
        }
    });
    jobs::enqueue(&*db, "greet", &json!({"who": "world"}))
        .await
        .unwrap();

    let ran = run_all(&db, &registry, Utc::now().naive_utc()).await;

    assert_eq!(ran, 1);
    assert_eq!(seen.lock().unwrap().clone(), Some(json!({"who": "world"})));
    assert_eq!(count(&db, "done").await, 1);
}

#[tokio::test]
async fn a_job_enqueued_twice_with_the_same_unique_key_runs_once() {
    let db = db().await;
    let mut registry = Registry::default();
    let runs = counting(&mut registry, "sync_account");

    let first = jobs::enqueue_with(&*db, "sync_account", &json!({}), &keyed("account-1"))
        .await
        .unwrap();
    let second = jobs::enqueue_with(&*db, "sync_account", &json!({}), &keyed("account-1"))
        .await
        .unwrap();
    run_all(&db, &registry, Utc::now().naive_utc()).await;

    assert!(matches!(first, Enqueued::Queued(_)));
    assert_eq!(second, Enqueued::AlreadyPending);
    assert_eq!(runs.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_unique_key_is_free_again_once_the_job_has_run() {
    let db = db().await;
    let mut registry = Registry::default();
    let runs = counting(&mut registry, "sync_account");

    for _ in 0..2 {
        let queued = jobs::enqueue_with(&*db, "sync_account", &json!({}), &keyed("account-1"))
            .await
            .unwrap();
        assert!(matches!(queued, Enqueued::Queued(_)));
        run_all(&db, &registry, Utc::now().naive_utc()).await;
    }

    assert_eq!(runs.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn jobs_not_yet_due_wait() {
    let db = db().await;
    let mut registry = Registry::default();
    let runs = counting(&mut registry, "later");
    let options = JobOptions {
        unique_key: None,
        run_at: Some(at(12, 0)),
    };
    jobs::enqueue_with(&*db, "later", &json!({}), &options)
        .await
        .unwrap();

    run_all(&db, &registry, at(11, 59)).await;
    assert_eq!(runs.load(Ordering::SeqCst), 0);
    run_all(&db, &registry, at(12, 0)).await;

    assert_eq!(runs.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_failing_job_retries_with_backoff_then_fails_for_good() {
    let db = db().await;
    let attempts = Arc::new(AtomicUsize::new(0));
    let mut registry = Registry::default();
    let counter = attempts.clone();
    registry.register("flaky", move |_state, _args| {
        let counter = counter.clone();
        async move {
            counter.fetch_add(1, Ordering::SeqCst);
            anyhow::bail!("provider is down")
        }
    });
    let options = JobOptions {
        unique_key: None,
        run_at: Some(at(8, 0)),
    };
    jobs::enqueue_with(&*db, "flaky", &json!({}), &options)
        .await
        .unwrap();

    let mut now = at(9, 0);
    assert_eq!(run_all(&db, &registry, now).await, 1);
    let (state, run_at, last_error): (String, NaiveDateTime, Option<String>) =
        sqlx::query_as("SELECT state, run_at, last_error FROM rsure_jobs")
            .fetch_one(&*db)
            .await
            .unwrap();
    assert_eq!(state, "pending");
    assert_eq!(
        run_at,
        now + Span::seconds(16),
        "1 attempt: 1^4 + 15 seconds"
    );
    assert_eq!(last_error.as_deref(), Some("provider is down"));

    assert_eq!(run_all(&db, &registry, now + Span::seconds(15)).await, 0);
    now += Span::seconds(16);
    assert_eq!(run_all(&db, &registry, now).await, 1);
    let run_at: NaiveDateTime = sqlx::query_scalar("SELECT run_at FROM rsure_jobs")
        .fetch_one(&*db)
        .await
        .unwrap();
    assert_eq!(
        run_at,
        now + Span::seconds(31),
        "2 attempts: 2^4 + 15 seconds"
    );

    for _ in 2..MAX_ATTEMPTS {
        now += Span::days(30);
        run_all(&db, &registry, now).await;
    }
    assert_eq!(count(&db, "failed").await, 1);
    assert_eq!(attempts.load(Ordering::SeqCst), MAX_ATTEMPTS as usize);
}

#[tokio::test]
async fn a_panicking_job_fails_without_taking_the_worker_down() {
    let db = db().await;
    let mut registry = Registry::default();
    registry.register("boom", |_state, _args| async move {
        panic!("handler bug");
        #[allow(unreachable_code)]
        Ok(())
    });
    let runs = counting(&mut registry, "after");
    jobs::enqueue(&*db, "boom", &json!({})).await.unwrap();
    jobs::enqueue(&*db, "after", &json!({})).await.unwrap();

    run_all(&db, &registry, Utc::now().naive_utc()).await;

    assert_eq!(runs.load(Ordering::SeqCst), 1);
    let error: String = sqlx::query_scalar("SELECT last_error FROM rsure_jobs WHERE name = 'boom'")
        .fetch_one(&*db)
        .await
        .unwrap();
    assert!(error.contains("panicked"), "{error}");
}

#[tokio::test]
async fn a_job_nobody_handles_fails_at_once() {
    let db = db().await;
    jobs::enqueue(&*db, "unknown", &json!({})).await.unwrap();

    run_all(&db, &Registry::default(), Utc::now().naive_utc()).await;

    assert_eq!(count(&db, "failed").await, 1);
}

#[tokio::test]
async fn defers_enqueue_until_the_surrounding_transaction_commits() {
    let db = db().await;
    let mut tx = db.begin().await.unwrap();

    jobs::enqueue(&mut *tx, "canary", &json!({})).await.unwrap();
    let mid_transaction = count(&db, "pending").await;
    tx.commit().await.unwrap();

    assert_eq!(
        mid_transaction, 0,
        "job was enqueued before the transaction committed"
    );
    assert_eq!(count(&db, "pending").await, 1);
}

#[tokio::test]
async fn drops_the_enqueue_when_the_surrounding_transaction_rolls_back() {
    let db = db().await;
    let mut tx = db.begin().await.unwrap();
    jobs::enqueue(&mut *tx, "canary", &json!({})).await.unwrap();

    tx.rollback().await.unwrap();

    assert_eq!(count(&db, "pending").await, 0);
}

#[tokio::test]
async fn enqueues_immediately_when_there_is_no_surrounding_transaction() {
    let db = db().await;

    jobs::enqueue(&*db, "canary", &json!({})).await.unwrap();

    assert_eq!(count(&db, "pending").await, 1);
}

fn hourly() -> Registry {
    let mut registry = Registry::default();
    registry.register("clean_syncs", |_state, _args| async { Ok(()) });
    registry.cron(CronEntry::new("clean_syncs", "0 * * * *", "clean_syncs").unwrap());
    registry
}

fn utc(h: u32, m: u32) -> chrono::DateTime<Utc> {
    Utc.from_utc_datetime(&at(h, m))
}

#[tokio::test]
async fn a_cron_entry_fires_once_per_fire_time_however_often_it_is_checked() {
    let db = db().await;
    let registry = hourly();

    let first = jobs::enqueue_due_crons(&db, &registry, utc(10, 0), CRON_GRACE)
        .await
        .unwrap();
    let again = jobs::enqueue_due_crons(&db, &registry, utc(10, 0), CRON_GRACE)
        .await
        .unwrap();
    run_all(&db, &registry, at(10, 0)).await;
    let after_running = jobs::enqueue_due_crons(&db, &registry, utc(10, 5), CRON_GRACE)
        .await
        .unwrap();
    let next_hour = jobs::enqueue_due_crons(&db, &registry, utc(11, 0), CRON_GRACE)
        .await
        .unwrap();

    assert_eq!((first, again, after_running, next_hour), (1, 0, 0, 1));
}

#[tokio::test]
async fn a_fire_missed_while_down_runs_once_at_start_up_if_within_the_grace_period() {
    let db = db().await;
    let registry = hourly();

    let started_late = jobs::enqueue_due_crons(&db, &registry, utc(10, 9), CRON_GRACE)
        .await
        .unwrap();
    let too_late = jobs::enqueue_due_crons(&db, &registry, utc(11, 30), CRON_GRACE)
        .await
        .unwrap();

    assert_eq!(started_late, 1, "10:00 fire seen at 10:09");
    assert_eq!(
        too_late, 0,
        "11:00 fire seen at 11:30 is past the 10 minute grace"
    );
}

#[tokio::test]
async fn the_grace_period_can_be_raised() {
    let db = db().await;

    let queued = jobs::enqueue_due_crons(&db, &hourly(), utc(11, 30), Span::minutes(45))
        .await
        .unwrap();

    assert_eq!(queued, 1);
}

#[tokio::test]
async fn jobs_stuck_running_after_a_crash_go_back_in_the_queue() {
    let db = db().await;
    sqlx::query(
        "INSERT INTO rsure_jobs (name, state, locked_at) VALUES ('crashed', 'running', $1), ('busy', 'running', $2)",
    )
    .bind(at(7, 0))
    .bind(at(9, 30))
    .execute(&*db)
    .await
    .unwrap();

    let recovered = jobs::recover_stuck(&db, at(10, 0)).await.unwrap();

    assert_eq!(recovered, 1);
    assert_eq!(count(&db, "pending").await, 1);
    assert_eq!(count(&db, "running").await, 1);
}

#[tokio::test]
async fn finished_jobs_are_cleaned_after_a_week() {
    let db = db().await;
    sqlx::query(
        "INSERT INTO rsure_jobs (name, state, updated_at) VALUES ('old', 'done', $1), ('recent', 'done', $2)",
    )
    .bind(at(10, 0) - Span::days(8))
    .bind(at(10, 0) - Span::days(1))
    .execute(&*db)
    .await
    .unwrap();

    let deleted = jobs::clean(&db, at(10, 0)).await.unwrap();

    assert_eq!(deleted, 1);
    assert_eq!(count(&db, "done").await, 1);
}

#[tokio::test]
async fn workers_pick_jobs_up_and_stop_on_shutdown() {
    let db = db().await;
    let mut registry = Registry::default();
    let runs = counting(&mut registry, "work");
    for _ in 0..5 {
        jobs::enqueue(&*db, "work", &json!({})).await.unwrap();
    }

    let runner = Runner::start(
        test_support::app_state(&db),
        Arc::new(registry),
        RunnerSettings {
            workers: 3,
            poll_interval: Duration::from_millis(20),
            cron_grace: CRON_GRACE,
        },
    );
    for _ in 0..200 {
        if runs.load(Ordering::SeqCst) == 5 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    runner.shutdown().await;

    assert_eq!(runs.load(Ordering::SeqCst), 5);
    assert_eq!(count(&db, "done").await, 5);
}
