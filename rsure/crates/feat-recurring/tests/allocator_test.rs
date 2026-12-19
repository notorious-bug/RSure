//! Port of Sure's `test/models/recurring_transaction/allocator_test.rb`, same fixtures and
//! expectations. Dates are today-relative as in Sure. The Ruby `Date.current` is `today()`, and each
//! write takes a fresh clock so rows order by `created_at` as they do in Sure.
#![allow(clippy::expect_used)]

mod common;
#[path = "common/t5.rs"]
mod t5;

use chrono::NaiveDate;
use common::{dylan_family, label, today};
use feat_recurring::engine::allocation::validate_allocation;
use feat_recurring::engine::allocator::{
    AllocateInput, Allocator, AllocatorError, MatchInput, entry_lock_id, remaining_by_entry,
};
use feat_recurring::engine::occurrence::{overpaid, partially_paid as is_partially_paid};
use feat_recurring::engine::price_change;
use feat_recurring::engine::series;
use kernel::db::Db;
use kernel::models::{AllocationState, Entry, RecurringOccurrence};
use kernel::test_support::{TestDb, capture_sql};
use rust_decimal::Decimal;
use serde_json::json;
use std::collections::HashSet;
use t5::{Part, dec, month_offset};
use uuid::Uuid;

/// Per-test state: Sure's `@family`, `@account`, `@rent` and `@occurrence`.
struct Fx {
    db: TestDb,
    family: Uuid,
    account: Uuid,
    rent: Uuid,
    occurrence: Uuid,
}

async fn setup() -> Fx {
    let db = common::fixture_db().await;
    let family = dylan_family();
    let account = label("depository");
    let rent = t5::series(&db, family, "Watson Property", Some(account), dec("2000")).await;
    let occurrence =
        t5::insert_occurrence(&db, family, rent, month_offset(1, 9), None, "scheduled").await;
    Fx {
        db,
        family,
        account,
        rent,
        occurrence,
    }
}

impl Fx {
    fn db(&self) -> &Db {
        &self.db
    }

    /// `Allocator.new(occurrence)` with a fresh clock.
    fn allocator(&self, occurrence: Uuid) -> Allocator {
        Allocator::new(self.family, occurrence, t5::clock())
    }

    /// `@allocator`: the allocator of `@occurrence`.
    fn main(&self) -> Allocator {
        self.allocator(self.occurrence)
    }

    /// `entry_for(amount)`: a USD entry on the depository account named like the rent.
    async fn entry_for(&self, amount: &str) -> Entry {
        t5::insert_entry(
            self.db(),
            self.account,
            today(),
            dec(amount),
            "USD",
            "Watson Property",
        )
        .await
    }

    /// `free_occurrence`: a mid-month occurrence of the rent the series never generates.
    async fn free_occurrence(&self) -> Uuid {
        t5::insert_occurrence(
            self.db(),
            self.family,
            self.rent,
            month_offset(2, 9),
            None,
            "scheduled",
        )
        .await
    }

    /// `usd_occurrence(expected:, due_on:)`: a fresh bill with one occurrence due on `due_on`.
    async fn usd_occurrence(&self, expected: &str, due_on: NaiveDate) -> Uuid {
        let series = t5::series(
            self.db(),
            self.family,
            &format!("Bill {expected} {due_on}"),
            Some(self.account),
            dec(expected),
        )
        .await;
        t5::insert_occurrence(
            self.db(),
            self.family,
            series,
            due_on,
            Some(dec(expected)),
            "scheduled",
        )
        .await
    }

    async fn occurrence(&self, id: Uuid) -> RecurringOccurrence {
        t5::occurrence(self.db(), id).await
    }

    async fn rent_hints(&self) -> serde_json::Value {
        t5::series_row(self.db(), self.rent).await.matcher_hints
    }

    async fn card_entry_for(&self, amount: &str) -> Entry {
        let card = label("credit_card");
        t5::insert_entry(
            self.db(),
            card,
            today(),
            dec(amount),
            "USD",
            "Watson Property",
        )
        .await
    }

    /// `bill_category!`: a housing category set on the rent.
    async fn bill_category(&self) -> Uuid {
        let category = t5::create_category(self.db(), self.family, "Housing bills").await;
        t5::set_series_category(self.db(), self.rent, Some(category)).await;
        category
    }

    async fn foreign_entry(&self, amount: &str, currency: &str) -> Entry {
        t5::insert_entry(
            self.db(),
            self.account,
            today(),
            dec(amount),
            currency,
            "Foreign charge",
        )
        .await
    }
}

fn by_entry(entry: &Entry) -> AllocateInput {
    AllocateInput {
        entry_id: Some(entry.id),
        ..Default::default()
    }
}

fn with_amount(entry: &Entry, amount: &str) -> AllocateInput {
    AllocateInput {
        entry_id: Some(entry.id),
        amount: Some(dec(amount)),
        ..Default::default()
    }
}

fn matched(
    entry: &Entry,
    state: AllocationState,
    confidence: &str,
    signals: serde_json::Value,
) -> MatchInput {
    MatchInput {
        entry_id: entry.id,
        state,
        confidence: dec(confidence),
        signals,
    }
}

fn over_allocation(error: AllocatorError) -> AllocatorError {
    assert!(
        error.is_over_allocation(),
        "expected an over-allocation error, got {error:?}"
    );
    error
}

#[tokio::test]
async fn a_currency_mismatch_reads_as_a_sentence_not_a_missing_translation() {
    // The Ruby test checks the message has no "translation missing". The Rust port returns the
    // field and the kind of failure; the page renders the sentence from the locale.
    let errors = validate_allocation(dec("10"), "EUR", Some("USD"));
    assert!(
        errors
            .iter()
            .any(|error| error.field == "currency" && error.kind == "must_match_occurrence"),
        "{errors:?}"
    );
}

#[tokio::test]
async fn manual_attach_does_not_record_the_detected_name_as_a_new_alias_after_a_rename() {
    let fx = setup().await;
    t5::set_series_name(fx.db(), fx.rent, "Watson Rent").await;
    t5::set_series_hints(
        fx.db(),
        fx.rent,
        json!({ "detected_name": "WATSON PROPERTY MGMT" }),
    )
    .await;
    let entry = t5::insert_entry(
        fx.db(),
        fx.account,
        today(),
        dec("2000"),
        "USD",
        "WATSON PROPERTY MGMT",
    )
    .await;

    fx.main()
        .allocate(fx.db(), by_entry(&entry))
        .await
        .expect("allocated");

    let aliases = fx.rent_hints().await["name_aliases"].clone();
    let names: Vec<String> = aliases
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    assert!(
        !names.contains(&"WATSON PROPERTY MGMT".to_string()),
        "{names:?}"
    );
}

#[tokio::test]
async fn a_price_rise_does_not_re_target_an_occurrence_that_has_already_been_paid_against() {
    let fx = setup().await;
    t5::set_occurrence_expected(fx.db(), fx.occurrence, None).await;
    fx.main()
        .allocate(fx.db(), by_entry(&fx.entry_for("500").await))
        .await
        .expect("allocated");

    let occurrence = fx.occurrence(fx.occurrence).await;
    assert_eq!(
        feat_recurring::engine::occurrence::remaining_amount(
            resolved(&fx, &occurrence).await,
            confirmed(&fx, occurrence.id).await
        ),
        dec("1500")
    );

    t5::set_series_amount(fx.db(), fx.rent, dec("2500")).await;

    let occurrence = fx.occurrence(fx.occurrence).await;
    assert_eq!(
        resolved(&fx, &occurrence).await,
        dec("2000"),
        "the $500 was paid against a $2,000 obligation and must stay against it"
    );
    assert_eq!(
        feat_recurring::engine::occurrence::remaining_amount(
            resolved(&fx, &occurrence).await,
            confirmed(&fx, occurrence.id).await
        ),
        dec("1500")
    );
}

