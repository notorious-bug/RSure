//! Sure: test/models/loan_test.rb. A loan saved through `store::write_loan_and_sync` is the Rust
//! counterpart of `Loan#update!` with its `after_update_commit` sync.

mod common;

use chrono::Months;
use common::{
    LoanAttrs, create_loan_account_with, create_valuation, date, days_from_now, dec, dylan_family,
    fixture_db, load_loan, memory_loan, today,
};
use feat_loans::loan::{LeverageBand, Loan, LoanAttribute, LoanError, LoanErrorKind};
use feat_loans::rate_changes::RateUpdate;
use kernel::db::Db;
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use serde_json::{Value, json};

/// `Account.create!(family:, balance:, currency: "USD", accountable: Loan.create!(attrs))`, then
/// `account.loan`.
async fn create_loan(db: &Db, name: &str, balance: Decimal, attrs: &LoanAttrs) -> Loan {
    let account_id =
        create_loan_account_with(db, dylan_family(), name, "USD", balance, attrs).await;
    load_loan(db, dylan_family(), account_id).await
}

/// `account.reload.loan`.
async fn reload(db: &Db, loan: &Loan) -> Loan {
    let account_id = loan.account.as_ref().expect("a loan with an account").id;
    load_loan(db, dylan_family(), account_id).await
}

/// `build_loan_account(balance:, down_payment:)`: a fixed mortgage with the deposit given.
async fn build_loan_account(db: &Db, balance: Decimal, down_payment: Option<Decimal>) -> Loan {
    create_loan(
        db,
        "Leveraged",
        balance,
        &LoanAttrs {
            subtype: Some("mortgage".to_string()),
            interest_rate: Some(dec("5")),
            term_months: Some(120),
            rate_type: Some("fixed".to_string()),
            down_payment,
            ..LoanAttrs::default()
        },
    )
    .await
}

/// `build_imported_loan_account`: 20,000 borrowed, 10,000 outstanding on the day it was linked, a
/// 5,000 deposit and a level-term policy at 0.36% a year.
async fn build_imported_loan_account(db: &Db) -> Loan {
    let account_id = create_loan_account_with(
        db,
        dylan_family(),
        "Imported",
        "USD",
        dec("10000"),
        &LoanAttrs {
            subtype: Some("mortgage".to_string()),
            interest_rate: Some(dec("5")),
            term_months: Some(120),
            rate_type: Some("fixed".to_string()),
            initial_balance: Some(dec("20000")),
            down_payment: Some(dec("5000")),
            insurance_rate: Some(dec("0.36")),
            insurance_rate_type: Some("level_term".to_string()),
            start_date: Some(five_years_ago()),
            ..LoanAttrs::default()
        },
    )
    .await;
    create_valuation(
        db,
        account_id,
        "Starting balance",
        five_years_ago(),
        dec("10000"),
        "USD",
        "opening_anchor",
    )
    .await;
    load_loan(db, dylan_family(), account_id).await
}

/// `5.years.ago.to_date`.
fn five_years_ago() -> chrono::NaiveDate {
    today()
        .checked_sub_months(Months::new(60))
        .expect("a valid date")
}

/// A mortgage's attributes for the monthly-payment and rate-type tests.
fn mortgage(interest_rate: &str, term_months: i32, rate_type: Option<&str>) -> LoanAttrs {
    LoanAttrs {
        subtype: Some("mortgage".to_string()),
        interest_rate: Some(dec(interest_rate)),
        term_months: Some(term_months),
        rate_type: rate_type.map(str::to_string),
        ..LoanAttrs::default()
    }
}

/// `Loan.new(rate_type:, interest_rate:, variable_rate_schedule:)`: a loan with no account.
fn rate_loan(rate_type: &str, interest_rate: Option<Decimal>, schedule: Value) -> Loan {
    Loan {
        rate_type: Some(rate_type.to_string()),
        interest_rate,
        variable_rate_schedule: schedule,
        ..Loan::default()
    }
}

/// The messages Sure reports for one attribute, as `errors[attribute]` gives them.
fn messages_on(errors: &[LoanError], attribute: LoanAttribute) -> Vec<String> {
    errors
        .iter()
        .filter(|error| error.attribute == attribute)
        .map(ToString::to_string)
        .collect()
}

