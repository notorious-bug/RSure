//! Port of Sure's `test/models/recurring_transaction_test.rb`, same expectations, in the order of the
//! Ruby file. Ported so far: validation, bank references, payment links, the variance band, the
//! scopes, and the covering checks against persisted rows. Not yet ported (Sure's blocks after the
//! covering tests): the creation, occurrence and price-change blocks. Tests that need the Identifier,
//! the Cleaner or the matcher are ignored with the reason.
#![allow(clippy::expect_used)]

mod common;
#[path = "common/t3b.rs"]
mod t3b;

use chrono::NaiveDateTime;
use feat_recurring::engine::series::{
    self as series, Linked, Links, bank_reference, normalize_payment_url, reference_only,
    set_bank_reference, set_reference_only, validate,
};
use feat_recurring::engine::series_create::{self, amount_in_default_band};
use kernel::db::Db;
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

#[tokio::test]
async fn payable_ignores_a_debt_destination_that_belongs_to_another_family() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    let family = common::dylan_family();
    let other = t3b::new_family(db, "Other Household").await;
    let foreign_card = t3b::new_account(db, other, "Foreign Card", "CreditCard").await;
    let mut draft = t3b::draft(family);
    draft.name = Some("Card payment".to_owned());
    draft.merchant_id = None;
    draft.amount = Decimal::from(200);
    let transfer = t3b::create(db, draft).await;
    // Sure writes the destination with update_column, which skips validation.
    sqlx::query("UPDATE recurring_transactions SET destination_account_id = $2 WHERE id = $1")
        .bind(transfer.id)
        .bind(foreign_card)
        .execute(db)
        .await
        .expect("destination is set");

    let payable = series::scopes::payable(db, family)
        .await
        .expect("query runs");

    assert!(
        !payable.iter().any(|row| row.id == transfer.id),
        "a destination outside the family is not this family's obligation"
    );
}

/// Sure's `setup_covering_family`: a fresh family with one account and one merchant.
struct Covering {
    family: Uuid,
    account: Uuid,
    merchant: Uuid,
}

async fn setup_covering_family(db: &Db) -> Covering {
    let family = common::label("empty");
    let account = t3b::new_account(db, family, "Test", "Depository").await;
    let merchant = t3b::new_merchant(db, family, "Betashares").await;
    Covering {
        family,
        account,
        merchant,
    }
}

/// Sure's `covering_series` arguments.
struct Bill<'a> {
    name: Option<&'a str>,
    merchant: Option<Uuid>,
    amount: i64,
    account: Option<Uuid>,
    manual: bool,
}

async fn covering_series(db: &Db, c: &Covering, bill: Bill<'_>) -> RecurringTransaction {
    use chrono::Datelike;
    let mut row = t3b::draft(c.family);
    row.account_id = bill.account;
    row.merchant_id = bill.merchant;
    row.name = bill.name.map(str::to_owned);
    row.amount = Decimal::from(bill.amount);
    row.manual = bill.manual;
    row.occurrence_count = 1;
    row.last_occurrence_date = common::days_ago(30);
    row.next_expected_date = common::today();
    row.expected_day_of_month = common::today().day() as i32;
    t3b::create(db, row).await
}

/// An entry on the covering account, dated today.
async fn covering_entry(
    db: &Db,
    c: &Covering,
    amount: Decimal,
    name: &str,
    merchant: Option<Uuid>,
) -> Uuid {
    let leg = t3b::Leg {
        merchant,
        ..t3b::Leg::new(c.account, common::today(), amount, name)
    };
    t3b::add_entry(db, &leg).await.entry
}

/// The id of the series `covering_in_db` picks for an entry, if any.
async fn covered_by(db: &Db, entry: Uuid) -> Option<Uuid> {
    series_create::covering_in_db(db, entry)
        .await
        .expect("covering runs")
        .map(|row| row.id)
}

#[tokio::test]
async fn covering_finds_a_detected_merchant_keyed_bill() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    let c = setup_covering_family(db).await;
    let entry = covering_entry(
        db,
        &c,
        Decimal::from(100),
        "BETASHARES DIRECT DEBIT",
        Some(c.merchant),
    )
    .await;
    let detected = covering_series(
        db,
        &c,
        Bill {
            name: None,
            merchant: Some(c.merchant),
            amount: 100,
            account: Some(c.account),
            manual: false,
        },
    )
    .await;

    assert_eq!(covered_by(db, entry).await, Some(detected.id));
}

#[tokio::test]
async fn covering_finds_a_hand_made_bill_keyed_by_name() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    let c = setup_covering_family(db).await;
    let entry = covering_entry(db, &c, Decimal::from(50), "Netflix", None).await;
    let declared = covering_series(
        db,
        &c,
        Bill {
            name: Some("Netflix"),
            merchant: None,
            amount: 50,
            account: Some(c.account),
            manual: true,
        },
    )
    .await;

    assert_eq!(covered_by(db, entry).await, Some(declared.id));
}

#[tokio::test]
async fn covering_finds_a_declared_bill_named_after_the_entrys_merchant() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    let c = setup_covering_family(db).await;
    let entry = covering_entry(
        db,
        &c,
        Decimal::from(100),
        "BETASHARES DIRECT DEBIT 123",
        Some(c.merchant),
    )
    .await;
    let declared = covering_series(
        db,
        &c,
        Bill {
            name: Some("  betashares "),
            merchant: None,
            amount: 100,
            account: Some(c.account),
            manual: true,
        },
    )
    .await;

    assert_eq!(covered_by(db, entry).await, Some(declared.id));
}