/// `@occurrence.resolved_expected_amount`.
async fn resolved(fx: &Fx, occurrence: &RecurringOccurrence) -> Decimal {
    let series = t5::series_row(fx.db(), occurrence.recurring_transaction_id).await;
    let mut conn = fx.db().acquire().await.expect("connection");
    feat_recurring::engine::occurrence::resolve_expected_amount(&mut conn, occurrence, &series)
        .await
        .expect("resolved")
}

/// `@occurrence.confirmed_allocated`.
async fn confirmed(fx: &Fx, occurrence_id: Uuid) -> Decimal {
    let mut conn = fx.db().acquire().await.expect("connection");
    feat_recurring::engine::occurrence::confirmed_allocated(&mut conn, occurrence_id)
        .await
        .expect("confirmed sum")
}

/// `@occurrence.partially_paid?`.
async fn partially_paid(fx: &Fx, occurrence_id: Uuid) -> bool {
    let occurrence = fx.occurrence(occurrence_id).await;
    let resolved = resolved(fx, &occurrence).await;
    let confirmed = confirmed(fx, occurrence_id).await;
    is_partially_paid(
        occurrence.status == kernel::models::OccurrenceStatus::Scheduled,
        confirmed,
        resolved,
    )
}

/// `@occurrence.remaining_amount`.
async fn remaining(fx: &Fx, occurrence_id: Uuid) -> Decimal {
    let occurrence = fx.occurrence(occurrence_id).await;
    feat_recurring::engine::occurrence::remaining_amount(
        resolved(fx, &occurrence).await,
        confirmed(fx, occurrence_id).await,
    )
}

/// `@occurrence.paid?`.
async fn is_paid(fx: &Fx, occurrence_id: Uuid) -> bool {
    fx.occurrence(occurrence_id).await.status == kernel::models::OccurrenceStatus::Paid
}

/// `@occurrence.overpaid?`, with the series' effective tolerance.
async fn is_overpaid(fx: &Fx, occurrence_id: Uuid) -> bool {
    let occurrence = fx.occurrence(occurrence_id).await;
    let series = t5::series_row(fx.db(), occurrence.recurring_transaction_id).await;
    overpaid(
        confirmed(fx, occurrence_id).await,
        resolved(fx, &occurrence).await,
        series::effective_amount_tolerance_pct(&series),
    )
}

#[tokio::test]
async fn a_price_rise_still_updates_an_open_occurrence_nobody_has_paid_against() {
    let fx = setup().await;
    t5::set_occurrence_expected(fx.db(), fx.occurrence, None).await;

    t5::set_series_amount(fx.db(), fx.rent, dec("2500")).await;

    let occurrence = fx.occurrence(fx.occurrence).await;
    assert_eq!(resolved(&fx, &occurrence).await, dec("2500"));
}

#[tokio::test]
async fn a_suggestion_does_not_pin_the_amount() {
    let fx = setup().await;
    t5::set_occurrence_expected(fx.db(), fx.occurrence, None).await;
    let entry = fx.entry_for("500").await;
    fx.main()
        .allocate_matched(
            fx.db(),
            matched(&entry, AllocationState::Suggested, "0.7", json!({})),
        )
        .await
        .expect("suggested");

    t5::set_series_amount(fx.db(), fx.rent, dec("2500")).await;

    let occurrence = fx.occurrence(fx.occurrence).await;
    assert_eq!(occurrence.expected_amount, None);
    assert_eq!(resolved(&fx, &occurrence).await, dec("2500"));
}

#[tokio::test]
async fn a_partial_payment_teaches_the_matcher_nothing_about_tolerance() {
    // $1,625 against $2,000 rent is an installment, not evidence rent varies.
    let fx = setup().await;
    fx.main()
        .allocate(fx.db(), by_entry(&fx.entry_for("1625").await))
        .await
        .expect("allocated");

    assert!(partially_paid(&fx, fx.occurrence).await);
    assert!(fx.rent_hints().await.get("learned_tolerance_pct").is_none());
}

#[tokio::test]
async fn a_single_payment_that_settles_the_bill_above_the_band_does_widen_tolerance() {
    // $2,200 settles a $2,000 obligation and sits outside the 7.5% band, so the band was too tight.
    let fx = setup().await;
    fx.main()
        .allocate(fx.db(), by_entry(&fx.entry_for("2200").await))
        .await
        .expect("allocated");

    assert!(is_paid(&fx, fx.occurrence).await);
    assert_eq!(
        fx.rent_hints().await["learned_tolerance_pct"].as_f64(),
        Some(10.0)
    );
}

#[tokio::test]
async fn partial_payments_accumulate_and_close_only_at_the_exact_sum() {
    let fx = setup().await;
    fx.main()
        .allocate(fx.db(), by_entry(&fx.entry_for("750").await))
        .await
        .expect("allocated");
    fx.main()
        .allocate(fx.db(), by_entry(&fx.entry_for("500").await))
        .await
        .expect("allocated");

    assert!(partially_paid(&fx, fx.occurrence).await);
    assert_eq!(remaining(&fx, fx.occurrence).await, dec("750"));

    fx.main()
        .allocate(fx.db(), by_entry(&fx.entry_for("750").await))
        .await
        .expect("allocated");

    assert!(is_paid(&fx, fx.occurrence).await);
    assert_eq!(
        fx.occurrence(fx.occurrence).await.closed_source.as_deref(),
        Some("auto")
    );
}

#[tokio::test]
async fn one_thousand_eight_hundred_fifty_of_two_thousand_stays_partially_paid_never_paid() {
    // The Check Mode regression: tolerance-close must not apply to accumulated partials.
    let fx = setup().await;
    fx.main()
        .allocate(fx.db(), by_entry(&fx.entry_for("750").await))
        .await
        .expect("allocated");
    fx.main()
        .allocate(fx.db(), by_entry(&fx.entry_for("500").await))
        .await
        .expect("allocated");
    fx.main()
        .allocate(fx.db(), by_entry(&fx.entry_for("600").await))
        .await
        .expect("allocated");

    let occurrence = fx.occurrence(fx.occurrence).await;
    assert_eq!(
        occurrence.status,
        kernel::models::OccurrenceStatus::Scheduled,
        "must NOT close"
    );
    assert!(partially_paid(&fx, fx.occurrence).await);
    assert_eq!(remaining(&fx, fx.occurrence).await, dec("150"));
}

#[tokio::test]
async fn a_single_payment_within_tolerance_closes_as_actual_replaces_estimate() {
    // Expected $2,000 ± 7.5%; one charge of $2,080 IS the bill.
    let fx = setup().await;
    fx.main()
        .allocate(fx.db(), by_entry(&fx.entry_for("2080").await))
        .await
        .expect("allocated");

    let occurrence = fx.occurrence(fx.occurrence).await;
    assert_eq!(occurrence.status, kernel::models::OccurrenceStatus::Paid);
    assert_eq!(occurrence.closed_source.as_deref(), Some("auto"));
}

#[tokio::test]
async fn a_single_payment_below_the_band_stays_partial() {
    let fx = setup().await;
    fx.main()
        .allocate(fx.db(), by_entry(&fx.entry_for("1500").await))
        .await
        .expect("allocated");
    assert!(partially_paid(&fx, fx.occurrence).await);
}

#[tokio::test]
async fn a_single_payment_inside_the_tolerance_band_is_recorded_at_its_real_amount() {
    // The bill is 2000 and the charge is 2080 (4%, inside the 7.5% band).
    let fx = setup().await;
    let allocation = fx
        .main()
        .allocate(fx.db(), by_entry(&fx.entry_for("2080").await))
        .await
        .expect("allocated");

    assert_eq!(allocation.allocated_amount, dec("2080"));
    assert_eq!(confirmed(&fx, fx.occurrence).await, dec("2080"));
    assert!(is_paid(&fx, fx.occurrence).await);
    assert!(
        !is_overpaid(&fx, fx.occurrence).await,
        "a payment inside the band is the bill, not an overpayment"
    );
}

