//! Port of Sure's `test/models/recurring_transaction/transfer_series_pipeline_test.rb`: the whole
//! pipeline (Pipeline, HistoryBackfiller, then the Matcher) over sibling transfer series.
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
use common::{dylan_family, label};
use feat_recurring::engine::history_backfiller::HistoryBackfiller;
use feat_recurring::engine::matcher::Matcher;
use feat_recurring::engine::occurrence_generator::Clock;
use feat_recurring::engine::pipeline::Pipeline;
use feat_recurring::engine::series_create;
use kernel::db::Db;
use kernel::models::RecurringTransaction;
use rust_decimal::Decimal;
use serde_json::json;
use t3b::Leg;
use t7::{account, clock_on, start};
use uuid::Uuid;

fn day(year: i32, month: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(year, month, day).expect("valid date")
}

fn dec(text: &str) -> Decimal {
    text.parse().expect("decimal literal")
}

async fn account_name(db: &Db, id: Uuid) -> String {
    sqlx::query_scalar("SELECT name FROM accounts WHERE id = $1")
        .bind(id)
        .fetch_one(db)
        .await
        .expect("account name")
}

/// `create_transfer(amount:, date:, to:, notes:)`: a confirmed transfer whose legs are
/// `funds_movement` transactions. Returns the transfer and its outflow entry.
async fn create_transfer(
    db: &Db,
    amount: &str,
    date: NaiveDate,
    to: Uuid,
    notes: Option<&str>,
) -> (Uuid, Uuid) {
    let from = account();
    let outflow_name = format!("Transfer to {}", account_name(db, to).await);
    let inflow_name = format!("Transfer from {}", account_name(db, from).await);
    let mut outflow = Leg::new(from, date, dec(amount), &outflow_name);
    outflow.kind = "funds_movement";
    outflow.notes = notes;
    let mut inflow = Leg::new(to, date, -dec(amount), &inflow_name);
    inflow.kind = "funds_movement";
    let transfer = t3b::add_transfer(db, &outflow, &inflow, "confirmed").await;
    let entry = t3b::transfer_legs(db, transfer).await.0.entry;
    (transfer, entry)
}

/// `from_transfer(outflow, day:)`: `create_from_transfer`, then the expected day.
async fn from_transfer(
    db: &Db,
    clock: Clock,
    transfer: Uuid,
    day_of_month: i32,
) -> RecurringTransaction {
    let series = series_create::create_from_transfer(db, clock, transfer)
        .await
        .expect("series from the transfer");
    t4::update(db, clock, series.id, |row| {
        row.expected_day_of_month = day_of_month;
    })
    .await;
    t4::load(db, series.id).await
}

async fn occurrence_rows(db: &Db, series_id: Uuid) -> Vec<(NaiveDate, String)> {
    sqlx::query_as(
        "SELECT due_on, status::text FROM recurring_occurrences WHERE recurring_transaction_id = $1 \
         ORDER BY due_on",
    )
    .bind(series_id)
    .fetch_all(db)
    .await
    .expect("occurrences")
}

#[tokio::test]
async fn a_transfer_series_made_by_mark_as_recurring_links_every_exact_day_outflow_through_the_whole_pipeline_next_to_sibling_transfer_series()
 {
    let db = start().await;
    let today = day(2026, 11, 3);
    let clock = clock_on(today);
    let destination = label("loan");
    let dates = [
        day(2026, 5, 1),
        day(2026, 6, 1),
        day(2026, 7, 2),
        day(2026, 8, 3),
        day(2026, 9, 2),
        day(2026, 10, 1),
        day(2026, 11, 3),
    ];
    let mut transfers = Vec::new();
    for date in dates {
        transfers.push(create_transfer(&db, "250", date, destination, None).await);
    }
    let allowance = from_transfer(&db, clock, transfers[0].0, 3).await;

    let mut shopping = Vec::new();
    for date in dates {
        shopping.push(create_transfer(&db, "500", date, label("credit_card"), None).await);
    }
    from_transfer(&db, clock, shopping[0].0, 3).await;
    let mut contracts = Vec::new();
    for (reference, to) in [
        ("Contract_1", label("investment")),
        ("Contract_2", label("property")),
    ] {
        let mut paid = Vec::new();
        for date in dates {
            paid.push(create_transfer(&db, "2000", date, to, Some(reference)).await);
        }
        let series = from_transfer(&db, clock, paid[0].0, 3).await;
        t5::set_series_hints(
            &db,
            series.id,
            json!({ "bank_reference": reference, "reference_only": true }),
        )
        .await;
        contracts.push(series);
    }

    Pipeline::new(&db, dylan_family(), clock)
        .run(false)
        .await
        .expect("first pipeline run");
    HistoryBackfiller::new(&db, dylan_family(), clock, 72)
        .run()
        .await
        .expect("backfill");
    Pipeline::new(&db, dylan_family(), clock)
        .run(false)
        .await
        .expect("second pipeline run");
    Matcher::new(&db, dylan_family(), clock)
        .run()
        .await
        .expect("matcher run");

    let entries: Vec<Uuid> = transfers.iter().map(|(_, entry)| *entry).collect();
    let linked: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM recurring_allocations WHERE entry_id = ANY($1)")
            .bind(&entries)
            .fetch_one(&db as &Db)
            .await
            .expect("linked count");
    assert_eq!(
        linked,
        dates.len() as i64,
        "cycles: {:?}",
        occurrence_rows(&db, allowance.id).await
    );
    let open_overdue = occurrence_rows(&db, allowance.id)
        .await
        .into_iter()
        .filter(|(due, status)| status == "scheduled" && *due < today)
        .count();
    assert_eq!(open_overdue, 0);
    let mut paid = 0;
    for series in &contracts {
        paid += occurrence_rows(&db, series.id)
            .await
            .iter()
            .filter(|(_, status)| status == "paid")
            .count();
    }
    assert_eq!(paid, 14);
}
