//! Sure: test/models/loan/variable_rate_schedule_test.rb, the tests that need only the schedule and
//! the loan's rate reads. The form, validation and rate-change writer tests (`rate_changes=`,
//! `rate_change_rows`, snapshots, provider locking) belong to the loan-model task and are deferred.

mod common;

use std::collections::BTreeMap;

use chrono::{Months, NaiveDate};
use common::{
    LoanAttrs, create_loan_account_with, date, dec, dylan_family, fixture_db, load_loan,
    memory_loan, today,
};
use feat_loans::engine::amortization_schedule::{AmortizationSchedule, NewSchedule};
use feat_loans::loan::{Loan, LoanAttribute, LoanError, LoanErrorKind, MAX_PERIODS};
use feat_loans::rate_changes::{RateChangeForm, RateRow};
use kernel::db::Db;
use rust_decimal::Decimal;
use serde_json::{Map, Value, json};

/// The keyword arguments of Sure's `build_loan`, at that helper's defaults.
struct LoanBuild {
    rate_type: &'static str,
    interest_rate: &'static str,
    term_months: i32,
    start_date: Option<NaiveDate>,
    variable_rate_schedule: Value,
}

impl Default for LoanBuild {
    fn default() -> Self {
        Self {
            rate_type: "fixed",
            interest_rate: "6",
            term_months: 360,
            start_date: None,
            variable_rate_schedule: json!({}),
        }
    }
}

/// `build_loan(...)`: a 500,000 USD mortgage on the account, in memory.
fn build_loan(args: LoanBuild) -> Loan {
    memory_loan(
        "USD",
        dec("500000"),
        &LoanAttrs {
            subtype: Some("mortgage".to_string()),
            interest_rate: Some(dec(args.interest_rate)),
            term_months: Some(args.term_months),
            rate_type: Some(args.rate_type.to_string()),
            start_date: args.start_date,
            variable_rate_schedule: args.variable_rate_schedule,
            ..LoanAttrs::default()
        },
    )
}

/// A stored `variable_rate_schedule`: `{ "date" => "rate" }`.
fn schedule_of(rows: &[(&str, &str)]) -> Value {
    let mut map = Map::new();
    for (effective, rate) in rows {
        map.insert(effective.to_string(), json!(rate));
    }
    Value::Object(map)
}

/// `date >> n`: months added, clamped to the end of the month.
fn months_after(start: NaiveDate, months: u32) -> NaiveDate {
    start
        .checked_add_months(Months::new(months))
        .expect("a valid date")
}

/// `loan.update!(start_date: ...)` on a stored loan.
async fn set_start_date(db: &Db, loan_id: uuid::Uuid, start_date: NaiveDate) {
    sqlx::query("UPDATE loans SET start_date = $1 WHERE id = $2")
        .bind(start_date)
        .bind(loan_id)
        .execute(db)
        .await
        .expect("the start date is recorded");
}

/// Sure: test/models/loan/variable_rate_schedule_test.rb: "a fixed loan is unaffected by this feature"
#[test]
fn a_fixed_loan_is_unaffected_by_this_feature() {
    let fixed = build_loan(LoanBuild {
        rate_type: "fixed",
        ..LoanBuild::default()
    });
    let schedule = fixed
        .amortization_schedule()
        .expect("a fixed loan is amortizable");

    // 500,000 at 6% over 360 months.
    assert_eq!(schedule.periodic_payment().amount(), dec("2997.75"));
    assert_eq!(schedule.payments().len(), 360);
    assert!(!schedule.re_amortising());
}

/// Sure: test/models/loan/variable_rate_schedule_test.rb: "a variable loan with no recorded changes runs at its base rate"
#[test]
fn a_variable_loan_with_no_recorded_changes_runs_at_its_base_rate() {
    let variable = build_loan(LoanBuild {
        rate_type: "variable",
        ..LoanBuild::default()
    });
    let fixed = build_loan(LoanBuild {
        rate_type: "fixed",
        ..LoanBuild::default()
    });
    let variable_schedule = variable
        .amortization_schedule()
        .expect("a variable loan is amortizable");
    let fixed_schedule = fixed
        .amortization_schedule()
        .expect("a fixed loan is amortizable");

    assert!(!variable_schedule.re_amortising());
    assert_eq!(
        fixed_schedule.total_interest(),
        variable_schedule.total_interest(),
        "a variable loan with no changes recorded is running at its base rate, and must cost the same"
    );
}