#[tokio::test]
async fn a_single_payment_outside_the_band_is_still_capped_at_the_estimate() {
    // 2600 is 30% over, beyond the 25% limit a manual link can teach.
    let fx = setup().await;
    let allocation = fx
        .main()
        .allocate(fx.db(), by_entry(&fx.entry_for("2600").await))
        .await
        .expect("allocated");

    assert_eq!(allocation.allocated_amount, dec("2000"));
}

#[tokio::test]
async fn a_learned_tolerance_widens_the_band_the_allocator_uses() {
    let fx = setup().await;
    t5::set_series_hints(fx.db(), fx.rent, json!({ "learned_tolerance_pct": 10 })).await;

    let allocation = fx
        .main()
        .allocate(fx.db(), by_entry(&fx.entry_for("2180").await))
        .await
        .expect("allocated");

    assert_eq!(
        allocation.allocated_amount,
        dec("2180"),
        "9% over is inside the learned 10% band"
    );
}

#[tokio::test]
async fn a_null_learned_tolerance_hint_reads_as_no_widening() {
    let fx = setup().await;
    t5::set_series_hints(fx.db(), fx.rent, json!({ "learned_tolerance_pct": null })).await;

    let allocation = fx
        .main()
        .allocate(fx.db(), by_entry(&fx.entry_for("2080").await))
        .await
        .expect("allocated");

    assert_eq!(allocation.allocated_amount, dec("2080"));
    assert!(is_paid(&fx, fx.occurrence).await);
}

#[tokio::test]
async fn a_single_below_estimate_payment_inside_the_band_is_recorded_at_its_real_amount() {
    // 1900 is 5% under the 2000 bill, inside the 7.5% band.
    let fx = setup().await;
    let allocation = fx
        .main()
        .allocate(fx.db(), by_entry(&fx.entry_for("1900").await))
        .await
        .expect("allocated");

    assert_eq!(allocation.allocated_amount, dec("1900"));
    assert!(is_paid(&fx, fx.occurrence).await);
}

#[tokio::test]
async fn a_payment_just_past_the_band_is_recorded_in_full_on_the_first_manual_link() {
    // 2151 is 7.55% over 2000, just outside the 7.5% default. The manual link teaches a band (7.6%)
    // that covers it, and the whole payment is recorded.
    let fx = setup().await;
    let allocation = fx
        .main()
        .allocate(fx.db(), by_entry(&fx.entry_for("2151").await))
        .await
        .expect("allocated");

    assert_eq!(allocation.allocated_amount, dec("2151"));
    assert_eq!(confirmed(&fx, fx.occurrence).await, dec("2151"));
    assert_eq!(
        fx.rent_hints().await["learned_tolerance_pct"].as_f64(),
        Some(7.6)
    );
    assert!(is_paid(&fx, fx.occurrence).await);
    assert!(!is_overpaid(&fx, fx.occurrence).await);
}

#[tokio::test]
async fn a_payment_7_51_over_the_bill_stores_the_ceiling_of_the_deviation() {
    // 7.51% rounds to 7.5 at one decimal but must store 7.6 (the ceiling).
    let fx = setup().await;
    let allocation = fx
        .main()
        .allocate(fx.db(), by_entry(&fx.entry_for("2150.20").await))
        .await
        .expect("allocated");

    assert_eq!(allocation.allocated_amount, dec("2150.20"));
    assert_eq!(
        fx.rent_hints().await["learned_tolerance_pct"].as_f64(),
        Some(7.6)
    );
}

#[tokio::test]
async fn a_non_numeric_learned_hint_reads_as_no_widening() {
    let fx = setup().await;
    t5::set_series_hints(fx.db(), fx.rent, json!({ "learned_tolerance_pct": "" })).await;

    let allocation = fx
        .main()
        .allocate(fx.db(), by_entry(&fx.entry_for("2080").await))
        .await
        .expect("allocated");

    assert_eq!(allocation.allocated_amount, dec("2080"));
}

#[tokio::test]
async fn a_non_finite_learned_hint_reads_as_no_widening() {
    // "Infinity" would otherwise widen the band to everything. 30% over is beyond the 25% learnable
    // limit, so the default must still cap it.
    let fx = setup().await;
    t5::set_series_hints(
        fx.db(),
        fx.rent,
        json!({ "learned_tolerance_pct": "Infinity" }),
    )
    .await;

    let allocation = fx
        .main()
        .allocate(fx.db(), by_entry(&fx.entry_for("2600").await))
        .await
        .expect("allocated");

    assert_eq!(allocation.allocated_amount, dec("2000"));
}

#[tokio::test]
async fn a_non_finite_learned_hint_does_not_widen_the_matched_payment_band() {
    let fx = setup().await;
    t5::set_series_hints(
        fx.db(),
        fx.rent,
        json!({ "learned_tolerance_pct": "Infinity" }),
    )
    .await;

    let allocation = fx
        .main()
        .allocate_matched(
            fx.db(),
            matched(
                &fx.entry_for("2300").await,
                AllocationState::Confirmed,
                "1.0",
                json!({}),
            ),
        )
        .await
        .expect("matched")
        .expect("a payment was recorded");

    assert_eq!(allocation.allocated_amount, dec("2000"));
}

#[tokio::test]
async fn an_imported_learned_hint_is_capped_at_the_learnable_maximum() {
    // Learning never exceeds 25%, but imported hints are not validated. A 100% hint must not turn the
    // band into everything: 30% over stays capped.
    let fx = setup().await;
    t5::set_series_hints(fx.db(), fx.rent, json!({ "learned_tolerance_pct": 100 })).await;

    let allocation = fx
        .main()
        .allocate(fx.db(), by_entry(&fx.entry_for("2600").await))
        .await
        .expect("allocated");

    assert_eq!(allocation.allocated_amount, dec("2000"));
}

#[tokio::test]
async fn the_displayed_learned_tolerance_is_capped_the_same_way_as_the_matcher_s() {
    let fx = setup().await;
    t5::set_series_hints(fx.db(), fx.rent, json!({ "learned_tolerance_pct": 100 })).await;

    let row = t5::series_row(fx.db(), fx.rent).await;
    assert_eq!(series::learned_amount_tolerance_pct(&row), dec("25"));
    assert_eq!(series::effective_amount_tolerance_pct(&row), dec("25"));
}

#[tokio::test]
async fn the_first_manual_link_of_a_payment_outside_the_default_band_records_the_actual_amount() {
    // The Codex case: a 40.00 bill, a 46.80 payment (17% over). The first link teaches a 17% band
    // and records 46.80, not the 40.00 estimate.
    let fx = setup().await;
    let occurrence = fx.usd_occurrence("40", today()).await;
    let allocation = fx
        .allocator(occurrence)
        .allocate(fx.db(), by_entry(&fx.entry_for("46.80").await))
        .await
        .expect("allocated");

    assert_eq!(allocation.allocated_amount, dec("46.80"));
    assert_eq!(confirmed(&fx, occurrence).await, dec("46.80"));
    assert!(is_paid(&fx, occurrence).await);
    assert!(!is_overpaid(&fx, occurrence).await);
}

#[tokio::test]
async fn a_manual_partial_payment_outside_the_band_teaches_nothing_and_stays_partial() {
    let fx = setup().await;
    let allocation = fx
        .main()
        .allocate(fx.db(), by_entry(&fx.entry_for("1500").await))
        .await
        .expect("allocated");

    assert_eq!(allocation.allocated_amount, dec("1500"));
    assert!(partially_paid(&fx, fx.occurrence).await);
    assert!(fx.rent_hints().await.get("learned_tolerance_pct").is_none());
}

#[tokio::test]
async fn an_explicit_amount_on_a_manual_link_is_never_promoted_to_the_entry_amount() {
    let fx = setup().await;
    let occurrence = fx.usd_occurrence("40", today()).await;
    let allocation = fx
        .allocator(occurrence)
        .allocate(fx.db(), with_amount(&fx.entry_for("46.80").await, "40"))
        .await
        .expect("allocated");

    assert_eq!(allocation.allocated_amount, dec("40"));
}

