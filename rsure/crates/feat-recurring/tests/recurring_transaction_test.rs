//! Port of Sure's `test/models/recurring_transaction_test.rb`, same expectations, in the order of the
//! Ruby file. Ported so far: validation, bank references, payment links, the variance band, the
//! scopes, and the covering checks against persisted rows. Not yet ported (Sure's blocks after the
//! covering tests): the creation, occurrence and price-change blocks. Tests that need the Identifier,
//! the Cleaner or the matcher are ignored with the reason.
#![allow(clippy::expect_used)]

mod common;
#[path = "common/t3b.rs"]
mod t3b;

use chrono::{Datelike, Months, NaiveDate, NaiveDateTime};
use feat_recurring::engine::allocator::Allocator;
use feat_recurring::engine::frequency_preset::{self, ApplyEnv, Cadence, PresetInput};
use feat_recurring::engine::schedule::Schedule;
use feat_recurring::engine::series::{
    self as series, Linked, Links, bank_reference, normalize_payment_url, reference_only,
    set_bank_reference, set_reference_only, validate,
};
use feat_recurring::engine::series_create::{self, SeriesError, amount_in_default_band};
use kernel::db::Db;
use kernel::models::{
    AmountStrategy, BillType, EndMode, PriceChangeSource, RecurringPriceChange, RecurringStatus,
    RecurringTransaction, WeekendAdjust,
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
#[ignore = "needs the Identifier (identify_patterns_for), later task"]
fn identify_patterns_for_creates_recurring_transactions_for_patterns_with_3_plus_occurrences() {}

#[test]
#[ignore = "needs the Cleaner and persisted rows (cleanup_stale_for, later step)"]
fn cleanup_stale_for_marks_inactive_when_no_recent_occurrences() {}

#[test]
#[ignore = "needs the Identifier (identify_patterns_for), later task"]
fn matching_transactions_works_with_name_based_recurring_transactions() {}

/// `months` before today, as Sure's `n.months.ago.to_date`.
fn months_ago(months: u32) -> NaiveDate {
    common::today()
        .checked_sub_months(Months::new(months))
        .expect("month in range")
}

fn date(year: i32, month: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(year, month, day).expect("valid date")
}

/// The schedule of a stored series, with no rules (the implicit monthly cadence).
fn schedule_of(row: &RecurringTransaction) -> Schedule {
    let rules: Vec<kernel::models::RecurrenceRule> = Vec::new();
    Schedule::from_row(row, &rules).expect("schedule builds")
}

async fn series_count(db: &Db, family: Uuid) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM recurring_transactions WHERE family_id = $1")
        .bind(family)
        .fetch_one(db)
        .await
        .expect("count runs")
}

/// `Transaction.create!(merchant:, category:)` and `@account.entries.create!(...)` on the depository.
async fn depository_entry(
    db: &Db,
    date: NaiveDate,
    amount: Decimal,
    name: &str,
    merchant: Option<Uuid>,
    category: Option<Uuid>,
) -> t3b::Ids {
    let leg = t3b::Leg {
        merchant,
        category,
        ..t3b::Leg::new(depository(), date, amount, name)
    };
    t3b::add_entry(db, &leg).await
}

#[tokio::test]
async fn calculate_next_expected_date_handles_end_of_month_correctly() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    let mut bill = t3b::draft(family());
    bill.amount = Decimal::new(2999, 2);
    bill.expected_day_of_month = 31;
    bill.last_occurrence_date = date(2025, 1, 31);
    bill.next_expected_date = date(2025, 2, 28);
    let recurring = t3b::create(db, bill).await;

    // February has no 31st, so the schedule lands on its last day.
    let next = schedule_of(&recurring)
        .next_occurrence_after(date(2025, 1, 31))
        .expect("schedule runs");
    assert_eq!(next, Some(date(2025, 2, 28)));
}

#[tokio::test]
async fn should_be_inactive_returns_true_when_last_occurrence_is_over_2_months_ago() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    let mut bill = t3b::draft(family());
    bill.merchant_id = Some(common::label("amazon"));
    bill.amount = Decimal::new(1999, 2);
    bill.expected_day_of_month = 5;
    bill.last_occurrence_date = months_ago(3);
    bill.next_expected_date = months_ago(2);
    let recurring = t3b::create(db, bill).await;

    assert!(series::should_be_inactive(
        &recurring,
        &schedule_of(&recurring),
        common::today()
    ));
}

#[tokio::test]
async fn should_be_inactive_returns_false_when_last_occurrence_is_within_2_months() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    let mut bill = t3b::draft(family());
    bill.merchant_id = Some(common::label("amazon"));
    bill.amount = Decimal::new(2599, 2);
    bill.expected_day_of_month = 5;
    bill.last_occurrence_date = months_ago(1);
    bill.next_expected_date = common::today();
    let recurring = t3b::create(db, bill).await;

    assert!(!series::should_be_inactive(
        &recurring,
        &schedule_of(&recurring),
        common::today()
    ));
}

#[tokio::test]
async fn record_occurrence_updates_recurring_transaction_with_new_occurrence() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    let mut bill = t3b::draft(family());
    bill.merchant_id = Some(common::label("amazon"));
    bill.amount = Decimal::new(4599, 2);
    bill.expected_day_of_month = 5;
    bill.last_occurrence_date = months_ago(1);
    bill.next_expected_date = common::today();
    bill.occurrence_count = 3;
    let recurring = t3b::create(db, bill).await;

    let new_date = common::today();
    let after = series_create::record_occurrence(db, t3b::clock(), recurring.id, new_date, None)
        .await
        .expect("occurrence records");

    assert_eq!(after.last_occurrence_date, new_date);
    assert_eq!(after.occurrence_count, 4);
    assert_eq!(after.status, RecurringStatus::Active);
    assert!(after.next_expected_date > new_date);
}

#[test]
fn validation_requires_either_merchant_or_name() {
    let mut bill = t3b::draft(family());
    bill.merchant_id = None;
    bill.name = None;
    bill.amount = Decimal::new(2500, 2);
    bill.expected_day_of_month = 5;
    bill.last_occurrence_date = common::today();
    bill.next_expected_date = t3b::months_from_now(1);

    let errors = validate(&bill, &linked(), &[]);

    assert!(
        errors
            .iter()
            .any(|error| error.field == "base" && error.kind == "merchant_or_name_required"),
        "Sure: \"Either merchant or name must be present\""
    );
}

#[tokio::test]
async fn create_from_transaction_creates_a_manual_recurring_transaction() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    let family = family();
    t3b::clear_family(db, family).await;
    let ids = depository_entry(
        db,
        months_ago(2),
        Decimal::from(50),
        "Test Transaction",
        Some(common::label("netflix")),
        Some(common::label("food_and_drink")),
    )
    .await;

    let before = series_count(db, family).await;
    let recurring = series_create::create_from_transaction(db, t3b::clock(), ids.transaction)
        .await
        .expect("series creates");

    assert_eq!(series_count(db, family).await, before + 1);
    assert!(recurring.manual);
    assert_eq!(recurring.merchant_id, Some(common::label("netflix")));
    assert_eq!(recurring.account_id, Some(depository()));
    assert_eq!(recurring.amount, Decimal::from(50));
    assert_eq!(recurring.currency, "USD");
    assert_eq!(recurring.expected_day_of_month, months_ago(2).day() as i32);
    assert_eq!(recurring.status, RecurringStatus::Active);
    assert_eq!(recurring.occurrence_count, 1);
    assert!(recurring.next_expected_date >= common::today());
}

#[tokio::test]
async fn create_from_transaction_takes_the_transactions_category() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    t3b::clear_family(db, family()).await;
    let ids = depository_entry(
        db,
        months_ago(2),
        Decimal::from(50),
        "Test Transaction",
        Some(common::label("netflix")),
        Some(common::label("food_and_drink")),
    )
    .await;

    let recurring = series_create::create_from_transaction(db, t3b::clock(), ids.transaction)
        .await
        .expect("series creates");

    assert_eq!(recurring.category_id, Some(common::label("food_and_drink")));
}

#[tokio::test]
async fn create_from_transaction_leaves_an_inflow_uncategorised() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    t3b::clear_family(db, family()).await;
    let ids = depository_entry(
        db,
        months_ago(2),
        Decimal::from(-1840),
        "Payroll",
        Some(common::label("netflix")),
        Some(common::label("income")),
    )
    .await;

    let recurring = series_create::create_from_transaction(db, t3b::clock(), ids.transaction)
        .await
        .expect("series creates");

    assert_eq!(recurring.bill_type, BillType::Income);
    assert_eq!(recurring.category_id, None);
}

#[tokio::test]
async fn create_from_transaction_automatically_calculates_amount_variance_from_history() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    t3b::clear_family(db, family()).await;
    // Sure creates the 90 four months back and the 120 one month back, all on day 15.
    let amounts = [90, 100, 110, 120];
    let mut last = None;
    for (i, amount) in amounts.iter().enumerate() {
        let months = (amounts.len() - i) as u32;
        let ids = depository_entry(
            db,
            t3b::month_ago_on(months, 15),
            Decimal::from(*amount),
            "Test Transaction",
            Some(common::label("netflix")),
            Some(common::label("food_and_drink")),
        )
        .await;
        if *amount == 120 {
            last = Some(ids);
        }
    }

    let recurring = series_create::create_from_transaction(
        db,
        t3b::clock(),
        last.expect("the 120 transaction exists").transaction,
    )
    .await
    .expect("series creates");

    assert!(recurring.manual);
    assert_eq!(recurring.account_id, Some(depository()));
    assert_eq!(recurring.expected_amount_min, Some(Decimal::from(90)));
    assert_eq!(recurring.expected_amount_max, Some(Decimal::from(120)));
    assert_eq!(recurring.expected_amount_avg, Some(Decimal::from(105)));
    assert_eq!(recurring.occurrence_count, 4);
    assert!(recurring.next_expected_date >= common::today());
}