/// Sure: test/models/loan/variable_rate_schedule_test.rb: "a recorded rate change resizes the repayment from its effective date"
#[test]
fn a_recorded_rate_change_resizes_the_repayment_from_its_effective_date() {
    let loan = build_loan(LoanBuild {
        rate_type: "variable",
        term_months: 24,
        start_date: Some(date(2026, 1, 1)),
        variable_rate_schedule: schedule_of(&[("2026-07-01", "18.0")]),
        ..LoanBuild::default()
    });
    let schedule = loan
        .amortization_schedule()
        .expect("a variable loan is amortizable");
    let payments = schedule.payments();

    let before = payments
        .iter()
        .find(|payment| payment.date == date(2026, 6, 1))
        .expect("a June 2026 payment");
    let on_change = payments
        .iter()
        .find(|payment| payment.date == date(2026, 7, 1))
        .expect("a July 2026 payment");

    assert!(schedule.re_amortising());
    assert!(on_change.payment.amount() > before.payment.amount());
}

/// Sure: test/models/loan/variable_rate_schedule_test.rb: "a rate change landing on a payment date does not re-rate the month before it"
///
/// Accrual windows are half-open: a rate effective 1 July belongs to [Jul 1, Aug 1), not to the June
/// that ran entirely at the old rate.
#[test]
fn a_rate_change_landing_on_a_payment_date_does_not_re_rate_the_month_before_it() {
    let loan = build_loan(LoanBuild {
        rate_type: "variable",
        term_months: 24,
        start_date: Some(date(2026, 1, 1)),
        variable_rate_schedule: schedule_of(&[("2026-07-01", "18.0")]),
        ..LoanBuild::default()
    });
    let schedule = loan
        .amortization_schedule()
        .expect("a variable loan is amortizable");
    let closing_on_change = schedule
        .payments()
        .iter()
        .find(|payment| payment.date == date(2026, 7, 1))
        .expect("a July 2026 payment");

    // 6% on the balance the June->July window opened with, not 18%. Sure compares floats within
    // 0.01; the same bound is applied here in exact decimal.
    let expected = (closing_on_change.ending_balance.amount()
        + closing_on_change.principal.amount())
        * dec("6")
        / dec("100")
        / dec("12");

    assert!(
        (expected - closing_on_change.interest.amount()).abs() <= dec("0.01"),
        "the month ending on the rate change must still be billed at the old rate"
    );
}

/// Sure: test/models/loan/variable_rate_schedule_test.rb: "a rate spike confined to a single 30-day month is charged, not skipped"
///
/// Regression for a segment spanning one 30-day month, which average-month arithmetic skipped. The
/// schedule counts real payment dates, so the segment is charged.
#[test]
fn a_rate_spike_confined_to_a_single_30_day_month_is_charged_not_skipped() {
    let spiked = build_loan(LoanBuild {
        rate_type: "variable",
        term_months: 24,
        start_date: Some(date(2026, 1, 1)),
        variable_rate_schedule: schedule_of(&[("2026-04-01", "18.0"), ("2026-05-01", "6.0")]),
        ..LoanBuild::default()
    });
    let flat = build_loan(LoanBuild {
        rate_type: "variable",
        term_months: 24,
        start_date: Some(date(2026, 1, 1)),
        ..LoanBuild::default()
    });

    assert_eq!(
        (date(2026, 5, 1) - date(2026, 4, 1)).num_days(),
        30,
        "premise: the segment under test spans a 30-day month"
    );
    assert!(
        spiked
            .amortization_schedule()
            .expect("a variable loan is amortizable")
            .total_interest()
            .amount()
            > flat
                .amortization_schedule()
                .expect("a variable loan is amortizable")
                .total_interest()
                .amount(),
        "a rate spike confined to one 30-day month must change the interest charged"
    );
}