#[tokio::test]
async fn a_partial_payment_is_never_recorded_as_the_whole_bill() {
    let fx = setup().await;
    let allocation = fx
        .main()
        .allocate(fx.db(), by_entry(&fx.entry_for("1500").await))
        .await
        .expect("allocated");

    assert_eq!(allocation.allocated_amount, dec("1500"));
    assert!(partially_paid(&fx, fx.occurrence).await);
}

#[tokio::test]
async fn a_second_payment_on_an_occurrence_is_capped_at_what_remains_not_the_band() {
    let fx = setup().await;
    fx.main()
        .allocate(fx.db(), by_entry(&fx.entry_for("1900").await))
        .await
        .expect("allocated");
    let allocation = fx
        .main()
        .allocate(fx.db(), by_entry(&fx.entry_for("500").await))
        .await
        .expect("allocated");

    assert_eq!(allocation.allocated_amount, dec("100"));
}

#[tokio::test]
async fn overpayment_closes_and_flags() {
    // The default allocation takes only what the occurrence needs, so an overpay has to be explicit.
    let fx = setup().await;
    fx.main()
        .allocate(fx.db(), with_amount(&fx.entry_for("1200").await, "1200"))
        .await
        .expect("allocated");
    fx.main()
        .allocate(fx.db(), with_amount(&fx.entry_for("1200").await, "1200"))
        .await
        .expect("allocated");

    assert!(is_paid(&fx, fx.occurrence).await);
    assert!(is_overpaid(&fx, fx.occurrence).await);
}

#[tokio::test]
async fn removing_the_satisfying_allocation_reopens_an_auto_closed_occurrence_but_never_a_user_closed_one()
 {
    let fx = setup().await;
    let allocation = fx
        .main()
        .allocate(fx.db(), by_entry(&fx.entry_for("2000").await))
        .await
        .expect("allocated");
    assert!(is_paid(&fx, fx.occurrence).await);

    fx.main()
        .unallocate(fx.db(), allocation.id)
        .await
        .expect("unallocated");
    assert_eq!(
        fx.occurrence(fx.occurrence).await.status,
        kernel::models::OccurrenceStatus::Scheduled,
        "auto-closed reopens"
    );

    fx.main()
        .mark_paid(fx.db(), None)
        .await
        .expect("marked paid");
    let occurrence = fx.occurrence(fx.occurrence).await;
    assert_eq!(occurrence.status, kernel::models::OccurrenceStatus::Paid);
    assert_eq!(occurrence.closed_source.as_deref(), Some("user"));

    let padding = t5::allocations_of(fx.db(), fx.occurrence)
        .await
        .last()
        .cloned()
        .expect("padding allocation");
    fx.main()
        .unallocate(fx.db(), padding.id)
        .await
        .expect("unallocated");
    assert!(
        is_paid(&fx, fx.occurrence).await,
        "user-closed never auto-reopens"
    );
}

#[tokio::test]
async fn mark_paid_settles_the_remainder_without_a_transaction() {
    let fx = setup().await;
    fx.main()
        .allocate(fx.db(), by_entry(&fx.entry_for("537.50").await))
        .await
        .expect("allocated");
    fx.main()
        .mark_paid(fx.db(), None)
        .await
        .expect("marked paid");

    let occurrence = fx.occurrence(fx.occurrence).await;
    assert_eq!(occurrence.status, kernel::models::OccurrenceStatus::Paid);
    let manual = t5::allocations_of(fx.db(), fx.occurrence)
        .await
        .into_iter()
        .find(|allocation| allocation.entry_id.is_none())
        .expect("manual allocation");
    assert_eq!(manual.allocated_amount, dec("1462.50"));
    assert_eq!(manual.source.as_str(), "user_created");
}

#[tokio::test]
async fn one_entry_can_pay_several_occurrences_but_never_more_than_itself() {
    let fx = setup().await;
    let lump = fx.entry_for("1612.50").await;
    let september = fx.free_occurrence().await;

    fx.main()
        .allocate(fx.db(), with_amount(&lump, "1000"))
        .await
        .expect("allocated");
    fx.allocator(september)
        .allocate(fx.db(), with_amount(&lump, "612.50"))
        .await
        .expect("allocated");

    over_allocation(
        fx.allocator(september)
            .allocate(fx.db(), with_amount(&lump, "500"))
            .await
            .expect_err("over-allocated"),
    );
}

#[tokio::test]
async fn an_entry_another_occurrence_already_uses_up_is_refused_as_exhausted() {
    let fx = setup().await;
    let lump = fx.entry_for("500").await;
    fx.main()
        .allocate(fx.db(), by_entry(&lump))
        .await
        .expect("allocated");
    let september = fx.free_occurrence().await;

    // With no amount the default is what the entry has left, which is zero.
    let error = fx
        .allocator(september)
        .allocate(fx.db(), by_entry(&lump))
        .await
        .expect_err("exhausted");
    assert!(
        matches!(error, AllocatorError::EntryExhausted(_)),
        "{error:?}"
    );
    assert!(t5::allocations_of(fx.db(), september).await.is_empty());
}

#[tokio::test]
async fn relinking_an_entry_this_occurrence_already_uses_up_is_a_duplicate_not_exhaustion() {
    let fx = setup().await;
    let lump = fx.entry_for("500").await;
    fx.main()
        .allocate(fx.db(), by_entry(&lump))
        .await
        .expect("allocated");

    let error = fx
        .main()
        .allocate(fx.db(), by_entry(&lump))
        .await
        .expect_err("already allocated");
    assert!(
        matches!(error, AllocatorError::AlreadyAllocated(_)),
        "{error:?}"
    );
    assert_eq!(t5::allocations_for_entry(fx.db(), lump.id).await.len(), 1);
}

#[tokio::test]
async fn remaining_by_entry_reports_what_each_used_entry_has_left_in_one_query() {
    let fx = setup().await;
    let partly = fx.entry_for("500").await;
    let fully = fx.entry_for("300").await;
    let unused = fx.entry_for("100").await;
    fx.main()
        .allocate(fx.db(), with_amount(&partly, "200"))
        .await
        .expect("allocated");
    fx.main()
        .allocate(fx.db(), with_amount(&fully, "300"))
        .await
        .expect("allocated");

    let (remaining, statements) = capture_sql(remaining_by_entry(
        fx.db(),
        fx.family,
        &[partly.clone(), fully.clone(), unused.clone()],
    ))
    .await;
    let remaining = remaining.expect("remaining");

    assert_eq!(statements.len(), 1, "one query: {statements:?}");
    assert_eq!(remaining.get(&partly.id), Some(&dec("300")));
    assert_eq!(remaining.get(&fully.id), Some(&dec("0")));
    assert_eq!(remaining.len(), 2);
}

// A split parent and its children are the same money: whichever side pays a bill first, the other
// side is spent, suggestions included.
#[tokio::test]
async fn a_split_parent_and_its_children_never_both_pay() {
    let fx = setup().await;
    let parent = fx.entry_for("1612.50").await;
    let children = t5::split(
        fx.db(),
        &parent,
        &[
            Part::new("Rent", dec("1000")),
            Part::new("Parking", dec("612.50")),
        ],
    )
    .await;
    let child = children[0].clone();
    let september = fx.free_occurrence().await;

    fx.main()
        .allocate(fx.db(), with_amount(&parent, "1000"))
        .await
        .expect("allocated");
    over_allocation(
        fx.allocator(september)
            .allocate(fx.db(), by_entry(&child))
            .await
            .expect_err("counterpart paid"),
    );

    t5::delete_allocations(fx.db(), fx.occurrence).await;
    fx.allocator(september)
        .allocate_matched(
            fx.db(),
            matched(&child, AllocationState::Suggested, "0.7", json!({})),
        )
        .await
        .expect("suggested");
    over_allocation(
        fx.main()
            .allocate(fx.db(), by_entry(&parent))
            .await
            .expect_err("counterpart suggested"),
    );
    assert!(t5::allocations_of(fx.db(), fx.occurrence).await.is_empty());
}

