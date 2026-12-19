//! `MarketDataScheduler`, ported from `test/services/market_data_scheduler_test.rb`.
//!
//! Sure rewrites a sidekiq-cron entry from the settings. Here the schedule is a pure check of the
//! settings and the clock (`due_import`), so the Sure tests assert which instant is due. The queueing
//! and the debug log are asserted against the database.

#[path = "market_data_support/mod.rs"]
mod support;

use chrono::{DateTime, TimeZone, Utc};
use kernel::models::Settings;
use kernel::test_support::test_db;
use market_data::scheduler::{
    JOB_NAME, MarketDataSchedule, capture_sync_failure, due_import, run_schedule,
};
use serde_json::json;

/// 2026-12-21 is a Monday, so the weekday schedule applies.
fn at(day: u32, hour: u32, minute: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, day, hour, minute, 0)
        .unwrap()
}

fn schedule(enabled: bool, time: &str, timezone: &str) -> MarketDataSchedule {
    MarketDataSchedule {
        enabled,
        time: time.to_string(),
        timezone: timezone.to_string(),
    }
}

/// Sure: test/services/market_data_scheduler_test.rb: "sync! creates a cron job with the correct UTC cron string when enabled"
#[test]
fn sync_creates_a_cron_job_with_the_correct_utc_cron_string_when_enabled() {
    let settings = schedule(true, "18:00", "UTC");
    assert_eq!(due_import(&settings, at(21, 18, 0)), Some(at(21, 18, 0)));
    // Weekdays only: the Saturday before is not a fire.
    assert_eq!(due_import(&settings, at(19, 18, 0)), None);
}

/// Sure: test/services/market_data_scheduler_test.rb: "upsert_job embeds the configured IANA timezone instead of converting to UTC"
#[test]
fn the_configured_time_is_read_in_the_configured_zone() {
    // 22:00 Pacific on Monday 21 December is 06:00 UTC on Tuesday 22 December.
    let settings = schedule(true, "22:00", "Pacific Time (US & Canada)");
    assert_eq!(due_import(&settings, at(22, 6, 0)), Some(at(22, 6, 0)));
    assert_eq!(due_import(&settings, at(21, 22, 0)), None);
}

/// Sure: test/services/market_data_scheduler_test.rb: "sync! removes the cron job when disabled"
#[test]
fn nothing_is_due_when_disabled() {
    let settings = schedule(false, "18:00", "UTC");
    assert_eq!(due_import(&settings, at(21, 18, 0)), None);
}

/// Sure: test/services/market_data_scheduler_test.rb: "upsert_job falls back to the default time on an invalid time format"
#[test]
fn an_invalid_time_falls_back_to_the_default_time() {
    let settings = schedule(true, "not-a-time", "UTC");
    assert_eq!(due_import(&settings, at(21, 22, 0)), Some(at(21, 22, 0)));
    assert_eq!(due_import(&settings, at(21, 18, 0)), None);
}

/// Sure: test/services/market_data_scheduler_test.rb: "the timezone-suffixed cron formats MarketDataScheduler emits are accepted by the installed Sidekiq::Cron parser"
#[tokio::test]
#[ignore = "sidekiq-cron is not used: the zone is a separate setting parsed by chrono-tz, so there is no cron string to validate"]
async fn the_timezone_suffixed_cron_formats_are_accepted_by_the_installed_parser() {}

/// Sure: test/services/market_data_scheduler_test.rb: "capture_sync_failure writes an error entry to the debug log"
#[tokio::test]
async fn capture_sync_failure_writes_an_error_entry_to_the_debug_log() {
    let db = test_db().await;
    Settings::set(&db, "market_data_sync_time", json!("18:30"))
        .await
        .unwrap();
    Settings::set(&db, "market_data_sync_timezone", json!("Europe/Berlin"))
        .await
        .unwrap();

    let error = anyhow::anyhow!("redis down");
    capture_sync_failure(&db, &error, "Sidekiq startup").await;

    let row: (String, String, String, serde_json::Value) = sqlx::query_as(
        "SELECT level, source, message, metadata FROM debug_log_entries WHERE category = 'market_data_schedule'",
    )
    .fetch_one(&*db)
    .await
    .unwrap();
    assert_eq!(row.0, "error");
    assert_eq!(row.1, "Sidekiq startup");
    assert_eq!(row.2, "Market data schedule could not be applied");
    assert_eq!(row.3["exception_message"], "redis down");
    assert_eq!(row.3["time"], "18:30");
    assert_eq!(row.3["timezone"], "Europe/Berlin");
}

/// Sure: test/services/market_data_scheduler_test.rb: "capture_sync_failure never raises when the settings cannot be read"
#[tokio::test]
async fn capture_sync_failure_never_raises_when_the_settings_cannot_be_read() {
    let db = test_db().await;
    db.close().await;

    // Neither the settings nor the debug log can be written: the call still returns.
    capture_sync_failure(&db, &anyhow::anyhow!("boom"), "Sidekiq startup").await;
}

/// The schedule job queues one import per fire: later runs in the grace period, and runs after the
/// import has finished, do not queue it again.
#[tokio::test]
async fn run_schedule_queues_one_import_per_fire() {
    let db = test_db().await;
    Settings::set(&db, "market_data_sync_time", json!("12:00"))
        .await
        .unwrap();
    Settings::set(&db, "market_data_sync_timezone", json!("UTC"))
        .await
        .unwrap();

    assert!(run_schedule(&db, at(21, 12, 0)).await.unwrap());
    assert!(!run_schedule(&db, at(21, 12, 3)).await.unwrap());
    sqlx::query("UPDATE rsure_jobs SET state = 'done' WHERE name = $1")
        .bind(JOB_NAME)
        .execute(&*db)
        .await
        .unwrap();
    assert!(
        !run_schedule(&db, at(21, 12, 5)).await.unwrap(),
        "a finished import is not queued again"
    );

    let queued: i64 = support::count(
        &db,
        "SELECT count(*) FROM rsure_jobs WHERE name = 'import_market_data'",
    )
    .await;
    assert_eq!(queued, 1);
    let args: serde_json::Value =
        sqlx::query_scalar("SELECT args FROM rsure_jobs WHERE name = 'import_market_data'")
            .fetch_one(&*db)
            .await
            .unwrap();
    assert_eq!(args, json!({ "mode": "full", "clear_cache": false }));
}

/// Outside the grace period no fire is due, and nothing is queued.
#[tokio::test]
async fn run_schedule_queues_nothing_outside_the_grace_period() {
    let db = test_db().await;
    Settings::set(&db, "market_data_sync_time", json!("12:00"))
        .await
        .unwrap();
    Settings::set(&db, "market_data_sync_timezone", json!("UTC"))
        .await
        .unwrap();

    assert!(!run_schedule(&db, at(21, 12, 40)).await.unwrap());
    assert_eq!(
        support::count(&db, "SELECT count(*) FROM rsure_jobs").await,
        0
    );
}
