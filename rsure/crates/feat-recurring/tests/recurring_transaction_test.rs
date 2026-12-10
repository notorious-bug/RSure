//! Port of Sure's `test/models/recurring_transaction_test.rb`, same expectations, in the order of the
//! Ruby file. Only the pure part of the model is ported so far: validation, bank references, payment
//! links, the variance band and the scopes as predicates. Tests that need persisted rows, the
//! Identifier, the Cleaner, the matcher or the occurrence generator are ignored with the reason.
#![allow(clippy::expect_used)]

mod common;
#[path = "common/t3b.rs"]
mod t3b;

use chrono::NaiveDateTime;
use feat_recurring::engine::series::{
    self as series, Linked, Links, bank_reference, normalize_payment_url, reference_only,
    set_bank_reference, set_reference_only, validate,
};
use feat_recurring::engine::series_create::amount_in_default_band;
use kernel::models::{
    AmountStrategy, BillType, EndMode, RecurringStatus, RecurringTransaction, WeekendAdjust,
};
use rust_decimal::Decimal;
use uuid::Uuid;

fn stamp() -> NaiveDateTime {
    common::today()
        .and_hms_opt(0, 0, 0)
        .expect("midnight exists")
}

fn family() -> Uuid {
    common::dylan_family()
}

fn depository() -> Uuid {
    common::label("depository")
}

/// `RecurringTransaction.new(...)` with the attributes the Ruby tests set: an active, manual water
/// bill on the 5th, paid from the depository account, with no merchant.
fn water_bill() -> RecurringTransaction {
    RecurringTransaction {
        id: Uuid::new_v4(),
        account_id: Some(depository()),
        amount: Decimal::from(80),
        amount_strategy: AmountStrategy::Fixed,
        amount_tolerance_pct: Decimal::from(10),
        anchor_date: None,
        autopay: false,
        bill_type: BillType::Bill,
        cancelled_on: None,
        category_id: None,
        created_at: stamp(),
        currency: "USD".to_owned(),
        dedup_scope: "5".to_owned(),
        destination_account_id: None,
        end_after_count: None,
        end_mode: EndMode::Never,
        end_on: None,
        expected_amount_avg: None,
        expected_amount_max: None,
        expected_amount_min: None,
        expected_day_of_month: 5,
        family_id: family(),
        holiday_calendar: None,
        last_occurrence_date: common::today(),
        manual: true,
        match_days_early: 3,
        match_days_late: 3,
        matcher_hints: serde_json::json!({}),
        merchant_id: None,
        name: Some("Water".to_owned()),
        next_expected_date: common::days_from_now(30),
        notes: None,
        notify_days_before: None,
        occurrence_count: 0,
        overdue_grace_days: None,
        payment_url: None,
        renews_on: None,
        replaced_by_id: None,
        status: RecurringStatus::Active,
        trial_ends_on: None,
        upcoming_window_days: None,
        updated_at: stamp(),
        weekend_adjust: WeekendAdjust::None,
    }
}

/// The linked rows of [`water_bill`]: its account, in its family.
fn linked() -> Links {
    Links {
        account: Some(Linked::Found {
            family_id: family(),
        }),
        ..Links::default()
    }
}

/// Assigns a payment URL the way Sure's `normalizes :payment_url` does, then checks the row.
fn with_payment_url(url: &str) -> (RecurringTransaction, Vec<series::FieldError>) {
    let mut row = water_bill();
    row.payment_url = normalize_payment_url(url);
    let errors = validate(&row, &linked(), &[]);
    (row, errors)
}

#[test]
fn bank_reference_lives_in_matcher_hints_squished_and_blank_removes_it() {
    let mut series = water_bill();
    series.matcher_hints = serde_json::json!({ "name_aliases": ["WATER CO"] });

    set_bank_reference(&mut series, "  VN   4711 ");
    assert_eq!(bank_reference(&series), Some("VN 4711"));
    assert_eq!(
        series.matcher_hints["name_aliases"],
        serde_json::json!(["WATER CO"]),
        "other learned hints survive"
    );

    set_bank_reference(&mut series, "  ");
    assert_eq!(bank_reference(&series), None);
    assert!(series.matcher_hints.get("bank_reference").is_none());
}

