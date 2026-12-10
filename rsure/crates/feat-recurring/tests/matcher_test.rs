//! Port of Sure's `test/models/recurring_transaction/matcher_test.rb`, same fixtures and expectations.
//! Dates are today-relative as in Sure. Each Sure `test "..."` is a `fn` with the same words.
#![allow(clippy::expect_used)]

mod common;
#[path = "common/t4.rs"]
mod t4;
#[path = "common/t5.rs"]
mod t5;
#[path = "common/t6.rs"]
mod t6;

use common::today;
use feat_recurring::engine::allocator::Allocator;
use t5::Part;
use t6::{Bill, Charge, bill, charge, first_occurrence, netflix, run, start};

fn days(offset: i64) -> chrono::NaiveDate {
    today() + chrono::Duration::days(offset)
}

#[tokio::test]
async fn repeat_runs_never_stack_a_second_allocation_on_one_charge() {
    let db = start().await;
    bill(&db, Bill::new("Streaming Service", "15.99".parse().unwrap(), 0)).await;
    bill(
        &db,
        Bill::new("Streaming Service", "15.99".parse().unwrap(), 0).dedup("b"),
    )
    .await;
    let entry = charge(
        &db,
        Charge::new("15.99".parse().unwrap(), today(), "Streaming Service"),
    )
    .await;

    for _ in 0..3 {
        run(&db).await;
    }

    let allocations = t5::allocations_for_entry(&db, entry.id).await;
    assert_eq!(
        allocations.len(),
        1,
        "one charge must not fund two bills just because the first link is unreviewed"
    );
    let total: rust_decimal::Decimal = allocations.iter().map(|a| a.allocated_amount).sum();
    assert_eq!(total, "15.99".parse().unwrap());
}

#[tokio::test]
async fn a_merchant_charge_near_the_expected_amount_auto_links_and_settles_the_bill() {
    // The mission's own example: Comcast expected at $119.99, charged $121.74.
    let db = start().await;
    let series = bill(
        &db,
        Bill::new("", "119.99".parse().unwrap(), 2).merchant(netflix()),
    )
    .await;
    let occurrence = first_occurrence(&db, series.id).await;
    let entry = charge(
        &db,
        Charge::new("121.74".parse().unwrap(), today(), "Netflix").merchant(netflix()),
    )
    .await;

    assert_eq!(run(&db).await, 1);

    let allocations = t6::allocations(&db, occurrence.id).await;
    assert_eq!(allocations.len(), 1);
    let allocation = &allocations[0];
    assert_eq!(allocation.state.as_str(), "confirmed");
    assert_eq!(allocation.source.as_str(), "auto_matched");
    assert_eq!(allocation.entry_id, Some(entry.id));
    assert!(allocation.match_confidence.expect("confidence") >= "0.85".parse().unwrap());
    assert!(allocation.match_signals.get("merchant").is_some());
    assert_eq!(t5::occurrence(&db, occurrence.id).await.status.as_str(), "paid", "single in-tolerance charge IS the bill");
}

#[tokio::test]
async fn a_weaker_match_lands_in_the_review_queue_not_on_the_bill() {
    // A week overdue, paid today at the edge of the amount band: plausible, not certain.
    let db = start().await;
    let series = bill(&db, Bill::new("CITY WATER", "80".parse().unwrap(), -7)).await;
    let occurrence = first_occurrence(&db, series.id).await;
    charge(
        &db,
        Charge::new("85.50".parse().unwrap(), today(), "CITY WATER"),
    )
    .await;

    run(&db).await;

    let allocations = t6::allocations(&db, occurrence.id).await;
    assert_eq!(allocations.len(), 1);
    assert_eq!(allocations[0].state.as_str(), "suggested");
    assert_eq!(
        t5::occurrence(&db, occurrence.id).await.status.as_str(),
        "scheduled",
        "suggestions never move paid state"
    );
}

#[tokio::test]
async fn two_look_alike_bills_competing_for_one_charge_demote_to_suggestions() {
    let db = start().await;
    let twin_a = bill(&db, Bill::new("GYM", "40".parse().unwrap(), -3)).await;
    let twin_b = bill(&db, Bill::new("GYM", "40".parse().unwrap(), -3).dedup("second")).await;
    charge(&db, Charge::new("40".parse().unwrap(), days(-3), "GYM")).await;

    run(&db).await;

    let occ_a = first_occurrence(&db, twin_a.id).await;
    let occ_b = first_occurrence(&db, twin_b.id).await;
    let mut states: Vec<String> = t6::allocations(&db, occ_a.id)
        .await
        .into_iter()
        .chain(t6::allocations(&db, occ_b.id).await)
        .map(|a| a.state.as_str().to_string())
        .collect();
    states.sort();
    states.dedup();
    assert_eq!(states, vec!["suggested".to_string()]);
    let count = t6::allocations(&db, occ_a.id).await.len() + t6::allocations(&db, occ_b.id).await.len();
    assert_eq!(count, 1, "one entry is proposed once, to the better candidate");
}