#[tokio::test]
async fn the_parts_of_a_split_can_each_pay_a_bill() {
    let fx = setup().await;
    let parent = fx.entry_for("1612.50").await;
    let parts = t5::split(
        fx.db(),
        &parent,
        &[
            Part::new("Rent", dec("1000")),
            Part::new("Parking", dec("612.50")),
        ],
    )
    .await;
    let (rent, parking) = (parts[0].clone(), parts[1].clone());

    fx.main()
        .allocate(fx.db(), by_entry(&rent))
        .await
        .expect("allocated");
    fx.allocator(fx.free_occurrence().await)
        .allocate(fx.db(), by_entry(&parking))
        .await
        .expect("allocated");

    assert_eq!(
        t5::allocations_for_entry(fx.db(), rent.id).await.len()
            + t5::allocations_for_entry(fx.db(), parking.id).await.len(),
        2
    );
}

#[tokio::test]
async fn remaining_by_entry_reports_the_other_side_of_a_paying_split_as_used_up_in_one_query() {
    let fx = setup().await;
    let parent = fx.entry_for("1612.50").await;
    let parts = t5::split(
        fx.db(),
        &parent,
        &[
            Part::new("Rent", dec("1000")),
            Part::new("Parking", dec("612.50")),
        ],
    )
    .await;
    let rent = parts[0].clone();
    fx.main()
        .allocate(fx.db(), with_amount(&rent, "400"))
        .await
        .expect("allocated");

    let (remaining, statements) = capture_sql(remaining_by_entry(
        fx.db(),
        fx.family,
        &[parent.clone(), rent.clone(), parts[1].clone()],
    ))
    .await;
    let remaining = remaining.expect("remaining");
    assert_eq!(statements.len(), 1);
    assert_eq!(remaining.get(&parent.id), Some(&dec("0")));
    assert_eq!(remaining.get(&rent.id), Some(&dec("600")));

    let other_parent = fx.entry_for("500").await;
    let other = t5::split(
        fx.db(),
        &other_parent,
        &[Part::new("A", dec("200")), Part::new("B", dec("300"))],
    )
    .await;
    fx.main()
        .allocate(fx.db(), with_amount(&other_parent, "100"))
        .await
        .expect("allocated");

    let remaining = remaining_by_entry(fx.db(), fx.family, &[other[0].clone()])
        .await
        .expect("remaining");
    assert_eq!(remaining.get(&other[0].id), Some(&dec("0")));
    assert_eq!(remaining.len(), 1);
}

// The guard ignores ended series, so the drawer must too: a deleted bill that a child paid leaves
// the parent free.
#[tokio::test]
async fn remaining_by_entry_ignores_what_an_ended_bill_took_on_the_entry_or_its_counterpart() {
    let fx = setup().await;
    let parent = fx.entry_for("1612.50").await;
    let parts = t5::split(
        fx.db(),
        &parent,
        &[
            Part::new("Rent", dec("1000")),
            Part::new("Parking", dec("612.50")),
        ],
    )
    .await;
    let rent = parts[0].clone();
    fx.main()
        .allocate(fx.db(), with_amount(&rent, "400"))
        .await
        .expect("allocated");
    t5::set_series_status(fx.db(), fx.rent, "ended").await;

    let remaining = remaining_by_entry(fx.db(), fx.family, &[parent, rent])
        .await
        .expect("remaining");
    assert!(remaining.is_empty());
}

// Different locks would let a parent and a child pass their counterpart checks at once, each blind
// to the other's uncommitted allocation.
#[tokio::test]
async fn a_split_parent_and_its_children_share_one_entry_lock() {
    let fx = setup().await;
    let parent = fx.entry_for("1612.50").await;
    let children = t5::split(
        fx.db(),
        &parent,
        &[
            Part::new("Rent", dec("1000")),
            Part::new("Parking", dec("612.50")),
        ],
    )
    .await;

    let child_locks: HashSet<i32> = children.iter().map(entry_lock_id).collect();
    assert_eq!(child_locks, HashSet::from([entry_lock_id(&parent)]));
    assert_ne!(
        entry_lock_id(&parent),
        entry_lock_id(&fx.entry_for("10").await)
    );
}

#[tokio::test]
async fn remaining_by_entry_treats_an_unmeasurable_entry_as_used_up() {
    let fx = setup().await;
    t5::delete_exchange_rates(fx.db()).await;
    let entry = fx.foreign_entry("100", "EUR").await;
    fx.allocator(fx.usd_occurrence("150", today()).await)
        .allocate(
            fx.db(),
            AllocateInput {
                amount: Some(dec("150")),
                ..by_entry(&entry)
            },
        )
        .await
        .expect("allocated");

    let remaining = remaining_by_entry(fx.db(), fx.family, std::slice::from_ref(&entry))
        .await
        .expect("remaining");
    assert_eq!(remaining.get(&entry.id), Some(&dec("0")));
}

#[tokio::test]
async fn the_same_entry_cannot_be_allocated_twice_to_one_occurrence() {
    // Partial amounts so the capacity guard passes; the unique index is the backstop this test pins.
    let fx = setup().await;
    let payment = fx.entry_for("500").await;
    fx.main()
        .allocate(fx.db(), with_amount(&payment, "200"))
        .await
        .expect("allocated");

    let error = fx
        .main()
        .allocate(fx.db(), with_amount(&payment, "100"))
        .await
        .expect_err("unique violation");
    assert!(
        matches!(&error, AllocatorError::Db(sqlx::Error::Database(db)) if db.is_unique_violation()),
        "{error:?}"
    );
}

#[tokio::test]
async fn default_allocation_takes_what_the_occurrence_needs_not_the_whole_entry() {
    let fx = setup().await;
    fx.main()
        .allocate(fx.db(), by_entry(&fx.entry_for("1900").await))
        .await
        .expect("allocated");
    let big = fx.entry_for("500").await;
    let allocation = fx
        .main()
        .allocate(fx.db(), by_entry(&big))
        .await
        .expect("allocated");

    assert_eq!(allocation.allocated_amount, dec("100"));
    assert!(is_paid(&fx, fx.occurrence).await);
}

#[tokio::test]
async fn a_cross_currency_entry_without_a_rate_demands_an_explicit_amount() {
    let fx = setup().await;
    let foreign = fx.foreign_entry("100", "EUR").await;

    let error = fx
        .main()
        .allocate(fx.db(), by_entry(&foreign))
        .await
        .expect_err("no rate");
    assert!(matches!(error, AllocatorError::MissingRate(_)), "{error:?}");

    let allocation = fx
        .main()
        .allocate(fx.db(), with_amount(&foreign, "110"))
        .await
        .expect("allocated");
    assert_eq!(allocation.allocated_amount, dec("110"));
    assert_eq!(allocation.currency, "USD");
    assert_eq!(allocation.source_currency.as_deref(), Some("EUR"));
}

#[tokio::test]
async fn a_partly_allocated_cross_currency_entry_defaults_to_its_leftover() {
    let fx = setup().await;
    t5::exchange_rate(fx.db(), "EUR", "USD", dec("1.1"), today()).await;
    let foreign = fx.foreign_entry("100", "EUR").await;
    fx.main()
        .allocate(fx.db(), with_amount(&foreign, "55"))
        .await
        .expect("allocated");

    let other = fx.free_occurrence().await;
    // 50 EUR of the entry is spoken for, so the default is the 50 EUR leftover converted.
    let allocation = fx
        .allocator(other)
        .allocate(fx.db(), by_entry(&foreign))
        .await
        .expect("allocated");

    assert_eq!(allocation.allocated_amount, dec("55"));
    assert_eq!(allocation.source_amount, Some(dec("50")));
}