/// Sure: test/models/loan_test.rb: "leverage is the borrowed amount over the down payment"
///
/// Leverage is what the down payment is FOR: 80,000 borrowed against 20,000 put in is 4x, and the
/// same loan against 5,000 is 16x.
#[tokio::test]
async fn leverage_is_the_borrowed_amount_over_the_down_payment() {
    let db = fixture_db().await;
    let mut loan = build_loan_account(&db, dec("80000"), Some(dec("20000"))).await;

    assert!(
        (4.0 - loan.initial_leverage_ratio().expect("a leverage ratio")).abs() <= 0.001,
        "expected 4.0 within 0.001 of the actual value"
    );
    assert_eq!(
        loan.leverage_band(),
        Some(LeverageBand::Conservative),
        "4x sits on the conservative boundary"
    );

    loan.down_payment = Some(dec("5000"));
    assert!(
        (16.0 - loan.initial_leverage_ratio().expect("a leverage ratio")).abs() <= 0.001,
        "expected 16.0 within 0.001 of the actual value"
    );
    assert_eq!(loan.leverage_band(), Some(LeverageBand::High));
}

/// Sure: test/models/loan_test.rb: "a moderate loan lands in the middle band"
#[tokio::test]
async fn a_moderate_loan_lands_in_the_middle_band() {
    let db = fixture_db().await;
    let loan = build_loan_account(&db, dec("80000"), Some(dec("16000"))).await;

    assert!(
        (5.0 - loan.initial_leverage_ratio().expect("a leverage ratio")).abs() <= 0.001,
        "expected 5.0 within 0.001 of the actual value"
    );
    assert_eq!(loan.leverage_band(), Some(LeverageBand::Moderate));
}

/// Sure: test/models/loan_test.rb: "a loan with no down payment recorded has no leverage figure"
///
/// No deposit recorded is not a deposit of zero: a view must be able to tell the two apart.
#[tokio::test]
async fn a_loan_with_no_down_payment_recorded_has_no_leverage_figure() {
    let db = fixture_db().await;
    let mut loan = build_loan_account(&db, dec("80000"), None).await;

    assert_eq!(loan.initial_leverage_ratio(), None);
    assert_eq!(loan.leverage_band(), None);

    loan.down_payment = Some(dec("0"));
    assert_eq!(
        loan.initial_leverage_ratio(),
        None,
        "zero is not a deposit either"
    );
}

/// Sure: test/models/loan_test.rb: "a negative opening balance has no leverage figure"
///
/// Sure stubs `original_balance` on a fixture loan. Here the account balance is the negative
/// opening balance, with no valuation to read first, so `original_balance` is the same -500,000.
#[test]
fn a_negative_opening_balance_has_no_leverage_figure() {
    let loan = memory_loan(
        "USD",
        dec("-500000"),
        &LoanAttrs {
            subtype: Some("mortgage".to_string()),
            interest_rate: Some(dec("5")),
            term_months: Some(120),
            rate_type: Some("fixed".to_string()),
            down_payment: Some(dec("100000")),
            ..LoanAttrs::default()
        },
    );

    assert_eq!(
        loan.original_balance().expect("an account").amount(),
        dec("-500000")
    );
    assert_eq!(loan.initial_leverage_ratio(), None);
    assert_eq!(loan.leverage_band(), None);
}

/// Sure: test/models/loan_test.rb: "rejects a negative down payment or insurance rate"
#[test]
fn rejects_a_negative_down_payment_or_insurance_rate() {
    let loan = Loan {
        down_payment: Some(dec("-1")),
        insurance_rate: Some(dec("-1")),
        insurance_rate_type: Some("nonsense".to_string()),
        ..Loan::default()
    };

    let errors = loan.validate(today());
    assert!(!errors.is_empty(), "assert_not loan.valid?");
    assert!(
        messages_on(&errors, LoanAttribute::DownPayment)
            .iter()
            .any(|message| message == "must be greater than or equal to 0")
    );
    assert!(
        messages_on(&errors, LoanAttribute::InsuranceRate)
            .iter()
            .any(|message| message == "must be greater than or equal to 0")
    );
    assert!(
        messages_on(&errors, LoanAttribute::InsuranceRateType)
            .iter()
            .any(|message| message == "is not included in the list")
    );
}

