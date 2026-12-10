//! Port of Sure's `test/models/recurring_transaction/allocator_concurrency_test.rb`.
//!
//! One transaction must never be allocated beyond its own amount, however many occurrences want it
//! at once. The occurrence row lock cannot enforce that alone: allocations against two different
//! occurrences take two different row locks and never meet. Real tasks on real pool connections, so
//! these tests need real commits; each task waits on a barrier so both read capacity before either
//! inserts, which is the interleaving the row lock cannot prevent.
#![allow(clippy::expect_used)]

mod common;
#[path = "common/t5.rs"]
mod t5;

use common::{dylan_family, fixture_db, label, today};
use feat_recurring::engine::allocator::{AllocateInput, Allocator, MatchInput};
use kernel::db::Db;
use kernel::models::{AllocationState, Entry};
use rust_decimal::Decimal;
use serde_json::json;
use std::sync::Arc;
use t5::{dec, month_offset};
use tokio::sync::Barrier;
use uuid::Uuid;

struct Fx {
    db: kernel::test_support::TestDb,
    family: Uuid,
    entry: Entry,
    first: Uuid,
    second: Uuid,
}

async fn setup() -> Fx {
    let db = fixture_db().await;
    let family = dylan_family();
    let account = label("depository");
    let entry = t5::insert_entry(&db, account, today(), dec("1000"), "USD", "One payment").await;
    let first = occurrence_for(&db, family, account, "Rent").await;
    let second = occurrence_for(&db, family, account, "Storage").await;
    Fx {
        db,
        family,
        entry,
        first,
        second,
    }
}

/// `occurrence_for(name)`: a manual $800 bill with one occurrence due on the 8th of this month.
async fn occurrence_for(db: &Db, family: Uuid, account: Uuid, name: &str) -> Uuid {
    let series = t5::series(db, family, name, Some(account), dec("800")).await;
    t5::insert_occurrence(
        db,
        family,
        series,
        month_offset(0, 7),
        Some(dec("800")),
        "scheduled",
    )
    .await
}

async fn sum_allocated(db: &Db, entry_id: Uuid) -> Decimal {
    sqlx::query_scalar(
        "SELECT COALESCE(SUM(allocated_amount), 0) FROM recurring_allocations WHERE entry_id = $1",
    )
    .bind(entry_id)
    .fetch_one(db)
    .await
    .expect("sum of allocations")
}

fn with_amount(entry_id: Uuid, amount: &str) -> AllocateInput {
    AllocateInput {
        entry_id: Some(entry_id),
        amount: Some(dec(amount)),
        ..Default::default()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_entry_cannot_be_allocated_past_its_amount_by_concurrent_writers() {
    let fx = setup().await;
    let db: Db = fx.db.clone();
    let barrier = Arc::new(Barrier::new(2));
    let clock = t5::clock();

    let tasks: Vec<_> = [fx.first, fx.second]
        .into_iter()
        .map(|occurrence| {
            let db = db.clone();
            let barrier = Arc::clone(&barrier);
            let entry_id = fx.entry.id;
            let family = fx.family;
            tokio::spawn(async move {
                barrier.wait().await;
                match Allocator::new(family, occurrence, clock)
                    .allocate(&db, with_amount(entry_id, "600"))
                    .await
                {
                    Ok(_) => "allocated",
                    Err(error) if error.is_over_allocation() => "rejected",
                    Err(error) => panic!("unexpected error: {error:?}"),
                }
            })
        })
        .collect();

    let mut outcomes = Vec::new();
    for task in tasks {
        outcomes.push(task.await.expect("task finished"));
    }

    let allocated = sum_allocated(&db, fx.entry.id).await;
    assert_eq!(
        allocated,
        dec("600"),
        "two 600 allocations of a 1000 transaction must not both survive"
    );
    assert!(
        outcomes.contains(&"rejected"),
        "the second writer should have been rejected: {outcomes:?}"
    );
}

// The two sides use different write paths, so the guard has to sit on the entry rather than on
// either path.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_manual_attach_and_the_matcher_cannot_both_spend_the_same_transaction() {
    let fx = setup().await;
    let db: Db = fx.db.clone();
    let barrier = Arc::new(Barrier::new(2));
    let clock = t5::clock();
    let entry_id = fx.entry.id;
    let family = fx.family;

    let manual = {
        let db = db.clone();
        let barrier = Arc::clone(&barrier);
        let occurrence = fx.first;
        tokio::spawn(async move {
            barrier.wait().await;
            let _ = Allocator::new(family, occurrence, clock)
                .allocate(&db, with_amount(entry_id, "700"))
                .await;
        })
    };
    let matcher = {
        let db = db.clone();
        let barrier = Arc::clone(&barrier);
        let occurrence = fx.second;
        tokio::spawn(async move {
            barrier.wait().await;
            let _ = Allocator::new(family, occurrence, clock)
                .allocate_matched(
                    &db,
                    MatchInput {
                        entry_id,
                        state: AllocationState::Confirmed,
                        confidence: dec("0.9"),
                        signals: json!({}),
                    },
                )
                .await;
        })
    };
    manual.await.expect("manual attach finished");
    matcher.await.expect("matcher finished");

    let allocated = sum_allocated(&db, fx.entry.id).await;
    assert!(
        allocated <= dec("1000"),
        "a 1000 transaction cannot fund more than 1000 of bills: {allocated}"
    );
}

// Deleting a transaction must not take the payment record with it, and must never leave an
// allocation pointing at a row that is gone.
#[tokio::test]
async fn deleting_a_linked_transaction_leaves_the_payment_intact_and_unlinked() {
    let fx = setup().await;
    let db = fx.db.clone();
    Allocator::new(fx.family, fx.first, t5::clock())
        .allocate(&db, with_amount(fx.entry.id, "400"))
        .await
        .expect("allocated");
    let allocation = t5::allocations_for_entry(&db, fx.entry.id).await.remove(0);

    t5::delete_entry(&db, fx.entry.id).await;

    let reloaded = t5::allocations_of(&db, fx.first).await;
    let reloaded = reloaded
        .iter()
        .find(|row| row.id == allocation.id)
        .expect("allocation kept");
    assert_eq!(reloaded.entry_id, None);
    assert_eq!(reloaded.allocated_amount, dec("400"));
}

#[tokio::test]
async fn an_exhausted_entry_allocates_nothing_rather_than_the_occurrence_balance() {
    let fx = setup().await;
    let db = fx.db.clone();
    let clock = t5::clock();
    Allocator::new(fx.family, fx.first, clock)
        .allocate(&db, with_amount(fx.entry.id, "1000"))
        .await
        .expect("allocated");

    let linked = Allocator::new(fx.family, fx.second, clock)
        .allocate_matched(
            &db,
            MatchInput {
                entry_id: fx.entry.id,
                state: AllocationState::Confirmed,
                confidence: dec("0.9"),
                signals: json!({}),
            },
        )
        .await
        .expect("matched");

    assert!(linked.is_none(), "an exhausted entry links nothing");
    assert_eq!(sum_allocated(&db, fx.entry.id).await, dec("1000"));
}