#[tokio::test]
async fn a_cross_currency_default_takes_what_the_occurrence_needs_not_the_whole_entry() {
    let fx = setup().await;
    t5::exchange_rate(fx.db(), "EUR", "USD", dec("1.1"), today()).await;
    fx.main()
        .allocate(fx.db(), by_entry(&fx.entry_for("1900").await))
        .await
        .expect("allocated");
    let foreign = fx.foreign_entry("200", "EUR").await;

    let allocation = fx
        .main()
        .allocate(fx.db(), by_entry(&foreign))
        .await
        .expect("allocated");

    assert_eq!(allocation.allocated_amount, dec("100"));
    assert!(is_paid(&fx, fx.occurrence).await);
}

#[tokio::test]
async fn entry_deletion_nullifies_the_link_but_keeps_the_payment() {
    let fx = setup().await;
    let payment = fx.entry_for("500").await;
    let allocation = fx
        .main()
        .allocate(fx.db(), by_entry(&payment))
        .await
        .expect("allocated");

    t5::delete_entry(fx.db(), payment.id).await;

    let reloaded = t5::allocations_of(fx.db(), fx.occurrence).await;
    let reloaded = reloaded
        .iter()
        .find(|row| row.id == allocation.id)
        .expect("allocation kept");
    assert_eq!(reloaded.entry_id, None);
    assert_eq!(reloaded.allocated_amount, dec("500"));
}

// Without a rate for the entry's date an allocation has no source amount, so it cannot be measured
// against the transaction. The guard must not let one 100 EUR transaction pay 150 USD twice.
#[tokio::test]
async fn an_unmeasurable_entry_cannot_be_spread_across_several_occurrences() {
    let fx = setup().await;
    t5::delete_exchange_rates(fx.db()).await;
    let entry = fx.foreign_entry("100", "EUR").await;
    let first = fx.usd_occurrence("150", today()).await;
    let second = fx
        .usd_occurrence("150", today() + chrono::Duration::days(30))
        .await;

    fx.allocator(first)
        .allocate(
            fx.db(),
            AllocateInput {
                amount: Some(dec("150")),
                ..by_entry(&entry)
            },
        )
        .await
        .expect("allocated");

    over_allocation(
        fx.allocator(second)
            .allocate(
                fx.db(),
                AllocateInput {
                    amount: Some(dec("150")),
                    ..by_entry(&entry)
                },
            )
            .await
            .expect_err("unmeasurable"),
    );

    assert_eq!(
        t5::allocations_for_entry(fx.db(), entry.id).await.len(),
        1,
        "one judgement call is allowed"
    );
}

#[tokio::test]
async fn the_first_unmeasurable_allocation_is_still_permitted() {
    let fx = setup().await;
    t5::delete_exchange_rates(fx.db()).await;
    let entry = fx.foreign_entry("100", "EUR").await;
    let occurrence = fx.usd_occurrence("150", today()).await;

    let allocation = fx
        .allocator(occurrence)
        .allocate(
            fx.db(),
            AllocateInput {
                amount: Some(dec("150")),
                ..by_entry(&entry)
            },
        )
        .await
        .expect("allocated");

    assert_eq!(allocation.source_amount, None);
}

// The remainder guard is opt-in and lives inside the occurrence lock, because a caller's pre-lock
// capacity check is advisory: two concurrent payments can both read the same stale remainder.
#[tokio::test]
async fn a_capped_amount_cannot_exceed_what_remains_on_the_cycle() {
    let fx = setup().await;
    let occurrence = fx.usd_occurrence("100", today()).await;
    let allocator = fx.allocator(occurrence);

    allocator
        .allocate(
            fx.db(),
            AllocateInput {
                amount: Some(dec("60")),
                source: Some(kernel::models::AllocationSource::UserCreated),
                cap_at_remaining: true,
                ..Default::default()
            },
        )
        .await
        .expect("allocated");

    let error = allocator
        .allocate(
            fx.db(),
            AllocateInput {
                amount: Some(dec("60")),
                source: Some(kernel::models::AllocationSource::UserCreated),
                cap_at_remaining: true,
                ..Default::default()
            },
        )
        .await
        .expect_err("capped");
    assert!(error.is_over_allocation());
    assert!(error.to_string().contains("remaining"), "{error}");
    let sum: Decimal = t5::allocations_of(fx.db(), occurrence)
        .await
        .iter()
        .map(|row| row.allocated_amount)
        .sum();
    assert_eq!(sum, dec("60"));
}

// Exceeding the remainder stays legal for every caller that does not ask for capping: a single
// settlement above the expected amount is how a price rise gets recorded.
#[tokio::test]
async fn an_uncapped_settlement_above_the_expected_amount_is_still_permitted() {
    let fx = setup().await;
    let occurrence = fx.usd_occurrence("80", today()).await;

    let allocation = fx
        .allocator(occurrence)
        .allocate(
            fx.db(),
            AllocateInput {
                amount: Some(dec("95")),
                source: Some(kernel::models::AllocationSource::UserCreated),
                ..Default::default()
            },
        )
        .await
        .expect("allocated");

    assert!(allocation.id != Uuid::nil());
    let sum: Decimal = t5::allocations_of(fx.db(), occurrence)
        .await
        .iter()
        .map(|row| row.allocated_amount)
        .sum();
    assert_eq!(sum, dec("95"));
}

// Reproduces: we-promise/sure#3592. Capacity summed allocations from ended series, making the entry
// look fully spent and blocking re-use on a replacement bill.
#[tokio::test]
async fn a_payment_can_be_linked_to_a_new_bill_after_the_original_bill_is_ended() {
    let fx = setup().await;
    let payment = fx.entry_for("2000").await;
    fx.main()
        .allocate(fx.db(), by_entry(&payment))
        .await
        .expect("allocated");
    assert!(is_paid(&fx, fx.occurrence).await);

    t5::set_series_status(fx.db(), fx.rent, "ended").await;
    let replacement = t5::series(
        fx.db(),
        fx.family,
        "Watson Property",
        Some(fx.account),
        dec("2000"),
    )
    .await;
    let new_occurrence = t5::insert_occurrence(
        fx.db(),
        fx.family,
        replacement,
        month_offset(1, 9),
        None,
        "scheduled",
    )
    .await;

    fx.allocator(new_occurrence)
        .allocate(fx.db(), by_entry(&payment))
        .await
        .expect("linked to the replacement");

    assert!(is_paid(&fx, new_occurrence).await);
}

#[tokio::test]
async fn a_payment_fully_linked_to_an_active_bill_cannot_be_re_linked_to_another_active_bill() {
    let fx = setup().await;
    let payment = fx.entry_for("2000").await;
    fx.main()
        .allocate(fx.db(), by_entry(&payment))
        .await
        .expect("allocated");
    assert!(is_paid(&fx, fx.occurrence).await);

    let other = t5::series(
        fx.db(),
        fx.family,
        "Unrelated Active Bill",
        Some(fx.account),
        dec("2000"),
    )
    .await;
    let other_occurrence = t5::insert_occurrence(
        fx.db(),
        fx.family,
        other,
        month_offset(1, 9),
        None,
        "scheduled",
    )
    .await;

    let error = fx
        .allocator(other_occurrence)
        .allocate(fx.db(), by_entry(&payment))
        .await
        .expect_err("exhausted");
    assert!(
        matches!(error, AllocatorError::EntryExhausted(_)),
        "{error:?}"
    );
    assert!(!is_paid(&fx, other_occurrence).await);
}

#[tokio::test]
async fn two_equal_in_band_settlements_on_a_non_manual_bill_record_a_price_change() {
    let fx = setup().await;
    let series = t5::series(
        fx.db(),
        fx.family,
        "Price Watch",
        Some(fx.account),
        dec("2000"),
    )
    .await;
    t5::set_series_manual(fx.db(), series, false).await;
    let first_due = month_offset(1, 9);
    let second_due = month_offset(2, 9);
    let first = t5::insert_occurrence(
        fx.db(),
        fx.family,
        series,
        first_due,
        Some(dec("2000")),
        "scheduled",
    )
    .await;
    let second = t5::insert_occurrence(
        fx.db(),
        fx.family,
        series,
        second_due,
        Some(dec("2000")),
        "scheduled",
    )
    .await;

    fx.allocator(first)
        .allocate(fx.db(), by_entry(&fx.entry_for("2080").await))
        .await
        .expect("allocated");
    fx.allocator(second)
        .allocate(fx.db(), by_entry(&fx.entry_for("2080").await))
        .await
        .expect("allocated");

    price_change::detect(fx.db(), fx.family, t5::now())
        .await
        .expect("detected");

    assert_eq!(t5::series_row(fx.db(), series).await.amount, dec("2080"));
    let changes = t5::price_changes(fx.db(), series).await;
    assert_eq!(
        changes.last().map(|change| change.new_amount),
        Some(dec("2080"))
    );
}