/// Sure: test/models/loan_test.rb: "rejects invalid subtype"
#[test]
fn rejects_invalid_subtype() {
    let loan = Loan {
        subtype: Some("invalid".to_string()),
        ..Loan::default()
    };

    let errors = loan.validate(today());
    assert!(!errors.is_empty(), "assert_not loan.valid?");
    assert!(
        messages_on(&errors, LoanAttribute::Subtype)
            .iter()
            .any(|message| message == "is not included in the list")
    );
}

/// Sure: test/models/loan_test.rb: "calculates correct monthly payment for fixed rate loan"
#[tokio::test]
async fn calculates_correct_monthly_payment_for_fixed_rate_loan() {
    let db = fixture_db().await;
    let loan = create_loan(
        &db,
        "Mortgage Loan",
        dec("500000"),
        &mortgage("3.5", 360, Some("fixed")),
    )
    .await;

    assert_eq!(
        loan.monthly_payment().expect("a monthly payment").amount(),
        dec("2245.22")
    );
}

/// Sure: test/models/loan_test.rb: "monthly payment is zero for a non-positive term"
#[tokio::test]
async fn monthly_payment_is_zero_for_a_non_positive_term() {
    let db = fixture_db().await;
    let loan = create_loan(
        &db,
        "Backwards Loan",
        dec("500000"),
        &mortgage("3.5", -360, Some("fixed")),
    )
    .await;

    assert_eq!(
        loan.monthly_payment().expect("a monthly payment").amount(),
        Decimal::ZERO
    );
    assert!(!loan.is_amortizable());
}

/// Sure: test/models/loan_test.rb: "variable rate loans have a schedule but no single monthly payment"
///
/// Sure's `account.loan.account` must be the account itself: validating a Loan before its Account is
/// attached must not cache a missing association.
#[tokio::test]
async fn variable_rate_loans_have_a_schedule_but_no_single_monthly_payment() {
    let db = fixture_db().await;
    let account_id = create_loan_account_with(
        &db,
        dylan_family(),
        "Variable Mortgage",
        "USD",
        dec("500000"),
        &mortgage("3.5", 360, Some("variable")),
    )
    .await;
    let loan = load_loan(&db, dylan_family(), account_id).await;

    assert_eq!(
        loan.account.as_ref().map(|account| account.id),
        Some(account_id),
        "validating a Loan before attaching its Account must not cache a missing association"
    );
    assert!(loan.is_amortizable());
    assert!(loan.amortization_schedule().is_some());
    assert!(loan.monthly_payment().is_none());
}

/// Sure: test/models/loan_test.rb: "any non-blank rate type other than fixed is a variable, amortizable loan"
///
/// A provider writes its own vocabulary into `rate_type` ("arm", others capitalise), and a loan
/// whose rate can move is variable whatever the word for it. Only a blank rate type says nothing.
#[tokio::test]
async fn any_non_blank_rate_type_other_than_fixed_is_a_variable_amortizable_loan() {
    let db = fixture_db().await;

    for provider_rate_type in ["arm", "Variable"] {
        let loan = create_loan(
            &db,
            "Provider Mortgage",
            dec("500000"),
            &mortgage("3.5", 360, Some(provider_rate_type)),
        )
        .await;

        assert!(
            loan.is_variable_rate_type(),
            "{provider_rate_type:?} should read as variable"
        );
        assert!(
            loan.is_amortizable(),
            "{provider_rate_type:?} should amortize"
        );
        assert!(
            loan.monthly_payment().is_none(),
            "a variable loan has no single monthly payment"
        );
    }

    for blank in [None, Some("")] {
        let loan = create_loan(
            &db,
            "Untyped Mortgage",
            dec("500000"),
            &mortgage("3.5", 360, blank),
        )
        .await;

        assert!(
            !loan.is_variable_rate_type(),
            "{blank:?} says nothing about the rate"
        );
        assert!(!loan.is_amortizable(), "{blank:?} must not amortize");
    }
}

