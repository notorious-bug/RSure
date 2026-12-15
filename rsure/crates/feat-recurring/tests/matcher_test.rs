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

use common::{label, today};
use feat_recurring::engine::allocator::Allocator;
use t5::Part;
use t6::{Bill, Charge, amazon, bill, charge, first_occurrence, netflix, run, start};

fn days(offset: i64) -> chrono::NaiveDate {
    today() + chrono::Duration::days(offset)
}

#[tokio::test]
async fn repeat_runs_never_stack_a_second_allocation_on_one_charge() {
    let db = start().await;
    bill(
        &db,
        Bill::new("Streaming Service", "15.99".parse().unwrap(), 0),
    )
    .await;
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
        Charge::new("121.74".parse().unwrap(), today(), "charge").merchant(netflix()),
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
    assert_eq!(
        t5::occurrence(&db, occurrence.id).await.status.as_str(),
        "paid",
        "single in-tolerance charge IS the bill"
    );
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
    let twin_b = bill(
        &db,
        Bill::new("GYM", "40".parse().unwrap(), -3).dedup("second"),
    )
    .await;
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
    let count =
        t6::allocations(&db, occ_a.id).await.len() + t6::allocations(&db, occ_b.id).await.len();
    assert_eq!(
        count, 1,
        "one entry is proposed once, to the better candidate"
    );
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
    let mut suggestions = t6::allocations(&db, occurrence.id).await;
    assert_eq!(suggestions.len(), 1);
    let suggestion = suggestions.remove(0);
    Allocator::new(dylan_family_id(), occurrence.id, t6::clock())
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
        Charge::new("119.99".parse().unwrap(), today(), "charge")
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
    let entry = charge(
        &db,
        Charge::new("1000".parse().unwrap(), today(), "MORTGAGE"),
    )
    .await;
    t6::split(
        &db,
        &entry,
        &[
            Part::new("Interest", "400".parse().unwrap()),
            Part::new("Principal", "600".parse().unwrap()),
        ],
    )
    .await;

    assert_eq!(run(&db).await, 1);

    let allocations = t6::allocations(&db, occurrence.id).await;
    assert_eq!(allocations.len(), 1);
    assert_eq!(allocations[0].state.as_str(), "confirmed");
    assert_eq!(allocations[0].entry_id, Some(entry.id));
    assert_eq!(
        t5::occurrence(&db, occurrence.id).await.status.as_str(),
        "paid"
    );
}

// The bank took the money whatever the user does with the parts.
#[tokio::test]
async fn a_split_charge_whose_children_are_all_excluded_still_settles_the_bill() {
    let db = start().await;
    let series = bill(&db, Bill::new("MORTGAGE", "1000".parse().unwrap(), 0)).await;
    let occurrence = first_occurrence(&db, series.id).await;
    let entry = charge(
        &db,
        Charge::new("1000".parse().unwrap(), today(), "MORTGAGE"),
    )
    .await;
    let children = t6::split(
        &db,
        &entry,
        &[
            Part {
                excluded: true,
                ..Part::new("Interest", "400".parse().unwrap())
            },
            Part {
                excluded: true,
                ..Part::new("Principal", "600".parse().unwrap())
            },
        ],
    )
    .await;
    for child in &children {
        assert!(t5::entry(&db, child.id).await.excluded);
    }

    assert_eq!(run(&db).await, 1);

    let allocations = t6::allocations(&db, occurrence.id).await;
    assert_eq!(allocations.len(), 1);
    assert_eq!(allocations[0].entry_id, Some(entry.id));
    assert_eq!(
        t5::occurrence(&db, occurrence.id).await.status.as_str(),
        "paid"
    );
}

// The subscription and its add-on are one merchant. The parent is the bank charge, so on a tie it
// pays before a child, and the add-on gets nothing.
#[tokio::test]
async fn a_charge_split_before_matching_pays_one_bill_never_one_through_the_parent_and_another_through_a_child()
 {
    let db = start().await;
    let subscription = bill(
        &db,
        Bill::new("", "15.99".parse().unwrap(), 0).merchant(netflix()),
    )
    .await;
    let add_on = bill(
        &db,
        Bill::new("", "5".parse().unwrap(), 0)
            .merchant(netflix())
            .dedup("add-on"),
    )
    .await;
    let entry = charge(
        &db,
        Charge::new("15.99".parse().unwrap(), today(), "charge").merchant(netflix()),
    )
    .await;
    t6::split(
        &db,
        &entry,
        &[
            Part::new("Add-on", "5".parse().unwrap()),
            Part::new("Plan", "10.99".parse().unwrap()),
        ],
    )
    .await;

    run(&db).await;

    let sub_occ = first_occurrence(&db, subscription.id).await;
    let add_occ = first_occurrence(&db, add_on.id).await;
    let sub_entries: Vec<_> = t6::allocations(&db, sub_occ.id)
        .await
        .into_iter()
        .map(|a| a.entry_id)
        .collect();
    assert_eq!(
        sub_entries,
        vec![Some(entry.id)],
        "the parent is the bank charge, so on a tie it pays before a child"
    );
    assert!(t6::allocations(&db, add_occ.id).await.is_empty());
}

#[tokio::test]
async fn a_charge_split_after_matching_keeps_paying_only_the_bill_it_already_paid() {
    let db = start().await;
    let subscription = bill(
        &db,
        Bill::new("", "15.99".parse().unwrap(), 0).merchant(netflix()),
    )
    .await;
    let add_on = bill(
        &db,
        Bill::new("", "5".parse().unwrap(), 0)
            .merchant(netflix())
            .dedup("add-on"),
    )
    .await;
    let entry = charge(
        &db,
        Charge::new("15.99".parse().unwrap(), today(), "charge").merchant(netflix()),
    )
    .await;

    run(&db).await;
    t6::split(
        &db,
        &entry,
        &[
            Part::new("Add-on", "5".parse().unwrap()),
            Part::new("Plan", "10.99".parse().unwrap()),
        ],
    )
    .await;
    run(&db).await;

    let sub_occ = first_occurrence(&db, subscription.id).await;
    let add_occ = first_occurrence(&db, add_on.id).await;
    let sub_entries: Vec<_> = t6::allocations(&db, sub_occ.id)
        .await
        .into_iter()
        .map(|a| a.entry_id)
        .collect();
    assert_eq!(sub_entries, vec![Some(entry.id)]);
    assert!(t6::allocations(&db, add_occ.id).await.is_empty());
}

// The subscription is 16.00, so the parent scores below the exact 5.00 child. Matching before the
// split pays the subscription, not the add-on.
#[tokio::test]
async fn a_split_parent_pays_its_bill_even_when_a_child_outscores_it() {
    let db = start().await;
    let subscription = bill(
        &db,
        Bill::new("", "16".parse().unwrap(), 0).merchant(netflix()),
    )
    .await;
    let add_on = bill(
        &db,
        Bill::new("", "5".parse().unwrap(), 0)
            .merchant(netflix())
            .dedup("add-on"),
    )
    .await;
    let entry = charge(
        &db,
        Charge::new("15.99".parse().unwrap(), today(), "charge").merchant(netflix()),
    )
    .await;
    t6::split(
        &db,
        &entry,
        &[
            Part::new("Add-on", "5".parse().unwrap()),
            Part::new("Plan", "10.99".parse().unwrap()),
        ],
    )
    .await;

    run(&db).await;

    let sub_occ = first_occurrence(&db, subscription.id).await;
    let add_occ = first_occurrence(&db, add_on.id).await;
    let sub_entries: Vec<_> = t6::allocations(&db, sub_occ.id)
        .await
        .into_iter()
        .map(|a| a.entry_id)
        .collect();
    assert_eq!(sub_entries, vec![Some(entry.id)]);
    assert!(t6::allocations(&db, add_occ.id).await.is_empty());
}

// Siblings are different money: each part can pay its own bill.
#[tokio::test]
async fn the_parts_of_a_split_charge_can_each_pay_their_own_bill() {
    let db = start().await;
    let subscription = bill(
        &db,
        Bill::new("", "15.99".parse().unwrap(), 0).merchant(netflix()),
    )
    .await;
    let add_on = bill(
        &db,
        Bill::new("", "5".parse().unwrap(), 0)
            .merchant(netflix())
            .dedup("add-on"),
    )
    .await;
    let entry = charge(
        &db,
        Charge::new("20.99".parse().unwrap(), today(), "charge").merchant(netflix()),
    )
    .await;
    let parts = t6::split(
        &db,
        &entry,
        &[
            Part::new("Plan", "15.99".parse().unwrap()),
            Part::new("Add-on", "5".parse().unwrap()),
        ],
    )
    .await;

    assert_eq!(run(&db).await, 2);

    let sub_occ = first_occurrence(&db, subscription.id).await;
    let add_occ = first_occurrence(&db, add_on.id).await;
    let sub_entries: Vec<_> = t6::allocations(&db, sub_occ.id)
        .await
        .into_iter()
        .map(|a| a.entry_id)
        .collect();
    let add_entries: Vec<_> = t6::allocations(&db, add_occ.id)
        .await
        .into_iter()
        .map(|a| a.entry_id)
        .collect();
    let plan = parts.iter().find(|e| e.name == "Plan").expect("plan part");
    let extra = parts
        .iter()
        .find(|e| e.name == "Add-on")
        .expect("add-on part");
    assert_eq!(sub_entries, vec![Some(plan.id)]);
    assert_eq!(add_entries, vec![Some(extra.id)]);
}

fn dylan_family_id() -> uuid::Uuid {
    common::dylan_family()
}

#[tokio::test]
async fn a_charge_the_user_excluded_never_settles_a_bill() {
    let db = start().await;
    let series = bill(&db, Bill::new("MORTGAGE", "1000".parse().unwrap(), 0)).await;
    let occurrence = first_occurrence(&db, series.id).await;
    let entry = charge(
        &db,
        Charge::new("1000".parse().unwrap(), today(), "MORTGAGE"),
    )
    .await;
    t6::exclude(&db, entry.id).await;

    assert_eq!(run(&db).await, 0);
    assert!(t6::allocations(&db, occurrence.id).await.is_empty());
}

// The payment review queue is where suggestions land, and income review has no home there.
#[tokio::test]
async fn an_income_series_never_suggests_while_the_same_shape_on_a_bill_does() {
    let db = start().await;
    let income = bill(
        &db,
        Bill::new("ACME PAYROLL", "-1840".parse().unwrap(), -7).income(),
    )
    .await;
    let water = bill(&db, Bill::new("CITY WATER", "80".parse().unwrap(), -7)).await;
    charge(
        &db,
        Charge::new("-1900".parse().unwrap(), today(), "ACME PAYROLL"),
    )
    .await;
    charge(
        &db,
        Charge::new("85.50".parse().unwrap(), today(), "CITY WATER"),
    )
    .await;

    run(&db).await;

    let income_occ = first_occurrence(&db, income.id).await;
    assert_eq!(
        t6::allocations(&db, income_occ.id).await.len(),
        0,
        "a near-miss deposit must not queue income for payment review"
    );
    let water_occ = first_occurrence(&db, water.id).await;
    let allocations = t6::allocations(&db, water_occ.id).await;
    assert_eq!(allocations.len(), 1);
    assert_eq!(
        allocations[0].state.as_str(),
        "suggested",
        "the identical near-miss on a bill still suggests"
    );
}

#[tokio::test]
async fn an_exact_income_match_still_auto_links_and_closes_the_payday() {
    let db = start().await;
    let income = bill(
        &db,
        Bill::new("ACME PAYROLL", "-1840".parse().unwrap(), 0).income(),
    )
    .await;
    let occurrence = first_occurrence(&db, income.id).await;
    charge(
        &db,
        Charge::new("-1840".parse().unwrap(), today(), "ACME PAYROLL"),
    )
    .await;

    assert_eq!(run(&db).await, 1);

    let allocations = t6::allocations(&db, occurrence.id).await;
    assert_eq!(allocations.len(), 1);
    assert_eq!(allocations[0].state.as_str(), "confirmed");
    assert_eq!(
        t5::occurrence(&db, occurrence.id).await.status.as_str(),
        "paid",
        "the exact tier is what advances the paycheck planner"
    );
}

#[tokio::test]
async fn weekly_windows_clamp_so_one_payment_cannot_satisfy_two_weeks() {
    let db = start().await;
    let series = t6::weekly_series(&db, "CLEANER", "100".parse().unwrap()).await;
    let occurrences = t6::occurrences_sorted(&db, series.id).await;
    let first = occurrences[0].clone();
    let entry = charge(
        &db,
        Charge::new("100".parse().unwrap(), first.due_on, "CLEANER"),
    )
    .await;

    run(&db).await;

    let linked = t5::allocations_for_entry(&db, entry.id).await;
    assert_eq!(linked.len(), 1);
    assert_eq!(linked[0].recurring_occurrence_id, first.id);
}

#[tokio::test]
async fn an_overdue_occurrence_stays_matchable_and_a_very_late_payment_queues_for_review() {
    let db = start().await;
    let series = bill(&db, Bill::new("OLD RENT", "500".parse().unwrap(), -20)).await;
    let occurrence = first_occurrence(&db, series.id).await;
    assert!(t6::overdue(&occurrence, &series), "the bill starts overdue");

    charge(
        &db,
        Charge::new("500".parse().unwrap(), today(), "OLD RENT"),
    )
    .await;

    run(&db).await;

    // Three weeks of date distance drags an otherwise perfect match below the auto-link bar on
    // purpose: suggest, never silently guess. One click settles it.
    let suggestion = t6::allocations(&db, occurrence.id).await.remove(0);
    assert_eq!(suggestion.state.as_str(), "suggested");
    assert_eq!(t6::allocations(&db, occurrence.id).await.len(), 1);

    Allocator::new(dylan_family_id(), occurrence.id, t6::clock())
        .confirm_suggestion(&db, suggestion.id, false)
        .await
        .expect("suggestion confirmed");
    assert_eq!(
        t5::occurrence(&db, occurrence.id).await.status.as_str(),
        "paid"
    );
}