#[tokio::test]
async fn a_rejected_pair_is_never_suggested_again() {
    let db = start().await;
    let series = bill(&db, Bill::new("CITY WATER", "80".parse().unwrap(), -7)).await;
    let occurrence = first_occurrence(&db, series.id).await;
    charge(
        &db,
        Charge::new("85.50".parse().unwrap(), today(), "CITY WATER"),
    )
    .await;

    run(&db).await;
    let suggestion = t6::allocations(&db, occurrence.id).await.remove(0);
    Allocator::new(
        dylan_family_id(),
        occurrence.id,
        t6::clock(),
    )
    .reject_suggestion(&db, suggestion.id)
    .await
    .expect("suggestion rejected");

    assert_eq!(run(&db).await, 0);
    assert_eq!(t6::allocations(&db, occurrence.id).await.len(), 0);
}

#[tokio::test]
async fn a_pending_charge_is_suggested_at_most_never_auto_linked() {
    let db = start().await;
    let series = bill(
        &db,
        Bill::new("", "119.99".parse().unwrap(), 1).merchant(netflix()),
    )
    .await;
    let occurrence = first_occurrence(&db, series.id).await;
    charge(
        &db,
        Charge::new("119.99".parse().unwrap(), today(), "Netflix")
            .merchant(netflix())
            .extra(serde_json::json!({ "simplefin": { "pending": true } })),
    )
    .await;

    run(&db).await;

    let allocations = t6::allocations(&db, occurrence.id).await;
    assert_eq!(allocations.len(), 1);
    assert_eq!(allocations[0].state.as_str(), "suggested");
}

// Splitting a charge excludes the parent so its children are not counted twice, but the parent is
// still the payment the bank made. Split before the matcher ran, the bill used to stay overdue.
#[tokio::test]
async fn a_charge_split_before_matching_still_settles_the_bill() {
    let db = start().await;
    let series = bill(&db, Bill::new("MORTGAGE", "1000".parse().unwrap(), 0)).await;
    let occurrence = first_occurrence(&db, series.id).await;
    let entry = charge(&db, Charge::new("1000".parse().unwrap(), today(), "MORTGAGE")).await;
    t6::split(
        &db,
        &entry,
        &[Part::new("Interest", "400".parse().unwrap()), Part::new("Principal", "600".parse().unwrap())],
    )
    .await;

    assert_eq!(run(&db).await, 1);

    let allocations = t6::allocations(&db, occurrence.id).await;
    assert_eq!(allocations.len(), 1);
    assert_eq!(allocations[0].state.as_str(), "confirmed");
    assert_eq!(allocations[0].entry_id, Some(entry.id));
    assert_eq!(t5::occurrence(&db, occurrence.id).await.status.as_str(), "paid");
}

// The bank took the money whatever the user does with the parts.
#[tokio::test]
async fn a_split_charge_whose_children_are_all_excluded_still_settles_the_bill() {
    let db = start().await;
    let series = bill(&db, Bill::new("MORTGAGE", "1000".parse().unwrap(), 0)).await;
    let occurrence = first_occurrence(&db, series.id).await;
    let entry = charge(&db, Charge::new("1000".parse().unwrap(), today(), "MORTGAGE")).await;
    let children = t6::split(
        &db,
        &entry,
        &[Part::new("Interest", "400".parse().unwrap()), Part::new("Principal", "600".parse().unwrap())],
    )
    .await;
    for child in &children {
        sqlx::query("UPDATE entries SET excluded = TRUE WHERE id = $1")
            .bind(child.id)
            .execute(&db as &kernel::db::Db)
            .await
            .expect("child excluded");
    }

    assert_eq!(run(&db).await, 1);

    let allocations = t6::allocations(&db, occurrence.id).await;
    assert_eq!(allocations.len(), 1);
    assert_eq!(allocations[0].entry_id, Some(entry.id));
    assert_eq!(t5::occurrence(&db, occurrence.id).await.status.as_str(), "paid");
}

// The subscription and its add-on are one merchant. The parent is the bank charge, so on a tie it
// pays before a child, and the add-on gets nothing.
#[tokio::test]
async fn a_charge_split_before_matching_pays_one_bill_never_one_through_the_parent_and_another_through_a_child() {
    let db = start().await;
    let subscription = bill(&db, Bill::new("", "15.99".parse().unwrap(), 0).merchant(netflix())).await;
    let add_on = bill(
        &db,
        Bill::new("", "5".parse().unwrap(), 0).merchant(netflix()).dedup("add-on"),
    )
    .await;
    let entry = charge(
        &db,
        Charge::new("15.99".parse().unwrap(), today(), "Netflix").merchant(netflix()),
    )
    .await;
    t6::split(
        &db,
        &entry,
        &[Part::new("Add-on", "5".parse().unwrap()), Part::new("Plan", "10.99".parse().unwrap())],
    )
    .await;

    run(&db).await;

    let sub_occ = first_occurrence(&db, subscription.id).await;
    let add_occ = first_occurrence(&db, add_on.id).await;
    let sub_entries: Vec<_> = t6::allocations(&db, sub_occ.id)
        .await
        .into_iter()
        .filter_map(|a| a.entry_id)
        .collect();
    assert_eq!(sub_entries, vec![entry.id], "the parent is the bank charge, so on a tie it pays before a child");
    assert!(t6::allocations(&db, add_occ.id).await.is_empty());
}

