//! Port of Sure's `RecurringTransaction::Pipeline` tests
//! (`test/models/recurring_transaction/pipeline_test.rb`).
#![allow(clippy::expect_used)]

mod common;
#[path = "common/t3b.rs"]
mod t3b;
#[path = "common/t4.rs"]
mod t4;
#[path = "common/t5.rs"]
mod t5;
#[path = "common/t7.rs"]
mod t7;

use chrono::NaiveDate;
use common::dylan_family;
use feat_recurring::engine::pipeline::{Pipeline, lock_family};
use kernel::models::RecurringStatus;
use rust_decimal::Decimal;
use t3b::Leg;
use t7::{Series, account, clock_on, family_series, series, series_on, start};

fn dec(text: &str) -> Decimal {
    text.parse().expect("decimal literal")
}

fn day(year: i32, month: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(year, month, day).expect("valid date")
}

async fn occurrence_count(db: &kernel::db::Db, series_id: uuid::Uuid) -> i64 {
    sqlx::query_scalar(
        "SELECT COUNT(*) FROM recurring_occurrences WHERE recurring_transaction_id = $1",
    )
    .bind(series_id)
    .fetch_one(db)
    .await
    .expect("occurrence count")
}

#[tokio::test]
async fn run_detects_materializes_and_matches_in_one_pass() {
    let db = start().await;
    let clock = clock_on(day(2026, 8, 10));
    // Three consistent monthly charges: enough for the identifier.
    for i in 0..3u32 {
        let date = day(2026, 8, 9) - chrono::Months::new(i);
        t5::insert_entry(&db, account(), date, dec("42.50"), "USD", "CITY POWER").await;
    }

    let patterns = Pipeline::new(&db, dylan_family(), clock)
        .run(false)
        .await
        .expect("run");
    assert!(patterns >= 1);

    let power = family_series(&db)
        .await
        .into_iter()
        .find(|row| row.name.as_deref() == Some("CITY POWER"))
        .expect("detection creates the series");
    assert_eq!(
        power.status,
        RecurringStatus::Suggested,
        "unclaimed detections land as suggestions"
    );
    assert_eq!(
        occurrence_count(&db, power.id).await,
        0,
        "suggestions materialize nothing"
    );
}

#[tokio::test]
async fn run_without_backfill_never_reconstructs_history() {
    let db = start().await;
    let clock = clock_on(day(2026, 8, 10));
    let gas = series(
        &db,
        Series::new("CITY GAS", dec("55"), 9)
            .status(RecurringStatus::Active)
            .manual(),
    )
    .await;
    t5::insert_entry(
        &db,
        account(),
        day(2026, 6, 9),
        dec("55"),
        "USD",
        "CITY GAS",
    )
    .await;

    // Even when the series has no occurrences yet, a plain run must not backfill: background syncs
    // keep their old cost profile.
    sqlx::query("DELETE FROM recurring_occurrences WHERE recurring_transaction_id = $1")
        .bind(gas.id)
        .execute(&*db)
        .await
        .expect("wipe occurrences");

    Pipeline::new(&db, dylan_family(), clock)
        .run(false)
        .await
        .expect("run");

    let past: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM recurring_occurrences WHERE recurring_transaction_id = $1 AND due_on < $2",
    )
    .bind(gas.id)
    .bind(day(2026, 7, 1))
    .fetch_one(&*db)
    .await
    .expect("past count");
    assert_eq!(
        past, 0,
        "only an explicit backfill request reconstructs history"
    );
}