// Every overdue occurrence's window reaches today, so without nearest-occurrence assignment each
// exact payment gains same-series runner-ups and demotes to a discarded suggestion.
#[tokio::test]
async fn a_months_deep_backlog_matches_each_payment_to_its_own_occurrence() {
    let db = start().await;
    let series = bill(
        &db,
        Bill::new("CURBSIDE CUTS & SHAVE", "150".parse().unwrap(), -19),
    )
    .await;
    t6::backfill_occurrences(&db, &series, today() - chrono::Duration::days(100)).await;

    let past: Vec<_> = t6::occurrences_sorted(&db, series.id)
        .await
        .into_iter()
        .filter(|occ| occ.due_on <= today())
        .collect();
    assert!(past.len() >= 3);
    for occurrence in &past {
        charge(
            &db,
            Charge::new(
                "150".parse().unwrap(),
                occurrence.due_on,
                "CURBSIDE CUTS & SHAVE",
            ),
        )
        .await;
    }

    t6::backfill(&db).await;

    for occurrence in &past {
        let reloaded = t5::occurrence(&db, occurrence.id).await;
        assert_eq!(
            reloaded.status.as_str(),
            "paid",
            "{} must close against its own payment",
            occurrence.due_on
        );
        let allocations = t6::allocations(&db, occurrence.id).await;
        assert_eq!(allocations.len(), 1);
        assert_eq!(allocations[0].paid_on, Some(occurrence.due_on));
    }
}

// Pausing keeps the open leftover, and a late payment must still reach it.
#[tokio::test]
async fn a_late_payment_still_matches_a_paused_bills_overdue_leftover() {
    let db = start().await;
    let series = bill(&db, Bill::new("POWER CO", "60".parse().unwrap(), -20)).await;
    let occurrence = first_occurrence(&db, series.id).await;
    // `mark_inactive!` sets the status "inactive"; the occurrence is no longer overdue.
    t5::set_series_status(&db, series.id, "inactive").await;
    let series_row = t5::series_row(&db, series.id).await;
    assert!(!t6::overdue(
        &t5::occurrence(&db, occurrence.id).await,
        &series_row
    ));
    let entry = charge(&db, Charge::new("60".parse().unwrap(), today(), "POWER CO")).await;

    run(&db).await;

    let allocations = t6::allocations(&db, occurrence.id).await;
    assert_eq!(allocations.len(), 1);
    assert_eq!(allocations[0].entry_id, Some(entry.id));
}

#[tokio::test]
async fn backfill_mode_writes_confirmed_history_only_never_suggestions() {
    let db = start().await;
    let water = bill(&db, Bill::new("CITY WATER", "80".parse().unwrap(), -7)).await;
    let power = bill(&db, Bill::new("POWER CO", "60".parse().unwrap(), 2)).await;
    charge(
        &db,
        Charge::new("85.50".parse().unwrap(), today(), "CITY WATER"),
    )
    .await;
    charge(&db, Charge::new("60".parse().unwrap(), today(), "POWER CO")).await;

    t6::backfill(&db).await;

    let water_occ = first_occurrence(&db, water.id).await;
    assert_eq!(t6::allocations(&db, water_occ.id).await.len(), 0);
    let power_occ = first_occurrence(&db, power.id).await;
    let allocations = t6::allocations(&db, power_occ.id).await;
    assert_eq!(allocations.len(), 1);
    assert_eq!(allocations[0].state.as_str(), "confirmed");
}

#[tokio::test]
async fn repair_re_attaches_an_allocation_whose_entry_was_replaced_under_it() {
    let db = start().await;
    let series = bill(&db, Bill::new("POWER CO", "60".parse().unwrap(), 2)).await;
    let occurrence = first_occurrence(&db, series.id).await;
    let original = charge(&db, Charge::new("60".parse().unwrap(), today(), "POWER CO")).await;
    run(&db).await;
    let allocation = t6::allocations(&db, occurrence.id).await.remove(0);

    t5::delete_entry(&db, original.id).await;
    assert_eq!(t6::allocations(&db, occurrence.id).await[0].entry_id, None);

    let replacement = charge(
        &db,
        Charge::new(
            "60".parse().unwrap(),
            allocation.paid_on.expect("paid on"),
            "POWER CO POSTED",
        ),
    )
    .await;
    t6::repair(&db).await;

    assert_eq!(
        t6::allocations(&db, occurrence.id).await[0].entry_id,
        Some(replacement.id)
    );
}

#[tokio::test]
async fn repair_gives_the_replacement_transaction_the_bills_category() {
    let db = start().await;
    let family = dylan_family_id();
    let category = t5::create_category(&db, family, "Utilities").await;
    let series = bill(&db, Bill::new("POWER CO", "60".parse().unwrap(), 2)).await;
    t5::set_series_category(&db, series.id, Some(category)).await;
    let occurrence = first_occurrence(&db, series.id).await;
    let original = charge(&db, Charge::new("60".parse().unwrap(), today(), "POWER CO")).await;
    run(&db).await;
    let allocation = t6::allocations(&db, occurrence.id).await.remove(0);
    t5::delete_entry(&db, original.id).await;

    let replacement = charge(
        &db,
        Charge::new(
            "60".parse().unwrap(),
            allocation.paid_on.expect("paid on"),
            "POWER CO POSTED",
        ),
    )
    .await;
    t6::repair(&db).await;

    let transaction = t5::transaction_of(&db, &replacement).await;
    assert_eq!(transaction.category_id, Some(category));
}

#[tokio::test]
async fn repair_re_attaches_a_recurring_transfers_payment_by_its_account_pair_not_its_name() {
    let db = start().await;
    let loan = label("loan");
    let credit_card = label("credit_card");
    let series = bill(
        &db,
        Bill::new("Payment to Loan", "500".parse().unwrap(), 0).destination(loan),
    )
    .await;
    let occurrence = first_occurrence(&db, series.id).await;
    let original = t6::transfer(
        &db,
        "500".parse().unwrap(),
        today(),
        loan,
        "LOAN DD 1234",
        None,
        None,
    )
    .await;
    run(&db).await;
    let allocation = t6::allocations(&db, occurrence.id).await.remove(0);

    t5::delete_entry(&db, original.id).await;
    assert_eq!(t6::allocations(&db, occurrence.id).await[0].entry_id, None);

    let paid_on = allocation.paid_on.expect("paid on");
    t6::transfer(
        &db,
        "500".parse().unwrap(),
        paid_on,
        credit_card,
        "LOAN DD 1234",
        None,
        None,
    )
    .await;
    let replacement = t6::transfer(
        &db,
        "500".parse().unwrap(),
        paid_on,
        loan,
        "REF 998877",
        None,
        None,
    )
    .await;
    t6::repair(&db).await;

    assert_eq!(
        t6::allocations(&db, occurrence.id).await[0].entry_id,
        Some(replacement.id)
    );
}

#[tokio::test]
async fn candidate_collection_looks_up_no_transfer_per_ordinary_charge() {
    use kernel::test_support::capture_sql;

    let db = start().await;
    let loan = label("loan");
    bill(
        &db,
        Bill::new("Payment to Loan", "500".parse().unwrap(), 0).destination(loan),
    )
    .await;
    t6::transfer(
        &db,
        "500".parse().unwrap(),
        today(),
        loan,
        "Transfer",
        None,
        None,
    )
    .await;
    for i in 0..3 {
        let name = format!("charge {i}");
        charge(
            &db,
            Charge::new(
                "500".parse().unwrap(),
                today() - chrono::Duration::days(i),
                &name,
            ),
        )
        .await;
    }

    let (_, statements) = capture_sql(t6::run(&db)).await;

    let lookups = statements
        .iter()
        .filter(|sql| sql.contains("FROM transfers") && sql.contains("LIMIT"))
        .count();
    assert_eq!(
        lookups, 0,
        "the batch preload already answers every entry in the window"
    );
}

#[tokio::test]
async fn manually_attaching_an_alien_named_entry_teaches_an_alias() {
    let db = start().await;
    let series = bill(
        &db,
        Bill::new("Watson Property", "2150".parse().unwrap(), 5),
    )
    .await;
    let occurrence = first_occurrence(&db, series.id).await;
    let entry = charge(
        &db,
        Charge::new(
            "2150".parse().unwrap(),
            today() + chrono::Duration::days(4),
            "WPM LLC WEB PMT",
        ),
    )
    .await;

    t6::manual_allocate(&db, occurrence.id, &entry).await;

    let reloaded = t5::series_row(&db, series.id).await;
    let aliases = reloaded
        .matcher_hints
        .get("name_aliases")
        .and_then(|value| value.as_array())
        .expect("name aliases recorded");
    assert!(aliases.iter().any(|alias| alias == "WPM LLC WEB PMT"));
}

#[tokio::test]
async fn a_single_out_of_band_settlement_widens_the_learned_tolerance_a_partial_teaches_nothing() {
    let db = start().await;
    let series = bill(&db, Bill::new("POWER CO", "100".parse().unwrap(), 5)).await;
    let occurrence = first_occurrence(&db, series.id).await;
    let settlement = charge(
        &db,
        Charge::new(
            "118".parse().unwrap(),
            today() + chrono::Duration::days(4),
            "POWER CO",
        ),
    )
    .await;
    t6::manual_allocate(&db, occurrence.id, &settlement).await;

    let learned = t5::series_row(&db, series.id)
        .await
        .matcher_hints
        .get("learned_tolerance_pct")
        .and_then(|value| value.as_f64())
        .expect("learned tolerance recorded");
    assert!((learned - 18.0).abs() < 0.1);

    let rent = bill(&db, Bill::new("BIG RENT", "2150".parse().unwrap(), 5)).await;
    let rent_occurrence = first_occurrence(&db, rent.id).await;
    let partial = charge(
        &db,
        Charge::new(
            "537.50".parse().unwrap(),
            today() + chrono::Duration::days(4),
            "BIG RENT",
        ),
    )
    .await;
    t6::manual_allocate(&db, rent_occurrence.id, &partial).await;

    let rent_hints = t5::series_row(&db, rent.id).await.matcher_hints;
    assert!(
        rent_hints
            .get("learned_tolerance_pct")
            .is_none_or(|value| value.is_null()),
        "a rent installment is not evidence rent varies"
    );
}

#[tokio::test]
async fn confirming_a_suggestion_settles_the_bill() {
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
    Allocator::new(dylan_family_id(), occurrence.id, t6::clock())
        .confirm_suggestion(&db, suggestion.id, false)
        .await
        .expect("suggestion confirmed");

    assert_eq!(
        t5::occurrence(&db, occurrence.id).await.status.as_str(),
        "paid"
    );
    let allocations = t6::allocations(&db, occurrence.id).await;
    assert_eq!(allocations.len(), 1);
    assert_eq!(allocations[0].source.as_str(), "user_confirmed");
}

// explain is what lets a surface show a person WHY something matched.
#[tokio::test]
async fn explain_returns_the_signals_behind_a_strong_match() {
    let db = start().await;
    let series = bill(
        &db,
        Bill::new("", "15.99".parse().unwrap(), 0).merchant(netflix()),
    )
    .await;
    let occurrence = first_occurrence(&db, series.id).await;
    let entry = charge(
        &db,
        Charge::new("15.99".parse().unwrap(), occurrence.due_on, "charge").merchant(netflix()),
    )
    .await;

    let explanation = t6::explain(&db, occurrence.id, entry.id)
        .await
        .expect("a strong match is explained");

    assert_eq!(explanation.signals.score("merchant"), Some(t5::dec("0.40")));
    assert_eq!(
        explanation.signals.score("amount"),
        Some(t5::dec("0.30")),
        "an exact amount scores the full 0.30"
    );
    assert_eq!(
        explanation.signals.score("date"),
        Some(t5::dec("0.20")),
        "landing on the due date scores the full 0.20"
    );
    assert!(explanation.confidence >= feat_recurring::engine::matcher::EXACT_TIER);
}

#[tokio::test]
async fn explain_refuses_an_entry_from_another_merchant_outright() {
    let db = start().await;
    let series = bill(
        &db,
        Bill::new("", "15.99".parse().unwrap(), 0).merchant(netflix()),
    )
    .await;
    let occurrence = first_occurrence(&db, series.id).await;
    let other = charge(
        &db,
        Charge::new("15.99".parse().unwrap(), occurrence.due_on, "charge").merchant(amazon()),
    )
    .await;

    assert!(
        t6::explain(&db, occurrence.id, other.id).await.is_none(),
        "a same-amount same-day charge from a different merchant is not a weak match, it is not a match"
    );
}

#[tokio::test]
async fn explain_refuses_an_entry_outside_the_date_window() {
    let db = start().await;
    let series = bill(&db, Bill::new("CITY WATER", "80".parse().unwrap(), 0)).await;
    let occurrence = first_occurrence(&db, series.id).await;
    let entry = charge(
        &db,
        Charge::new(
            "80".parse().unwrap(),
            occurrence.due_on - chrono::Duration::days(60),
            "CITY WATER",
        ),
    )
    .await;

    assert!(t6::explain(&db, occurrence.id, entry.id).await.is_none());
}

#[tokio::test]
async fn explain_refuses_an_amount_outside_the_tolerance_band() {
    let db = start().await;
    let series = bill(&db, Bill::new("CITY WATER", "80".parse().unwrap(), 0)).await;
    let occurrence = first_occurrence(&db, series.id).await;
    let entry = charge(
        &db,
        Charge::new("400".parse().unwrap(), occurrence.due_on, "CITY WATER"),
    )
    .await;

    assert!(
        t6::explain(&db, occurrence.id, entry.id).await.is_none(),
        "outside tolerance the score is a flat zero, and zero must not reach a picker"
    );
}

// Allocations store magnitudes, entries store signs. A magnitude-only lookup never matched a
// reposted paycheck, so orphaned income stayed orphaned.
#[tokio::test]
async fn repair_finds_a_reposted_income_entry_by_its_signed_amount() {
    let db = start().await;
    let series = bill(
        &db,
        Bill::new("PAYCHECK CO", "-1840".parse().unwrap(), 0).income(),
    )
    .await;
    let occurrence = first_occurrence(&db, series.id).await;
    let original = charge(
        &db,
        Charge::new("-1840".parse().unwrap(), today(), "PAYCHECK CO"),
    )
    .await;
    run(&db).await;
    let allocation = t6::allocations(&db, occurrence.id).await.remove(0);

    t5::delete_entry(&db, original.id).await;
    assert_eq!(t6::allocations(&db, occurrence.id).await[0].entry_id, None);

    let replacement = charge(
        &db,
        Charge::new(
            "-1840".parse().unwrap(),
            allocation.paid_on.expect("paid on"),
            "PAYCHECK CO POSTED",
        ),
    )
    .await;
    t6::repair(&db).await;

    assert_eq!(
        t6::allocations(&db, occurrence.id).await[0].entry_id,
        Some(replacement.id)
    );
}