/// Sure: test/models/loan_test.rb: "a loan with no account is not amortizable rather than raising"
#[test]
fn a_loan_with_no_account_is_not_amortizable_rather_than_raising() {
    assert!(!rate_loan("variable", Some(dec("3.5")), json!({})).is_amortizable());
    let fixed = Loan {
        rate_type: Some("fixed".to_string()),
        interest_rate: Some(dec("3.5")),
        term_months: Some(360),
        ..Loan::default()
    };
    assert!(!fixed.is_amortizable());
}

/// Sure: test/models/loan_test.rb: "a start date in the future is rejected, today and blank are not"
#[test]
fn a_start_date_in_the_future_is_rejected_today_and_blank_are_not() {
    let mut loan = Loan {
        subtype: Some("mortgage".to_string()),
        interest_rate: Some(dec("6")),
        term_months: Some(12),
        rate_type: Some("fixed".to_string()),
        ..Loan::default()
    };

    loan.start_date = Some(days_from_now(1));
    let errors = loan.validate(today());
    assert!(!errors.is_empty(), "assert_not loan.valid?");
    assert!(
        errors
            .iter()
            .any(|error| error.attribute == LoanAttribute::StartDate
                && matches!(error.kind, LoanErrorKind::LessThanOrEqualTo(_))),
        "errors.of_kind?(:start_date, :less_than_or_equal_to)"
    );

    loan.start_date = Some(today());
    assert!(loan.validate(today()).is_empty(), "assert loan.valid?");

    loan.start_date = None;
    assert!(loan.validate(today()).is_empty(), "assert loan.valid?");
}

/// Sure: test/models/loan_test.rb: "the principal is the recorded one, not the first tracked balance"
///
/// An imported loan: what was borrowed and what has been seen are different numbers. The first
/// valuation is the balance on the day the account was linked, years of repayments in.
#[tokio::test]
async fn the_principal_is_the_recorded_one_not_the_first_tracked_balance() {
    let db = fixture_db().await;
    let loan = build_imported_loan_account(&db).await;

    assert_eq!(
        loan.original_balance().expect("an account").amount(),
        dec("20000")
    );
}

/// Sure: test/models/loan_test.rb: "the schedule amortises what was borrowed"
#[tokio::test]
async fn the_schedule_amortises_what_was_borrowed() {
    let db = fixture_db().await;
    let loan = build_imported_loan_account(&db).await;

    let repaid: Decimal = loan
        .amortization_schedule()
        .expect("an amortizable loan")
        .payments()
        .iter()
        .map(|payment| payment.principal.amount())
        .sum();

    assert!(
        (20000.0 - repaid.to_f64().expect("a float")).abs() <= 1.0,
        "half a loan was being amortised"
    );
}

/// Sure: test/models/loan_test.rb: "repaid is measured against what was borrowed"
#[tokio::test]
async fn repaid_is_measured_against_what_was_borrowed() {
    let db = fixture_db().await;
    let loan = build_imported_loan_account(&db).await;

    assert!(
        (0.5 - loan.balance_paid_ratio().expect("a paid ratio")).abs() <= 0.0001,
        "10,000 outstanding on 20,000 borrowed is half repaid"
    );
}

/// Sure: test/models/loan_test.rb: "leverage is measured against what was borrowed"
#[tokio::test]
async fn leverage_is_measured_against_what_was_borrowed() {
    let db = fixture_db().await;
    let loan = build_imported_loan_account(&db).await;

    assert!(
        (4.0 - loan.initial_leverage_ratio().expect("a leverage ratio")).abs() <= 0.001,
        "20,000 against a 5,000 deposit"
    );
}

/// Sure: test/models/loan_test.rb: "a level-term premium is charged on what was borrowed"
#[tokio::test]
async fn a_level_term_premium_is_charged_on_what_was_borrowed() {
    let db = fixture_db().await;
    let loan = build_imported_loan_account(&db).await;

    assert_eq!(
        loan.insurance()
            .expect("a premium is recorded")
            .premium_for(1)
            .expect("a premium for payment 1")
            .amount
            .amount(),
        dec("6"),
        "0.36% a year on 20,000"
    );
}