#[tokio::test]
async fn run_with_backfill_reconstructs_history_and_is_idempotent() {
    let db = start().await;
    let clock = clock_on(day(2026, 8, 10));
    let water = series(
        &db,
        Series::new("CITY WATER", dec("80"), 9)
            .status(RecurringStatus::Active)
            .manual(),
    )
    .await;
    for i in 1..=3u32 {
        let date = day(2026, 8, 9) - chrono::Months::new(i);
        t5::insert_entry(&db, account(), date, dec("80"), "USD", "CITY WATER").await;
    }

    sqlx::query("DELETE FROM recurring_occurrences WHERE recurring_transaction_id = $1")
        .bind(water.id)
        .execute(&*db)
        .await
        .expect("wipe occurrences");

    Pipeline::new(&db, dylan_family(), clock)
        .run(true)
        .await
        .expect("first backfill run");
    let paid_past: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM recurring_occurrences \
         WHERE recurring_transaction_id = $1 AND status = 'paid' AND due_on < $2",
    )
    .bind(water.id)
    .bind(day(2026, 8, 1))
    .fetch_one(&*db)
    .await
    .expect("paid past");
    assert!(
        paid_past >= 1,
        "the backfill reconstructs paid history from real entries"
    );

    let before: Vec<uuid::Uuid> = sqlx::query_scalar(
        "SELECT id FROM recurring_occurrences WHERE recurring_transaction_id = $1 ORDER BY id",
    )
    .bind(water.id)
    .fetch_all(&*db)
    .await
    .expect("ids");
    Pipeline::new(&db, dylan_family(), clock)
        .run(true)
        .await
        .expect("second backfill run");
    let after: Vec<uuid::Uuid> = sqlx::query_scalar(
        "SELECT id FROM recurring_occurrences WHERE recurring_transaction_id = $1 ORDER BY id",
    )
    .bind(water.id)
    .fetch_all(&*db)
    .await
    .expect("ids");
    assert_eq!(
        before, after,
        "backfilling again reconstructs nothing twice"
    );
}

#[tokio::test]
async fn run_with_lock_refuses_to_stack_on_a_held_family_lock() {
    let db = start().await;
    let clock = clock_on(day(2026, 8, 10));
    let held = lock_family(&db, dylan_family())
        .await
        .expect("lock")
        .expect("first lock");

    let result = Pipeline::new(&db, dylan_family(), clock)
        .run_with_lock(false)
        .await
        .expect("run");
    assert_eq!(result, None, "a held lock reports None rather than running");

    drop(held);
}

#[tokio::test]
#[ignore = "asserts the Rails config/database.yml file; Rails-only, no Rust counterpart"]
async fn database_yml_uses_the_username_key_rails_documents() {}

#[tokio::test]
#[ignore = "Rails-only: asserts the resolved ActiveRecord connection config; no Rust counterpart"]
async fn the_resolved_connection_config_exposes_a_username() {}

/// `pending_transfer_leg_pair`-style legs: an outflow "Move to savings" and an inflow on the
/// connected account, linked by a pending auto-match.
async fn pending_savings_transfer(
    db: &kernel::db::Db,
    date: NaiveDate,
    amount: &str,
) -> uuid::Uuid {
    t3b::add_transfer(
        db,
        &Leg::new(account(), date, dec(amount), "Move to savings"),
        &Leg::new(
            common::label("connected"),
            date,
            -dec(amount),
            "Move from checking",
        ),
        "pending",
    )
    .await
}

async fn confirm_transfer(db: &kernel::db::Db, transfer: uuid::Uuid) {
    let mut conn = db.acquire().await.expect("connection");
    feat_transfers::model::confirm(&mut conn, transfer)
        .await
        .expect("transfer confirmed");
}

/// `Date.new(2026, 8, 5) << months` and its 2026-05-05 sibling.
fn months_before(from: NaiveDate, months: u32) -> NaiveDate {
    from.checked_sub_months(chrono::Months::new(months))
        .expect("date in range")
}