#[test]
fn reference_only_is_stored_in_matcher_hints_and_only_effective_with_a_reference() {
    let mut series = water_bill();

    set_reference_only(&mut series, true);
    assert!(!reference_only(&series), "no reference, no effect");

    set_bank_reference(&mut series, "VN 4711");
    assert!(reference_only(&series));

    set_reference_only(&mut series, false);
    assert!(!reference_only(&series));
    assert!(series.matcher_hints.get("reference_only").is_none());
}

#[test]
fn a_bank_reference_too_short_to_be_distinctive_is_invalid() {
    let mut series = water_bill();
    set_bank_reference(&mut series, "ab");

    let errors = validate(&series, &linked(), &[]);

    assert!(errors.iter().any(|error| error.field == "bank_reference"));
}

#[test]
#[ignore = "status is a non-optional enum in Rust: a nil status cannot be built (Sure's presence check)"]
fn status_is_required() {}

// end_after_count is a permitted parameter and the generator materialises a finite plan whole, so
// an absurd value is not a silly setting: it decides how far the table grows.
#[test]
fn an_absurd_installment_plan_length_is_refused_before_any_row_is_written() {
    let mut plan = water_bill();
    plan.bill_type = BillType::Installment;
    plan.end_mode = EndMode::AfterCount;
    plan.end_after_count = Some(100_000);

    let errors = validate(&plan, &linked(), &[]);

    assert!(errors.iter().any(|error| error.field == "end_after_count"));
}

#[test]
fn a_realistic_installment_plan_length_is_accepted() {
    let mut plan = water_bill();
    plan.bill_type = BillType::Installment;
    plan.end_mode = EndMode::AfterCount;
    plan.end_after_count = Some(24);
    plan.anchor_date = Some(common::today());

    assert_eq!(validate(&plan, &linked(), &[]), Vec::new());
}

// category_id is permitted too, and nothing checked whose category it was.
#[test]
fn a_category_belonging_to_another_family_is_refused() {
    let mut bill = water_bill();
    bill.category_id = Some(Uuid::new_v4());
    let links = Links {
        category: Some(Linked::Found {
            family_id: Uuid::new_v4(),
        }),
        ..linked()
    };

    let errors = validate(&bill, &links, &[]);

    assert!(errors.iter().any(|error| error.field == "category_id"));
}

#[test]
fn a_category_belonging_to_this_family_is_accepted() {
    let mut bill = water_bill();
    bill.category_id = Some(Uuid::new_v4());
    let links = Links {
        category: Some(Linked::Found {
            family_id: family(),
        }),
        ..linked()
    };

    assert_eq!(validate(&bill, &links, &[]), Vec::new());
}

#[test]
fn occurrence_count_cannot_be_negative() {
    let mut bill = water_bill();
    bill.occurrence_count = -1;

    let errors = validate(&bill, &linked(), &[]);

    assert!(errors.iter().any(|error| error.field == "occurrence_count"));
}

#[test]
fn a_bank_reference_needs_an_account_and_an_expense_bill() {
    let mut series = water_bill();
    series.account_id = None;
    set_bank_reference(&mut series, "VN 4711");

    let errors = validate(&series, &Links::default(), &[]);
    assert!(errors.iter().any(|error| {
        error.field == "bank_reference" && error.kind == "needs_account_and_expense"
    }));

    series.account_id = Some(depository());
    assert_eq!(validate(&series, &linked(), &[]), Vec::new());

    series.bill_type = BillType::Income;
    series.amount = Decimal::from(-80);
    assert!(!validate(&series, &linked(), &[]).is_empty());
}

#[test]
fn reference_only_reads_false_where_a_reference_cannot_match() {
    let mut series = water_bill();
    set_bank_reference(&mut series, "VN 4711");
    set_reference_only(&mut series, true);
    assert!(reference_only(&series));

    series.account_id = None;

    assert!(!reference_only(&series));
}

