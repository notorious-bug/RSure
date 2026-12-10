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

#[tokio::test]
async fn a_charge_the_user_excluded_never_settles_a_bill() {
    let db = start().await;
    let series = bill(&db, Bill::new("MORTGAGE", "1000".parse().unwrap(), 0)).await;
    let occurrence = first_occurrence(&db, series.id).await;
    let entry = charge(&db, Charge::new("1000".parse().unwrap(), today(), "MORTGAGE")).await;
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
    charge(&db, Charge::new("-1900".parse().unwrap(), today(), "ACME PAYROLL")).await;
    charge(&db, Charge::new("85.50".parse().unwrap(), today(), "CITY WATER")).await;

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
    charge(&db, Charge::new("-1840".parse().unwrap(), today(), "ACME PAYROLL")).await;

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
    let entry = charge(&db, Charge::new("100".parse().unwrap(), first.due_on, "CLEANER")).await;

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

    charge(&db, Charge::new("500".parse().unwrap(), today(), "OLD RENT")).await;

    run(&db).await;

    // Three weeks of date distance drags an otherwise perfect match below the auto-link bar on
    // purpose: suggest, never silently guess. One click settles it.
    let suggestion = t6::allocations(&db, occurrence.id).await.remove(0);
    assert_eq!(suggestion.state.as_str(), "suggested");
    assert_eq!(t6::allocations(&db, occurrence.id).await.len(), 1);

    Allocator::new(dylan_family_id(), occurrence.id, t6::clock())
        .confirm_suggestion(&db, suggestion.id, true)
        .await
        .expect("suggestion confirmed");
    assert_eq!(t5::occurrence(&db, occurrence.id).await.status.as_str(), "paid");
}

// Every overdue occurrence's window reaches today, so without nearest-occurrence assignment each
// exact payment gains same-series runner-ups and demotes to a discarded suggestion.
#[tokio::test]
async fn a_months_deep_backlog_matches_each_payment_to_its_own_occurrence() {
    let db = start().await;
    let series = bill(&db, Bill::new("CURBSIDE CUTS & SHAVE", "150".parse().unwrap(), -19)).await;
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
            Charge::new("150".parse().unwrap(), occurrence.due_on, "CURBSIDE CUTS & SHAVE"),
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
    t5::set_series_status(&db, series.id, "paused").await;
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
    charge(&db, Charge::new("85.50".parse().unwrap(), today(), "CITY WATER")).await;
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
        Charge::new("60".parse().unwrap(), allocation.paid_on.expect("paid on"), "POWER CO POSTED"),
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
        Charge::new("60".parse().unwrap(), allocation.paid_on.expect("paid on"), "POWER CO POSTED"),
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
    let original = t6::transfer(&db, "500".parse().unwrap(), today(), loan, "LOAN DD 1234", None, None).await;
    run(&db).await;
    let allocation = t6::allocations(&db, occurrence.id).await.remove(0);

    t5::delete_entry(&db, original.id).await;
    assert_eq!(t6::allocations(&db, occurrence.id).await[0].entry_id, None);

    let paid_on = allocation.paid_on.expect("paid on");
    t6::transfer(&db, "500".parse().unwrap(), paid_on, credit_card, "LOAN DD 1234", None, None).await;
    let replacement =
        t6::transfer(&db, "500".parse().unwrap(), paid_on, loan, "REF 998877", None, None).await;
    t6::repair(&db).await;

    assert_eq!(
        t6::allocations(&db, occurrence.id).await[0].entry_id,
        Some(replacement.id)
    );
}