#[tokio::test]
async fn create_from_transaction_with_single_transaction_sets_fixed_amount() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    t3b::clear_family(db, family()).await;
    let ids = depository_entry(
        db,
        months_ago(1),
        Decimal::from(50),
        "Test Transaction",
        Some(common::label("netflix")),
        Some(common::label("food_and_drink")),
    )
    .await;

    let recurring = series_create::create_from_transaction(db, t3b::clock(), ids.transaction)
        .await
        .expect("series creates");

    assert!(recurring.manual);
    assert_eq!(recurring.account_id, Some(depository()));
    assert_eq!(recurring.expected_amount_min, Some(Decimal::from(50)));
    assert_eq!(recurring.expected_amount_max, Some(Decimal::from(50)));
    assert_eq!(recurring.expected_amount_avg, Some(Decimal::from(50)));
    assert_eq!(recurring.occurrence_count, 1);
    assert!(recurring.next_expected_date >= common::today());
}

#[tokio::test]
async fn create_from_transaction_does_not_blend_a_distinct_same_day_charge_type_into_the_variance_band()
 {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    t3b::clear_family(db, family()).await;
    // Two genuinely different charges from the same merchant on the same day, about 6.5x apart.
    let fee = depository_entry(
        db,
        t3b::month_ago_on(1, 15),
        Decimal::new(300, 2),
        "Test Transaction",
        Some(common::label("netflix")),
        Some(common::label("food_and_drink")),
    )
    .await;
    depository_entry(
        db,
        t3b::month_ago_on(1, 15),
        Decimal::new(1968, 2),
        "Test Transaction",
        Some(common::label("netflix")),
        Some(common::label("food_and_drink")),
    )
    .await;

    let recurring = series_create::create_from_transaction(db, t3b::clock(), fee.transaction)
        .await
        .expect("series creates");

    assert_eq!(recurring.expected_amount_min, Some(Decimal::new(300, 2)));
    assert_eq!(recurring.expected_amount_max, Some(Decimal::new(300, 2)));
    assert_eq!(recurring.expected_amount_avg, Some(Decimal::new(300, 2)));
    assert_eq!(recurring.occurrence_count, 1);
}

#[tokio::test]
async fn create_from_transaction_collides_on_an_identical_series_and_still_forks_a_different_price_tier()
 {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    let family = family();
    t3b::clear_family(db, family).await;
    let first = depository_entry(
        db,
        months_ago(2),
        Decimal::from(50),
        "Test Transaction",
        Some(common::label("netflix")),
        Some(common::label("food_and_drink")),
    )
    .await;

    let recurring = series_create::create_from_transaction(db, t3b::clock(), first.transaction)
        .await
        .expect("series creates");
    assert_eq!(
        recurring.dedup_scope, "50.0",
        "the amount is stamped before the first insert"
    );

    // An identical series hits the unique index on the first insert.
    let duplicate = depository_entry(
        db,
        months_ago(1),
        Decimal::from(50),
        "Test Transaction",
        Some(common::label("netflix")),
        Some(common::label("food_and_drink")),
    )
    .await;
    let before = series_count(db, family).await;
    let collided =
        series_create::create_from_transaction(db, t3b::clock(), duplicate.transaction).await;
    assert!(matches!(collided, Err(SeriesError::RecordNotUnique)));
    assert_eq!(series_count(db, family).await, before);

    // A different amount is a legitimate second tier from the same biller.
    let tier = depository_entry(
        db,
        months_ago(1),
        Decimal::from(80),
        "Test Transaction",
        Some(common::label("netflix")),
        Some(common::label("food_and_drink")),
    )
    .await;
    let forked = series_create::create_from_transaction(db, t3b::clock(), tier.transaction)
        .await
        .expect("the other tier forks");
    assert_eq!(series_count(db, family).await, before + 1);
    assert_eq!(forked.dedup_scope, "80.0");
}

/// Sure's `covering_series` with its defaults: an active, manual series on the covering account, a
/// month old, due today. The test sets the merchant or name, the amount and anything it varies.
async fn covering_row(
    db: &Db,
    c: &Covering,
    change: impl FnOnce(&mut RecurringTransaction),
) -> RecurringTransaction {
    let mut row = t3b::draft(c.family);
    row.account_id = Some(c.account);
    row.merchant_id = None;
    row.name = None;
    row.amount = Decimal::from(100);
    row.currency = "USD".to_owned();
    row.dedup_scope = String::new();
    row.expected_day_of_month = common::today().day() as i32;
    row.last_occurrence_date = months_ago(1);
    row.next_expected_date = common::today();
    row.status = RecurringStatus::Active;
    row.manual = true;
    row.occurrence_count = 1;
    change(&mut row);
    t3b::create(db, row).await
}

/// The transaction an entry wraps.
async fn transaction_of(db: &Db, entry: Uuid) -> Uuid {
    sqlx::query_scalar("SELECT entryable_id FROM entries WHERE id = $1")
        .bind(entry)
        .fetch_one(db)
        .await
        .expect("entry exists")
}

#[tokio::test]
async fn covering_ignores_a_bill_for_another_merchant() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    let c = setup_covering_family(db).await;
    let entry = covering_entry(db, &c, Decimal::from(100), "Betashares", Some(c.merchant)).await;
    let other = t3b::new_merchant(db, c.family, "Other Merchant").await;
    covering_row(db, &c, |row| row.merchant_id = Some(other)).await;

    assert_eq!(covered_by(db, entry).await, None);
}

#[tokio::test]
async fn covering_ignores_a_bill_in_another_currency() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    let c = setup_covering_family(db).await;
    let entry = covering_entry(db, &c, Decimal::from(100), "Transaction", Some(c.merchant)).await;
    covering_row(db, &c, |row| {
        row.merchant_id = Some(c.merchant);
        row.currency = "EUR".to_owned();
    })
    .await;

    assert_eq!(covered_by(db, entry).await, None);
}

#[tokio::test]
async fn covering_ignores_a_series_of_the_opposite_sign() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    let c = setup_covering_family(db).await;
    let outflow = covering_entry(db, &c, Decimal::from(100), "Transaction", Some(c.merchant)).await;
    let inflow = covering_entry(db, &c, Decimal::from(-100), "Transaction", Some(c.merchant)).await;
    let income = covering_row(db, &c, |row| {
        row.merchant_id = Some(c.merchant);
        row.amount = Decimal::from(-100);
        row.dedup_scope = "income".to_owned();
    })
    .await;

    assert_eq!(covered_by(db, outflow).await, None);
    assert_eq!(covered_by(db, inflow).await, Some(income.id));
}

#[tokio::test]
async fn covering_ignores_an_ended_bill() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    let c = setup_covering_family(db).await;
    let entry = covering_entry(db, &c, Decimal::from(100), "Transaction", Some(c.merchant)).await;
    covering_row(db, &c, |row| {
        row.merchant_id = Some(c.merchant);
        row.status = RecurringStatus::Ended;
    })
    .await;

    assert_eq!(covered_by(db, entry).await, None);
}

// "Not this one" on a suggested match records the pair so the matcher never proposes it again. The
// rejection names one payment, so the bill still covers the next one.
#[tokio::test]
async fn covering_skips_a_bill_the_user_rejected_for_this_payment() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    let c = setup_covering_family(db).await;
    let entry = covering_entry(db, &c, Decimal::from(100), "Transaction", Some(c.merchant)).await;
    let next_payment =
        covering_entry(db, &c, Decimal::from(100), "Transaction", Some(c.merchant)).await;
    let rejected = covering_row(db, &c, |row| {
        row.merchant_id = Some(c.merchant);
        row.manual = false;
        row.status = RecurringStatus::Suggested;
    })
    .await;
    assert_eq!(
        covered_by(db, entry).await,
        Some(rejected.id),
        "precondition: the bill covers the payment before the rejection"
    );

    t3b::reject(db, rejected.id, entry).await;

    assert_eq!(covered_by(db, entry).await, None);
    assert_eq!(covered_by(db, next_payment).await, Some(rejected.id));
}

// A merchant-keyed bill matches on the merchant, as the matcher does: a merchant-less charge that
// only shares the text is not its payment.
#[tokio::test]
async fn covering_does_not_match_a_merchant_keyed_bill_on_name_alone() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    let c = setup_covering_family(db).await;
    covering_row(db, &c, |row| {
        row.merchant_id = Some(c.merchant);
        row.amount = Decimal::from(100);
    })
    .await;
    let entry = covering_entry(db, &c, Decimal::from(100), "Betashares", None).await;

    assert_eq!(covered_by(db, entry).await, None);
}

// An accountless series passes the account filter from any family, so the family pin is what keeps
// another family's bill out even when unscoped.
#[tokio::test]
async fn covering_never_returns_another_familys_bill() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    let c = setup_covering_family(db).await;
    let entry = covering_entry(db, &c, Decimal::from(50), "Netflix", None).await;
    let mut foreign = t3b::draft(common::dylan_family());
    foreign.account_id = None;
    foreign.merchant_id = None;
    foreign.name = Some("Netflix".to_owned());
    foreign.amount = Decimal::from(50);
    foreign.expected_day_of_month = common::today().day() as i32;
    foreign.last_occurrence_date = months_ago(1);
    foreign.next_expected_date = common::today();
    foreign.manual = true;
    foreign.occurrence_count = 1;
    t3b::create(db, foreign).await;

    assert_eq!(covered_by(db, entry).await, None);
}