#[test]
fn payment_url_rejects_any_scheme_other_than_http_and_https() {
    for hostile in [
        "javascript:alert(1)",
        "JaVaScRiPt:alert(1)",
        "  javascript:alert(1)  ",
        "data:text/html,<script>alert(1)</script>",
        "mailto:billing@example.com",
        "ftp://example.com/pay",
        "https://",
    ] {
        let (_, errors) = with_payment_url(hostile);
        assert!(
            errors.iter().any(|error| error.field == "payment_url"),
            "expected {hostile:?} to be rejected"
        );
    }
}

#[test]
fn payment_url_accepts_http_and_https_and_promotes_a_bare_host_to_https() {
    for (input, expected) in [
        (
            "https://pay.example.com/bill",
            "https://pay.example.com/bill",
        ),
        ("http://pay.example.com", "http://pay.example.com"),
        ("pay.example.com", "https://pay.example.com"),
        ("  pay.example.com  ", "https://pay.example.com"),
        // A colon followed by digits is a port, not a scheme. Self-hosters link to LAN services.
        ("192.168.1.5:3000/pay", "https://192.168.1.5:3000/pay"),
    ] {
        let (row, errors) = with_payment_url(input);
        assert_eq!(errors, Vec::new(), "expected {input:?} to be accepted");
        assert_eq!(row.payment_url.as_deref(), Some(expected));
    }
}

#[test]
fn payment_url_is_optional_and_normalizes_blank_to_nil() {
    for blank in [None, Some(""), Some("   ")] {
        let mut row = water_bill();
        row.payment_url = blank.and_then(normalize_payment_url);

        assert_eq!(validate(&row, &linked(), &[]), Vec::new());
        assert_eq!(row.payment_url, None);
    }
}

#[test]
fn amount_within_variance_band_allows_up_to_2x_and_excludes_beyond() {
    assert!(amount_in_default_band(
        Decimal::from(199),
        Decimal::from(100)
    ));
    assert!(!amount_in_default_band(
        Decimal::from(201),
        Decimal::from(100)
    ));
    // Halved is still within the band.
    assert!(amount_in_default_band(
        Decimal::from(50),
        Decimal::from(100)
    ));
    assert!(!amount_in_default_band(
        Decimal::from(49),
        Decimal::from(100)
    ));
}

#[test]
fn amount_within_variance_band_handles_a_zero_anchor_without_dividing_by_zero() {
    assert!(amount_in_default_band(Decimal::ZERO, Decimal::ZERO));
    assert!(!amount_in_default_band(Decimal::from(5), Decimal::ZERO));
}

#[test]
fn amount_within_variance_band_does_not_match_across_a_sign_mismatch() {
    assert!(!amount_in_default_band(
        Decimal::from(50),
        Decimal::from(-50)
    ));
    assert!(!amount_in_default_band(
        Decimal::from(-10),
        Decimal::from(100)
    ));
}

#[test]
fn within_accounts_keeps_series_whose_every_endpoint_is_in_the_given_accounts() {
    let shared = depository();
    let private_account = common::label("connected");
    let on_shared = water_bill();
    let mut on_private = water_bill();
    on_private.account_id = Some(private_account);
    let mut without_account = water_bill();
    without_account.account_id = None;

    let scope = [shared];

    assert!(series::within_accounts(&on_shared, &scope));
    assert!(series::within_accounts(&without_account, &scope));
    assert!(!series::within_accounts(&on_private, &scope));
}

#[test]
#[ignore = "needs persisted rows and the family-scoped debt-account query (write path, later step)"]
fn payable_ignores_a_debt_destination_that_belongs_to_another_family() {}

#[test]
#[ignore = "needs the Identifier (identify_patterns_for), ported in T4"]
fn identify_patterns_for_creates_recurring_transactions_for_patterns_with_3_plus_occurrences() {}

#[test]
#[ignore = "needs the Cleaner and persisted rows (cleanup_stale_for, later step)"]
fn cleanup_stale_for_marks_inactive_when_no_recent_occurrences() {}

#[test]
#[ignore = "needs persisted rows for the covering check (write path, later step)"]
fn covering_finds_a_detected_merchant_keyed_bill() {}

#[test]
#[ignore = "needs the Matcher (matching_transactions), ported in T4"]
fn matching_transactions_works_with_name_based_recurring_transactions() {}