/// Sure: test/models/loan_test.rb: "a loan with no recorded principal still reads its first valuation"
#[tokio::test]
async fn a_loan_with_no_recorded_principal_still_reads_its_first_valuation() {
    let db = fixture_db().await;
    let loan = build_loan_account(&db, dec("80000"), Some(dec("20000"))).await;

    assert_eq!(loan.initial_balance, None);
    assert_eq!(
        loan.original_balance().expect("an account").amount(),
        dec("80000")
    );
}

/// Sure: test/models/loan_test.rb: "a zero or negative recorded principal falls back to the first valuation"
#[tokio::test]
async fn a_zero_or_negative_recorded_principal_falls_back_to_the_first_valuation() {
    let db = fixture_db().await;
    let loan = build_loan_account(&db, dec("80000"), Some(dec("20000"))).await;

    set_initial_balance(&db, loan.id, dec("0")).await;
    let loan = reload(&db, &loan).await;
    assert_eq!(
        loan.original_balance().expect("an account").amount(),
        dec("80000")
    );

    set_initial_balance(&db, loan.id, dec("-5000")).await;
    let loan = reload(&db, &loan).await;
    assert_eq!(
        loan.original_balance().expect("an account").amount(),
        dec("80000")
    );
}

/// `account.loan.update!(initial_balance: value)`.
async fn set_initial_balance(db: &Db, loan_id: uuid::Uuid, value: Decimal) {
    sqlx::query("UPDATE loans SET initial_balance = $1 WHERE id = $2")
        .bind(value)
        .bind(loan_id)
        .execute(db)
        .await
        .expect("the principal is recorded");
}

/// Sure: test/models/loan_test.rb: "variable_rate_update_for sets the base rate on a first sighting"
#[test]
fn variable_rate_update_for_sets_the_base_rate_on_a_first_sighting() {
    let loan = rate_loan("variable", None, json!({}));

    assert_eq!(
        loan.variable_rate_update_for(Some("5.2"), date(2026, 1, 15)),
        Some(RateUpdate {
            interest_rate: Some(dec("5.2")),
            variable_rate_schedule: None,
        })
    );
}

/// Sure: test/models/loan_test.rb: "variable_rate_update_for dates a moved rate to as_of, not today"
#[test]
fn variable_rate_update_for_dates_a_moved_rate_to_as_of_not_today() {
    let loan = rate_loan("variable", Some(dec("4.5")), json!({}));

    let update = loan
        .variable_rate_update_for(Some("5.2"), date(2026, 1, 15))
        .expect("a change to write");

    assert_eq!(
        update.variable_rate_schedule,
        Some(json!({ "2026-01-15": "5.2" }))
    );
    assert!(
        update.interest_rate.is_none(),
        "the base rate must not move"
    );
}

/// Sure: test/models/loan_test.rb: "variable_rate_update_for keeps the rows already on the schedule"
#[test]
fn variable_rate_update_for_keeps_the_rows_already_on_the_schedule() {
    let loan = rate_loan("variable", Some(dec("4.5")), json!({ "2025-06-01": "4.8" }));

    let update = loan
        .variable_rate_update_for(Some("5.2"), date(2026, 1, 15))
        .expect("a change to write");

    assert_eq!(
        update.variable_rate_schedule,
        Some(json!({ "2025-06-01": "4.8", "2026-01-15": "5.2" }))
    );
}

/// Sure: test/models/loan_test.rb: "variable_rate_update_for records nothing when the rate in force is unchanged"
#[test]
fn variable_rate_update_for_records_nothing_when_the_rate_in_force_is_unchanged() {
    let loan = rate_loan(
        "variable",
        Some(dec("4.5")),
        json!({ "2025-06-01": "5.125" }),
    );

    // A four-place reading of the three-place stored rate is not a change.
    assert_eq!(
        loan.variable_rate_update_for(Some("5.1249"), date(2026, 1, 15)),
        None
    );
}

/// Sure: test/models/loan_test.rb: "variable_rate_update_for records nothing when the as_of row already holds the rate"
#[test]
fn variable_rate_update_for_records_nothing_when_the_as_of_row_already_holds_the_rate() {
    let loan = rate_loan("variable", Some(dec("4.5")), json!({ "2026-01-15": "5.2" }));

    assert_eq!(
        loan.variable_rate_update_for(Some("5.2"), date(2026, 1, 15)),
        None
    );
}