// Same day, same amount, different merchant is a coincidental twin, not the bill's own repost.
#[tokio::test]
async fn repair_refuses_a_same_amount_entry_that_is_not_the_series_identity() {
    let db = start().await;
    let series = bill(&db, Bill::new("POWER CO", "60".parse().unwrap(), 0)).await;
    let occurrence = first_occurrence(&db, series.id).await;
    let original = charge(&db, Charge::new("60".parse().unwrap(), today(), "POWER CO")).await;
    run(&db).await;
    let allocation = t6::allocations(&db, occurrence.id).await.remove(0);

    t5::delete_entry(&db, original.id).await;
    charge(
        &db,
        Charge::new(
            "60".parse().unwrap(),
            allocation.paid_on.expect("paid on"),
            "SUSHI PALACE",
        ),
    )
    .await;

    t6::repair(&db).await;

    assert_eq!(
        t6::allocations(&db, occurrence.id).await[0].entry_id,
        None,
        "a stranger with the same price is not the bill"
    );
}

#[tokio::test]
async fn a_recurring_transfer_is_paid_by_the_transfer_into_its_destination_account() {
    let db = start().await;
    let loan = label("loan");
    let series = bill(
        &db,
        Bill::new("Payment to Loan", "500".parse().unwrap(), 0).destination(loan),
    )
    .await;
    let occurrence = first_occurrence(&db, series.id).await;
    let outflow = t6::transfer(
        &db,
        "500".parse().unwrap(),
        today(),
        loan,
        "Transfer",
        None,
        None,
    )
    .await;

    assert_eq!(run(&db).await, 1);

    let allocations = t6::allocations(&db, occurrence.id).await;
    assert_eq!(allocations.len(), 1);
    assert_eq!(allocations[0].state.as_str(), "confirmed");
    assert_eq!(allocations[0].entry_id, Some(outflow.id));
    assert!(allocations[0].match_signals.get("transfer").is_some());
    assert_eq!(
        t5::occurrence(&db, occurrence.id).await.status.as_str(),
        "paid"
    );
}

#[tokio::test]
async fn a_recurring_transfer_ignores_transfers_into_another_account_and_plain_charges() {
    let db = start().await;
    let loan = label("loan");
    let credit_card = label("credit_card");
    let series = bill(
        &db,
        Bill::new("Payment to Loan", "500".parse().unwrap(), 0).destination(loan),
    )
    .await;
    t6::transfer(
        &db,
        "500".parse().unwrap(),
        today(),
        credit_card,
        "Transfer",
        None,
        None,
    )
    .await;
    charge(
        &db,
        Charge::new("500".parse().unwrap(), today(), "Payment to Loan"),
    )
    .await;

    assert_eq!(run(&db).await, 0);
    for occurrence in t6::occurrences_sorted(&db, series.id).await {
        assert!(t6::allocations(&db, occurrence.id).await.is_empty());
    }
}

#[tokio::test]
async fn an_ordinary_bill_never_matches_a_transfer_leg_even_with_the_same_name() {
    let db = start().await;
    let loan = label("loan");
    let series = bill(&db, Bill::new("MORTGAGE DD", "500".parse().unwrap(), 0)).await;
    t6::transfer(
        &db,
        "500".parse().unwrap(),
        today(),
        loan,
        "MORTGAGE DD",
        None,
        None,
    )
    .await;

    assert_eq!(run(&db).await, 0);
    for occurrence in t6::occurrences_sorted(&db, series.id).await {
        assert!(t6::allocations(&db, occurrence.id).await.is_empty());
    }
}

#[tokio::test]
async fn backfill_closes_a_recurring_transfers_past_occurrence_from_its_transfer() {
    let db = start().await;
    let loan = label("loan");
    let series = bill(
        &db,
        Bill::new("Payment to Loan", "500".parse().unwrap(), -30).destination(loan),
    )
    .await;
    let occurrence = first_occurrence(&db, series.id).await;
    t6::transfer(
        &db,
        "500".parse().unwrap(),
        occurrence.due_on,
        loan,
        "Transfer",
        None,
        None,
    )
    .await;

    t6::backfill(&db).await;

    assert_eq!(
        t5::occurrence(&db, occurrence.id).await.status.as_str(),
        "paid"
    );
}

#[tokio::test]
async fn explain_scores_a_recurring_transfers_own_transfer_and_refuses_others() {
    let db = start().await;
    let loan = label("loan");
    let credit_card = label("credit_card");
    let series = bill(
        &db,
        Bill::new("Payment to Loan", "500".parse().unwrap(), 0).destination(loan),
    )
    .await;
    let occurrence = first_occurrence(&db, series.id).await;
    let own = t6::transfer(
        &db,
        "500".parse().unwrap(),
        today(),
        loan,
        "Transfer",
        None,
        None,
    )
    .await;
    let other = t6::transfer(
        &db,
        "500".parse().unwrap(),
        today(),
        credit_card,
        "Transfer",
        None,
        None,
    )
    .await;

    let explanation = t6::explain(&db, occurrence.id, own.id)
        .await
        .expect("the own transfer is explained");
    assert!(explanation.confidence >= feat_recurring::engine::matcher::EXACT_TIER);
    assert!(explanation.signals.contains("transfer"));
    assert!(t6::explain(&db, occurrence.id, other.id).await.is_none());
}

// An ended series (a deleted or dismissed bill) is a tombstone: the payments it holds stay with it
// as history, but an active series can link the same payments again.
#[tokio::test]
async fn an_active_transfer_series_links_the_payments_an_ended_detected_twin_holds() {
    let db = start().await;
    let loan = label("loan");
    let detected = bill(
        &db,
        Bill::new("Allowance", "250".parse().unwrap(), -10)
            .destination(loan)
            .transfer()
            .dedup("detected"),
    )
    .await;
    let active = bill(
        &db,
        Bill::new("Allowance", "250".parse().unwrap(), -10)
            .destination(loan)
            .transfer()
            .dedup("manual"),
    )
    .await;
    t6::backfill_occurrences(&db, &detected, today() - chrono::Duration::days(130)).await;
    t6::backfill_occurrences(&db, &active, today() - chrono::Duration::days(130)).await;

    let cycles: Vec<_> = t6::occurrences_sorted(&db, detected.id)
        .await
        .into_iter()
        .take(3)
        .collect();
    let mut entries = Vec::new();
    let mut held = Vec::new();
    for cycle in &cycles {
        let entry = t6::transfer(
            &db,
            "250".parse().unwrap(),
            cycle.due_on,
            loan,
            "Transfer",
            None,
            None,
        )
        .await;
        let allocation_id = t6::allocate_matched(
            &db,
            cycle.id,
            &entry,
            kernel::models::AllocationState::Confirmed,
            serde_json::json!({ "transfer": true }),
        )
        .await
        .id;
        held.push(allocation_id);
        entries.push(entry);
    }
    t5::set_series_status(&db, detected.id, "ended").await;

    t6::backfill(&db).await;

    let mut linked: Vec<_> = series_allocations(&db, active.id)
        .await
        .into_iter()
        .filter_map(|allocation| allocation.entry_id)
        .collect();
    linked.sort();
    let mut expected: Vec<_> = entries.iter().map(|entry| entry.id).collect();
    expected.sort();
    assert_eq!(linked, expected);

    let mut held_now: Vec<_> = series_allocations(&db, detected.id)
        .await
        .into_iter()
        .map(|allocation| allocation.id)
        .collect();
    held_now.sort();
    held.sort();
    assert_eq!(held_now, held);
}

/// Every allocation on a series' occurrences.
async fn series_allocations(
    db: &kernel::db::Db,
    series_id: uuid::Uuid,
) -> Vec<kernel::models::RecurringAllocation> {
    let mut all = Vec::new();
    for occurrence in t6::occurrences_sorted(db, series_id).await {
        all.extend(t6::allocations(db, occurrence.id).await);
    }
    all
}

/// Every allocation of the family as `(entry, occurrence, state)`, in id order.
async fn family_allocation_state(
    db: &kernel::db::Db,
) -> Vec<(Option<uuid::Uuid>, uuid::Uuid, String)> {
    sqlx::query_as::<_, (Option<uuid::Uuid>, uuid::Uuid, String)>(
        "SELECT a.entry_id, a.recurring_occurrence_id, a.state::text FROM recurring_allocations a \
         JOIN recurring_occurrences o ON o.id = a.recurring_occurrence_id \
         WHERE o.family_id = $1 ORDER BY a.id",
    )
    .bind(common::dylan_family())
    .fetch_all(db)
    .await
    .expect("allocation state read")
}

/// The series a family allocation's occurrence belongs to, for the entry it holds.
async fn series_holding(db: &kernel::db::Db, entry_id: uuid::Uuid) -> Vec<uuid::Uuid> {
    let mut owners = Vec::new();
    for (held_entry, occurrence_id, _) in family_allocation_state(db).await {
        if held_entry == Some(entry_id) {
            owners.push(
                t5::occurrence(db, occurrence_id)
                    .await
                    .recurring_transaction_id,
            );
        }
    }
    owners.sort();
    owners
}

/// The cycles due on or before today, in due-date order.
async fn past_cycles(
    db: &kernel::db::Db,
    series_id: uuid::Uuid,
) -> Vec<kernel::models::RecurringOccurrence> {
    t6::occurrences_sorted(db, series_id)
        .await
        .into_iter()
        .filter(|occ| occ.due_on <= today())
        .collect()
}

// Linking from an ended series is idempotent.
#[tokio::test]
async fn linking_from_an_ended_series_is_idempotent() {
    let db = start().await;
    let ended = bill(
        &db,
        Bill::new("CITY WATER", "80".parse().unwrap(), -10).dedup("old"),
    )
    .await;
    let active = bill(
        &db,
        Bill::new("CITY WATER", "80".parse().unwrap(), -10).dedup("new"),
    )
    .await;
    t6::backfill_occurrences(&db, &ended, today() - chrono::Duration::days(100)).await;
    t6::backfill_occurrences(&db, &active, today() - chrono::Duration::days(100)).await;
    let cycle = t6::occurrences_sorted(&db, ended.id).await.remove(0);
    let entry = charge(
        &db,
        Charge::new("80".parse().unwrap(), cycle.due_on, "CITY WATER"),
    )
    .await;
    t6::allocate_matched(
        &db,
        cycle.id,
        &entry,
        kernel::models::AllocationState::Confirmed,
        serde_json::json!({ "name": true }),
    )
    .await;
    t5::set_series_status(&db, ended.id, "ended").await;

    t6::backfill(&db).await;
    let state = family_allocation_state(&db).await;
    t6::backfill(&db).await;

    assert_eq!(state, family_allocation_state(&db).await);
    let mut expected = vec![ended.id, active.id];
    expected.sort();
    assert_eq!(series_holding(&db, entry.id).await, expected);
}

#[tokio::test]
async fn a_live_run_links_a_payment_an_ended_duplicate_holds_to_the_active_bill() {
    let db = start().await;
    let ended = bill(
        &db,
        Bill::new("CITY WATER", "80".parse().unwrap(), -10).dedup("old"),
    )
    .await;
    let active = bill(
        &db,
        Bill::new("CITY WATER", "80".parse().unwrap(), -10).dedup("new"),
    )
    .await;
    t6::backfill_occurrences(&db, &ended, today() - chrono::Duration::days(40)).await;
    t6::backfill_occurrences(&db, &active, today() - chrono::Duration::days(40)).await;
    let cycle = past_cycles(&db, ended.id)
        .await
        .pop()
        .expect("a past cycle");
    let entry = charge(
        &db,
        Charge::new("80".parse().unwrap(), cycle.due_on, "CITY WATER"),
    )
    .await;
    t6::allocate_matched(
        &db,
        cycle.id,
        &entry,
        kernel::models::AllocationState::Confirmed,
        serde_json::json!({ "name": true }),
    )
    .await;
    t5::set_series_status(&db, ended.id, "ended").await;

    run(&db).await;

    assert!(series_holding(&db, entry.id).await.contains(&active.id));
}

#[tokio::test]
async fn an_ended_series_own_open_cycles_do_not_make_a_payment_ambiguous_for_the_active_twin() {
    let db = start().await;
    let ended = bill(
        &db,
        Bill::new("CITY WATER", "80".parse().unwrap(), -10).dedup("old"),
    )
    .await;
    let active = bill(
        &db,
        Bill::new("CITY WATER", "80".parse().unwrap(), -10).dedup("new"),
    )
    .await;
    t6::backfill_occurrences(&db, &ended, today() - chrono::Duration::days(40)).await;
    t6::backfill_occurrences(&db, &active, today() - chrono::Duration::days(40)).await;
    let cycle = t6::occurrences_sorted(&db, active.id).await.remove(0);
    let entry = charge(
        &db,
        Charge::new("80".parse().unwrap(), cycle.due_on, "CITY WATER"),
    )
    .await;
    t5::set_series_status(&db, ended.id, "ended").await;

    t6::backfill(&db).await;

    let allocations = t6::allocations(&db, cycle.id).await;
    assert_eq!(allocations.len(), 1);
    assert_eq!(allocations[0].entry_id, Some(entry.id));
}

#[tokio::test]
async fn an_ended_series_keeps_its_allocation_when_no_active_series_matches_the_payment() {
    let db = start().await;
    let ended = bill(&db, Bill::new("CITY WATER", "80".parse().unwrap(), -10)).await;
    t6::backfill_occurrences(&db, &ended, today() - chrono::Duration::days(100)).await;
    let cycle = t6::occurrences_sorted(&db, ended.id).await.remove(0);
    let entry = charge(
        &db,
        Charge::new("80".parse().unwrap(), cycle.due_on, "CITY WATER"),
    )
    .await;
    let allocation_id = t6::allocate_matched(
        &db,
        cycle.id,
        &entry,
        kernel::models::AllocationState::Confirmed,
        serde_json::json!({ "name": true }),
    )
    .await
    .id;
    t5::set_series_status(&db, ended.id, "ended").await;

    t6::backfill(&db).await;

    let kept: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM recurring_allocations WHERE id = $1")
        .bind(allocation_id)
        .fetch_one(&db as &kernel::db::Db)
        .await
        .expect("count");
    assert_eq!(kept, 1);
}