// The unique indexes ignore status, so a series create_from_transaction would collide with is found
// whatever state it is in, even when covering (which skips ended series) does not see it.
#[tokio::test]
async fn identity_taken_by_finds_the_row_create_from_transaction_would_collide_with() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    let c = setup_covering_family(db).await;
    let entries = [
        covering_entry(db, &c, Decimal::from(100), "Transaction", Some(c.merchant)).await,
        covering_entry(db, &c, Decimal::from(40), "CITY WATER 0042", None).await,
    ];
    for entry in entries {
        let transaction = transaction_of(db, entry).await;
        assert_eq!(
            identity_taken_by(db, transaction).await,
            None,
            "nothing holds the key yet"
        );

        let created = series_create::create_from_transaction(db, t3b::clock(), transaction)
            .await
            .expect("series creates");
        t3b::update(db, created.id, |row| row.status = RecurringStatus::Ended).await;

        assert_eq!(
            covered_by(db, entry).await,
            None,
            "precondition: covering skips the ended series"
        );
        assert_eq!(identity_taken_by(db, transaction).await, Some(created.id));
        assert!(matches!(
            series_create::create_from_transaction(db, t3b::clock(), transaction).await,
            Err(SeriesError::RecordNotUnique)
        ));
    }
}

async fn identity_taken_by(db: &Db, transaction: Uuid) -> Option<Uuid> {
    series_create::identity_taken_by_in_db(db, transaction)
        .await
        .expect("lookup runs")
        .map(|row| row.id)
}

// dedup_scope carries the amount, so another price tier is a new key.
#[tokio::test]
async fn identity_taken_by_leaves_another_price_tier_free() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    let c = setup_covering_family(db).await;
    let first = covering_entry(db, &c, Decimal::from(100), "Transaction", Some(c.merchant)).await;
    series_create::create_from_transaction(db, t3b::clock(), transaction_of(db, first).await)
        .await
        .expect("series creates");
    let other_tier =
        covering_entry(db, &c, Decimal::from(120), "Transaction", Some(c.merchant)).await;

    assert_eq!(
        identity_taken_by(db, transaction_of(db, other_tier).await).await,
        None
    );
}

// The matcher never pays an ordinary bill with a transfer leg, so neither does this check by name
// or merchant. A leg already allocated to a series is still covered by it.
#[tokio::test]
async fn covering_does_not_match_a_transfer_leg_to_a_bill_by_identity() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    let c = setup_covering_family(db).await;
    let entry = covering_entry(db, &c, Decimal::from(50), "Netflix", None).await;
    let bill = covering_row(db, &c, |row| {
        row.name = Some("Netflix".to_owned());
        row.amount = Decimal::from(50);
    })
    .await;
    assert_eq!(
        covered_by(db, entry).await,
        Some(bill.id),
        "precondition: the ordinary charge is covered"
    );

    t3b::set_kind(db, transaction_of(db, entry).await, "funds_movement").await;

    assert_eq!(covered_by(db, entry).await, None);

    let first = t3b::occurrences(db, bill.id)
        .await
        .into_iter()
        .next()
        .expect("the bill has an occurrence");
    t3b::allocate(
        db,
        &first,
        Some(entry),
        Decimal::from(50),
        kernel::models::AllocationSource::UserCreated,
    )
    .await;

    assert_eq!(covered_by(db, entry).await, Some(bill.id));
}

// A recurring transfer is identified by its account pair, never by name, as in the matcher, so a
// same-named charge is not its payment.
#[tokio::test]
async fn covering_ignores_a_recurring_transfer() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    let c = setup_covering_family(db).await;
    let savings = t3b::new_account(db, c.family, "Savings", "Depository").await;
    let entry = covering_entry(db, &c, Decimal::from(100), "Savings top-up", None).await;
    covering_row(db, &c, |row| {
        row.destination_account_id = Some(savings);
        row.name = Some("Savings top-up".to_owned());
        row.amount = Decimal::from(100);
    })
    .await;

    assert_eq!(covered_by(db, entry).await, None);
}

/// The first day of next month plus `day - 1` days, as Sure's `Date.current.next_month.beginning_of_month + n.days`.
fn next_month_on(day: u32) -> NaiveDate {
    let today = common::today();
    NaiveDate::from_ymd_opt(today.year(), today.month(), 1)
        .and_then(|first| first.checked_add_months(Months::new(1)))
        .and_then(|first| first.with_day(day))
        .expect("day exists next month")
}

/// The ids a matching call returns, for comparison with the entries a test created.
async fn matched_entries(db: &Db, series: &RecurringTransaction) -> Vec<Uuid> {
    series_create::matching_transactions(db, series)
        .await
        .expect("matching runs")
        .into_iter()
        .map(|entry| entry.id)
        .collect()
}

#[tokio::test]
async fn matching_transactions_with_amount_variance_matches_within_range() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    let mut bill = t3b::draft(family());
    bill.merchant_id = Some(common::label("netflix"));
    bill.amount = Decimal::from(100);
    bill.expected_day_of_month = 15;
    bill.last_occurrence_date = months_ago(1);
    bill.next_expected_date = next_month_on(15);
    bill.manual = true;
    bill.expected_amount_min = Some(Decimal::from(80));
    bill.expected_amount_max = Some(Decimal::from(120));
    bill.expected_amount_avg = Some(Decimal::from(100));
    let recurring = t3b::create(db, bill).await;

    // Day 14 is within two days of the 15th; the 150 is outside the variance band.
    let within = depository_entry(
        db,
        next_month_on(14),
        Decimal::from(90),
        "Test Transaction",
        Some(common::label("netflix")),
        Some(common::label("food_and_drink")),
    )
    .await;
    let outside = depository_entry(
        db,
        next_month_on(15),
        Decimal::from(150),
        "Test Transaction",
        Some(common::label("netflix")),
        Some(common::label("food_and_drink")),
    )
    .await;

    let matches = matched_entries(db, &recurring).await;
    assert!(matches.contains(&within.entry));
    assert!(!matches.contains(&outside.entry));
}

#[tokio::test]
async fn matching_transactions_rejects_a_same_day_charge_in_an_off_cycle_month() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    let mut bill = t3b::draft(family());
    bill.merchant_id = None;
    bill.name = Some("Quarterly water bill".to_owned());
    bill.amount = Decimal::from(90);
    bill.anchor_date = Some(date(2026, 5, 15));
    bill.expected_day_of_month = 15;
    bill.last_occurrence_date = date(2026, 5, 15);
    bill.next_expected_date = date(2026, 8, 15);
    let rule = feat_recurring::engine::recurrence_rule::RecurrenceRule {
        frequency: kernel::models::Frequency::Monthly,
        interval: 3,
        day_of_month: Some(15),
        weekday: None,
        weekday_ordinal: None,
        month_of_year: None,
        position: 0,
    }
    .to_row(Uuid::new_v4(), bill.id, stamp());
    let mut recurring = bill.clone();
    series_create::create(
        db,
        t3b::clock(),
        &mut recurring,
        std::slice::from_ref(&rule),
    )
    .await
    .expect("series creates");

    let on_cycle = depository_entry(
        db,
        date(2026, 8, 15),
        Decimal::from(90),
        "Quarterly water bill",
        None,
        None,
    )
    .await;
    let off_cycle = depository_entry(
        db,
        date(2026, 7, 15),
        Decimal::from(90),
        "Quarterly water bill",
        None,
        None,
    )
    .await;

    let matches = matched_entries(db, &recurring).await;
    // Positive control: the on-cycle month's charge still matches.
    assert!(matches.contains(&on_cycle.entry));
    // Same calendar day, off-cycle month: the day window alone would accept it.
    assert!(!matches.contains(&off_cycle.entry));
}

#[tokio::test]
async fn should_be_inactive_has_longer_threshold_for_manual_recurring() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    let mut manual = t3b::draft(family());
    manual.amount = Decimal::from(50);
    manual.expected_day_of_month = 15;
    manual.last_occurrence_date = months_ago(5);
    manual.next_expected_date = common::days_from_now(15);
    manual.manual = true;
    let manual = t3b::create(db, manual).await;

    // A second series on the same identity carries a dedup_scope discriminator.
    let mut auto = t3b::draft(family());
    auto.amount = Decimal::from(60);
    auto.dedup_scope = "60.0".to_owned();
    auto.expected_day_of_month = 15;
    auto.last_occurrence_date = months_ago(3);
    auto.next_expected_date = common::days_from_now(15);
    auto.manual = false;
    let auto = t3b::create(db, auto).await;

    let today = common::today();
    assert!(!series::should_be_inactive(
        &manual,
        &schedule_of(&manual),
        today
    ));
    assert!(series::should_be_inactive(
        &auto,
        &schedule_of(&auto),
        today
    ));
}