/// Sure: test/models/loan_test.rb: "variable_rate_update_for treats a provider's rate type as variable"
#[test]
fn variable_rate_update_for_treats_a_provider_s_rate_type_as_variable() {
    let loan = rate_loan("arm", Some(dec("4.5")), json!({}));

    let update = loan
        .variable_rate_update_for(Some("5.2"), date(2026, 1, 15))
        .expect("a change to write");
    assert_eq!(
        update.variable_rate_schedule,
        Some(json!({ "2026-01-15": "5.2" }))
    );
}

/// Sure: test/models/loan_test.rb: "variable_rate_update_for leaves a fixed loan to its caller"
#[test]
fn variable_rate_update_for_leaves_a_fixed_loan_to_its_caller() {
    let loan = rate_loan("fixed", Some(dec("4.5")), json!({}));

    assert_eq!(
        loan.variable_rate_update_for(Some("5.2"), date(2026, 1, 15)),
        None
    );
}

/// Sure: test/models/loan_test.rb: "variable_rate_update_for records nothing for a rate outside the form's bounds"
#[test]
fn variable_rate_update_for_records_nothing_for_a_rate_outside_the_form_s_bounds() {
    let as_of = date(2026, 1, 15);
    let moved = rate_loan("variable", Some(dec("4.5")), json!({}));
    let first = rate_loan("variable", None, json!({}));

    for rate in ["-0.001", "100.001", "Infinity", "NaN"] {
        assert_eq!(
            moved.variable_rate_update_for(Some(rate), as_of),
            None,
            "{rate} was dated as a change"
        );
        assert_eq!(
            first.variable_rate_update_for(Some(rate), as_of),
            None,
            "{rate} was set as the base rate"
        );
    }
}

/// Sure: test/models/loan_test.rb: "variable_rate_update_for checks the bound before rounding"
#[test]
fn variable_rate_update_for_checks_the_bound_before_rounding() {
    let as_of = date(2026, 1, 15);
    let moved = rate_loan("variable", Some(dec("4.5")), json!({}));
    let first = rate_loan("variable", None, json!({}));

    for rate in ["-0.0004", "100.0004"] {
        assert_eq!(
            moved.variable_rate_update_for(Some(rate), as_of),
            None,
            "{rate} was dated as a change"
        );
        assert_eq!(
            first.variable_rate_update_for(Some(rate), as_of),
            None,
            "{rate} was set as the base rate"
        );
    }
}

/// Sure: test/models/loan_test.rb: "variable_rate_update_for rounds an in-bound reading after checking it"
///
/// A reading inside the bound that rounds onto it is still a rate.
#[test]
fn variable_rate_update_for_rounds_an_in_bound_reading_after_checking_it() {
    let as_of = date(2026, 1, 15);

    let moved = rate_loan("variable", Some(dec("4.5")), json!({}));
    assert_eq!(
        moved
            .variable_rate_update_for(Some("99.9996"), as_of)
            .expect("a change to write")
            .variable_rate_schedule,
        Some(json!({ "2026-01-15": "100.0" }))
    );

    let first = rate_loan("variable", None, json!({}));
    assert_eq!(
        first.variable_rate_update_for(Some("99.9996"), as_of),
        Some(RateUpdate {
            interest_rate: Some(dec("100")),
            variable_rate_schedule: None,
        })
    );
}

/// Sure: test/models/loan_test.rb: "variable_rate_update_for records nothing for a rate that is not a number"
#[test]
fn variable_rate_update_for_records_nothing_for_a_rate_that_is_not_a_number() {
    let as_of = date(2026, 1, 15);
    let moved = rate_loan("variable", Some(dec("4.5")), json!({}));
    let first = rate_loan("variable", None, json!({}));

    for rate in ["n/a", "", "5.2%", "true"] {
        assert_eq!(
            moved.variable_rate_update_for(Some(rate), as_of),
            None,
            "{rate:?} was dated as a change"
        );
        assert_eq!(
            first.variable_rate_update_for(Some(rate), as_of),
            None,
            "{rate:?} was set as the base rate"
        );
    }
}