#[tokio::test]
async fn a_persons_own_link_on_an_ended_series_is_never_removed() {
    let db = start().await;
    let ended = bill(
        &db,
        Bill::new("CITY WATER", "80".parse().unwrap(), -10).dedup("old"),
    )
    .await;
    bill(
        &db,
        Bill::new("CITY WATER", "80".parse().unwrap(), -10).dedup("new"),
    )
    .await;
    t6::backfill_occurrences(&db, &ended, today() - chrono::Duration::days(100)).await;
    let cycle = t6::occurrences_sorted(&db, ended.id).await.remove(0);
    let entry = charge(
        &db,
        Charge::new("80".parse().unwrap(), cycle.due_on, "CITY WATER"),
    )
    .await;
    let chosen = t6::link(
        &db,
        cycle.id,
        &entry,
        "80".parse().unwrap(),
        "confirmed",
        "user_confirmed",
        serde_json::json!({}),
    )
    .await;
    t5::set_series_status(&db, ended.id, "ended").await;

    t6::backfill(&db).await;

    let kept: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM recurring_allocations WHERE id = $1")
        .bind(chosen)
        .fetch_one(&db as &kernel::db::Db)
        .await
        .expect("count");
    assert_eq!(kept, 1);
}

#[tokio::test]
async fn an_active_series_the_person_rejected_for_a_payment_does_not_take_it_from_an_ended_one() {
    let db = start().await;
    let ended = bill(
        &db,
        Bill::new("CITY WATER", "80".parse().unwrap(), -10).dedup("old"),
    )
    .await;
    let active = bill(
        &db,
        Bill::new("CITY WATER", "80".parse().unwrap(), -10).dedup("new"),
    )
    .await;
    t6::backfill_occurrences(&db, &ended, today() - chrono::Duration::days(100)).await;
    t6::backfill_occurrences(&db, &active, today() - chrono::Duration::days(100)).await;
    let cycle = t6::occurrences_sorted(&db, ended.id).await.remove(0);
    let entry = charge(
        &db,
        Charge::new("80".parse().unwrap(), cycle.due_on, "CITY WATER"),
    )
    .await;
    let allocation_id = t6::allocate_matched(
        &db,
        cycle.id,
        &entry,
        kernel::models::AllocationState::Confirmed,
        serde_json::json!({ "name": true }),
    )
    .await
    .id;
    t6::reject(&db, active.id, entry.id).await;
    t5::set_series_status(&db, ended.id, "ended").await;

    t6::backfill(&db).await;

    let held: Vec<uuid::Uuid> =
        sqlx::query_scalar("SELECT id FROM recurring_allocations WHERE entry_id = $1 ORDER BY id")
            .bind(entry.id)
            .fetch_all(&db as &kernel::db::Db)
            .await
            .expect("held allocations");
    assert_eq!(held, vec![allocation_id]);
}

#[tokio::test]
async fn a_paused_series_still_takes_a_late_payment_into_its_open_cycle() {
    let db = start().await;
    let paused = bill(&db, Bill::new("CITY WATER", "80".parse().unwrap(), -10)).await;
    t6::backfill_occurrences(&db, &paused, today() - chrono::Duration::days(40)).await;
    let cycle = t6::occurrences_sorted(&db, paused.id).await.remove(0);
    let entry = charge(
        &db,
        Charge::new("80".parse().unwrap(), cycle.due_on, "CITY WATER"),
    )
    .await;
    t5::set_series_status(&db, paused.id, "paused").await;

    t6::backfill(&db).await;

    let allocations = t6::allocations(&db, cycle.id).await;
    assert_eq!(allocations.len(), 1);
    assert_eq!(allocations[0].entry_id, Some(entry.id));
}

// --- Bank reference (Verwendungszweck) ---

#[tokio::test]
async fn a_bank_reference_lets_a_variable_bill_link_although_the_amount_is_outside_tolerance() {
    let db = start().await;
    let series = bill(
        &db,
        Bill::new("CITY WATER", "80".parse().unwrap(), 0)
            .hints(serde_json::json!({ "bank_reference": "VN 4711" })),
    )
    .await;
    let occurrence = first_occurrence(&db, series.id).await;
    let entry = charge(
        &db,
        Charge::new("130".parse().unwrap(), today(), "CITY WATER")
            .notes("VN 4711 Abschlag Nov, IBAN DE02 1234"),
    )
    .await;

    assert_eq!(run(&db).await, 1);

    let allocations = t6::allocations(&db, occurrence.id).await;
    assert_eq!(allocations.len(), 1);
    let allocation = &allocations[0];
    assert_eq!(allocation.entry_id, Some(entry.id));
    assert_eq!(allocation.state.as_str(), "confirmed");
    assert_eq!(
        allocation
            .match_signals
            .get("reference")
            .and_then(|value| value.as_str()),
        Some("VN 4711"),
        "only the matched reference is stored"
    );
    assert!(
        !allocation.match_signals.to_string().contains("IBAN"),
        "the third-party note itself is never persisted"
    );
}

#[tokio::test]
async fn the_same_variable_payment_without_a_reference_stays_unmatched() {
    let db = start().await;
    let series = bill(&db, Bill::new("CITY WATER", "80".parse().unwrap(), 0)).await;
    charge(
        &db,
        Charge::new("130".parse().unwrap(), today(), "CITY WATER").notes("VN 4711 Abschlag"),
    )
    .await;

    assert_eq!(run(&db).await, 0);
    let occurrence = first_occurrence(&db, series.id).await;
    assert_eq!(t6::allocations(&db, occurrence.id).await.len(), 0);
}

#[tokio::test]
async fn a_reference_payment_settles_its_cycle_at_half_the_expected_figure_showing_the_real_amount_paid()
 {
    let db = start().await;
    let series = bill(
        &db,
        Bill::new("CITY WATER", "80".parse().unwrap(), 0)
            .hints(serde_json::json!({ "bank_reference": "VN 4711" })),
    )
    .await;
    let occurrence = first_occurrence(&db, series.id).await;
    let half = charge(
        &db,
        Charge::new("40".parse().unwrap(), today(), "CITY WATER").notes("VN 4711"),
    )
    .await;

    assert_eq!(run(&db).await, 1);

    let allocations = t6::allocations(&db, occurrence.id).await;
    assert_eq!(allocations.len(), 1);
    assert_eq!(allocations[0].entry_id, Some(half.id));
    assert_eq!(allocations[0].state.as_str(), "confirmed");
    assert_eq!(allocations[0].allocated_amount, "40".parse().unwrap());
    assert_eq!(
        t5::occurrence(&db, occurrence.id).await.status.as_str(),
        "paid",
        "the reference says this is the cycle's payment, whatever it amounted to"
    );
}

#[tokio::test]
async fn a_reference_payment_of_three_times_the_expected_figure_is_allocated_whole_and_settles_the_cycle()
 {
    let db = start().await;
    let series = bill(
        &db,
        Bill::new("CITY WATER", "80".parse().unwrap(), 0)
            .hints(serde_json::json!({ "bank_reference": "VN 4711" })),
    )
    .await;
    let occurrence = first_occurrence(&db, series.id).await;
    let entry = charge(
        &db,
        Charge::new("240".parse().unwrap(), today(), "CITY WATER").notes("VN 4711"),
    )
    .await;

    assert_eq!(run(&db).await, 1);

    let allocations = t6::allocations(&db, occurrence.id).await;
    assert_eq!(allocations.len(), 1);
    assert_eq!(
        allocations[0].allocated_amount,
        "240".parse().unwrap(),
        "the real paid amount, not what the cycle still needed"
    );
    assert_eq!(
        t5::occurrence(&db, occurrence.id).await.status.as_str(),
        "paid"
    );
    assert_eq!(
        run(&db).await,
        0,
        "a second run neither stacks nor raises on the used-up entry"
    );
    assert_eq!(
        t6::allocations(&db, occurrence.id).await[0].entry_id,
        Some(entry.id)
    );
}

#[tokio::test]
async fn a_series_without_a_reference_still_needs_a_payment_within_tolerance_to_settle_its_cycle() {
    let db = start().await;
    let series = bill(&db, Bill::new("CITY WATER", "80".parse().unwrap(), 0)).await;
    let occurrence = first_occurrence(&db, series.id).await;
    charge(
        &db,
        Charge::new("81".parse().unwrap(), today(), "CITY WATER"),
    )
    .await;
    run(&db).await;
    assert_eq!(
        t5::occurrence(&db, occurrence.id).await.status.as_str(),
        "paid"
    );

    let other = bill(&db, Bill::new("POWER CO", "100".parse().unwrap(), 0)).await;
    let other_occurrence = first_occurrence(&db, other.id).await;
    charge(&db, Charge::new("60".parse().unwrap(), today(), "POWER CO")).await;
    run(&db).await;
    assert_eq!(
        t6::allocations(&db, other_occurrence.id).await.len(),
        0,
        "amount outside tolerance never matches without a reference"
    );
}

#[tokio::test]
async fn a_reference_match_with_an_off_amount_is_only_a_suggestion_for_a_pending_charge() {
    let db = start().await;
    let series = bill(
        &db,
        Bill::new("CITY WATER", "80".parse().unwrap(), 0)
            .hints(serde_json::json!({ "bank_reference": "VN 4711" })),
    )
    .await;
    charge(
        &db,
        Charge::new("130".parse().unwrap(), today(), "CITY WATER")
            .notes("VN 4711")
            .extra(serde_json::json!({ "simplefin": { "pending": true } })),
    )
    .await;

    run(&db).await;

    let occurrence = first_occurrence(&db, series.id).await;
    let allocations = t6::allocations(&db, occurrence.id).await;
    assert_eq!(allocations.len(), 1);
    assert_eq!(allocations[0].state.as_str(), "suggested");
}

#[tokio::test]
async fn reference_matching_ignores_case_and_runs_of_whitespace() {
    let db = start().await;
    let series = bill(
        &db,
        Bill::new("CITY WATER", "80".parse().unwrap(), 0)
            .hints(serde_json::json!({ "bank_reference": "vn   4711" })),
    )
    .await;
    charge(
        &db,
        Charge::new("130".parse().unwrap(), today(), "CITY WATER").notes("Abschlag VN\n4711 Nov"),
    )
    .await;

    assert_eq!(run(&db).await, 1);
    let occurrence = first_occurrence(&db, series.id).await;
    let allocations = t6::allocations(&db, occurrence.id).await;
    assert_eq!(allocations.len(), 1);
    assert!(allocations[0].match_signals.get("reference").is_some());
}

#[tokio::test]
async fn a_note_naming_the_reference_on_another_account_cannot_pull_in_a_foreign_charge() {
    let db = start().await;
    let series = bill(
        &db,
        Bill::new("CITY WATER", "80".parse().unwrap(), 0)
            .hints(serde_json::json!({ "bank_reference": "VN 4711" })),
    )
    .await;
    charge(
        &db,
        Charge::new("130".parse().unwrap(), today(), "CITY WATER")
            .notes("VN 4711")
            .account(label("credit_card")),
    )
    .await;

    assert_eq!(run(&db).await, 0);
    let occurrence = first_occurrence(&db, series.id).await;
    assert_eq!(t6::allocations(&db, occurrence.id).await.len(), 0);
}

#[tokio::test]
async fn an_absent_note_or_reference_changes_no_score() {
    let db = start().await;
    let series = bill(
        &db,
        Bill::new("CITY WATER", "80".parse().unwrap(), 0)
            .hints(serde_json::json!({ "bank_reference": "VN 4711" })),
    )
    .await;
    let occurrence = first_occurrence(&db, series.id).await;
    let plain = charge(
        &db,
        Charge::new("80".parse().unwrap(), today(), "CITY WATER"),
    )
    .await;
    let other_note = charge(
        &db,
        Charge::new("80".parse().unwrap(), today(), "CITY WATER").notes("something else"),
    )
    .await;

    let baseline = t6::explain(&db, occurrence.id, plain.id)
        .await
        .expect("baseline");
    let with_note = t6::explain(&db, occurrence.id, other_note.id)
        .await
        .expect("with note");
    assert_eq!(baseline.confidence, with_note.confidence);
    assert!(!baseline.signals.contains("reference"));
}

#[tokio::test]
async fn a_reference_match_breaks_a_tie_between_two_otherwise_identical_bills() {
    let db = start().await;
    let first = bill(
        &db,
        Bill::new("GYM", "40".parse().unwrap(), 0)
            .dedup("a")
            .hints(serde_json::json!({ "bank_reference": "KV-111" })),
    )
    .await;
    let second = bill(
        &db,
        Bill::new("GYM", "40".parse().unwrap(), 0)
            .dedup("b")
            .hints(serde_json::json!({ "bank_reference": "KV-222" })),
    )
    .await;
    let entry = charge(
        &db,
        Charge::new("40".parse().unwrap(), today(), "GYM").notes("KV-222 membership"),
    )
    .await;

    assert_eq!(run(&db).await, 1);

    let first_occ = first_occurrence(&db, first.id).await;
    assert_eq!(t6::allocations(&db, first_occ.id).await.len(), 0);
    let second_occ = first_occurrence(&db, second.id).await;
    let allocations = t6::allocations(&db, second_occ.id).await;
    assert_eq!(allocations.len(), 1);
    assert_eq!(allocations[0].entry_id, Some(entry.id));
    assert_eq!(allocations[0].state.as_str(), "confirmed");
}

#[tokio::test]
async fn a_note_naming_another_series_reference_on_the_same_account_excludes_this_series() {
    let db = start().await;
    let mine = bill(
        &db,
        Bill::new("GYM", "40".parse().unwrap(), 0)
            .dedup("a")
            .hints(serde_json::json!({ "bank_reference": "KV-111" })),
    )
    .await;
    bill(
        &db,
        Bill::new("GYM", "40".parse().unwrap(), 0)
            .dedup("b")
            .hints(serde_json::json!({ "bank_reference": "KV-222" })),
    )
    .await;
    let entry = charge(
        &db,
        Charge::new("40".parse().unwrap(), today(), "GYM").notes("KV-222"),
    )
    .await;

    let mine_occ = first_occurrence(&db, mine.id).await;
    assert!(t6::explain(&db, mine_occ.id, entry.id).await.is_none());
}