/// Sure: test/models/loan/variable_rate_schedule_test.rb: "current_variable_rate reads the change in force, and the base rate before any"
#[test]
fn current_variable_rate_reads_the_change_in_force_and_the_base_rate_before_any() {
    let loan = build_loan(LoanBuild {
        rate_type: "variable",
        variable_rate_schedule: schedule_of(&[("2026-04-01", "18.0"), ("2026-07-01", "9.5")]),
        ..LoanBuild::default()
    });

    assert_eq!(
        loan.current_variable_rate(date(2026, 3, 31)),
        Some(dec("6"))
    );
    assert_eq!(
        loan.current_variable_rate(date(2026, 4, 1)),
        Some(dec("18.0"))
    );
    assert_eq!(
        loan.current_variable_rate(date(2026, 6, 30)),
        Some(dec("18.0"))
    );
    assert_eq!(
        loan.current_variable_rate(date(2026, 7, 1)),
        Some(dec("9.5"))
    );
}

/// Sure: test/models/loan/variable_rate_schedule_test.rb: "variable_rates is the one parsed reading of the column, dated and decimal"
///
/// Sure also asserts that `rate_change_rows` still renders the stored rows. That form reader is
/// part of the loan-model task and is not ported here.
#[test]
fn variable_rates_is_the_one_parsed_reading_of_the_column_dated_and_decimal() {
    let loan = build_loan(LoanBuild {
        rate_type: "variable",
        variable_rate_schedule: schedule_of(&[("2026-07-01", "9.5"), ("2026-04-01", "18.0")]),
        ..LoanBuild::default()
    });

    assert_eq!(
        loan.variable_rates(),
        vec![
            (date(2026, 4, 1), dec("18.0")),
            (date(2026, 7, 1), dec("9.5")),
        ]
    );
    // Ruby checks the classes of the first row at run time (Date, BigDecimal); the tuple type of
    // `variable_rates` is checked by the compiler here.
    let _: (NaiveDate, Decimal) = loan.variable_rates()[0];
    assert_eq!(
        RateChangeForm::new(loan).rate_change_rows(),
        vec![
            RateRow::new("2026-04-01", "18.0"),
            RateRow::new("2026-07-01", "9.5"),
        ],
        "the form still renders what was stored"
    );
}

/// Sure: test/models/loan/variable_rate_schedule_test.rb: "a fixed loan ignores any rate changes recorded against it"
#[test]
fn a_fixed_loan_ignores_any_rate_changes_recorded_against_it() {
    let loan = build_loan(LoanBuild {
        rate_type: "fixed",
        variable_rate_schedule: schedule_of(&[("2026-04-01", "18.0")]),
        ..LoanBuild::default()
    });

    assert_eq!(
        loan.current_variable_rate(date(2026, 12, 1)),
        Some(dec("6"))
    );
    assert!(
        !loan
            .amortization_schedule()
            .expect("a fixed loan is amortizable")
            .re_amortising()
    );
}

/// Sure: test/models/loan/variable_rate_schedule_test.rb: "origination prefers a recorded start date over the account's first valuation"
///
/// The earlier version of this test never created a valuation, so the branch it named was never
/// exercised. This one does.
#[tokio::test]
async fn origination_prefers_a_recorded_start_date_over_the_account_s_first_valuation() {
    let db = fixture_db().await;
    let account_id = create_loan_account_with(
        &db,
        dylan_family(),
        "Loan",
        "USD",
        dec("500000"),
        &LoanAttrs {
            subtype: Some("mortgage".to_string()),
            interest_rate: Some(dec("6")),
            term_months: Some(360),
            rate_type: Some("fixed".to_string()),
            ..LoanAttrs::default()
        },
    )
    .await;
    common::create_valuation(
        &db,
        account_id,
        "Opening balance",
        date(2022, 6, 1),
        dec("500000"),
        "USD",
        "opening_anchor",
    )
    .await;

    let loan = load_loan(&db, dylan_family(), account_id).await;
    assert_eq!(
        loan.origination_date(),
        Some(date(2022, 6, 1)),
        "with no start_date, origination is the account's first valuation"
    );

    set_start_date(&db, loan.id, date(2020, 3, 15)).await;
    let loan = load_loan(&db, dylan_family(), account_id).await;
    assert_eq!(
        loan.origination_date(),
        Some(date(2020, 3, 15)),
        "a recorded start_date outranks the first valuation"
    );
}