#[tokio::test]
async fn run_removes_suggestions_detected_from_charges_later_confirmed_as_transfer_legs() {
    let db = start().await;
    let clock = clock_on(day(2026, 8, 10));
    let mut transfers = Vec::new();
    for month in 0..3 {
        transfers.push(
            pending_savings_transfer(&db, months_before(day(2026, 8, 5), month), "500").await,
        );
    }

    Pipeline::new(&db, dylan_family(), clock)
        .run(false)
        .await
        .expect("run");
    let detected = |rows: Vec<kernel::models::RecurringTransaction>| {
        rows.into_iter()
            .filter(|row| {
                matches!(
                    row.name.as_deref(),
                    Some("Move to savings" | "Move from checking")
                )
            })
            .collect::<Vec<_>>()
    };
    let suggested = detected(family_series(&db).await)
        .into_iter()
        .filter(|row| row.status == RecurringStatus::Suggested)
        .count();
    assert_eq!(
        suggested, 2,
        "both legs are detected while they are ordinary transactions"
    );

    for transfer in transfers {
        confirm_transfer(&db, transfer).await;
    }
    Pipeline::new(&db, dylan_family(), clock)
        .run(false)
        .await
        .expect("run");

    assert!(detected(family_series(&db).await).is_empty());
}

#[tokio::test]
async fn run_keeps_a_suggestion_detection_refreshed_from_ordinary_charges_at_a_new_amount() {
    let db = start().await;
    let clock = clock_on(day(2026, 8, 10));
    let suggestion = series_on(
        &db,
        Series::new("Move to savings", dec("500"), 5)
            .status(RecurringStatus::Suggested)
            .count(3)
            .last(day(2026, 5, 5))
            .next(day(2026, 6, 5)),
        day(2026, 8, 10),
    )
    .await;
    // Older 500 charges were later confirmed as transfer legs...
    for month in 0..3 {
        let transfer =
            pending_savings_transfer(&db, months_before(day(2026, 5, 5), month), "500").await;
        confirm_transfer(&db, transfer).await;
    }
    // ...while the bill itself kept charging, now at 520.
    for month in 0..3 {
        t5::insert_entry(
            &db,
            account(),
            months_before(day(2026, 8, 5), month),
            dec("520"),
            "USD",
            "Move to savings",
        )
        .await;
    }

    Pipeline::new(&db, dylan_family(), clock)
        .run(false)
        .await
        .expect("run");

    assert!(
        family_series(&db)
            .await
            .iter()
            .any(|row| row.id == suggestion.id && row.status == RecurringStatus::Suggested),
        "detection claimed it from ordinary charges this run"
    );
}

#[tokio::test]
async fn run_preloads_recurrence_rules_for_occurrence_generation_instead_of_querying_per_series() {
    use chrono::Datelike;
    let db = start().await;
    let today = day(2026, 8, 10);
    let clock = clock_on(today);
    let mut ids = Vec::new();
    for index in 0..3i64 {
        let due = today + chrono::Duration::days(index + 1);
        let created = series_on(
            &db,
            Series::new(
                &format!("PRELOAD SERIES {index}"),
                Decimal::from(10 + index),
                due.day() as i32,
            )
            .status(RecurringStatus::Active)
            .manual()
            .anchor(due)
            .last(due)
            .next(due),
            today,
        )
        .await;
        ids.push(created.id);
    }
    sqlx::query("DELETE FROM recurring_occurrences WHERE recurring_transaction_id = ANY($1)")
        .bind(&ids)
        .execute(&db as &kernel::db::Db)
        .await
        .expect("occurrences deleted");

    let (run, statements) =
        kernel::test_support::capture_sql(Pipeline::new(&db, dylan_family(), clock).run(false))
            .await;
    run.expect("run");

    let rule_loads: Vec<String> = statements
        .iter()
        .map(|sql| {
            sql.split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .to_lowercase()
        })
        .filter(|sql| sql.starts_with("select") && sql.contains("from recurrence_rules"))
        .collect();
    // Sure isolates the generation stage with stubs and asserts a single load; the other stages here
    // batch their own loads, so the check is that no statement loads the rules of one series.
    let per_series: Vec<_> = rule_loads
        .iter()
        .filter(|sql| sql.contains("recurring_transaction_id = $1"))
        .collect();
    assert!(
        per_series.is_empty(),
        "rules must load in batches, not once per series: {rule_loads:#?}"
    );
    for id in ids {
        assert!(
            occurrence_count(&db, id).await > 0,
            "generation still materializes occurrences"
        );
    }
}