#[tokio::test]
async fn update_amount_variance_updates_min_max_avg_correctly() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    let mut bill = t3b::draft(family());
    bill.amount = Decimal::from(100);
    bill.expected_day_of_month = 15;
    bill.last_occurrence_date = common::today();
    bill.next_expected_date = t3b::months_from_now(1);
    bill.manual = true;
    bill.occurrence_count = 1;
    let recurring = t3b::create(db, bill).await;

    let after = series_create::record_occurrence(
        db,
        t3b::clock(),
        recurring.id,
        common::today(),
        Some(Decimal::from(100)),
    )
    .await
    .expect("occurrence records");
    assert_eq!(after.expected_amount_min, Some(Decimal::from(100)));
    assert_eq!(after.expected_amount_max, Some(Decimal::from(100)));
    assert_eq!(after.expected_amount_avg, Some(Decimal::from(100)));

    let after = series_create::record_occurrence(
        db,
        t3b::clock(),
        recurring.id,
        t3b::months_from_now(1),
        Some(Decimal::from(120)),
    )
    .await
    .expect("occurrence records");
    assert_eq!(after.expected_amount_min, Some(Decimal::from(100)));
    assert_eq!(after.expected_amount_max, Some(Decimal::from(120)));
    assert_within(after.expected_amount_avg, Decimal::from(110), "0.01");

    let after = series_create::record_occurrence(
        db,
        t3b::clock(),
        recurring.id,
        t3b::months_from_now(2),
        Some(Decimal::from(90)),
    )
    .await
    .expect("occurrence records");
    assert_eq!(after.expected_amount_min, Some(Decimal::from(90)));
    assert_eq!(after.expected_amount_max, Some(Decimal::from(120)));
    assert_within(after.expected_amount_avg, Decimal::new(10333, 2), "0.01");
}

/// The validation errors of a row, with its foreign keys read from the database as Sure's `valid?` does.
async fn errors_for(db: &Db, row: &RecurringTransaction) -> Vec<series::FieldError> {
    let mut conn = db.acquire().await.expect("connection");
    let links = series_create::load_links(&mut conn, row)
        .await
        .expect("links load");
    validate(row, &links, &[])
}

fn has_error(errors: &[series::FieldError], field: &str, kind: &str) -> bool {
    errors
        .iter()
        .any(|error| error.field == field && error.kind == kind)
}

#[tokio::test]
async fn transfer_is_false_when_destination_account_is_absent() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    let mut spotify = t3b::draft(family());
    spotify.merchant_id = None;
    spotify.name = Some("Spotify".to_owned());
    spotify.amount = Decimal::new(999, 2);
    spotify.expected_day_of_month = 5;
    spotify.last_occurrence_date = common::today();
    spotify.next_expected_date = common::days_from_now(5);
    spotify.manual = true;
    let rt = t3b::create(db, spotify).await;

    assert!(!series::is_transfer(&rt));
}

#[tokio::test]
async fn transfer_is_true_when_destination_account_is_present() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    let mut transfer = t3b::draft(family());
    transfer.merchant_id = None;
    transfer.destination_account_id = Some(common::label("credit_card"));
    transfer.name = Some("Transfer to Credit Card".to_owned());
    transfer.amount = Decimal::from(500);
    transfer.expected_day_of_month = 1;
    transfer.last_occurrence_date = common::today();
    transfer.next_expected_date = t3b::months_from_now(1);
    transfer.manual = true;
    let rt = t3b::create(db, transfer).await;

    assert!(series::is_transfer(&rt));
}

/// A manual transfer row, unsaved, as the validation tests build it.
fn transfer_row(source: Uuid, destination: Option<Uuid>) -> RecurringTransaction {
    let mut row = t3b::draft(family());
    row.merchant_id = None;
    row.account_id = Some(source);
    row.destination_account_id = destination;
    row.name = Some("Transfer".to_owned());
    row.amount = Decimal::from(100);
    row.expected_day_of_month = 1;
    row.last_occurrence_date = common::today();
    row.next_expected_date = t3b::months_from_now(1);
    row.manual = true;
    row
}

#[tokio::test]
async fn validation_rejects_same_source_and_destination_accounts() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    let row = transfer_row(depository(), Some(depository()));

    let errors = errors_for(db, &row).await;

    assert!(has_error(&errors, "destination_account", "same_as_source"));
}

#[tokio::test]
async fn validation_rejects_dangling_source_account_id() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    let row = transfer_row(Uuid::new_v4(), Some(common::label("credit_card")));

    let errors = errors_for(db, &row).await;

    assert!(errors.iter().any(|error| error.field == "account"));
}

#[tokio::test]
async fn validation_rejects_dangling_destination_account_id() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    let row = transfer_row(depository(), Some(Uuid::new_v4()));

    let errors = errors_for(db, &row).await;

    assert!(
        errors
            .iter()
            .any(|error| error.field == "destination_account")
    );
}

#[tokio::test]
async fn validation_rejects_destination_on_different_family() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    let other = t3b::new_family(db, "Other").await;
    let other_account = t3b::new_account(db, other, "Other depository", "Depository").await;
    let row = transfer_row(depository(), Some(other_account));

    let errors = errors_for(db, &row).await;

    assert!(
        errors
            .iter()
            .any(|error| error.field == "destination_account" && error.kind == "family_mismatch")
    );
}

#[tokio::test]
async fn validation_rejects_a_source_account_from_a_different_family() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    let other = t3b::new_family(db, "Other").await;
    let other_account = t3b::new_account(db, other, "Other depository", "Depository").await;
    let mut row = t3b::draft(family());
    row.account_id = Some(other_account);

    let errors = errors_for(db, &row).await;

    assert!(has_error(&errors, "account", "wrong_family"));
}

#[tokio::test]
async fn validation_rejects_a_transfer_whose_endpoints_both_sit_in_another_family() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    let other = t3b::new_family(db, "Other").await;
    let other_source = t3b::new_account(db, other, "Other depository", "Depository").await;
    let other_destination = t3b::new_account(db, other, "Other card", "CreditCard").await;
    let row = transfer_row(other_source, Some(other_destination));

    let errors = errors_for(db, &row).await;

    assert!(has_error(&errors, "account", "wrong_family"));
    assert!(has_error(&errors, "destination_account", "wrong_family"));
}

/// Sure's `create_from_transfer(transfer)` for a transfer `plain_transfer` wrote.
async fn series_from_transfer(db: &Db, transfer: Uuid) -> RecurringTransaction {
    series_create::create_from_transfer(db, t3b::clock(), transfer)
        .await
        .expect("series creates")
}

/// `RecurringTransaction.transfer_series_for(transfer)`, as the id of the series it finds.
async fn transfer_series_id(db: &Db, transfer: Uuid) -> Option<Uuid> {
    series_create::transfer_series_in_db(db, transfer)
        .await
        .expect("lookup runs")
        .map(|row| row.id)
}

/// A Transfer pair of 2000 between two accounts on `date`, as the Ruby `build_transfer_between`.
async fn transfer_between(db: &Db, from: Uuid, to: Uuid, date: NaiveDate) -> Uuid {
    t3b::plain_transfer(db, from, to, date, Decimal::from(2000)).await
}

fn card() -> Uuid {
    common::label("credit_card")
}

#[tokio::test]
async fn create_from_transfer_builds_a_recurring_transfer_with_both_endpoints() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    t3b::clear_family(db, family()).await;
    let transfer = t3b::plain_transfer(
        db,
        depository(),
        card(),
        common::days_ago(5),
        Decimal::from(250),
    )
    .await;

    let rt = series_from_transfer(db, transfer).await;

    assert!(series::is_transfer(&rt));
    assert_eq!(rt.account_id, Some(depository()));
    assert_eq!(rt.destination_account_id, Some(card()));
    assert_eq!(rt.amount, Decimal::from(250));
    assert_eq!(rt.currency, "USD");
    assert_eq!(rt.expected_day_of_month, common::days_ago(5).day() as i32);
    assert!(rt.manual);
    assert_eq!(rt.status, RecurringStatus::Active);
}

#[tokio::test]
async fn create_from_transfer_keeps_same_amount_series_between_the_same_accounts_apart_by_day() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    t3b::clear_family(db, family()).await;
    let first = transfer_between(db, depository(), card(), date(2026, 1, 1)).await;
    let second = transfer_between(db, depository(), card(), date(2026, 1, 28)).await;
    let repeat = transfer_between(db, depository(), card(), date(2026, 2, 28)).await;

    series_from_transfer(db, first).await;
    let day28 = series_from_transfer(db, second).await;

    let days: Vec<i32> = sqlx::query_scalar(
        "SELECT expected_day_of_month FROM recurring_transactions \
         WHERE family_id = $1 AND destination_account_id = $2 ORDER BY expected_day_of_month",
    )
    .bind(family())
    .bind(card())
    .fetch_all(db)
    .await
    .expect("days load");
    assert_eq!(days, vec![1, 28]);
    assert_eq!(transfer_series_id(db, repeat).await, Some(day28.id));
    assert!(matches!(
        series_create::create_from_transfer(db, t3b::clock(), repeat).await,
        Err(SeriesError::RecordNotUnique)
    ));
}

/// Sure's `FrequencyPreset.apply(series, preset: "weekly", weekday:)` followed by `save!`.
async fn make_weekly(db: &Db, series: &RecurringTransaction, weekday: i32) -> RecurringTransaction {
    let mut conn = db.acquire().await.expect("connection");
    let stored = series_create::load_rules(&mut conn, series.id)
        .await
        .expect("rules load");
    drop(conn);
    let persisted = Cadence::from_row(series, &stored);
    let mut cadence = persisted.clone();
    let input = PresetInput {
        preset: "weekly",
        weekday: Some(weekday),
        ..PresetInput::default()
    };
    let env = ApplyEnv {
        next_due_date: series.next_expected_date,
        is_settled: &|_| false,
    };
    let changed = frequency_preset::apply(&mut cadence, Some(&persisted), &input, &env)
        .expect("preset applies");
    assert!(changed, "the cadence was rewritten");

    let mut row = series.clone();
    row.anchor_date = cadence.anchor_date;
    row.weekend_adjust = cadence.weekend_adjust;
    row.end_mode = cadence.end_mode;
    row.end_on = cadence.end_on;
    row.end_after_count = cadence.end_after_count;
    let rules: Vec<kernel::models::RecurrenceRule> = cadence
        .rules
        .iter()
        .map(|rule| rule.to_row(Uuid::new_v4(), series.id, stamp()))
        .collect();
    series_create::save(db, t3b::clock(), series, &mut row, Some(&rules))
        .await
        .expect("series saves");
    row
}