#[tokio::test]
async fn covering_finds_a_bill_through_a_learned_name_alias() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    let c = setup_covering_family(db).await;
    let entry = covering_entry(
        db,
        &c,
        Decimal::from(75),
        "FNB APP PAYMENT TO GOLF CART",
        None,
    )
    .await;
    let renamed = covering_series(
        db,
        &c,
        Bill {
            name: Some("GOLF CART"),
            merchant: None,
            amount: 75,
            account: Some(c.account),
            manual: true,
        },
    )
    .await;
    let renamed = t3b::update(db, renamed.id, |row| {
        row.matcher_hints = serde_json::json!({ "name_aliases": ["FNB APP PAYMENT TO GOLF CART"] });
    })
    .await;

    assert_eq!(covered_by(db, entry).await, Some(renamed.id));
}

#[tokio::test]
async fn covering_finds_a_renamed_bill_through_its_detected_name() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    let c = setup_covering_family(db).await;
    let entry = covering_entry(db, &c, Decimal::from(40), "CITY WATER 0042", None).await;
    let bill = covering_series(
        db,
        &c,
        Bill {
            name: Some("CITY WATER 0042"),
            merchant: None,
            amount: 40,
            account: Some(c.account),
            manual: true,
        },
    )
    .await;
    let bill = t3b::update(db, bill.id, |row| row.name = Some("Water".to_owned())).await;
    assert_eq!(
        bill.matcher_hints["detected_name"].as_str(),
        Some("CITY WATER 0042"),
        "precondition: the rename kept the detected name"
    );

    assert_eq!(covered_by(db, entry).await, Some(bill.id));
}

#[tokio::test]
async fn covering_finds_an_accountless_bill_from_any_account() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    let c = setup_covering_family(db).await;
    let entry = covering_entry(db, &c, Decimal::from(100), "Test", Some(c.merchant)).await;
    let accountless = covering_series(
        db,
        &c,
        Bill {
            name: None,
            merchant: Some(c.merchant),
            amount: 100,
            account: None,
            manual: true,
        },
    )
    .await;

    assert_eq!(covered_by(db, entry).await, Some(accountless.id));
}

#[tokio::test]
async fn covering_finds_the_bill_an_entry_is_already_allocated_to() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    let c = setup_covering_family(db).await;
    let entry = covering_entry(db, &c, Decimal::from(1200), "TRANSFER 4471", None).await;
    let rent = covering_series(
        db,
        &c,
        Bill {
            name: Some("Rent"),
            merchant: None,
            amount: 1200,
            account: Some(c.account),
            manual: false,
        },
    )
    .await;
    let occurrence = t3b::occurrences(db, rent.id)
        .await
        .into_iter()
        .next()
        .expect("the rent bill has an occurrence");
    t3b::allocate(
        db,
        &occurrence,
        Some(entry),
        Decimal::from(1200),
        kernel::models::AllocationSource::UserCreated,
    )
    .await;

    assert_eq!(covered_by(db, entry).await, Some(rent.id));
}

#[tokio::test]
async fn covering_treats_the_variance_band_as_inclusive_at_both_edges() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    let c = setup_covering_family(db).await;
    let bill = covering_series(
        db,
        &c,
        Bill {
            name: None,
            merchant: Some(c.merchant),
            amount: 100,
            account: Some(c.account),
            manual: false,
        },
    )
    .await;

    for amount in [Decimal::from(50), Decimal::from(150), Decimal::from(200)] {
        let entry = covering_entry(db, &c, amount, "Betashares", Some(c.merchant)).await;
        assert_eq!(
            covered_by(db, entry).await,
            Some(bill.id),
            "{amount} is inside the band"
        );
    }
    for amount in [Decimal::new(4999, 2), Decimal::from(201)] {
        let entry = covering_entry(db, &c, amount, "Betashares", Some(c.merchant)).await;
        assert_eq!(
            covered_by(db, entry).await,
            None,
            "{amount} is a different price tier"
        );
    }
}

#[tokio::test]
async fn covering_ignores_a_bill_on_another_account() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    let c = setup_covering_family(db).await;
    let other_account = t3b::new_account(db, c.family, "Other", "Depository").await;
    let entry = covering_entry(db, &c, Decimal::from(100), "Test", Some(c.merchant)).await;
    covering_series(
        db,
        &c,
        Bill {
            name: None,
            merchant: Some(c.merchant),
            amount: 100,
            account: Some(other_account),
            manual: true,
        },
    )
    .await;

    assert_eq!(covered_by(db, entry).await, None);
}

#[test]
#[ignore = "needs the Identifier (identify_patterns_for), ported in T4"]
fn identify_patterns_for_creates_recurring_transactions_for_patterns_with_3_plus_occurrences() {}

#[test]
#[ignore = "needs the Cleaner and persisted rows (cleanup_stale_for, later step)"]
fn cleanup_stale_for_marks_inactive_when_no_recent_occurrences() {}

#[test]
#[ignore = "needs the Matcher (matching_transactions), ported in T4"]
fn matching_transactions_works_with_name_based_recurring_transactions() {}