/// Sure: test/models/loan_test.rb: "variable_rate_update_for accepts both ends of the form's bounds"
#[test]
fn variable_rate_update_for_accepts_both_ends_of_the_form_s_bounds() {
    let as_of = date(2026, 1, 15);
    let loan = rate_loan("variable", Some(dec("4.5")), json!({}));

    assert_eq!(
        loan.variable_rate_update_for(Some("0"), as_of)
            .expect("a change to write")
            .variable_rate_schedule,
        Some(json!({ "2026-01-15": "0.0" }))
    );
    assert_eq!(
        loan.variable_rate_update_for(Some("100"), as_of)
            .expect("a change to write")
            .variable_rate_schedule,
        Some(json!({ "2026-01-15": "100.0" }))
    );
}

/// `account.loan.update!(principal_only_transfers: true)`: the loan is written as the controller writes
/// it, and the balance sync it asks for is requested in the same transaction.
async fn enable_principal_only_transfers(db: &Db, loan: &Loan) {
    let account_id = loan.account.as_ref().expect("a loan with an account").id;
    let mut after = loan.clone();
    after.principal_only_transfers = true;
    let mut tx = db.begin().await.expect("a transaction");
    feat_loans::store::write_loan_and_sync(&mut tx, account_id, loan, &after, common::now())
        .await
        .expect("the loan is written");
    tx.commit().await.expect("the write commits");
}

/// `Sync.where(syncable: account).count`.
async fn sync_count(db: &Db, account_id: uuid::Uuid) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM syncs WHERE syncable_type = 'Account' AND syncable_id = $1",
    )
    .bind(account_id)
    .fetch_one(db)
    .await
    .expect("the syncs are counted")
}

/// `Sync.create!(syncable: account, status: :syncing, ...)`.
async fn create_syncing_sync(
    db: &Db,
    account_id: uuid::Uuid,
    created_at: chrono::NaiveDateTime,
    cancel_requested_at: Option<chrono::NaiveDateTime>,
) -> uuid::Uuid {
    let mut new = kernel::models::NewSync::new("Account", account_id, created_at);
    new.status = kernel::models::SyncStatus::Syncing;
    new.syncing_at = Some(created_at);
    new.cancel_requested_at = cancel_requested_at;
    kernel::models::SyncRecord::insert(db, new)
        .await
        .expect("the sync is created")
        .id
}

/// `sync.reload.full_resync_requested?`.
async fn full_resync_requested(db: &Db, sync_id: uuid::Uuid) -> bool {
    sqlx::query_scalar("SELECT full_resync_requested FROM syncs WHERE id = $1")
        .bind(sync_id)
        .fetch_one(db)
        .await
        .expect("the sync is read")
}

/// Sure: test/models/loan_test.rb: "a balance input change during a running sync requests a full follow-up"
#[tokio::test]
async fn a_balance_input_change_during_a_running_sync_requests_a_full_follow_up() {
    let db = fixture_db().await;
    let loan = build_loan_account(&db, dec("80000"), Some(dec("20000"))).await;
    let account_id = loan.account.as_ref().expect("an account").id;
    let sync = create_syncing_sync(&db, account_id, common::now(), None).await;
    let before = sync_count(&db, account_id).await;

    enable_principal_only_transfers(&db, &loan).await;

    assert_eq!(
        sync_count(&db, account_id).await,
        before,
        "no sync is added"
    );
    assert!(full_resync_requested(&db, sync).await);
}

/// Sure: test/models/loan_test.rb: "a balance input change with no running sync starts a sync"
#[tokio::test]
async fn a_balance_input_change_with_no_running_sync_starts_a_sync() {
    let db = fixture_db().await;
    let loan = build_loan_account(&db, dec("80000"), Some(dec("20000"))).await;
    let account_id = loan.account.as_ref().expect("an account").id;
    let before = sync_count(&db, account_id).await;

    enable_principal_only_transfers(&db, &loan).await;

    assert_eq!(sync_count(&db, account_id).await, before + 1);
}