#[tokio::test]
async fn transfer_series_for_finds_a_series_edited_to_a_non_monthly_cadence() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    t3b::clear_family(db, family()).await;
    let first = transfer_between(db, depository(), card(), date(2026, 1, 5)).await;
    let series = series_from_transfer(db, first).await;
    let weekday = date(2026, 1, 5).weekday().num_days_from_sunday() as i32;
    make_weekly(db, &series, weekday).await;

    let later_week = transfer_between(db, depository(), card(), date(2026, 1, 19)).await;

    assert_eq!(transfer_series_id(db, later_week).await, Some(series.id));
}

#[tokio::test]
async fn editing_the_day_of_a_recurring_transfer_keeps_its_dedup_scope_in_step() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    t3b::clear_family(db, family()).await;
    let first = transfer_between(db, depository(), card(), date(2026, 1, 1)).await;
    let series = series_from_transfer(db, first).await;

    t3b::update(db, series.id, |row| row.expected_day_of_month = 28).await;

    assert_eq!(t3b::reload(db, series.id).await.dedup_scope, "day-28");
    let feb = transfer_between(db, depository(), card(), date(2026, 2, 1)).await;
    series_from_transfer(db, feb).await;
}

#[tokio::test]
async fn editing_a_recurring_transfer_onto_the_day_of_another_series_is_invalid() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    t3b::clear_family(db, family()).await;
    let on28 = transfer_between(db, depository(), card(), date(2026, 1, 28)).await;
    series_from_transfer(db, on28).await;
    let on1 = transfer_between(db, depository(), card(), date(2026, 1, 1)).await;
    let series = series_from_transfer(db, on1).await;

    let edited = series_create::update(db, t3b::clock(), series.id, |row| {
        row.expected_day_of_month = 28;
    })
    .await;

    assert!(matches!(
        edited,
        Err(SeriesError::Invalid(ref errors))
            if errors.iter().any(|error| error.field == "expected_day_of_month")
    ));
    let stored = t3b::reload(db, series.id).await;
    assert_eq!(stored.expected_day_of_month, 1);
    assert_eq!(stored.dedup_scope, "day-1");
}

#[tokio::test]
async fn transfer_series_for_finds_a_day_31_series_for_the_last_day_of_a_short_month() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    t3b::clear_family(db, family()).await;
    let jan31 = transfer_between(db, depository(), card(), date(2026, 1, 31)).await;
    let series = series_from_transfer(db, jan31).await;

    let feb28 = transfer_between(db, depository(), card(), date(2026, 2, 28)).await;
    assert_eq!(transfer_series_id(db, feb28).await, Some(series.id));
    let feb25 = transfer_between(db, depository(), card(), date(2026, 2, 25)).await;
    assert_eq!(transfer_series_id(db, feb25).await, None);
}

#[tokio::test]
async fn transfer_series_for_keeps_a_day_28_transfer_apart_from_a_day_31_series_when_a_day_28_series_exists()
 {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    t3b::clear_family(db, family()).await;
    let jan31 = transfer_between(db, depository(), card(), date(2026, 1, 31)).await;
    series_from_transfer(db, jan31).await;
    let jan28 = transfer_between(db, depository(), card(), date(2026, 1, 28)).await;
    let day28 = series_from_transfer(db, jan28).await;

    let feb28 = transfer_between(db, depository(), card(), date(2026, 2, 28)).await;
    assert_eq!(transfer_series_id(db, feb28).await, Some(day28.id));
}

#[tokio::test]
async fn transfer_series_for_finds_a_series_for_a_transfer_posted_within_the_posting_tolerance() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    t3b::clear_family(db, family()).await;
    let july = transfer_between(db, depository(), card(), date(2026, 7, 1)).await;
    let series = series_from_transfer(db, july).await;

    // August 1 is a Saturday, so the payment lands on Monday the 3rd.
    let monday = transfer_between(db, depository(), card(), date(2026, 8, 3)).await;
    assert_eq!(transfer_series_id(db, monday).await, Some(series.id));
    let tuesday = transfer_between(db, depository(), card(), date(2026, 8, 4)).await;
    assert_eq!(transfer_series_id(db, tuesday).await, None);
}

#[tokio::test]
async fn transfer_series_for_prefers_the_series_whose_day_the_transfer_is_on() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    t3b::clear_family(db, family()).await;
    let jul1 = transfer_between(db, depository(), card(), date(2026, 7, 1)).await;
    series_from_transfer(db, jul1).await;
    let jul3 = transfer_between(db, depository(), card(), date(2026, 7, 3)).await;
    let day3 = series_from_transfer(db, jul3).await;

    let aug3 = transfer_between(db, depository(), card(), date(2026, 8, 3)).await;
    assert_eq!(transfer_series_id(db, aug3).await, Some(day3.id));
}

#[tokio::test]
async fn transfer_series_for_ignores_a_monthly_series_whose_schedule_skips_the_date() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    t3b::clear_family(db, family()).await;
    let jan31 = transfer_between(db, depository(), card(), date(2026, 1, 31)).await;
    let series = series_from_transfer(db, jan31).await;
    let series = t3b::update(db, series.id, |row| {
        row.weekend_adjust = kernel::models::WeekendAdjust::Skip;
    })
    .await;
    let saturday = date(2026, 2, 28);

    assert!(
        !schedule_of(&series)
            .matches_day(saturday)
            .expect("schedule runs")
    );
    let feb28 = transfer_between(db, depository(), card(), saturday).await;
    assert_eq!(transfer_series_id(db, feb28).await, None);
}

#[tokio::test]
async fn an_exact_day_beats_a_clamped_day_when_both_are_equally_close() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    t3b::clear_family(db, family()).await;
    let jan31 = transfer_between(db, depository(), card(), date(2026, 1, 31)).await;
    let day31 = series_from_transfer(db, jan31).await;
    let jan28 = transfer_between(db, depository(), card(), date(2026, 1, 28)).await;
    let day28 = series_from_transfer(db, jan28).await;

    // Ids decide ties otherwise: give the day-28 series the losing one.
    for (series, id) in [
        (&day31, "00000000-0000-4000-8000-000000000031"),
        (&day28, "ffffffff-ffff-4fff-8fff-ffffffffff28"),
    ] {
        sqlx::query("DELETE FROM recurring_occurrences WHERE recurring_transaction_id = $1")
            .bind(series.id)
            .execute(db)
            .await
            .expect("occurrences delete");
        sqlx::query("UPDATE recurring_transactions SET id = $2 WHERE id = $1")
            .bind(series.id)
            .bind(Uuid::parse_str(id).expect("fixed id parses"))
            .execute(db)
            .await
            .expect("id sets");
    }

    let feb28 = transfer_between(db, depository(), card(), date(2026, 2, 28)).await;
    assert_eq!(
        transfer_series_id(db, feb28).await,
        Some(Uuid::parse_str("ffffffff-ffff-4fff-8fff-ffffffffff28").expect("parses"))
    );
}

#[tokio::test]
async fn transfer_series_for_measures_the_day_across_the_month_boundary() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    t3b::clear_family(db, family()).await;
    let jan31 = transfer_between(db, depository(), card(), date(2026, 1, 31)).await;
    let day31 = series_from_transfer(db, jan31).await;
    let jan3 = transfer_between(db, depository(), card(), date(2026, 1, 3)).await;
    series_from_transfer(db, jan3).await;

    // May 1 is one day from the day-31 series' April 30 occurrence, two from day 3.
    let may1 = transfer_between(db, depository(), card(), date(2026, 5, 1)).await;
    assert_eq!(transfer_series_id(db, may1).await, Some(day31.id));
}

#[tokio::test]
async fn projected_entry_exposes_source_and_destination_on_a_recurring_transfer() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    let mut transfer = transfer_row(depository(), Some(card()));
    transfer.amount = Decimal::from(500);
    transfer.expected_day_of_month = 15;
    transfer.next_expected_date = common::days_from_now(15);
    let rt = t3b::create(db, transfer).await;

    let projected =
        series::projected_entry(&rt, common::today()).expect("the next charge projects");
    assert!(projected.transfer);
    assert_eq!(rt.account_id, Some(depository()));
    assert_eq!(rt.destination_account_id, Some(card()));
    assert_eq!(projected.amount, Decimal::from(500));
    assert_eq!(projected.currency, "USD");
}

/// `assert_in_delta`: the value is within `delta` of `expected`.
fn assert_within(actual: Option<Decimal>, expected: Decimal, delta: &str) {
    let actual = actual.expect("average is set");
    let delta: Decimal = delta.parse().expect("delta parses");
    assert!(
        (actual - expected).abs() <= delta,
        "{actual} is not within {delta} of {expected}"
    );
}

/// Sure's `create_rent`: an active manual series on the depository, due on the 1st.
async fn create_rent(db: &Db, amount: i64, name: &str) -> RecurringTransaction {
    let mut row = t3b::draft(family());
    row.merchant_id = None;
    row.name = Some(name.to_owned());
    row.amount = Decimal::from(amount);
    row.expected_day_of_month = 1;
    row.last_occurrence_date = common::today();
    row.next_expected_date = t3b::months_from_now(1);
    row.manual = true;
    t3b::create(db, row).await
}