#[tokio::test]
async fn a_reference_match_is_exact_tier_even_with_a_far_off_amount_and_signals_the_deviation() {
    let db = start().await;
    let series = bill(
        &db,
        Bill::new("CITY WATER", "80".parse().unwrap(), 0)
            .hints(serde_json::json!({ "bank_reference": "VN 4711" })),
    )
    .await;
    let entry = charge(
        &db,
        Charge::new(
            "400".parse().unwrap(),
            today() - chrono::Duration::days(1),
            "CITY WATER",
        )
        .notes("VN 4711"),
    )
    .await;
    let occurrence = first_occurrence(&db, series.id).await;

    let explanation = t6::explain(&db, occurrence.id, entry.id)
        .await
        .expect("explained");

    assert!(explanation.confidence >= feat_recurring::engine::matcher::EXACT_TIER);
    assert_eq!(explanation.signals.reference(), Some("VN 4711"));
    assert_eq!(explanation.signals.score("amount"), Some(t5::dec("0")));
}

#[tokio::test]
async fn a_second_reference_payment_in_the_same_cycle_is_linked_as_an_extra_payment_on_that_occurrence()
 {
    let db = start().await;
    let series = bill(
        &db,
        Bill::new("CITY WATER", "80".parse().unwrap(), 0)
            .hints(serde_json::json!({ "bank_reference": "VN 4711" })),
    )
    .await;
    let occurrence = first_occurrence(&db, series.id).await;
    let first = charge(
        &db,
        Charge::new("80".parse().unwrap(), today(), "CITY WATER").notes("VN 4711"),
    )
    .await;
    let second = charge(
        &db,
        Charge::new(
            "95".parse().unwrap(),
            today() - chrono::Duration::days(1),
            "CITY WATER",
        )
        .notes("VN 4711"),
    )
    .await;

    assert_eq!(run(&db).await, 2);

    let mut linked: Vec<_> = t6::allocations(&db, occurrence.id)
        .await
        .into_iter()
        .filter_map(|a| a.entry_id)
        .collect();
    linked.sort();
    let mut expected = vec![first.id, second.id];
    expected.sort();
    assert_eq!(linked, expected);
    assert_eq!(
        t5::occurrence(&db, occurrence.id).await.status.as_str(),
        "paid"
    );
    assert_eq!(run(&db).await, 0, "no duplicate links on rerun");
    assert_eq!(t6::allocations(&db, occurrence.id).await.len(), 2);
}

#[tokio::test]
async fn a_reference_payment_arriving_after_the_cycle_was_paid_is_linked_on_a_later_run() {
    let db = start().await;
    let series = bill(
        &db,
        Bill::new("CITY WATER", "80".parse().unwrap(), 0)
            .hints(serde_json::json!({ "bank_reference": "VN 4711" })),
    )
    .await;
    let occurrence = first_occurrence(&db, series.id).await;
    charge(
        &db,
        Charge::new("80".parse().unwrap(), today(), "CITY WATER").notes("VN 4711"),
    )
    .await;
    run(&db).await;
    assert_eq!(
        t5::occurrence(&db, occurrence.id).await.status.as_str(),
        "paid"
    );

    let later = charge(
        &db,
        Charge::new("70".parse().unwrap(), today(), "CITY WATER").notes("VN 4711 Nachzahlung"),
    )
    .await;
    assert_eq!(run(&db).await, 1);

    let allocations = t6::allocations(&db, occurrence.id).await;
    assert_eq!(allocations.len(), 2);
    assert!(allocations.iter().any(|a| a.entry_id == Some(later.id)));
    assert_eq!(run(&db).await, 0);
}

#[tokio::test]
async fn a_run_closes_an_occurrence_whose_reference_allocation_was_linked_before_the_settle_rule_existed()
 {
    let db = start().await;
    let series = bill(
        &db,
        Bill::new("CITY WATER", "80".parse().unwrap(), 0)
            .hints(serde_json::json!({ "bank_reference": "VN 4711" })),
    )
    .await;
    let occurrence = first_occurrence(&db, series.id).await;
    charge(
        &db,
        Charge::new("60".parse().unwrap(), today(), "CITY WATER").notes("VN 4711"),
    )
    .await;
    run(&db).await;
    t6::reopen(&db, occurrence.id).await;
    assert_eq!(
        t5::occurrence(&db, occurrence.id).await.status.as_str(),
        "scheduled"
    );

    assert_eq!(t6::backfill(&db).await, 0);

    assert_eq!(
        t5::occurrence(&db, occurrence.id).await.status.as_str(),
        "paid",
        "the existing reference allocation settles the cycle on the next run"
    );
    let allocations = t6::allocations(&db, occurrence.id).await;
    assert_eq!(allocations.len(), 1);
    assert_eq!(allocations[0].allocated_amount, "60".parse().unwrap());
}

#[tokio::test]
async fn a_stale_suggestion_for_a_reference_payment_is_confirmed_instead_of_blocking_the_link() {
    let db = start().await;
    let series = bill(
        &db,
        Bill::new("CITY WATER", "80".parse().unwrap(), 0)
            .hints(serde_json::json!({ "bank_reference": "VN 4711" })),
    )
    .await;
    let occurrence = first_occurrence(&db, series.id).await;
    let entry = charge(
        &db,
        Charge::new("70".parse().unwrap(), today(), "CITY WATER").notes("VN 4711"),
    )
    .await;
    t6::link_with(
        &db,
        occurrence.id,
        &entry,
        "70".parse().unwrap(),
        "suggested",
        "auto_matched",
        serde_json::json!({}),
        Some("0.7".parse().unwrap()),
        true,
    )
    .await;

    assert_eq!(t6::backfill(&db).await, 1);

    let allocations = t6::allocations(&db, occurrence.id).await;
    assert_eq!(allocations.len(), 1);
    assert_eq!(allocations[0].state.as_str(), "confirmed");
    assert_eq!(
        t5::occurrence(&db, occurrence.id).await.status.as_str(),
        "paid"
    );
}

#[tokio::test]
async fn a_stale_suggestion_on_another_occurrence_does_not_use_up_the_entry_the_reference_now_links()
 {
    let db = start().await;
    let series = bill(
        &db,
        Bill::new("CITY WATER", "80".parse().unwrap(), 0)
            .hints(serde_json::json!({ "bank_reference": "VN 4711" })),
    )
    .await;
    let occurrences = t6::occurrences_sorted(&db, series.id).await;
    let occurrence = occurrences[0].clone();
    let other = occurrences.get(1).cloned().expect("a later cycle exists");
    let entry = charge(
        &db,
        Charge::new("70".parse().unwrap(), today(), "CITY WATER").notes("VN 4711"),
    )
    .await;
    t6::link_with(
        &db,
        other.id,
        &entry,
        "70".parse().unwrap(),
        "suggested",
        "auto_matched",
        serde_json::json!({}),
        Some("0.7".parse().unwrap()),
        true,
    )
    .await;

    assert_eq!(t6::backfill(&db).await, 1);

    let linked: Vec<uuid::Uuid> = sqlx::query_scalar(
        "SELECT recurring_occurrence_id FROM recurring_allocations WHERE entry_id = $1",
    )
    .bind(entry.id)
    .fetch_all(&db as &kernel::db::Db)
    .await
    .expect("linked occurrences");
    assert_eq!(linked, vec![occurrence.id]);
    let confirmed: String =
        sqlx::query_scalar("SELECT state::text FROM recurring_allocations WHERE entry_id = $1")
            .bind(entry.id)
            .fetch_one(&db as &kernel::db::Db)
            .await
            .expect("state");
    assert_eq!(confirmed, "confirmed");
}

#[tokio::test]
async fn a_paid_occurrence_takes_no_extra_payment_without_the_reference() {
    let db = start().await;
    let series = bill(
        &db,
        Bill::new("CITY WATER", "80".parse().unwrap(), 0)
            .hints(serde_json::json!({ "bank_reference": "VN 4711" })),
    )
    .await;
    let occurrence = first_occurrence(&db, series.id).await;
    charge(
        &db,
        Charge::new("80".parse().unwrap(), today(), "CITY WATER").notes("VN 4711"),
    )
    .await;
    run(&db).await;

    charge(
        &db,
        Charge::new("80".parse().unwrap(), today(), "CITY WATER").notes("no reference"),
    )
    .await;

    assert_eq!(run(&db).await, 0);
    assert_eq!(t6::allocations(&db, occurrence.id).await.len(), 1);
}

#[tokio::test]
async fn a_reference_payment_links_regardless_of_the_date_window_three_days_before_the_due_date() {
    let db = start().await;
    let series = bill(
        &db,
        Bill::new("CITY WATER", "80".parse().unwrap(), 3)
            .hints(serde_json::json!({ "bank_reference": "VN 4711" })),
    )
    .await;
    let occurrence = first_occurrence(&db, series.id).await;
    let entry = charge(
        &db,
        Charge::new("80".parse().unwrap(), today(), "CITY WATER").notes("VN 4711"),
    )
    .await;

    assert_eq!(run(&db).await, 1);

    let allocations = t6::allocations(&db, occurrence.id).await;
    assert_eq!(allocations.len(), 1);
    assert_eq!(allocations[0].entry_id, Some(entry.id));
    assert_eq!(
        t5::occurrence(&db, occurrence.id).await.status.as_str(),
        "paid"
    );
}

#[tokio::test]
async fn without_the_reference_the_same_early_payment_stays_outside_the_window() {
    let db = start().await;
    bill(&db, Bill::new("CITY WATER", "80".parse().unwrap(), 3)).await;
    charge(
        &db,
        Charge::new("80".parse().unwrap(), today(), "CITY WATER").notes("no reference"),
    )
    .await;

    assert_eq!(run(&db).await, 0);
}

#[tokio::test]
async fn a_reference_payment_goes_to_the_nearest_occurrence_by_due_date_whatever_the_distance() {
    let db = start().await;
    let series = bill(
        &db,
        Bill::new("CITY WATER", "80".parse().unwrap(), 0)
            .hints(serde_json::json!({ "bank_reference": "VN 4711" })),
    )
    .await;
    let occurrences = t6::occurrences_sorted(&db, series.id).await;
    let later = occurrences.get(1).cloned().expect("a later cycle exists");
    let entry = charge(
        &db,
        Charge::new(
            "80".parse().unwrap(),
            later.due_on - chrono::Duration::days(11),
            "CITY WATER",
        )
        .notes("VN 4711"),
    )
    .await;

    t6::backfill(&db).await;

    let allocations = t6::allocations(&db, later.id).await;
    assert_eq!(allocations.len(), 1);
    assert_eq!(allocations[0].entry_id, Some(entry.id));
}

#[tokio::test]
async fn the_same_late_payment_without_the_reference_still_goes_to_the_nearest_cycle_in_its_window()
{
    let db = start().await;
    let series = bill(&db, Bill::new("CITY WATER", "80".parse().unwrap(), -45)).await;
    t6::backfill_occurrences(&db, &series, today() - chrono::Duration::days(100)).await;
    let scheduled: Vec<_> = t6::occurrences_sorted(&db, series.id)
        .await
        .into_iter()
        .filter(|occ| occ.status.as_str() == "scheduled")
        .collect();
    let (overdue, following) = (scheduled[0].clone(), scheduled[1].clone());
    let entry = charge(
        &db,
        Charge::new(
            "80".parse().unwrap(),
            overdue.due_on + chrono::Duration::days(20),
            "CITY WATER",
        ),
    )
    .await;

    run(&db).await;

    let allocations = t5::allocations_for_entry(&db, entry.id).await;
    assert_eq!(allocations.len(), 1);
    assert_eq!(allocations[0].recurring_occurrence_id, overdue.id);
    assert_eq!(
        t5::occurrence(&db, following.id).await.status.as_str(),
        "scheduled"
    );
}

#[tokio::test]
async fn a_run_re_homes_a_late_reference_payment_confirmed_on_the_next_cycle_to_the_overdue_one() {
    let db = start().await;
    let series = bill(
        &db,
        Bill::new("CITY WATER", "80".parse().unwrap(), -45)
            .hints(serde_json::json!({ "bank_reference": "VN 4711" })),
    )
    .await;
    t6::backfill_occurrences(&db, &series, today() - chrono::Duration::days(100)).await;
    let scheduled: Vec<_> = t6::occurrences_sorted(&db, series.id)
        .await
        .into_iter()
        .filter(|occ| occ.status.as_str() == "scheduled")
        .collect();
    let (overdue, following) = (scheduled[0].clone(), scheduled[1].clone());
    let entry = charge(
        &db,
        Charge::new(
            "80".parse().unwrap(),
            overdue.due_on + chrono::Duration::days(20),
            "CITY WATER",
        )
        .notes("VN 4711"),
    )
    .await;
    let stale = t6::allocate_matched(
        &db,
        following.id,
        &entry,
        kernel::models::AllocationState::Confirmed,
        serde_json::json!({ "reference": "VN 4711" }),
    )
    .await;

    t6::backfill(&db).await;

    assert_eq!(
        t6::allocation(&db, stale.id).await.recurring_occurrence_id,
        overdue.id
    );
    assert_eq!(
        t5::occurrence(&db, overdue.id).await.status.as_str(),
        "paid"
    );
    assert_eq!(
        t5::occurrence(&db, following.id).await.status.as_str(),
        "scheduled"
    );
}