/// Sure: test/models/loan_test.rb: "a balance input change ignores a syncing sync outside the visible window"
#[tokio::test]
async fn a_balance_input_change_ignores_a_syncing_sync_outside_the_visible_window() {
    let db = fixture_db().await;
    let loan = build_loan_account(&db, dec("80000"), Some(dec("20000"))).await;
    let account_id = loan.account.as_ref().expect("an account").id;
    let stale = common::now() - kernel::models::VISIBLE_FOR - chrono::Duration::minutes(1);
    let sync = create_syncing_sync(&db, account_id, stale, None).await;
    let before = sync_count(&db, account_id).await;

    enable_principal_only_transfers(&db, &loan).await;

    assert_eq!(sync_count(&db, account_id).await, before + 1);
    assert!(!full_resync_requested(&db, sync).await);
}

/// Sure: test/models/loan_test.rb: "a balance input change ignores a cancel-requested sync"
#[tokio::test]
async fn a_balance_input_change_ignores_a_cancel_requested_sync() {
    let db = fixture_db().await;
    let loan = build_loan_account(&db, dec("80000"), Some(dec("20000"))).await;
    let account_id = loan.account.as_ref().expect("an account").id;
    let sync = create_syncing_sync(&db, account_id, common::now(), Some(common::now())).await;
    let before = sync_count(&db, account_id).await;

    enable_principal_only_transfers(&db, &loan).await;

    assert_eq!(sync_count(&db, account_id).await, before + 1);
    assert!(!full_resync_requested(&db, sync).await);
}

fn with_balance(loan: &Loan, balance: Option<Decimal>) -> Loan {
    let mut loan = loan.clone();
    loan.account.as_mut().expect("an account").balance = balance;
    loan
}

/// Sure: test/models/loan_test.rb: "loan-to-value is today's balance over the purchase price"
#[tokio::test]
async fn loan_to_value_is_todays_balance_over_the_purchase_price() {
    let db = fixture_db().await;
    let mut loan = build_loan_account(&db, dec("80000"), Some(dec("20000"))).await;
    loan.initial_balance = Some(dec("80000"));

    let value = |loan: &Loan| loan.loan_to_value_percentage().expect("a loan-to-value");
    assert!((value(&loan) - 80.0).abs() <= 0.001);
    assert!((value(&with_balance(&loan, Some(dec("60000")))) - 60.0).abs() <= 0.001);
    assert_eq!(
        value(&with_balance(&loan, Some(dec("-50")))),
        0.0,
        "an overpaid loan owes nothing against the price"
    );
}

/// Sure: test/models/loan_test.rb: "loan-to-value is unknown, not zero, without a balance"
#[tokio::test]
async fn loan_to_value_is_unknown_not_zero_without_a_balance() {
    let db = fixture_db().await;
    let mut loan = build_loan_account(&db, dec("80000"), Some(dec("20000"))).await;
    loan.initial_balance = Some(dec("80000"));

    assert_eq!(with_balance(&loan, None).loan_to_value_percentage(), None);
}

/// Sure: test/models/loan_test.rb: "loan-to-value needs a down payment and an amount borrowed"
#[tokio::test]
async fn loan_to_value_needs_a_down_payment_and_an_amount_borrowed() {
    let db = fixture_db().await;
    let mut loan = build_loan_account(&db, dec("80000"), None).await;
    loan.initial_balance = Some(dec("80000"));
    assert_eq!(loan.loan_to_value_percentage(), None);

    loan.down_payment = Some(dec("0"));
    assert_eq!(
        loan.loan_to_value_percentage(),
        None,
        "zero is not a deposit either"
    );

    loan.down_payment = Some(dec("20000"));
    loan.initial_balance = Some(dec("-500000"));
    assert_eq!(loan.loan_to_value_percentage(), None);
}

/// Sure: test/models/loan_test.rb: "loan-to-value does not take the first valuation for the amount borrowed"
#[tokio::test]
async fn loan_to_value_does_not_take_the_first_valuation_for_the_amount_borrowed() {
    let db = fixture_db().await;
    let loan = build_loan_account(&db, dec("60000"), Some(dec("20000"))).await;

    assert!(loan.initial_leverage_ratio().is_some());
    assert_eq!(loan.loan_to_value_percentage(), None);
}