async fn price_changes(db: &Db, series: Uuid) -> Vec<RecurringPriceChange> {
    sqlx::query_as(
        "SELECT * FROM recurring_price_changes WHERE recurring_transaction_id = $1 \
         ORDER BY effective_on, id",
    )
    .bind(series)
    .fetch_all(db)
    .await
    .expect("price changes load")
}

/// The earliest open (scheduled) occurrence of a series.
async fn oldest_open_due(db: &Db, series: Uuid) -> Option<NaiveDate> {
    sqlx::query_scalar(
        "SELECT MIN(due_on) FROM recurring_occurrences \
         WHERE recurring_transaction_id = $1 AND status = 'scheduled'",
    )
    .bind(series)
    .fetch_one(db)
    .await
    .expect("open due loads")
}

/// `next_due_date`, with the open occurrence read from the database.
async fn next_due(db: &Db, series: &RecurringTransaction, today: NaiveDate) -> NaiveDate {
    let open = oldest_open_due(db, series.id).await;
    series::next_due_date(series, open, &schedule_of(series), today).expect("next due runs")
}

/// Sure's `stale_hint_series`: a manual subscription last paid 45 days ago, whose stored next date is
/// that same stale day.
async fn stale_hint_series(db: &Db) -> RecurringTransaction {
    let stale = common::days_ago(45);
    let mut row = t3b::draft(family());
    row.merchant_id = None;
    row.name = Some(format!("Gym {stale}"));
    row.account_id = Some(depository());
    row.amount = Decimal::from(60);
    row.bill_type = BillType::Subscription;
    row.manual = true;
    row.dedup_scope = format!("gym-{stale}");
    row.expected_day_of_month = stale.day() as i32;
    row.last_occurrence_date = stale
        .checked_sub_months(Months::new(1))
        .expect("month in range");
    row.next_expected_date = stale;
    t3b::create(db, row).await
}

/// Replaces a series' occurrences with one scheduled occurrence on `due`.
async fn only_occurrence(db: &Db, series: &RecurringTransaction, due: NaiveDate) {
    sqlx::query("DELETE FROM recurring_occurrences WHERE recurring_transaction_id = $1")
        .bind(series.id)
        .execute(db)
        .await
        .expect("occurrences delete");
    sqlx::query(
        "INSERT INTO recurring_occurrences \
           (id, created_at, currency, due_on, expected_amount, family_id, original_due_on, \
            recurring_transaction_id, status, updated_at) \
         VALUES ($1, $2, 'USD', $3, 60, $4, $3, $5, 'scheduled', $2)",
    )
    .bind(Uuid::new_v4())
    .bind(chrono::Utc::now().naive_utc())
    .bind(due)
    .bind(series.family_id)
    .bind(series.id)
    .execute(db)
    .await
    .expect("occurrence inserts");
}

#[test]
fn next_due_date_corrects_a_stored_date_that_skipped_this_months_occurrence() {
    let today = date(2026, 8, 13);
    let mut recurring = t3b::draft(family());
    recurring.expected_day_of_month = 29;
    recurring.last_occurrence_date = date(2026, 8, 6);
    recurring.next_expected_date = date(2026, 9, 29);

    let due = series::next_due_date(&recurring, None, &schedule_of(&recurring), today)
        .expect("next due runs");

    assert_eq!(due, date(2026, 8, 29));
    assert!(!series::is_overdue(due, today));
}

#[test]
fn next_due_date_leaves_a_correct_stored_date_alone() {
    let today = date(2026, 8, 13);
    let mut recurring = t3b::draft(family());
    recurring.expected_day_of_month = 21;
    recurring.last_occurrence_date = date(2026, 7, 21);
    recurring.next_expected_date = date(2026, 8, 21);

    let due = series::next_due_date(&recurring, None, &schedule_of(&recurring), today)
        .expect("next due runs");

    assert_eq!(due, date(2026, 8, 21));
}

#[test]
fn next_due_date_does_not_advance_an_overdue_bill_past_its_due_date() {
    let today = date(2026, 8, 13);
    let mut recurring = t3b::draft(family());
    recurring.expected_day_of_month = 5;
    recurring.last_occurrence_date = date(2026, 7, 5);
    recurring.next_expected_date = date(2026, 8, 5);

    let due = series::next_due_date(&recurring, None, &schedule_of(&recurring), today)
        .expect("next due runs");

    assert_eq!(due, date(2026, 8, 5));
    assert!(series::is_overdue(due, today));
}

#[tokio::test]
async fn bills_scope_keeps_expenses_and_drops_income_transfers_and_paused_rows() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    let family = family();
    t3b::clear_family(db, family).await;
    let mut rent = t3b::draft(family);
    rent.merchant_id = None;
    rent.name = Some("Rent".to_owned());
    rent.amount = Decimal::from(1200);
    let expense = t3b::create(db, rent).await;
    let mut paycheck = t3b::draft(family);
    paycheck.merchant_id = None;
    paycheck.name = Some("Paycheck".to_owned());
    paycheck.amount = Decimal::from(-2000);
    t3b::create(db, paycheck).await;
    let mut paused = t3b::draft(family);
    paused.merchant_id = None;
    paused.name = Some("Paused".to_owned());
    paused.amount = Decimal::from(40);
    paused.status = RecurringStatus::Paused;
    t3b::create(db, paused).await;
    let mut card_payment = t3b::draft(family);
    card_payment.merchant_id = None;
    card_payment.name = Some("Card payment".to_owned());
    card_payment.amount = Decimal::from(500);
    card_payment.destination_account_id = Some(card());
    t3b::create(db, card_payment).await;

    let bills: Vec<Uuid> = series::scopes::bills(db, family)
        .await
        .expect("bills load")
        .into_iter()
        .map(|row| row.id)
        .collect();
    assert_eq!(bills, vec![expense.id]);
}

#[tokio::test]
async fn display_name_prefers_the_merchant_over_the_free_text_name() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    let netflix = common::label("netflix");
    let merchant_name: String = sqlx::query_scalar("SELECT name FROM merchants WHERE id = $1")
        .bind(netflix)
        .fetch_one(db)
        .await
        .expect("merchant loads");
    let mut by_merchant = t3b::draft(family());
    by_merchant.merchant_id = Some(netflix);
    by_merchant.name = None;
    assert_eq!(
        series::display_name(&by_merchant, Some(&merchant_name)),
        Some(merchant_name.as_str())
    );

    let mut by_name = t3b::draft(family());
    by_name.merchant_id = None;
    by_name.name = Some("Rent".to_owned());
    assert_eq!(series::display_name(&by_name, None), Some("Rent"));
}

// next_expected_date only advances when a bank entry matches during sync, so a bill settled through
// mark_paid, a manual payment or the assistant froze it in the past forever. next_due_date must not
// report a fully paid bill as long overdue.
#[tokio::test]
async fn a_settled_bill_looks_ahead_to_its_next_open_cycle_not_at_a_stale_hint() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    t3b::clear_family(db, family()).await;
    let series = stale_hint_series(db).await;
    let today = common::today();

    for occurrence in t3b::occurrences(db, series.id).await {
        if occurrence.due_on <= today {
            Allocator::new(family(), occurrence.id, t3b::clock())
                .mark_paid(db, None)
                .await
                .expect("occurrence marks paid");
        }
    }
    let series = t3b::reload(db, series.id).await;

    let due = next_due(db, &series, today).await;
    assert!(
        due > today,
        "every owed cycle is paid, so nothing is due in the past"
    );
    assert!(!series::is_overdue(due, today));
    assert_eq!(series::cycles_overdue(due, &schedule_of(&series), today), 0);
}

#[tokio::test]
async fn an_unpaid_past_cycle_is_still_overdue() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    t3b::clear_family(db, family()).await;
    let series = stale_hint_series(db).await;
    let today = common::today();

    let due = next_due(db, &series, today).await;

    assert!(
        series::is_overdue(due, today),
        "the oldest unpaid cycle is what makes a bill late"
    );
    assert_eq!(Some(due), oldest_open_due(db, series.id).await);
}

// "Whole cycles" is meant literally: a bill a single day late has not missed a cycle.
#[tokio::test]
async fn cycles_overdue_counts_only_whole_cycles_elapsed() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    t3b::clear_family(db, family()).await;
    let series = stale_hint_series(db).await;
    let today = common::today();
    let due = common::days_ago(1);
    only_occurrence(db, &series, due).await;
    let series = t3b::reload(db, series.id).await;

    assert!(series::is_overdue(
        next_due(db, &series, today).await,
        today
    ));
    assert_eq!(
        series::cycles_overdue(due, &schedule_of(&series), today),
        0,
        "one day late is not one cycle missed"
    );
}

#[tokio::test]
async fn renaming_a_legacy_bill_without_a_stored_detected_name_keeps_its_original_name_for_matching()
 {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    let mut legacy = t3b::draft(family());
    legacy.merchant_id = None;
    legacy.name = Some("LEGACY CO".to_owned());
    legacy.amount = Decimal::from(5);
    legacy.expected_day_of_month = 5;
    legacy.last_occurrence_date = common::today();
    legacy.next_expected_date = t3b::months_from_now(1);
    legacy.occurrence_count = 3;
    legacy.bill_type = BillType::Bill;
    legacy.manual = false;
    let bill = t3b::create(db, legacy).await;

    let bill = t3b::update(db, bill.id, |row| {
        row.name = Some("Renamed Legacy".to_owned())
    })
    .await;

    assert_eq!(series::matcher_name(&bill), Some("LEGACY CO"));
}