#[tokio::test]
async fn a_tie_between_a_paid_and_an_open_occurrence_goes_to_the_open_one() {
    let db = start().await;
    let series = bill(
        &db,
        Bill::new("CITY WATER", "80".parse().unwrap(), -10)
            .hints(serde_json::json!({ "bank_reference": "VN 4711" })),
    )
    .await;
    t6::backfill_occurrences(&db, &series, today() - chrono::Duration::days(100)).await;
    let cycles = t6::occurrences_sorted(&db, series.id).await;
    let (first, second) = (cycles[0].clone(), cycles[1].clone());
    charge(
        &db,
        Charge::new("80".parse().unwrap(), first.due_on, "CITY WATER").notes("VN 4711"),
    )
    .await;
    run(&db).await;
    assert_eq!(t5::occurrence(&db, first.id).await.status.as_str(), "paid");

    let gap = (second.due_on - first.due_on).num_days();
    let midpoint = first.due_on + chrono::Duration::days(gap / 2);
    let entry = charge(
        &db,
        Charge::new("80".parse().unwrap(), midpoint, "CITY WATER").notes("VN 4711"),
    )
    .await;
    run(&db).await;

    let entry_date = entry.date.expect("dated entry");
    let to_first = (entry_date - first.due_on).num_days();
    let to_second = (second.due_on - entry_date).num_days();
    let expected = if to_first == to_second {
        second.id
    } else if to_first < to_second {
        first.id
    } else {
        second.id
    };
    let allocations = t5::allocations_for_entry(&db, entry.id).await;
    assert_eq!(allocations.len(), 1);
    assert_eq!(allocations[0].recurring_occurrence_id, expected);
}

#[tokio::test]
async fn a_reference_payment_long_before_the_series_first_cycle_is_left_alone_without_error() {
    let db = start().await;
    let series = bill(
        &db,
        Bill::new("CITY WATER", "80".parse().unwrap(), 0)
            .hints(serde_json::json!({ "bank_reference": "VN 4711" })),
    )
    .await;
    let old = charge(
        &db,
        Charge::new(
            "80".parse().unwrap(),
            today() - chrono::Duration::days(400),
            "CITY WATER",
        )
        .notes("VN 4711"),
    )
    .await;

    assert_eq!(t6::backfill(&db).await, 0);
    assert_eq!(t5::allocations_for_entry(&db, old.id).await.len(), 0);
    assert!(!t6::occurrences_sorted(&db, series.id).await.is_empty());
}

#[tokio::test]
async fn a_reference_payment_within_a_cycle_before_the_first_cycle_attaches_to_that_first_cycle() {
    let db = start().await;
    let series = bill(
        &db,
        Bill::new("CITY WATER", "80".parse().unwrap(), 0)
            .hints(serde_json::json!({ "bank_reference": "VN 4711" })),
    )
    .await;
    let first = t6::occurrences_sorted(&db, series.id).await.remove(0);
    let entry = charge(
        &db,
        Charge::new(
            "80".parse().unwrap(),
            first.due_on - chrono::Duration::days(20),
            "CITY WATER",
        )
        .notes("VN 4711"),
    )
    .await;

    assert_eq!(t6::backfill(&db).await, 1);
    assert_eq!(
        t5::allocations_for_entry(&db, entry.id).await[0].recurring_occurrence_id,
        first.id
    );
}

// Earlier builds paired a payment with a farther cycle when the nearest one was taken; those
// confirmed allocations are re-homed to the nearest cycle.
#[tokio::test]
async fn a_run_re_homes_an_auto_created_reference_allocation_to_the_nearest_cycle_and_swaps_the_cycles_states()
 {
    let db = start().await;
    let series = bill(
        &db,
        Bill::new("Home Loan", "1200.00".parse().unwrap(), -40)
            .hints(serde_json::json!({ "bank_reference": "REF 123 456" })),
    )
    .await;
    t6::backfill_occurrences(&db, &series, today() - chrono::Duration::days(140)).await;
    let cycles = t6::occurrences_sorted(&db, series.id).await;
    let old_cycle = cycles[0].clone();
    let near = cycles
        .iter()
        .find(|cycle| cycle.due_on >= today() - chrono::Duration::days(40))
        .cloned()
        .unwrap_or_else(|| cycles.last().cloned().expect("cycles"));
    for cycle in cycles
        .iter()
        .filter(|c| c.id != old_cycle.id && c.id != near.id)
    {
        t6::close_cycle(
            &db,
            cycle.id,
            kernel::models::OccurrenceStatus::Skipped,
            "user",
        )
        .await;
    }
    let entry = charge(
        &db,
        Charge::new(
            "1200.00".parse().unwrap(),
            near.due_on - chrono::Duration::days(3),
            "Example Bank",
        )
        .notes("REF 123 456 Rate"),
    )
    .await;
    let stale = t6::allocate_matched(
        &db,
        old_cycle.id,
        &entry,
        kernel::models::AllocationState::Confirmed,
        serde_json::json!({ "reference": "REF 123 456" }),
    )
    .await;
    assert_eq!(
        t5::occurrence(&db, old_cycle.id).await.status.as_str(),
        "paid"
    );

    t6::backfill(&db).await;

    assert_eq!(
        t6::allocation(&db, stale.id).await.recurring_occurrence_id,
        near.id,
        "moved to the nearest cycle"
    );
    assert_eq!(t5::allocations_for_entry(&db, entry.id).await.len(), 1);
    assert_eq!(t5::occurrence(&db, near.id).await.status.as_str(), "paid");
    assert_eq!(
        t5::occurrence(&db, old_cycle.id).await.status.as_str(),
        "scheduled",
        "the cycle it was wrongly settling is open again"
    );
}

// Two bills for the same payee and amount told apart only by their references.
#[tokio::test]
async fn a_run_releases_a_confirmed_auto_allocation_whose_note_names_another_bills_reference_and_the_other_bill_links_it()
 {
    let db = start().await;
    let alex = bill(
        &db,
        Bill::new("Lens Plan", "20.90".parse().unwrap(), -10)
            .hints(serde_json::json!({ "bank_reference": "Lens Plan Alex" })),
    )
    .await;
    let sam = bill(
        &db,
        Bill::new("Lens Plan", "20.90".parse().unwrap(), -10)
            .dedup("sam")
            .hints(serde_json::json!({ "bank_reference": "Lens Plan Sam" })),
    )
    .await;
    t6::backfill_occurrences(&db, &alex, today() - chrono::Duration::days(100)).await;
    t6::backfill_occurrences(&db, &sam, today() - chrono::Duration::days(100)).await;
    let month = past_cycles(&db, alex.id).await.pop().expect("a past cycle");
    let own = charge(
        &db,
        Charge::new("20.90".parse().unwrap(), month.due_on, "Lens Shop").notes("Lens Plan Alex"),
    )
    .await;
    let foreign = charge(
        &db,
        Charge::new("20.90".parse().unwrap(), month.due_on, "Lens Shop").notes("Lens Plan Sam"),
    )
    .await;
    t6::allocate_matched(
        &db,
        month.id,
        &own,
        kernel::models::AllocationState::Confirmed,
        serde_json::json!({ "reference": "Lens Plan Alex" }),
    )
    .await;
    t6::allocate_matched(
        &db,
        month.id,
        &foreign,
        kernel::models::AllocationState::Confirmed,
        serde_json::json!({ "name": true }),
    )
    .await;

    t6::backfill(&db).await;

    let alex_entries: Vec<_> = series_allocations(&db, alex.id)
        .await
        .into_iter()
        .filter_map(|a| a.entry_id)
        .collect();
    assert_eq!(alex_entries, vec![own.id]);
    let sam_entries: Vec<_> = series_allocations(&db, sam.id)
        .await
        .into_iter()
        .filter_map(|a| a.entry_id)
        .collect();
    assert_eq!(sam_entries, vec![foreign.id]);
    let sam_month = past_cycles(&db, sam.id).await.pop().expect("a past cycle");
    assert_eq!(
        t5::occurrence(&db, sam_month.id).await.status.as_str(),
        "paid"
    );
}

#[tokio::test]
async fn releasing_foreign_reference_allocations_is_idempotent() {
    let db = start().await;
    let alex = bill(
        &db,
        Bill::new("Lens Plan", "20.90".parse().unwrap(), -10)
            .hints(serde_json::json!({ "bank_reference": "Lens Plan Alex" })),
    )
    .await;
    let sam = bill(
        &db,
        Bill::new("Lens Plan", "20.90".parse().unwrap(), -10)
            .dedup("sam")
            .hints(serde_json::json!({ "bank_reference": "Lens Plan Sam" })),
    )
    .await;
    t6::backfill_occurrences(&db, &alex, today() - chrono::Duration::days(100)).await;
    t6::backfill_occurrences(&db, &sam, today() - chrono::Duration::days(100)).await;
    let month = t6::occurrences_sorted(&db, alex.id).await.remove(0);
    let foreign = charge(
        &db,
        Charge::new("20.90".parse().unwrap(), month.due_on, "Lens Shop").notes("Lens Plan Sam"),
    )
    .await;
    t6::allocate_matched(
        &db,
        month.id,
        &foreign,
        kernel::models::AllocationState::Confirmed,
        serde_json::json!({ "name": true }),
    )
    .await;

    t6::backfill(&db).await;
    let state = family_allocation_state(&db).await;
    t6::backfill(&db).await;

    assert_eq!(state, family_allocation_state(&db).await);
}

#[tokio::test]
async fn a_persons_own_choice_is_never_released_for_naming_another_bills_reference() {
    let db = start().await;
    let alex = bill(
        &db,
        Bill::new("Lens Plan", "20.90".parse().unwrap(), -10)
            .hints(serde_json::json!({ "bank_reference": "Lens Plan Alex" })),
    )
    .await;
    bill(
        &db,
        Bill::new("Lens Plan", "20.90".parse().unwrap(), -10)
            .dedup("sam")
            .hints(serde_json::json!({ "bank_reference": "Lens Plan Sam" })),
    )
    .await;
    t6::backfill_occurrences(&db, &alex, today() - chrono::Duration::days(100)).await;
    let month = t6::occurrences_sorted(&db, alex.id).await.remove(0);
    let entry = charge(
        &db,
        Charge::new("20.90".parse().unwrap(), month.due_on, "Lens Shop").notes("Lens Plan Sam"),
    )
    .await;
    let chosen = t6::link(
        &db,
        month.id,
        &entry,
        "20.90".parse().unwrap(),
        "confirmed",
        "user_confirmed",
        serde_json::json!({}),
    )
    .await;

    t6::backfill(&db).await;

    let kept: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM recurring_allocations WHERE id = $1")
        .bind(chosen)
        .fetch_one(&db as &kernel::db::Db)
        .await
        .expect("count");
    assert_eq!(kept, 1);
}

#[tokio::test]
async fn a_reference_only_bill_releases_an_auto_allocation_whose_note_lacks_its_reference() {
    let db = start().await;
    let series = bill(
        &db,
        Bill::new("Lens Plan", "20.90".parse().unwrap(), -10).hints(
            serde_json::json!({ "bank_reference": "Lens Plan Alex", "reference_only": true }),
        ),
    )
    .await;
    t6::backfill_occurrences(&db, &series, today() - chrono::Duration::days(100)).await;
    let month = t6::occurrences_sorted(&db, series.id)
        .await
        .pop()
        .expect("a cycle");
    let bare = charge(
        &db,
        Charge::new("20.90".parse().unwrap(), month.due_on, "Lens Plan").notes("monthly fee"),
    )
    .await;
    let kept = charge(
        &db,
        Charge::new("20.90".parse().unwrap(), month.due_on, "Lens Shop").notes("Lens Plan Alex"),
    )
    .await;
    t6::allocate_matched(
        &db,
        month.id,
        &bare,
        kernel::models::AllocationState::Confirmed,
        serde_json::json!({ "name": true }),
    )
    .await;
    t6::allocate_matched(
        &db,
        month.id,
        &kept,
        kernel::models::AllocationState::Confirmed,
        serde_json::json!({ "reference": "Lens Plan Alex" }),
    )
    .await;

    t6::backfill(&db).await;

    assert!(t5::allocations_for_entry(&db, bare.id).await.is_empty());
    assert_eq!(t5::allocations_for_entry(&db, kept.id).await.len(), 1);
}

#[tokio::test]
async fn a_reference_only_bill_leaves_paid_older_cycles_untouched_when_the_note_lacks_the_reference()
 {
    let db = start().await;
    let series = bill(
        &db,
        Bill::new("Lens Plan", "20.90".parse().unwrap(), -10).hints(
            serde_json::json!({ "bank_reference": "Lens Plan Alex", "reference_only": true }),
        ),
    )
    .await;
    t6::backfill_occurrences(&db, &series, today() - chrono::Duration::days(160)).await;
    let older: Vec<_> = t6::occurrences_sorted(&db, series.id)
        .await
        .into_iter()
        .take(3)
        .collect();
    let mut allocation_ids = Vec::new();
    for cycle in &older {
        let entry = charge(
            &db,
            Charge::new("20.90".parse().unwrap(), cycle.due_on, "Lens Plan").notes("monthly fee"),
        )
        .await;
        let allocation = t6::allocate_matched(
            &db,
            cycle.id,
            &entry,
            kernel::models::AllocationState::Confirmed,
            serde_json::json!({ "name": true }),
        )
        .await;
        allocation_ids.push(allocation.id);
    }
    for cycle in &older {
        assert_eq!(t5::occurrence(&db, cycle.id).await.status.as_str(), "paid");
    }

    t6::backfill(&db).await;
    run(&db).await;

    for id in allocation_ids {
        assert_eq!(
            t6::allocation(&db, id).await.id,
            id,
            "the allocation is still there"
        );
    }
    for cycle in &older {
        assert_eq!(t5::occurrence(&db, cycle.id).await.status.as_str(), "paid");
    }
}

/// Confirms a payment on a series' first cycle with the given signals; returns the entry.
async fn link_first_cycle(
    db: &kernel::db::Db,
    series: &kernel::models::RecurringTransaction,
    name: &str,
    amount: &str,
    notes: &str,
    signals: serde_json::Value,
) -> kernel::models::Entry {
    let cycle = t6::occurrences_sorted(db, series.id).await.remove(0);
    let entry = charge(
        db,
        Charge::new(amount.parse().unwrap(), cycle.due_on, name).notes(notes),
    )
    .await;
    t6::allocate_matched(
        db,
        cycle.id,
        &entry,
        kernel::models::AllocationState::Confirmed,
        signals,
    )
    .await;
    entry
}