/// Sure: test/models/loan/variable_rate_schedule_test.rb: "the opening payment reflects a rate change effective on the first payment date"
///
/// `periodic_payment` is read off the first simulated payment, so a change effective on the first
/// payment date sizes the figure the borrower actually pays.
#[test]
fn the_opening_payment_reflects_a_rate_change_effective_on_the_first_payment_date() {
    let start_date = date(2026, 1, 1);
    let first_payment = months_after(start_date, 1).to_string();

    let base = build_loan(LoanBuild {
        rate_type: "variable",
        term_months: 24,
        start_date: Some(start_date),
        ..LoanBuild::default()
    });
    let changed = build_loan(LoanBuild {
        rate_type: "variable",
        term_months: 24,
        start_date: Some(start_date),
        variable_rate_schedule: schedule_of(&[(first_payment.as_str(), "18.0")]),
        ..LoanBuild::default()
    });
    let changed_schedule = changed
        .amortization_schedule()
        .expect("a variable loan is amortizable");
    let base_schedule = base
        .amortization_schedule()
        .expect("a variable loan is amortizable");

    assert_eq!(
        changed_schedule.payments()[0].payment,
        changed_schedule.periodic_payment(),
        "the quoted opening payment must be the payment actually scheduled"
    );
    assert!(
        changed_schedule.periodic_payment().amount() > base_schedule.periodic_payment().amount()
    );
    // Every payment is sized at the changed rate, so nothing re-amortises in-term.
    assert!(
        !changed_schedule.re_amortising(),
        "a change effective on the first payment resizes nothing in-term"
    );
}

/// Sure: test/models/loan/variable_rate_schedule_test.rb: "re_amortising? is true only when the repayment actually moves in-term"
#[test]
fn re_amortising_is_true_only_when_the_repayment_actually_moves_in_term() {
    let start_date = date(2026, 1, 1);
    let same_rate = build_loan(LoanBuild {
        rate_type: "variable",
        term_months: 24,
        start_date: Some(start_date),
        variable_rate_schedule: schedule_of(&[("2026-07-01", "6.0")]),
        ..LoanBuild::default()
    });
    let moved = build_loan(LoanBuild {
        rate_type: "variable",
        term_months: 24,
        start_date: Some(start_date),
        variable_rate_schedule: schedule_of(&[("2026-07-01", "7.0")]),
        ..LoanBuild::default()
    });

    assert!(
        !same_rate
            .amortization_schedule()
            .expect("a variable loan is amortizable")
            .re_amortising(),
        "the same rate again is not a resize"
    );
    assert!(
        moved
            .amortization_schedule()
            .expect("a variable loan is amortizable")
            .re_amortising()
    );
}

/// Sure: test/models/loan/variable_rate_schedule_test.rb: "an opening balance with sub-unit precision is still repaid exactly"
#[test]
fn an_opening_balance_with_sub_unit_precision_is_still_repaid_exactly() {
    let schedule = AmortizationSchedule::new(NewSchedule {
        principal: dec("1000.1234"),
        annual_rate: dec("0"),
        term_months: 4,
        start_date: date(2026, 1, 1),
        currency: "USD",
        rate_resolver: None,
        day_count_convention: None,
    })
    .expect("the schedule builds");
    let repaid: Decimal = schedule
        .payments()
        .iter()
        .map(|payment| payment.principal.amount())
        .sum();

    assert_eq!(schedule.principal(), repaid);
    assert_eq!(
        schedule.principal(),
        dec("1000.12"),
        "rounded to the currency at the door"
    );
}

/// Sure: test/models/loan/variable_rate_schedule_test.rb: "a term longer than the simulator will walk is not amortizable, rather than raising"
#[test]
fn a_term_longer_than_the_simulator_will_walk_is_not_amortizable_rather_than_raising() {
    let loan = build_loan(LoanBuild {
        rate_type: "fixed",
        term_months: MAX_PERIODS + 1,
        ..LoanBuild::default()
    });

    assert!(!loan.is_amortizable());
    assert!(loan.amortization_schedule().is_none());

    let at_limit = build_loan(LoanBuild {
        rate_type: "fixed",
        term_months: MAX_PERIODS,
        ..LoanBuild::default()
    });
    assert!(
        at_limit.is_amortizable(),
        "the limit itself is still a schedulable loan"
    );
    assert!(
        !at_limit
            .amortization_schedule()
            .expect("the limit is amortizable")
            .payments()
            .is_empty()
    );
}