#[tokio::test]
async fn amount_on_reads_the_price_in_force_on_a_date_from_the_price_history() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    let mut rent = t3b::draft(family());
    rent.merchant_id = None;
    rent.name = Some("Rent".to_owned());
    rent.amount = Decimal::from(1400);
    rent.expected_day_of_month = 1;
    rent.last_occurrence_date = common::today();
    rent.next_expected_date = t3b::months_from_now(1);
    rent.manual = true;
    let series = t3b::create(db, rent).await;
    t3b::price_change(
        db,
        &series,
        months_ago(6),
        Decimal::from(1100),
        Decimal::from(1200),
        PriceChangeSource::User,
    )
    .await;
    t3b::price_change(
        db,
        &series,
        months_ago(2),
        Decimal::from(1200),
        Decimal::from(1400),
        PriceChangeSource::User,
    )
    .await;
    let changes = price_changes(db, series.id).await;

    assert_eq!(
        series::amount_on(&series, &changes, months_ago(12)),
        Decimal::from(1100)
    );
    assert_eq!(
        series::amount_on(&series, &changes, months_ago(3)),
        Decimal::from(1200)
    );
    assert_eq!(
        series::amount_on(&series, &changes, months_ago(2)),
        Decimal::from(1400)
    );
    assert_eq!(
        series::amount_on(&series, &changes, common::today()),
        Decimal::from(1400)
    );
    let rules = no_rules();
    assert_eq!(
        series::monthly_equivalent_amount(
            series::amount_on(&series, &changes, months_ago(3)),
            series::one_off(&series, &rules),
            &schedule_of(&series)
        ),
        Decimal::from(1200)
    );
}

#[tokio::test]
async fn editing_the_amount_records_the_change_from_today_so_the_old_price_stays_in_history() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    let rent = create_rent(db, 1200, "Rent").await;

    let rent = t3b::update(db, rent.id, |row| row.amount = Decimal::from(1400)).await;

    let changes = price_changes(db, rent.id).await;
    assert_eq!(changes.len(), 1);
    let change = &changes[0];
    assert_eq!(change.effective_on, common::today());
    assert_eq!(change.previous_amount, Decimal::from(1200));
    assert_eq!(change.new_amount, Decimal::from(1400));
    assert_eq!(change.currency, "USD");
    assert_eq!(change.source, PriceChangeSource::User);
    assert_eq!(
        series::amount_on(&rent, &changes, common::days_ago(1)),
        Decimal::from(1200)
    );
    assert_eq!(
        series::amount_on(&rent, &changes, common::today()),
        Decimal::from(1400)
    );
}

#[tokio::test]
async fn a_second_edit_on_the_same_day_moves_that_days_change_and_undoing_it_removes_the_change() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    let rent = create_rent(db, 1200, "Rent").await;

    t3b::update(db, rent.id, |row| row.amount = Decimal::from(1300)).await;
    t3b::update(db, rent.id, |row| row.amount = Decimal::from(1400)).await;
    let changes = price_changes(db, rent.id).await;
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].previous_amount, Decimal::from(1200));
    assert_eq!(changes[0].new_amount, Decimal::from(1400));

    t3b::update(db, rent.id, |row| row.amount = Decimal::from(1200)).await;
    assert!(price_changes(db, rent.id).await.is_empty());
}

#[tokio::test]
async fn an_edit_on_the_day_of_a_detected_change_takes_that_change_over() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    let rent = create_rent(db, 1200, "Rent").await;
    t3b::price_change(
        db,
        &rent,
        common::today(),
        Decimal::from(1200),
        Decimal::from(1300),
        PriceChangeSource::Detected,
    )
    .await;
    t3b::update(db, rent.id, |row| row.amount = Decimal::from(1300)).await;
    t3b::update(db, rent.id, |row| row.amount = Decimal::from(1400)).await;

    let tomorrow = common::days_from_now(1);
    let after = t3b::update_at(db, t3b::clock_on(tomorrow), rent.id, |row| {
        row.amount = Decimal::from(1300);
    })
    .await;

    let changes = price_changes(db, rent.id).await;
    let today_change = changes
        .iter()
        .find(|change| change.effective_on == common::today())
        .expect("today's change exists");
    assert_eq!(today_change.previous_amount, Decimal::from(1200));
    assert_eq!(today_change.new_amount, Decimal::from(1400));
    assert_eq!(today_change.source, PriceChangeSource::User);
    assert_eq!(
        series::amount_on(&after, &changes, common::today()),
        Decimal::from(1400)
    );
    assert_eq!(
        series::amount_on(&after, &changes, tomorrow),
        Decimal::from(1300)
    );
}

#[tokio::test]
async fn an_amount_the_price_history_already_reached_records_nothing_more() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    let rent = create_rent(db, 1200, "Rent").await;
    t3b::price_change(
        db,
        &rent,
        common::days_ago(7),
        Decimal::from(1200),
        Decimal::from(1400),
        PriceChangeSource::Detected,
    )
    .await;

    t3b::update(db, rent.id, |row| row.amount = Decimal::from(1400)).await;

    assert_eq!(price_changes(db, rent.id).await.len(), 1);
}

#[tokio::test]
async fn a_change_of_currency_sign_or_a_suggestions_amount_is_not_a_price_change() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    let rent = create_rent(db, 1200, "Rent").await;
    t3b::update(db, rent.id, |row| {
        row.amount = Decimal::from(1000);
        row.currency = "EUR".to_owned();
    })
    .await;
    let suggestion = create_rent(db, 50, "Gym").await;
    t3b::update(db, suggestion.id, |row| {
        row.status = RecurringStatus::Suggested;
    })
    .await;
    t3b::update(db, suggestion.id, |row| row.amount = Decimal::from(60)).await;
    let income = create_rent(db, -2000, "Salary").await;
    t3b::update(db, income.id, |row| {
        row.bill_type = BillType::Income;
        row.amount = Decimal::from(-2200);
    })
    .await;

    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM recurring_price_changes WHERE recurring_transaction_id = ANY($1)",
    )
    .bind(vec![rent.id, suggestion.id, income.id])
    .fetch_one(db)
    .await
    .expect("count runs");
    assert_eq!(count, 0);
}

#[tokio::test]
async fn obligations_keeps_expenses_and_payments_into_the_given_debt_types_whatever_the_status() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    let family = family();
    t3b::clear_family(db, family).await;
    let mut rent = t3b::draft(family);
    rent.merchant_id = None;
    rent.name = Some("Rent".to_owned());
    rent.status = RecurringStatus::Paused;
    let expense = t3b::create(db, rent).await;
    let into_loan = create_transfer_series(db, "Mortgage", common::label("loan")).await;
    let into_card = create_transfer_series(db, "Card payment", card()).await;

    let loan_only: Vec<Uuid> = series::scopes::obligations(db, family, &["Loan"])
        .await
        .expect("obligations load")
        .into_iter()
        .map(|row| row.id)
        .collect();
    assert!(loan_only.contains(&expense.id));
    assert!(loan_only.contains(&into_loan.id));
    assert!(!loan_only.contains(&into_card.id));

    let both: Vec<Uuid> = series::scopes::obligations(db, family, &["CreditCard", "Loan"])
        .await
        .expect("obligations load")
        .into_iter()
        .map(|row| row.id)
        .collect();
    assert!(both.contains(&into_card.id));
}

/// Sure's `create_transfer_series`: a manual monthly transfer from the depository to `destination`.
async fn create_transfer_series(db: &Db, name: &str, destination: Uuid) -> RecurringTransaction {
    let mut row = t3b::draft(family());
    row.merchant_id = None;
    row.name = Some(name.to_owned());
    row.destination_account_id = Some(destination);
    row.amount = Decimal::from(100);
    row.expected_day_of_month = 5;
    row.last_occurrence_date = common::today();
    row.next_expected_date = common::days_from_now(5);
    row.manual = true;
    t3b::create(db, row).await
}

#[tokio::test]
async fn covering_ignores_a_reference_only_bills_name_and_finds_it_by_the_reference_in_the_note() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    let c = setup_covering_family(db).await;
    let declared = covering_row(db, &c, |row| {
        row.name = Some("Netflix".to_owned());
        row.amount = Decimal::from(50);
    })
    .await;
    let declared = t3b::update(db, declared.id, |row| {
        set_bank_reference(row, "NFX 123");
        set_reference_only(row, true);
    })
    .await;
    let bare = covering_entry(db, &c, Decimal::from(50), "Netflix", None).await;
    let referenced = covering_entry(db, &c, Decimal::from(50), "something else", None).await;
    t3b::set_notes(db, referenced, "NFX 123 monthly").await;

    assert_eq!(covered_by(db, bare).await, None);
    assert_eq!(covered_by(db, referenced).await, Some(declared.id));
}

#[tokio::test]
async fn covering_finds_a_reference_only_bill_by_its_note_whatever_the_payments_amount() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    let c = setup_covering_family(db).await;
    let declared = covering_row(db, &c, |row| {
        row.name = Some("Netflix".to_owned());
        row.amount = Decimal::from(80);
    })
    .await;
    let declared = t3b::update(db, declared.id, |row| {
        set_bank_reference(row, "NFX 123");
        set_reference_only(row, true);
    })
    .await;
    let entry = covering_entry(db, &c, Decimal::from(240), "something else", None).await;
    t3b::set_notes(db, entry, "NFX 123 quarterly").await;

    assert_eq!(covered_by(db, entry).await, Some(declared.id));
}