#[tokio::test]
async fn reconciliation_only_loads_allocations_on_a_reference_only_bill_with_a_reference_signal_or_whose_note_names_a_reference()
 {
    use feat_recurring::engine::matcher::Matcher;

    let db = start().await;
    let watched = bill(
        &db,
        Bill::new("City Water", "80".parse().unwrap(), -10)
            .dedup("w")
            .hints(serde_json::json!({ "bank_reference": "VN 4711" })),
    )
    .await;
    let only = bill(
        &db,
        Bill::new("Lens Plan", "20.90".parse().unwrap(), -10)
            .dedup("o")
            .hints(
                serde_json::json!({ "bank_reference": "Lens Plan Alex", "reference_only": true }),
            ),
    )
    .await;
    let plain = bill(
        &db,
        Bill::new("Rent", "900".parse().unwrap(), -10).dedup("p"),
    )
    .await;
    let bystander = bill(&db, Bill::new("Gym", "30".parse().unwrap(), -10).dedup("b")).await;
    for series in [&watched, &only, &plain, &bystander] {
        t6::backfill_occurrences(&db, series, today() - chrono::Duration::days(40)).await;
    }

    let on_reference_only = link_first_cycle(
        &db,
        &only,
        "Lens Plan",
        "20.90",
        "monthly fee",
        serde_json::json!({ "name": true }),
    )
    .await;
    let with_signal = link_first_cycle(
        &db,
        &watched,
        "City Water",
        "80",
        "unrelated text",
        serde_json::json!({ "reference": "VN 4711" }),
    )
    .await;
    let naming_reference = link_first_cycle(
        &db,
        &plain,
        "Rent",
        "900",
        "paid VN 4711 by mistake",
        serde_json::json!({ "name": true }),
    )
    .await;
    link_first_cycle(
        &db,
        &bystander,
        "Gym",
        "30",
        "membership",
        serde_json::json!({ "name": true }),
    )
    .await;

    let mut matcher = Matcher::new(&db, dylan_family_id(), t6::clock());
    matcher.run().await.expect("run");
    let mut seen: Vec<uuid::Uuid> = matcher.reconcile_checks().to_vec();
    seen.sort();
    seen.dedup();

    let mut expected = vec![on_reference_only.id, with_signal.id, naming_reference.id];
    expected.sort();
    assert_eq!(seen, expected);
}

#[tokio::test]
async fn re_homing_is_idempotent() {
    let db = start().await;
    let series = bill(
        &db,
        Bill::new("Home Loan", "100".parse().unwrap(), -40)
            .hints(serde_json::json!({ "bank_reference": "REF 123 456" })),
    )
    .await;
    t6::backfill_occurrences(&db, &series, today() - chrono::Duration::days(140)).await;
    let cycles = t6::occurrences_sorted(&db, series.id).await;
    let near = cycles
        .iter()
        .find(|cycle| cycle.due_on >= today() - chrono::Duration::days(40))
        .cloned()
        .unwrap_or_else(|| cycles.last().cloned().expect("cycles"));
    let entry = charge(
        &db,
        Charge::new("100".parse().unwrap(), near.due_on, "Example Bank").notes("REF 123 456"),
    )
    .await;
    t6::allocate_matched(
        &db,
        cycles[0].id,
        &entry,
        kernel::models::AllocationState::Confirmed,
        serde_json::json!({ "reference": "REF 123 456" }),
    )
    .await;

    t6::backfill(&db).await;
    let snapshot = allocation_snapshot(&db).await;
    t6::backfill(&db).await;
    run(&db).await;

    assert_eq!(snapshot, allocation_snapshot(&db).await);
}

/// Every allocation of the family as `(id, occurrence, updated_at)`.
async fn allocation_snapshot(
    db: &kernel::db::Db,
) -> Vec<(uuid::Uuid, uuid::Uuid, chrono::NaiveDateTime)> {
    sqlx::query_as(
        "SELECT a.id, a.recurring_occurrence_id, a.updated_at FROM recurring_allocations a \
         JOIN recurring_occurrences o ON o.id = a.recurring_occurrence_id \
         WHERE o.family_id = $1 ORDER BY a.id",
    )
    .bind(common::dylan_family())
    .fetch_all(db)
    .await
    .expect("allocation snapshot")
}

#[tokio::test]
async fn re_homing_never_touches_hand_made_or_non_reference_allocations() {
    let db = start().await;
    let series = bill(
        &db,
        Bill::new("Home Loan", "100".parse().unwrap(), -40)
            .hints(serde_json::json!({ "bank_reference": "REF 123 456" })),
    )
    .await;
    t6::backfill_occurrences(&db, &series, today() - chrono::Duration::days(140)).await;
    let cycles = t6::occurrences_sorted(&db, series.id).await;
    let far = cycles[0].clone();
    let near = cycles
        .iter()
        .find(|cycle| cycle.due_on >= today() - chrono::Duration::days(40))
        .cloned()
        .unwrap_or_else(|| cycles.last().cloned().expect("cycles"));
    let by_hand = charge(
        &db,
        Charge::new("100".parse().unwrap(), near.due_on, "Example Bank").notes("REF 123 456"),
    )
    .await;
    let no_signal = charge(
        &db,
        Charge::new(
            "100".parse().unwrap(),
            near.due_on - chrono::Duration::days(1),
            "Example Bank",
        )
        .notes("REF 123 456"),
    )
    .await;
    let kept = t6::allocate_matched(
        &db,
        far.id,
        &no_signal,
        kernel::models::AllocationState::Confirmed,
        serde_json::json!({ "name": 0.35 }),
    )
    .await;
    let hand = t6::link_with(
        &db,
        far.id,
        &by_hand,
        "100".parse().unwrap(),
        "confirmed",
        "user_confirmed",
        serde_json::json!({ "reference": "REF 123 456" }),
        None,
        true,
    )
    .await;

    t6::backfill(&db).await;

    assert_eq!(
        t6::allocation(&db, hand).await.recurring_occurrence_id,
        far.id,
        "a user's own choice stays"
    );
    assert_eq!(
        t6::allocation(&db, kept.id).await.recurring_occurrence_id,
        far.id,
        "an allocation without the reference signal stays"
    );
}

#[tokio::test]
async fn a_rejected_reference_payment_is_never_linked_however_near() {
    let db = start().await;
    let series = bill(
        &db,
        Bill::new("CITY WATER", "80".parse().unwrap(), 3)
            .hints(serde_json::json!({ "bank_reference": "VN 4711" })),
    )
    .await;
    let entry = charge(
        &db,
        Charge::new("80".parse().unwrap(), today(), "CITY WATER").notes("VN 4711"),
    )
    .await;
    t6::reject(&db, series.id, entry.id).await;

    assert_eq!(run(&db).await, 0);
}

#[tokio::test]
async fn reference_identity_matches_whatever_the_amount() {
    let db = start().await;
    bill(
        &db,
        Bill::new("Strom", "80".parse().unwrap(), 0)
            .hints(serde_json::json!({ "bank_reference": "VN 4711" })),
    )
    .await;
    charge(
        &db,
        Charge::new("400".parse().unwrap(), today(), "Example Energy GmbH").notes("VN 4711"),
    )
    .await;

    assert_eq!(run(&db).await, 1);
}

#[tokio::test]
async fn reference_identity_still_needs_the_right_sign_and_account() {
    let db = start().await;
    bill(
        &db,
        Bill::new("Strom", "80".parse().unwrap(), 0)
            .hints(serde_json::json!({ "bank_reference": "VN 4711" })),
    )
    .await;
    charge(
        &db,
        Charge::new("-80".parse().unwrap(), today(), "Example Energy GmbH").notes("VN 4711"),
    )
    .await;
    charge(
        &db,
        Charge::new("80".parse().unwrap(), today(), "Example")
            .notes("VN 4711")
            .account(label("credit_card")),
    )
    .await;

    assert_eq!(run(&db).await, 0);
}

#[tokio::test]
async fn a_differently_named_payee_without_the_reference_still_does_not_match() {
    let db = start().await;
    bill(
        &db,
        Bill::new("Strom", "80".parse().unwrap(), 0)
            .hints(serde_json::json!({ "bank_reference": "VN 4711" })),
    )
    .await;
    charge(
        &db,
        Charge::new("80".parse().unwrap(), today(), "Example Energy GmbH").notes("other contract"),
    )
    .await;

    assert_eq!(run(&db).await, 0);
}

#[tokio::test]
async fn a_reference_never_makes_an_ordinary_bill_claim_a_transfer_leg() {
    let db = start().await;
    bill(
        &db,
        Bill::new("Strom", "500".parse().unwrap(), 0)
            .hints(serde_json::json!({ "bank_reference": "VN 4711" })),
    )
    .await;
    t6::transfer(
        &db,
        "500".parse().unwrap(),
        today(),
        label("loan"),
        "Transfer",
        Some("VN 4711"),
        None,
    )
    .await;

    assert_eq!(run(&db).await, 0);
}

#[tokio::test]
async fn explain_accepts_a_reference_identified_payee() {
    let db = start().await;
    let series = bill(
        &db,
        Bill::new("Strom", "80".parse().unwrap(), 0)
            .hints(serde_json::json!({ "bank_reference": "VN 4711" })),
    )
    .await;
    let entry = charge(
        &db,
        Charge::new("80".parse().unwrap(), today(), "Example Energy GmbH").notes("VN 4711"),
    )
    .await;
    let occurrence = first_occurrence(&db, series.id).await;

    assert!(t6::explain(&db, occurrence.id, entry.id).await.is_some());
}

#[tokio::test]
async fn repair_re_attaches_a_reposted_payment_by_reference_although_its_name_changed() {
    let db = start().await;
    let series = bill(
        &db,
        Bill::new("Strom", "80".parse().unwrap(), 0)
            .hints(serde_json::json!({ "bank_reference": "VN 4711" })),
    )
    .await;
    let occurrence = first_occurrence(&db, series.id).await;
    let original = charge(
        &db,
        Charge::new("80".parse().unwrap(), today(), "Example Energy GmbH").notes("VN 4711"),
    )
    .await;
    run(&db).await;
    let allocation = t6::allocations(&db, occurrence.id).await.remove(0);
    t5::delete_entry(&db, original.id).await;
    let replacement = charge(
        &db,
        Charge::new(
            "80".parse().unwrap(),
            allocation.paid_on.expect("paid on"),
            "PENDING EXAMPLE",
        )
        .notes("VN 4711"),
    )
    .await;

    t6::repair(&db).await;

    assert_eq!(
        t6::allocation(&db, allocation.id).await.entry_id,
        Some(replacement.id)
    );
}

#[tokio::test]
async fn reference_only_the_reference_is_the_only_identity_a_matching_name_without_it_never_links()
{
    let db = start().await;
    let series = bill(
        &db,
        Bill::new("Strom", "80".parse().unwrap(), 0)
            .hints(serde_json::json!({ "bank_reference": "VN 4711", "reference_only": true })),
    )
    .await;
    let occurrence = first_occurrence(&db, series.id).await;
    charge(
        &db,
        Charge::new("80".parse().unwrap(), today(), "Strom").notes("other contract"),
    )
    .await;
    assert_eq!(run(&db).await, 0);

    let entry = charge(
        &db,
        Charge::new("80".parse().unwrap(), today(), "Example Energy GmbH").notes("VN 4711"),
    )
    .await;
    assert_eq!(run(&db).await, 1);
    assert_eq!(
        t6::allocations(&db, occurrence.id).await[0].entry_id,
        Some(entry.id)
    );
}

#[tokio::test]
async fn reference_only_does_not_compare_the_merchant() {
    let db = start().await;
    let series = bill(
        &db,
        Bill::new("", "80".parse().unwrap(), 0)
            .merchant(netflix())
            .hints(serde_json::json!({ "bank_reference": "VN 4711", "reference_only": true })),
    )
    .await;
    charge(
        &db,
        Charge::new("80".parse().unwrap(), today(), "Other")
            .merchant(amazon())
            .notes("VN 4711"),
    )
    .await;

    assert_eq!(run(&db).await, 1);
    let occurrence = first_occurrence(&db, series.id).await;
    assert_eq!(t6::allocations(&db, occurrence.id).await.len(), 1);
}

#[tokio::test]
async fn reference_only_scores_the_reference_in_place_of_the_name_so_scores_are_not_inflated() {
    let db = start().await;
    let series = bill(
        &db,
        Bill::new("Strom", "80".parse().unwrap(), 0)
            .hints(serde_json::json!({ "bank_reference": "VN 4711", "reference_only": true })),
    )
    .await;
    let entry = charge(
        &db,
        Charge::new("80".parse().unwrap(), today(), "Example").notes("VN 4711"),
    )
    .await;
    let occurrence = first_occurrence(&db, series.id).await;

    let explanation = t6::explain(&db, occurrence.id, entry.id)
        .await
        .expect("explained");

    assert_eq!(explanation.signals.reference(), Some("VN 4711"));
    assert!(explanation.signals.score("name").is_none());
    assert!(explanation.signals.score("merchant").is_none());
    let delta = (explanation.confidence - t5::dec("0.95")).abs();
    assert!(delta < t5::dec("0.001"));
}

#[tokio::test]
async fn reference_only_is_ignored_without_a_reference() {
    let db = start().await;
    bill(
        &db,
        Bill::new("Strom", "80".parse().unwrap(), 0)
            .hints(serde_json::json!({ "reference_only": true })),
    )
    .await;
    charge(&db, Charge::new("80".parse().unwrap(), today(), "Strom")).await;

    assert_eq!(run(&db).await, 1);
}

#[tokio::test]
async fn reference_only_keeps_account_and_sign() {
    let db = start().await;
    bill(
        &db,
        Bill::new("Strom", "80".parse().unwrap(), 0)
            .hints(serde_json::json!({ "bank_reference": "VN 4711", "reference_only": true })),
    )
    .await;
    charge(
        &db,
        Charge::new("-80".parse().unwrap(), today(), "Example").notes("VN 4711"),
    )
    .await;
    charge(
        &db,
        Charge::new("80".parse().unwrap(), today(), "Example")
            .notes("VN 4711")
            .account(label("credit_card")),
    )
    .await;

    assert_eq!(run(&db).await, 0);
}