/// A persisted `Account.create!(..., accountable: Loan.new(...)).loan`, with the build_loan defaults.
async fn build_loan_db(db: &Db, args: LoanBuild) -> Loan {
    let account_id = create_loan_account_with(
        db,
        dylan_family(),
        "Loan",
        "USD",
        dec("500000"),
        &LoanAttrs {
            subtype: Some("mortgage".to_string()),
            interest_rate: Some(dec(args.interest_rate)),
            term_months: Some(args.term_months),
            rate_type: Some(args.rate_type.to_string()),
            start_date: args.start_date,
            variable_rate_schedule: args.variable_rate_schedule,
            ..LoanAttrs::default()
        },
    )
    .await;
    load_loan(db, dylan_family(), account_id).await
}

/// `account.reload.loan` for a loan already loaded.
async fn reload_loan(db: &Db, loan: &Loan) -> Loan {
    let account_id = loan.account.as_ref().expect("a loan with an account").id;
    load_loan(db, dylan_family(), account_id).await
}

/// The errors on the record as a whole (`errors[:base]`).
fn base_errors(errors: &[LoanError]) -> Vec<LoanError> {
    errors
        .iter()
        .filter(|error| error.attribute == LoanAttribute::Base)
        .cloned()
        .collect()
}

fn base_error(kind: LoanErrorKind) -> LoanError {
    LoanError::new(LoanAttribute::Base, kind)
}

/// Sure: test/models/loan/variable_rate_schedule_test.rb: "repeated form reads do not duplicate snapshot validation errors"
///
/// Not ported here: the account-level lines (`account.valid?`, `accountable.base` on the Account),
/// which test Account's nested-attribute path. The loan-level assertions are ported.
#[test]
fn repeated_form_reads_do_not_duplicate_snapshot_validation_errors() {
    let message = base_error(LoanErrorKind::InvalidRateScheduleSnapshot);
    for snapshot in ["{broken", "[]", "null", "5"] {
        let mut form = RateChangeForm::new(build_loan(LoanBuild {
            rate_type: "variable",
            ..LoanBuild::default()
        }));
        form.set_rate_schedule_snapshot(snapshot);
        form.set_rate_changes(&[]);

        for _ in 0..2 {
            let errors = form.validate(today());
            assert!(!errors.is_empty(), "assert_not account.valid?");
            assert_eq!(base_errors(&errors), vec![message.clone()]);
            let errors_before_render = errors;

            // Reads return rows only and add no errors, so nothing is stored that a read could change.
            for _ in 0..2 {
                assert!(form.rate_change_rows().is_empty());
            }

            assert_eq!(errors_before_render, form.validate(today()));
        }
    }
}

/// Sure: test/models/loan/variable_rate_schedule_test.rb: "reading invalid snapshot rows before validation does not add errors or allow a later save"
#[tokio::test]
async fn reading_invalid_snapshot_rows_before_validation_does_not_add_errors_or_allow_a_later_save()
{
    let db = fixture_db().await;
    let loan = build_loan_db(
        &db,
        LoanBuild {
            rate_type: "variable",
            start_date: Some(date(2024, 1, 1)),
            variable_rate_schedule: schedule_of(&[("2026-01-01", "7")]),
            ..LoanBuild::default()
        },
    )
    .await;
    let mut form = RateChangeForm::new(loan);
    form.set_rate_schedule_snapshot("[]");
    form.set_rate_changes(&[]);

    // Reads return rows and no errors; the form keeps no error list to inspect.
    for _ in 0..2 {
        assert_eq!(
            form.rate_change_rows(),
            vec![RateRow::new("2026-01-01", "7.0")]
        );
    }
    for _ in 0..2 {
        let errors = form.validate(today());
        assert!(!errors.is_empty(), "assert_not loan.valid?");
        assert_eq!(base_errors(&errors).len(), 1);
    }
    assert!(
        !form.save(&db, today()).await.expect("the save runs"),
        "assert_not loan.save"
    );
    let reloaded = reload_loan(&db, form.loan()).await;
    assert_eq!(
        reloaded.variable_rate_schedule,
        schedule_of(&[("2026-01-01", "7")]),
        "a refused save writes nothing"
    );

    let mut form = RateChangeForm::new(reloaded);
    assert!(form.validate(today()).is_empty(), "assert loan.valid?");
    assert!(
        !form.changed_for_autosave(),
        "assert_not loan.changed_for_autosave?"
    );
}