#[tokio::test]
async fn a_charge_split_after_matching_keeps_paying_only_the_bill_it_already_paid() {
    let db = start().await;
    let subscription = bill(&db, Bill::new("", "15.99".parse().unwrap(), 0).merchant(netflix())).await;
    let add_on = bill(
        &db,
        Bill::new("", "5".parse().unwrap(), 0).merchant(netflix()).dedup("add-on"),
    )
    .await;
    let entry = charge(
        &db,
        Charge::new("15.99".parse().unwrap(), today(), "Netflix").merchant(netflix()),
    )
    .await;

    run(&db).await;
    t6::split(
        &db,
        &entry,
        &[Part::new("Add-on", "5".parse().unwrap()), Part::new("Plan", "10.99".parse().unwrap())],
    )
    .await;
    run(&db).await;

    let sub_occ = first_occurrence(&db, subscription.id).await;
    let add_occ = first_occurrence(&db, add_on.id).await;
    let sub_entries: Vec<_> = t6::allocations(&db, sub_occ.id)
        .await
        .into_iter()
        .filter_map(|a| a.entry_id)
        .collect();
    assert_eq!(sub_entries, vec![entry.id]);
    assert!(t6::allocations(&db, add_occ.id).await.is_empty());
}

// The subscription is 16.00, so the parent scores below the exact 5.00 child. Matching before the
// split pays the subscription, not the add-on.
#[tokio::test]
async fn a_split_parent_pays_its_bill_even_when_a_child_outscores_it() {
    let db = start().await;
    let subscription = bill(&db, Bill::new("", "16".parse().unwrap(), 0).merchant(netflix())).await;
    let add_on = bill(
        &db,
        Bill::new("", "5".parse().unwrap(), 0).merchant(netflix()).dedup("add-on"),
    )
    .await;
    let entry = charge(
        &db,
        Charge::new("15.99".parse().unwrap(), today(), "Netflix").merchant(netflix()),
    )
    .await;
    t6::split(
        &db,
        &entry,
        &[Part::new("Add-on", "5".parse().unwrap()), Part::new("Plan", "10.99".parse().unwrap())],
    )
    .await;

    run(&db).await;

    let sub_occ = first_occurrence(&db, subscription.id).await;
    let add_occ = first_occurrence(&db, add_on.id).await;
    let sub_entries: Vec<_> = t6::allocations(&db, sub_occ.id)
        .await
        .into_iter()
        .filter_map(|a| a.entry_id)
        .collect();
    assert_eq!(sub_entries, vec![entry.id]);
    assert!(t6::allocations(&db, add_occ.id).await.is_empty());
}

// Siblings are different money: each part can pay its own bill.
#[tokio::test]
async fn the_parts_of_a_split_charge_can_each_pay_their_own_bill() {
    let db = start().await;
    let subscription = bill(&db, Bill::new("", "15.99".parse().unwrap(), 0).merchant(netflix())).await;
    let add_on = bill(
        &db,
        Bill::new("", "5".parse().unwrap(), 0).merchant(netflix()).dedup("add-on"),
    )
    .await;
    let entry = charge(
        &db,
        Charge::new("20.99".parse().unwrap(), today(), "Netflix").merchant(netflix()),
    )
    .await;
    let parts = t6::split(
        &db,
        &entry,
        &[Part::new("Plan", "15.99".parse().unwrap()), Part::new("Add-on", "5".parse().unwrap())],
    )
    .await;

    assert_eq!(run(&db).await, 2);

    let sub_occ = first_occurrence(&db, subscription.id).await;
    let add_occ = first_occurrence(&db, add_on.id).await;
    let sub_entries: Vec<_> = t6::allocations(&db, sub_occ.id)
        .await
        .into_iter()
        .filter_map(|a| a.entry_id)
        .collect();
    let add_entries: Vec<_> = t6::allocations(&db, add_occ.id)
        .await
        .into_iter()
        .filter_map(|a| a.entry_id)
        .collect();
    let plan = parts.iter().find(|e| e.name == "Plan").expect("plan part");
    let extra = parts.iter().find(|e| e.name == "Add-on").expect("add-on part");
    assert_eq!(sub_entries, vec![plan.id]);
    assert_eq!(add_entries, vec![extra.id]);
}

fn dylan_family_id() -> uuid::Uuid {
    common::dylan_family()
}