#[tokio::test]
async fn reference_only_on_a_recurring_transfer_needs_the_account_pair_and_the_reference() {
    let db = start().await;
    let loan = label("loan");
    let credit_card = label("credit_card");
    let series = bill(
        &db,
        Bill::new("Transfer one", "2000".parse().unwrap(), 0)
            .destination(loan)
            .transfer()
            .hints(serde_json::json!({ "bank_reference": "Contract_1", "reference_only": true })),
    )
    .await;
    t6::transfer(
        &db,
        "2000".parse().unwrap(),
        today(),
        loan,
        "Transfer",
        Some("no reference"),
        None,
    )
    .await;
    t6::transfer(
        &db,
        "2000".parse().unwrap(),
        today(),
        credit_card,
        "Transfer",
        Some("Contract_1"),
        None,
    )
    .await;
    assert_eq!(run(&db).await, 0);

    let entry = t6::transfer(
        &db,
        "2000".parse().unwrap(),
        today(),
        loan,
        "Transfer",
        Some("Contract_1"),
        None,
    )
    .await;
    assert_eq!(run(&db).await, 1);
    let occurrence = first_occurrence(&db, series.id).await;
    let allocations = t6::allocations(&db, occurrence.id).await;
    assert_eq!(allocations.len(), 1);
    assert_eq!(allocations[0].entry_id, Some(entry.id));
}

#[tokio::test]
async fn reference_only_repair_re_attaches_only_an_entry_carrying_the_reference() {
    let db = start().await;
    let series = bill(
        &db,
        Bill::new("Strom", "80".parse().unwrap(), 0)
            .hints(serde_json::json!({ "bank_reference": "VN 4711", "reference_only": true })),
    )
    .await;
    let occurrence = first_occurrence(&db, series.id).await;
    let original = charge(
        &db,
        Charge::new("80".parse().unwrap(), today(), "Example").notes("VN 4711"),
    )
    .await;
    run(&db).await;
    let allocation = t6::allocations(&db, occurrence.id).await.remove(0);
    t5::delete_entry(&db, original.id).await;
    let paid_on = allocation.paid_on.expect("paid on");
    charge(
        &db,
        Charge::new("80".parse().unwrap(), paid_on, "Strom").notes("other"),
    )
    .await;
    let replacement = charge(
        &db,
        Charge::new("80".parse().unwrap(), paid_on, "Whatever").notes("VN 4711"),
    )
    .await;

    t6::repair(&db).await;

    assert_eq!(
        t6::allocation(&db, allocation.id).await.entry_id,
        Some(replacement.id)
    );
}

#[tokio::test]
async fn backfill_closes_a_variable_bills_past_occurrence_by_reference() {
    let db = start().await;
    let series = bill(
        &db,
        Bill::new("CITY WATER", "80".parse().unwrap(), -40)
            .hints(serde_json::json!({ "bank_reference": "VN 4711" })),
    )
    .await;
    let occurrence = first_occurrence(&db, series.id).await;
    charge(
        &db,
        Charge::new("130".parse().unwrap(), occurrence.due_on, "CITY WATER").notes("VN 4711"),
    )
    .await;

    t6::backfill(&db).await;

    assert_eq!(
        t5::occurrence(&db, occurrence.id).await.status.as_str(),
        "paid"
    );
}

// --- review follow-ups ---

#[tokio::test]
async fn a_future_dated_entry_carrying_the_reference_settles_nothing_in_a_live_run() {
    let db = start().await;
    let series = bill(
        &db,
        Bill::new("Strom", "80".parse().unwrap(), 2)
            .hints(serde_json::json!({ "bank_reference": "VN 4711" })),
    )
    .await;
    charge(
        &db,
        Charge::new(
            "80".parse().unwrap(),
            today() + chrono::Duration::days(5),
            "Example Energy",
        )
        .notes("VN 4711"),
    )
    .await;

    assert_eq!(run(&db).await, 0);
    for occurrence in t6::occurrences_sorted(&db, series.id).await {
        assert!(t6::allocations(&db, occurrence.id).await.is_empty());
    }
}

#[tokio::test]
async fn a_recurring_transfer_whose_reference_is_only_on_the_receiving_leg_links_outside_the_date_window()
 {
    let db = start().await;
    let loan = label("loan");
    let series = bill(
        &db,
        Bill::new("Allowance", "250".parse().unwrap(), -3)
            .destination(loan)
            .transfer()
            .hints(serde_json::json!({ "bank_reference": "ALLOW 77" })),
    )
    .await;
    t6::backfill_occurrences(&db, &series, today() - chrono::Duration::days(100)).await;
    let entry = t6::transfer(
        &db,
        "250".parse().unwrap(),
        today() - chrono::Duration::days(118),
        loan,
        "Transfer",
        Some("plain"),
        Some("ALLOW 77 monthly"),
    )
    .await;

    assert!(t6::backfill(&db).await >= 1);
    assert!(!t5::allocations_for_entry(&db, entry.id).await.is_empty());
}

// The old cycle is an annual one, settled; a late reference payment must return to it because it is
// nearer than the next cycle.
#[tokio::test]
async fn a_reference_payment_nearer_an_old_settled_annual_cycle_than_the_next_one_lands_on_the_old_cycle()
 {
    let db = start().await;
    let due = today() - chrono::Duration::days(250);
    let series = bill(
        &db,
        Bill::new("Insurance", "400".parse().unwrap(), -250)
            .hints(serde_json::json!({ "bank_reference": "POL 55" })),
    )
    .await;
    let input = feat_recurring_preset_annual(due);
    t4::save_preset(&db, t6::clock(), series.id, &input).await;
    t6::destroy_occurrences(&db, series.id).await;
    let series = t4::load(&db, series.id).await;
    t6::backfill_occurrences(&db, &series, due - chrono::Duration::days(1)).await;
    t6::generate_occurrences(&db, &series).await;
    let old_cycle = t6::occurrences_sorted(&db, series.id).await.remove(0);
    assert_eq!(old_cycle.due_on, due);

    let first = charge(
        &db,
        Charge::new("400".parse().unwrap(), due, "Example Insurer").notes("POL 55"),
    )
    .await;
    t6::allocate_matched(
        &db,
        old_cycle.id,
        &first,
        kernel::models::AllocationState::Confirmed,
        serde_json::json!({ "reference": "POL 55" }),
    )
    .await;
    assert_eq!(
        t5::occurrence(&db, old_cycle.id).await.status.as_str(),
        "paid"
    );
    let extra = charge(
        &db,
        Charge::new(
            "120".parse().unwrap(),
            due + chrono::Duration::days(170),
            "Example Insurer",
        )
        .notes("POL 55 extra"),
    )
    .await;

    run(&db).await;

    assert_eq!(
        t5::allocations_for_entry(&db, extra.id).await[0].recurring_occurrence_id,
        old_cycle.id
    );
}

/// Annual on `due`'s day and month, the preset `frequency_preset::apply` builds for it.
fn feat_recurring_preset_annual(
    due: chrono::NaiveDate,
) -> feat_recurring::engine::frequency_preset::PresetInput<'static> {
    use chrono::Datelike;
    feat_recurring::engine::frequency_preset::PresetInput {
        preset: "annual",
        day_of_month: Some(due.day() as i32),
        month_of_year: Some(due.month() as i32),
        ..Default::default()
    }
}

#[tokio::test]
async fn orphan_repair_never_re_attaches_an_opposite_sign_entry_or_a_transfer_leg_to_an_ordinary_bill_by_reference()
 {
    let db = start().await;
    let series = bill(
        &db,
        Bill::new("Strom", "80".parse().unwrap(), 0)
            .hints(serde_json::json!({ "bank_reference": "VN 4711" })),
    )
    .await;
    let occurrence = first_occurrence(&db, series.id).await;
    let original = charge(
        &db,
        Charge::new("80".parse().unwrap(), today(), "Example Energy").notes("VN 4711"),
    )
    .await;
    run(&db).await;
    let allocation = t6::allocations(&db, occurrence.id).await.remove(0);
    t5::delete_entry(&db, original.id).await;
    let paid_on = allocation.paid_on.expect("paid on");
    charge(
        &db,
        Charge::new("-80".parse().unwrap(), paid_on, "Example Energy").notes("VN 4711"),
    )
    .await;
    t6::transfer(
        &db,
        "80".parse().unwrap(),
        paid_on,
        label("loan"),
        "Transfer",
        Some("VN 4711"),
        None,
    )
    .await;

    t6::repair(&db).await;

    assert_eq!(t6::allocation(&db, allocation.id).await.entry_id, None);
}

#[tokio::test]
async fn a_payment_moved_to_its_nearest_cycle_replaces_a_suggestion_the_entry_holds_there_and_keeps_both_cycles_consistent()
 {
    let db = start().await;
    let series = bill(
        &db,
        Bill::new("Home Loan", "1200.00".parse().unwrap(), -40)
            .hints(serde_json::json!({ "bank_reference": "REF 123 456" })),
    )
    .await;
    t6::backfill_occurrences(&db, &series, today() - chrono::Duration::days(140)).await;
    let cycles = t6::occurrences_sorted(&db, series.id).await;
    let old_cycle = cycles[0].clone();
    let near = cycles
        .iter()
        .find(|cycle| cycle.due_on >= today() - chrono::Duration::days(40))
        .cloned()
        .unwrap_or_else(|| cycles.last().cloned().expect("cycles"));
    for cycle in cycles
        .iter()
        .filter(|c| c.id != old_cycle.id && c.id != near.id)
    {
        t6::close_cycle(
            &db,
            cycle.id,
            kernel::models::OccurrenceStatus::Skipped,
            "user",
        )
        .await;
    }
    let entry = charge(
        &db,
        Charge::new(
            "1200.00".parse().unwrap(),
            near.due_on - chrono::Duration::days(3),
            "Example Bank",
        )
        .notes("REF 123 456 Rate"),
    )
    .await;
    let confirmed = t6::allocate_matched(
        &db,
        old_cycle.id,
        &entry,
        kernel::models::AllocationState::Confirmed,
        serde_json::json!({ "reference": "REF 123 456" }),
    )
    .await;
    t6::link_with(
        &db,
        near.id,
        &entry,
        "10".parse().unwrap(),
        "suggested",
        "auto_matched",
        serde_json::json!({}),
        Some("0.7".parse().unwrap()),
        false,
    )
    .await;

    t6::backfill(&db).await;

    assert_eq!(
        t6::allocation(&db, confirmed.id)
            .await
            .recurring_occurrence_id,
        near.id
    );
    let states: Vec<String> =
        sqlx::query_scalar("SELECT state::text FROM recurring_allocations WHERE entry_id = $1")
            .bind(entry.id)
            .fetch_all(&db as &kernel::db::Db)
            .await
            .expect("states");
    assert_eq!(states, vec!["confirmed".to_string()]);
    assert_eq!(t5::occurrence(&db, near.id).await.status.as_str(), "paid");
    assert_eq!(
        t5::occurrence(&db, old_cycle.id).await.status.as_str(),
        "scheduled"
    );
}

// A tie between two bills on the same reference is never auto-confirmed.
#[tokio::test]
async fn two_bills_matching_the_same_reference_through_different_paths_stay_ambiguous() {
    let db = start().await;
    bill(
        &db,
        Bill::new("Strom", "80".parse().unwrap(), 0)
            .hints(serde_json::json!({ "bank_reference": "VN 4711" })),
    )
    .await;
    bill(
        &db,
        Bill::new("Other name", "80".parse().unwrap(), 0)
            .dedup("only")
            .hints(serde_json::json!({ "bank_reference": "VN 4711", "reference_only": true })),
    )
    .await;
    let entry = charge(
        &db,
        Charge::new("80".parse().unwrap(), today(), "Strom").notes("VN 4711"),
    )
    .await;

    run(&db).await;

    let confirmed: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM recurring_allocations WHERE entry_id = $1 AND state = 'confirmed'",
    )
    .bind(entry.id)
    .fetch_one(&db as &kernel::db::Db)
    .await
    .expect("count");
    assert_eq!(confirmed, 0, "a tie is never auto-confirmed");
}

#[tokio::test]
async fn two_bills_matching_the_same_reference_are_resolved_by_how_well_the_payment_fits() {
    let db = start().await;
    let close = bill(
        &db,
        Bill::new("Strom", "80".parse().unwrap(), 0)
            .hints(serde_json::json!({ "bank_reference": "VN 4711" })),
    )
    .await;
    bill(
        &db,
        Bill::new("Strom", "80".parse().unwrap(), 20)
            .dedup("far")
            .hints(serde_json::json!({ "bank_reference": "VN 4711" })),
    )
    .await;
    let entry = charge(
        &db,
        Charge::new("80".parse().unwrap(), today(), "Strom").notes("VN 4711"),
    )
    .await;

    run(&db).await;

    let allocation = t5::allocations_for_entry(&db, entry.id).await.remove(0);
    let occurrence = t5::occurrence(&db, allocation.recurring_occurrence_id).await;
    assert_eq!(occurrence.recurring_transaction_id, close.id);
}

// A late payment goes to the oldest open overdue cycle inside the matching window, even when the
// next cycle is nearer by due date.
#[tokio::test]
async fn a_late_reference_payment_settles_the_oldest_open_overdue_cycle_not_the_nearer_next_one() {
    let db = start().await;
    let series = bill(
        &db,
        Bill::new("CITY WATER", "80".parse().unwrap(), -45)
            .hints(serde_json::json!({ "bank_reference": "VN 4711" })),
    )
    .await;
    t6::backfill_occurrences(&db, &series, today() - chrono::Duration::days(100)).await;
    let scheduled: Vec<_> = t6::occurrences_sorted(&db, series.id)
        .await
        .into_iter()
        .filter(|occ| occ.status.as_str() == "scheduled")
        .collect();
    let (overdue, following) = (scheduled[0].clone(), scheduled[1].clone());
    let entry = charge(
        &db,
        Charge::new(
            "80".parse().unwrap(),
            overdue.due_on + chrono::Duration::days(20),
            "CITY WATER",
        )
        .notes("VN 4711"),
    )
    .await;
    assert!(
        (following.due_on - entry.date.expect("dated entry")).num_days() < 20,
        "the next cycle is the nearer one"
    );

    t6::backfill(&db).await;

    assert_eq!(
        t5::allocations_for_entry(&db, entry.id).await[0].recurring_occurrence_id,
        overdue.id
    );
    assert_eq!(
        t5::occurrence(&db, overdue.id).await.status.as_str(),
        "paid"
    );
    assert_eq!(
        t5::occurrence(&db, following.id).await.status.as_str(),
        "scheduled"
    );
}