/// Sure: test/models/loan/variable_rate_schedule_test.rb: "invalid rows and an invalid snapshot each report their own error once"
#[test]
fn invalid_rows_and_an_invalid_snapshot_each_report_their_own_error_once() {
    let mut form = RateChangeForm::new(build_loan(LoanBuild {
        rate_type: "variable",
        ..LoanBuild::default()
    }));
    form.set_rate_schedule_snapshot("[]");
    form.set_rate_changes(&[RateRow::new("", "9")]);
    let expected: BTreeMap<LoanError, usize> = BTreeMap::from([
        (base_error(LoanErrorKind::InvalidRateChange), 1),
        (base_error(LoanErrorKind::InvalidRateScheduleSnapshot), 1),
    ]);

    for _ in 0..2 {
        let errors = form.validate(today());
        assert!(!errors.is_empty(), "assert_not loan.valid?");
        for _ in 0..2 {
            form.rate_change_rows();
        }
        assert_eq!(tally(&base_errors(&errors)), expected);
    }
}

/// `errors[:base].tally`.
fn tally(errors: &[LoanError]) -> BTreeMap<LoanError, usize> {
    let mut counts = BTreeMap::new();
    for error in errors {
        *counts.entry(error.clone()).or_insert(0) += 1;
    }
    counts
}

/// Sure: test/models/loan/variable_rate_schedule_test.rb: "reconciliation is reused until the snapshot or submitted rows change"
///
/// Sure's `assert_same` (the same schedule object) has no Rust equivalent; the schedule is compared
/// by value.
#[tokio::test]
async fn reconciliation_is_reused_until_the_snapshot_or_submitted_rows_change() {
    let db = fixture_db().await;
    let loan = build_loan_db(
        &db,
        LoanBuild {
            rate_type: "variable",
            start_date: Some(date(2024, 1, 1)),
            ..LoanBuild::default()
        },
    )
    .await;
    let mut form = RateChangeForm::new(loan);
    form.set_rate_schedule_snapshot("{}");
    form.set_rate_changes(&[RateRow::new("2026-01-01", "7")]);
    let rows = form.rate_change_rows();

    assert!(form.validate(today()).is_empty(), "assert loan.valid?");
    let schedule = form.loan().variable_rate_schedule.clone();
    assert_eq!(rows, form.rate_change_rows());
    assert!(form.validate(today()).is_empty(), "assert loan.valid?");
    assert_eq!(
        schedule,
        form.loan().variable_rate_schedule,
        "the reconciled schedule is not merged again"
    );

    form.set_rate_changes(&[RateRow::new("2026-02-01", "8")]);
    assert_eq!(
        form.rate_change_rows(),
        vec![RateRow::new("2026-02-01", "8.0")]
    );
    form.set_rate_schedule_snapshot("[]");
    assert!(form.rate_change_rows().is_empty());
    assert!(!form.validate(today()).is_empty(), "assert_not loan.valid?");
    form.set_rate_schedule_snapshot("{}");
    assert!(form.validate(today()).is_empty(), "assert loan.valid?");
    assert_eq!(
        form.rate_change_rows(),
        vec![RateRow::new("2026-02-01", "8.0")]
    );
    assert!(
        form.save(&db, today()).await.expect("the save runs"),
        "assert loan.save"
    );
    assert!(
        !form.changed_for_autosave(),
        "assert_not loan.changed_for_autosave?"
    );
    let reloaded = reload_loan(&db, form.loan()).await;
    assert_eq!(
        reloaded.variable_rate_schedule,
        json!({ "2026-02-01": "8.0" })
    );
    assert!(RateChangeForm::new(reloaded).validate(today()).is_empty());
}