// A bill's category is the user's statement of what its payments are, so a confirmed payment inherits
// it. Only a blank, unlocked category is filled.
#[tokio::test]
async fn a_confirmed_manual_attach_gives_an_uncategorized_transaction_the_bill_s_category() {
    let fx = setup().await;
    let category = fx.bill_category().await;
    let entry = fx.entry_for("2000").await;

    fx.main()
        .allocate(
            fx.db(),
            AllocateInput {
                categorize: true,
                ..by_entry(&entry)
            },
        )
        .await
        .expect("allocated");

    let entry = t5::entry(fx.db(), entry.id).await;
    let transaction = t5::transaction_of(fx.db(), &entry).await;
    assert_eq!(transaction.category_id, Some(category));
    assert!(
        !is_locked(&transaction, "category_id"),
        "a bill-set category stays overridable by the user"
    );
    assert_eq!(
        t5::enrichment_source(fx.db(), transaction.id, "category_id")
            .await
            .as_deref(),
        Some("recurring_bill")
    );
}

fn is_locked(transaction: &kernel::models::Transaction, attribute: &str) -> bool {
    transaction
        .locked_attributes
        .as_ref()
        .and_then(|locked| locked.get(attribute))
        .is_some()
}

#[tokio::test]
async fn allocate_does_not_categorize_unless_asked_to() {
    let fx = setup().await;
    fx.bill_category().await;
    let entry = fx.entry_for("2000").await;

    fx.main()
        .allocate(fx.db(), by_entry(&entry))
        .await
        .expect("allocated");

    assert_eq!(t5::transaction_of(fx.db(), &entry).await.category_id, None);
}

#[tokio::test]
async fn confirm_suggestion_does_not_categorize_unless_asked_to() {
    let fx = setup().await;
    fx.bill_category().await;
    let entry = fx.entry_for("2000").await;
    let allocation = fx
        .main()
        .allocate_matched(
            fx.db(),
            matched(&entry, AllocationState::Suggested, "0.8", json!({})),
        )
        .await
        .expect("suggested")
        .expect("a suggestion");

    fx.main()
        .confirm_suggestion(fx.db(), allocation.id, false)
        .await
        .expect("confirmed");

    assert_eq!(t5::transaction_of(fx.db(), &entry).await.category_id, None);
}

#[tokio::test]
async fn a_confirmed_auto_match_gives_an_uncategorized_transaction_the_bill_s_category() {
    let fx = setup().await;
    let category = fx.bill_category().await;
    let entry = fx.entry_for("2000").await;

    fx.main()
        .allocate_matched(
            fx.db(),
            matched(&entry, AllocationState::Confirmed, "1", json!({})),
        )
        .await
        .expect("matched");

    assert_eq!(
        t5::transaction_of(fx.db(), &entry).await.category_id,
        Some(category)
    );
}

#[tokio::test]
async fn a_suggested_match_leaves_the_category_alone_until_the_suggestion_is_confirmed() {
    let fx = setup().await;
    let category = fx.bill_category().await;
    let entry = fx.entry_for("2000").await;

    let allocation = fx
        .main()
        .allocate_matched(
            fx.db(),
            matched(&entry, AllocationState::Suggested, "0.8", json!({})),
        )
        .await
        .expect("suggested")
        .expect("a suggestion");
    assert_eq!(t5::transaction_of(fx.db(), &entry).await.category_id, None);

    fx.main()
        .confirm_suggestion(fx.db(), allocation.id, true)
        .await
        .expect("confirmed");
    assert_eq!(
        t5::transaction_of(fx.db(), &entry).await.category_id,
        Some(category)
    );
}

#[tokio::test]
async fn a_transaction_that_already_has_a_category_keeps_it() {
    let fx = setup().await;
    fx.bill_category().await;
    let other = t5::create_category(fx.db(), fx.family, "Other pick").await;
    let entry = fx.entry_for("2000").await;
    t5::set_transaction_category(fx.db(), &entry, Some(other)).await;

    fx.main()
        .allocate(
            fx.db(),
            AllocateInput {
                categorize: true,
                ..by_entry(&entry)
            },
        )
        .await
        .expect("allocated");

    assert_eq!(
        t5::transaction_of(fx.db(), &entry).await.category_id,
        Some(other)
    );
}

#[tokio::test]
async fn an_uncategorized_transaction_whose_category_the_user_locked_stays_uncategorized() {
    let fx = setup().await;
    fx.bill_category().await;
    let entry = fx.entry_for("2000").await;
    t5::lock_transaction_category(fx.db(), &entry).await;

    fx.main()
        .allocate(
            fx.db(),
            AllocateInput {
                categorize: true,
                ..by_entry(&entry)
            },
        )
        .await
        .expect("allocated");

    assert_eq!(t5::transaction_of(fx.db(), &entry).await.category_id, None);
}

#[tokio::test]
async fn a_bill_without_a_category_changes_nothing() {
    let fx = setup().await;
    let entry = fx.entry_for("2000").await;

    fx.main()
        .allocate(
            fx.db(),
            AllocateInput {
                categorize: true,
                ..by_entry(&entry)
            },
        )
        .await
        .expect("allocated");

    let transaction = t5::transaction_of(fx.db(), &entry).await;
    assert_eq!(transaction.category_id, None);
    assert_eq!(t5::enrichment_count(fx.db(), transaction.id).await, 0);
}

#[tokio::test]
async fn releasing_the_payment_leaves_the_category_the_transaction_picked_up() {
    let fx = setup().await;
    let category = fx.bill_category().await;
    let entry = fx.entry_for("2000").await;
    let allocation = fx
        .main()
        .allocate(
            fx.db(),
            AllocateInput {
                categorize: true,
                ..by_entry(&entry)
            },
        )
        .await
        .expect("allocated");

    fx.main()
        .unallocate(fx.db(), allocation.id)
        .await
        .expect("unallocated");

    assert_eq!(
        t5::transaction_of(fx.db(), &entry).await.category_id,
        Some(category),
        "the user may have relied on it; un-matching is not a request to uncategorize"
    );
}

#[tokio::test]
async fn a_payment_without_a_transaction_has_nothing_to_categorize() {
    let fx = setup().await;
    fx.bill_category().await;

    fx.main()
        .allocate(
            fx.db(),
            AllocateInput {
                amount: Some(dec("500")),
                categorize: true,
                ..Default::default()
            },
        )
        .await
        .expect("allocated");
}

// Auto-matching has no signed-in user, and a bill not tied to an account matches anything in the
// family, so only a person's own confirmation (with their own access) categorizes for it.
#[tokio::test]
async fn an_account_less_bill_does_not_categorize_an_auto_match() {
    let fx = setup().await;
    fx.bill_category().await;
    t5::set_series_account(fx.db(), fx.rent, None).await;
    let entry = fx.card_entry_for("2000").await;

    fx.main()
        .allocate_matched(
            fx.db(),
            matched(&entry, AllocationState::Confirmed, "1", json!({})),
        )
        .await
        .expect("matched");

    assert_eq!(t5::transaction_of(fx.db(), &entry).await.category_id, None);
}