#[tokio::test]
async fn covering_never_matches_a_refund_of_the_opposite_sign_to_a_reference_only_bill() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    let c = setup_covering_family(db).await;
    let declared = covering_row(db, &c, |row| {
        row.name = Some("Netflix".to_owned());
        row.amount = Decimal::from(80);
    })
    .await;
    t3b::update(db, declared.id, |row| {
        set_bank_reference(row, "NFX 123");
        set_reference_only(row, true);
    })
    .await;
    let refund = covering_entry(db, &c, Decimal::from(-240), "refund", None).await;
    t3b::set_notes(db, refund, "NFX 123 refund").await;

    assert_eq!(covered_by(db, refund).await, None);
}

#[tokio::test]
async fn covering_finds_a_referenced_bill_by_the_note_whatever_the_amount_unless_another_merchant_is_bound()
 {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    let c = setup_covering_family(db).await;
    let declared = covering_row(db, &c, |row| {
        row.name = Some("Netflix".to_owned());
        row.amount = Decimal::from(80);
    })
    .await;
    t3b::update(db, declared.id, |row| set_bank_reference(row, "NFX 123")).await;
    let entry = covering_entry(db, &c, Decimal::from(240), "something else", None).await;
    t3b::set_notes(db, entry, "NFX 123 quarterly").await;
    assert_eq!(covered_by(db, entry).await, Some(declared.id));

    let bound = covering_row(db, &c, |row| {
        row.name = Some("Other".to_owned());
        row.amount = Decimal::from(80);
        row.merchant_id = Some(c.merchant);
        row.dedup_scope = "bound".to_owned();
    })
    .await;
    t3b::update(db, bound.id, |row| set_bank_reference(row, "BND 555")).await;
    let else_merchant = t3b::new_merchant(db, c.family, "Else").await;
    let foreign = covering_entry(db, &c, Decimal::from(240), "x", Some(else_merchant)).await;
    t3b::set_notes(db, foreign, "BND 555").await;

    assert_eq!(covered_by(db, foreign).await, None);
}

#[tokio::test]
async fn create_from_transfer_name_reflects_transfer_name_payment_vs_transfer_based_on_destination()
{
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    t3b::clear_family(db, family()).await;
    let transfer = t3b::plain_transfer(
        db,
        depository(),
        card(),
        common::days_ago(5),
        Decimal::from(100),
    )
    .await;

    let rt = series_from_transfer(db, transfer).await;

    let card_name: String = sqlx::query_scalar("SELECT name FROM accounts WHERE id = $1")
        .bind(card())
        .fetch_one(db)
        .await
        .expect("card loads");
    assert_eq!(rt.name, Some(format!("Payment to {card_name}")));
}

#[tokio::test]
async fn create_from_transfer_stores_source_side_currency_on_multi_currency_transfers() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    t3b::clear_family(db, family()).await;
    let eur = t3b::new_account_in(db, family(), "EUR cash", "EUR").await;
    let outflow = t3b::Leg::new(
        depository(),
        common::days_ago(5),
        Decimal::from(100),
        "FX transfer",
    );
    let inflow = t3b::Leg {
        currency: "EUR",
        ..t3b::Leg::new(eur, common::days_ago(5), Decimal::from(-92), "FX transfer")
    };
    let transfer = t3b::add_transfer(db, &outflow, &inflow, "pending").await;

    let rt = series_from_transfer(db, transfer).await;

    assert_eq!(rt.currency, "USD", "stores source-side currency");
    assert_eq!(rt.amount, Decimal::from(100), "stores source-side amount");
}

#[tokio::test]
async fn matching_transactions_finds_the_transfer_pair_regardless_of_occurrence_name() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    let mut transfer = transfer_row(depository(), Some(card()));
    transfer.name = Some("Transfer to CC".to_owned());
    transfer.amount = Decimal::from(250);
    transfer.expected_day_of_month = 5;
    let rt = t3b::create(db, transfer).await;

    let day = t3b::month_ago_on(0, 5);
    let outflow = t3b::Leg {
        kind: "funds_movement",
        ..t3b::Leg::new(
            depository(),
            day,
            Decimal::from(250),
            "an importer's wording",
        )
    };
    let inflow = t3b::Leg {
        kind: "funds_movement",
        ..t3b::Leg::new(card(), day, Decimal::from(-250), "an importer's wording")
    };
    let transfer = t3b::add_transfer(db, &outflow, &inflow, "pending").await;
    let (outflow_ids, _) = t3b::transfer_legs(db, transfer).await;

    assert!(matched_entries(db, &rt).await.contains(&outflow_ids.entry));
}

#[tokio::test]
async fn unique_partial_index_still_de_duplicates_non_transfer_recurring_rows_after_destination_widening()
 {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    t3b::clear_family(db, family()).await;
    let mut base = t3b::draft(family());
    base.amount = Decimal::new(1599, 2);
    base.expected_day_of_month = 5;
    base.last_occurrence_date = common::today();
    base.next_expected_date = t3b::months_from_now(1);
    base.manual = false;
    base.occurrence_count = 3;
    let mut first = base.clone();
    series_create::create(db, t3b::clock(), &mut first, &[])
        .await
        .expect("first series creates");

    let mut second = base;
    second.id = Uuid::new_v4();
    assert!(matches!(
        series_create::create(db, t3b::clock(), &mut second, &[]).await,
        Err(SeriesError::RecordNotUnique)
    ));
}

/// The price and amount helpers above read the no-rules case of a series (the implicit monthly cadence).
fn no_rules() -> Vec<kernel::models::RecurrenceRule> {
    Vec::new()
}

// ---------------------------------------------------------------------------------------------
// Tests that need the Identifier, the Cleaner or Account's destroy path, as ignored stubs.
// ---------------------------------------------------------------------------------------------

#[test]
#[ignore = "needs the Identifier (identify_patterns_for), later task"]
fn identifier_skips_transfer_kind_transactions() {}

#[test]
#[ignore = "needs the Identifier (identify_patterns_for), later task"]
fn identifier_creates_a_pattern_from_expense_halves_while_ignoring_co_resident_transfer_halves() {}

#[test]
#[ignore = "needs the Identifier (identify_patterns_for), later task"]
fn identify_patterns_for_does_not_create_recurring_transaction_for_less_than_3_occurrences() {}

#[test]
#[ignore = "needs the Identifier (identify_patterns_for), later task"]
fn identify_patterns_for_preserves_sign_for_income_transactions() {}

#[test]
#[ignore = "needs the Identifier (identify_patterns_for), later task"]
fn identify_patterns_for_creates_name_based_recurring_transactions_for_transactions_without_merchants()
 {
}

#[test]
#[ignore = "needs the Identifier (identify_patterns_for), later task"]
fn identify_patterns_for_creates_separate_patterns_for_same_merchant_but_different_names() {}

#[test]
#[ignore = "needs the Identifier (identify_patterns_for), later task"]
fn both_merchant_based_and_name_based_patterns_can_coexist() {}

#[test]
#[ignore = "needs the Identifier (identify_patterns_for), later task"]
fn identify_patterns_for_updates_variance_for_manual_recurring_transactions() {}

#[test]
#[ignore = "needs the Identifier (identify_patterns_for), later task"]
fn identify_patterns_for_does_not_re_blend_a_distinct_charge_type_into_an_existing_manual_recurring_transaction()
 {
}

#[test]
#[ignore = "needs the Identifier (identify_patterns_for), later task"]
fn identifier_creates_per_account_patterns_for_same_merchant_on_different_accounts() {}

#[test]
#[ignore = "needs the Identifier (identify_patterns_for), later task"]
fn identifier_update_manual_recurring_transactions_skips_recurring_transfers() {}

#[test]
#[ignore = "needs the Identifier (identify_patterns_for), later task"]
fn identify_patterns_for_does_not_re_suggest_a_renamed_name_matched_bill() {}

#[test]
#[ignore = "needs the Identifier (identify_patterns_for), later task"]
fn identifier_leaves_a_reference_only_manual_bills_variance_to_the_matcher() {}

#[test]
#[ignore = "needs the Cleaner (cleanup_stale_for), later task"]
fn cleaner_does_not_delete_manual_recurring_transactions() {}

#[test]
#[ignore = "needs the Cleaner (cleanup_stale_for), later task"]
fn cleaner_does_not_let_a_transfer_allocated_to_another_series_keep_a_stale_series_alive() {}

#[test]
#[ignore = "needs the Cleaner (cleanup_stale_for), later task"]
fn cleaner_keeps_a_series_alive_on_a_transfer_nothing_else_has_claimed() {}

#[test]
#[ignore = "needs the Cleaner (cleanup_stale_for), later task"]
fn cleaner_keeps_a_recurring_transfer_active_when_its_pair_still_occurs() {}

#[test]
#[ignore = "needs the Cleaner (cleanup_stale_for), later task"]
fn cleaner_retires_a_recurring_transfer_whose_pair_has_stopped() {}

#[test]
#[ignore = "needs the Cleaner (cleanup_stale_for), later task"]
fn cleaners_retirement_leaves_the_bill_detectable_again_once_the_transfers_are_unlinked() {}

#[test]
#[ignore = "needs the Cleaner (cleanup_stale_for), later task"]
fn cleaner_never_retires_confirmed_manual_or_transfer_series_whose_matches_are_transfer_legs() {}

#[test]
#[ignore = "Account#destroy cascades inbound transfers; account deletion belongs to feat-accounts (WS-10)"]
fn destroying_the_destination_account_cascades_to_inbound_recurring_transfers() {}