/// Sure: test/models/loan/variable_rate_schedule_test.rb: "a rate change before origination is rejected but one on origination is accepted"
#[test]
fn a_rate_change_before_origination_is_rejected_but_one_on_origination_is_accepted() {
    let origination = date(2026, 1, 1);
    let mut form = RateChangeForm::new(build_loan(LoanBuild {
        rate_type: "variable",
        start_date: Some(origination),
        ..LoanBuild::default()
    }));

    form.set_rate_changes(&[RateRow::new("2025-12-31", "7.25")]);

    let errors = form.validate(today());
    assert!(!errors.is_empty(), "assert_not loan.valid?");
    assert!(
        base_errors(&errors).contains(&base_error(LoanErrorKind::RateChangeBeforeOrigination)),
        "errors.of_kind?(:base, :rate_change_before_origination)"
    );
    assert_eq!(
        form.rate_change_rows(),
        vec![RateRow::new("2025-12-31", "7.25")],
        "the invalid row remains available to redisplay"
    );

    form.set_rate_changes(&[RateRow::new(&origination.to_string(), "7.25")]);

    assert!(form.validate(today()).is_empty(), "assert loan.valid?");
    assert_eq!(
        form.loan().current_variable_rate(origination),
        Some(dec("7.25"))
    );
}

/// Sure: test/models/loan/variable_rate_schedule_test.rb: "rate change validation uses the account's first valuation when start date is blank"
#[tokio::test]
async fn rate_change_validation_uses_the_account_s_first_valuation_when_start_date_is_blank() {
    let db = fixture_db().await;
    let origination = date(2026, 1, 1);
    let account_id = create_loan_account_with(
        &db,
        dylan_family(),
        "Loan",
        "USD",
        dec("500000"),
        &LoanAttrs {
            subtype: Some("mortgage".to_string()),
            interest_rate: Some(dec("6")),
            term_months: Some(360),
            rate_type: Some("variable".to_string()),
            ..LoanAttrs::default()
        },
    )
    .await;
    common::create_valuation(
        &db,
        account_id,
        "Opening balance",
        origination,
        dec("500000"),
        "USD",
        "opening_anchor",
    )
    .await;
    let mut form = RateChangeForm::new(load_loan(&db, dylan_family(), account_id).await);

    form.set_rate_changes(&[RateRow::new("2025-12-31", "7.25")]);
    let errors = form.validate(today());
    assert!(
        !errors.is_empty(),
        "a rate change before the account's first valuation is invalid"
    );
    assert!(
        base_errors(&errors).contains(&base_error(LoanErrorKind::RateChangeBeforeOrigination)),
        "errors.of_kind?(:base, :rate_change_before_origination)"
    );

    form.set_rate_changes(&[RateRow::new(&origination.to_string(), "7.25")]);
    assert!(
        form.validate(today()).is_empty(),
        "a rate change on the account's first valuation is valid"
    );
}

/// Sure: test/models/loan/variable_rate_schedule_test.rb: "re-entering an effective date replaces that row rather than adding a second"
#[test]
fn re_entering_an_effective_date_replaces_that_row_rather_than_adding_a_second() {
    let mut form = RateChangeForm::new(build_loan(LoanBuild {
        rate_type: "variable",
        ..LoanBuild::default()
    }));

    form.set_rate_changes(&[
        RateRow::new("2026-04-01", "7.5"),
        RateRow::new("2026-04-01", "8.25"),
    ]);

    assert_eq!(
        form.loan().variable_rate_schedule,
        json!({ "2026-04-01": "8.25" })
    );
}