#[tokio::test]
async fn an_account_less_bill_categorizes_when_a_person_confirms_the_suggestion() {
    let fx = setup().await;
    let category = fx.bill_category().await;
    t5::set_series_account(fx.db(), fx.rent, None).await;
    let entry = fx.card_entry_for("2000").await;
    let suggestion = fx
        .main()
        .allocate_matched(
            fx.db(),
            matched(&entry, AllocationState::Suggested, "0.7", json!({})),
        )
        .await
        .expect("suggested")
        .expect("a suggestion");
    assert_eq!(t5::transaction_of(fx.db(), &entry).await.category_id, None);

    fx.main()
        .confirm_suggestion(fx.db(), suggestion.id, true)
        .await
        .expect("confirmed");

    assert_eq!(
        t5::transaction_of(fx.db(), &entry).await.category_id,
        Some(category)
    );
}

#[tokio::test]
async fn an_account_less_bill_does_not_categorize_a_repaired_orphan_on_its_own() {
    let fx = setup().await;
    fx.bill_category().await;
    t5::set_series_account(fx.db(), fx.rent, None).await;
    let entry = fx.card_entry_for("2000").await;
    let allocation = fx
        .main()
        .allocate(fx.db(), by_entry(&entry))
        .await
        .expect("allocated");

    fx.main()
        .categorize_reattached(fx.db(), allocation.id)
        .await
        .expect("reattached");

    assert_eq!(t5::transaction_of(fx.db(), &entry).await.category_id, None);
}

#[tokio::test]
async fn a_category_committed_after_the_matcher_loaded_the_transaction_is_not_overwritten() {
    let fx = setup().await;
    fx.bill_category().await;
    let other = t5::create_category(fx.db(), fx.family, "Picked meanwhile").await;
    let entry = fx.entry_for("2000").await;

    // The category is committed by someone else after the matcher loaded the transaction blank.
    t5::set_transaction_category(fx.db(), &entry, Some(other)).await;
    fx.main()
        .allocate_matched(
            fx.db(),
            matched(&entry, AllocationState::Confirmed, "1", json!({})),
        )
        .await
        .expect("matched");

    assert_eq!(
        t5::transaction_of(fx.db(), &entry).await.category_id,
        Some(other)
    );
}

#[tokio::test]
async fn confirming_an_allocation_that_is_already_confirmed_does_not_categorize_it_later() {
    let fx = setup().await;
    let entry = fx.entry_for("2000").await;
    let allocation = fx
        .main()
        .allocate_matched(
            fx.db(),
            matched(&entry, AllocationState::Suggested, "0.8", json!({})),
        )
        .await
        .expect("suggested")
        .expect("a suggestion");
    fx.main()
        .confirm_suggestion(fx.db(), allocation.id, true)
        .await
        .expect("confirmed");
    assert_eq!(t5::transaction_of(fx.db(), &entry).await.category_id, None);

    fx.bill_category().await;
    fx.main()
        .confirm_suggestion(fx.db(), allocation.id, true)
        .await
        .expect("replayed");

    assert_eq!(t5::transaction_of(fx.db(), &entry).await.category_id, None);
}

// The Ruby test stubs `category_editable?` to false. The Rust port has no stub seam, so the same
// outcome comes from real data: the transaction is the inflow leg of a transfer, whose category
// belongs to the other side.
#[tokio::test]
async fn a_transaction_whose_category_is_not_editable_is_not_categorized() {
    let fx = setup().await;
    fx.bill_category().await;
    let entry = fx.entry_for("2000").await;
    let outflow = fx.entry_for("2000").await;
    t5::set_transaction_kind(fx.db(), &entry, "funds_movement").await;
    t5::insert_transfer(fx.db(), &entry, &outflow).await;

    fx.main()
        .allocate(
            fx.db(),
            AllocateInput {
                categorize: true,
                ..by_entry(&entry)
            },
        )
        .await
        .expect("allocated");

    assert_eq!(t5::transaction_of(fx.db(), &entry).await.category_id, None);
}

#[tokio::test]
async fn re_attaching_a_payment_confirmed_since_it_was_loaded_still_categorizes_the_replacement() {
    let fx = setup().await;
    let category = fx.bill_category().await;
    let entry = fx.entry_for("2000").await;
    let allocation = fx
        .main()
        .allocate_matched(
            fx.db(),
            matched(&entry, AllocationState::Suggested, "0.8", json!({})),
        )
        .await
        .expect("suggested")
        .expect("a suggestion");

    sqlx::query("UPDATE recurring_allocations SET state = 'confirmed', source = 'user_confirmed' WHERE id = $1")
        .bind(allocation.id)
        .execute(fx.db())
        .await
        .expect("confirmed directly");
    fx.main()
        .categorize_reattached(fx.db(), allocation.id)
        .await
        .expect("reattached");

    assert_eq!(
        t5::transaction_of(fx.db(), &entry).await.category_id,
        Some(category)
    );
}

#[tokio::test]
async fn re_attaching_a_payment_that_is_still_only_a_suggestion_does_not_categorize() {
    let fx = setup().await;
    fx.bill_category().await;
    let entry = fx.entry_for("2000").await;
    let allocation = fx
        .main()
        .allocate_matched(
            fx.db(),
            matched(&entry, AllocationState::Suggested, "0.8", json!({})),
        )
        .await
        .expect("suggested")
        .expect("a suggestion");

    fx.main()
        .categorize_reattached(fx.db(), allocation.id)
        .await
        .expect("reattached");

    assert_eq!(t5::transaction_of(fx.db(), &entry).await.category_id, None);
}

// Sure stubs `enrich_attribute` to raise InvalidForeignKey, the race where the category is deleted
// between load and write. The crate has no injectable failure seam for the category write, so the
// race cannot be reproduced here; the savepoint that guards it is in `apply_bill_category`.
#[tokio::test]
#[ignore = "needs an injectable failure in the category write (Sure stubs enrich_attribute); no seam in the crate"]
async fn a_category_that_cannot_be_written_does_not_stop_the_payment_from_being_confirmed() {
    let fx = setup().await;
    fx.bill_category().await;
    let entry = fx.entry_for("2000").await;

    fx.main()
        .allocate(
            fx.db(),
            AllocateInput {
                categorize: true,
                ..by_entry(&entry)
            },
        )
        .await
        .expect("the payment is confirmed even if the category write fails");

    assert!(is_paid(&fx, fx.occurrence).await);
}

async fn rejections_for(fx: &Fx, entry: Uuid) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM recurring_match_rejections WHERE entry_id = $1")
        .bind(entry)
        .fetch_one(fx.db())
        .await
        .expect("rejection count")
}

#[tokio::test]
async fn unlinking_with_a_rejection_records_the_pair_and_a_plain_unallocate_does_not() {
    let fx = setup().await;
    let entry = fx.entry_for("2000").await;
    let allocation = fx
        .main()
        .allocate(fx.db(), by_entry(&entry))
        .await
        .expect("allocated");
    fx.main()
        .unallocate(fx.db(), allocation.id)
        .await
        .expect("unallocated");
    assert_eq!(rejections_for(&fx, entry.id).await, 0);

    let allocation = fx
        .main()
        .allocate(fx.db(), by_entry(&entry))
        .await
        .expect("allocated again");
    fx.main()
        .unallocate_and_reject(fx.db(), allocation.id)
        .await
        .expect("unlinked");
    assert_eq!(rejections_for(&fx, entry.id).await, 1);
}

#[tokio::test]
async fn the_matcher_cannot_link_an_entry_rejected_after_it_read_its_rejections() {
    let fx = setup().await;
    let entry = fx.entry_for("2000").await;
    let allocation = fx
        .main()
        .allocate(fx.db(), by_entry(&entry))
        .await
        .expect("allocated");
    fx.main()
        .unallocate_and_reject(fx.db(), allocation.id)
        .await
        .expect("unlinked");

    let result = fx
        .main()
        .allocate_matched(
            fx.db(),
            matched(&entry, AllocationState::Confirmed, "0.9", json!({})),
        )
        .await;

    assert!(matches!(
        result,
        Err(feat_recurring::engine::allocator::AllocatorError::RejectedPair)
    ));
}