/// Sure: test/models/loan/variable_rate_schedule_test.rb: "incomplete and unparseable rows are captured while valid rows are parsed"
#[test]
fn incomplete_and_unparseable_rows_are_captured_while_valid_rows_are_parsed() {
    let mut form = RateChangeForm::new(build_loan(LoanBuild {
        rate_type: "variable",
        ..LoanBuild::default()
    }));

    form.set_rate_changes(&[
        RateRow::new("", "7.5"),
        RateRow::new("2026-04-01", ""),
        RateRow::new("not a date", "7.5"),
        RateRow::new("2026-05-01", "7.5"),
    ]);

    assert_eq!(
        form.loan().variable_rate_schedule,
        json!({ "2026-05-01": "7.5" })
    );
    assert_eq!(
        form.invalid_rate_changes().to_vec(),
        vec![
            RateRow::new("", "7.5"),
            RateRow::new("2026-04-01", ""),
            RateRow::new("not a date", "7.5"),
        ]
    );
}

/// Sure: test/models/loan/variable_rate_schedule_test.rb: "a rate outside the range the form declares is rejected, not persisted"
#[test]
fn a_rate_outside_the_range_the_form_declares_is_rejected_not_persisted() {
    let mut form = RateChangeForm::new(build_loan(LoanBuild {
        rate_type: "variable",
        ..LoanBuild::default()
    }));

    for bad in ["-1", "101", "1e1000"] {
        form.set_rate_changes(&[RateRow::new("2027-01-01", bad)]);

        assert_eq!(
            form.loan().variable_rate_schedule,
            json!({}),
            "{bad:?} should not have been stored"
        );
        assert_eq!(
            form.invalid_rate_changes().to_vec(),
            vec![RateRow::new("2027-01-01", bad)]
        );
        assert!(
            !form.validate(today()).is_empty(),
            "{bad:?} should fail validation so the form can redisplay it"
        );
    }
}

/// Sure: test/models/loan/variable_rate_schedule_test.rb: "the bounds themselves are accepted"
#[test]
fn the_bounds_themselves_are_accepted() {
    let mut form = RateChangeForm::new(build_loan(LoanBuild {
        rate_type: "variable",
        ..LoanBuild::default()
    }));
    form.set_rate_changes(&[
        RateRow::new("2027-01-01", "0"),
        RateRow::new("2028-01-01", "100"),
    ]);

    assert!(form.invalid_rate_changes().is_empty());
    assert_eq!(
        form.loan().variable_rate_schedule,
        json!({ "2027-01-01": "0.0", "2028-01-01": "100.0" })
    );
}

/// Sure: test/models/loan/variable_rate_schedule_test.rb: "changing an input the schedule is built from rebuilds the schedule"
///
/// The schedule is computed from the loan's columns on every read, so there is no memo to drop; the
/// reload reads the stored terms again.
#[tokio::test]
async fn changing_an_input_the_schedule_is_built_from_rebuilds_the_schedule() {
    let db = fixture_db().await;
    let loan = build_loan_db(
        &db,
        LoanBuild {
            rate_type: "variable",
            term_months: 24,
            start_date: Some(date(2026, 1, 1)),
            ..LoanBuild::default()
        },
    )
    .await;
    let mut form = RateChangeForm::new(loan);
    assert!(
        !form
            .loan()
            .amortization_schedule()
            .expect("amortizable")
            .re_amortising()
    );

    form.set_rate_changes(&[RateRow::new("2026-07-01", "18")]);
    assert!(
        form.loan()
            .amortization_schedule()
            .expect("amortizable")
            .re_amortising(),
        "rate_changes= must drop the memoised schedule"
    );

    let opening_payment = form
        .loan()
        .amortization_schedule()
        .expect("amortizable")
        .periodic_payment()
        .amount();
    form.loan_mut().interest_rate = Some(dec("9"));
    assert!(
        form.loan()
            .amortization_schedule()
            .expect("amortizable")
            .periodic_payment()
            .amount()
            > opening_payment,
        "interest_rate= must drop the memoised schedule"
    );

    form.loan_mut().term_months = Some(12);
    assert_eq!(
        form.loan()
            .amortization_schedule()
            .expect("amortizable")
            .payments()
            .len(),
        12,
        "term_months= must drop the memoised schedule"
    );

    let reloaded = reload_loan(&db, form.loan()).await;
    assert_eq!(
        reloaded
            .amortization_schedule()
            .expect("amortizable")
            .payments()
            .len(),
        24,
        "reload must drop the memoised schedule"
    );
}
