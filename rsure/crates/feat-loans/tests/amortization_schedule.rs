//! Sure: test/models/loan/amortization_schedule_test.rb. The loans are built in memory, so the
//! account has no valuation and what was borrowed is the balance, as in Sure's test.

mod common;

use chrono::NaiveDate;
use common::{LoanAttrs, date, dec, memory_loan};
use feat_loans::engine::amortization_schedule::{AmortizationSchedule, NewSchedule};
use feat_loans::loan::Loan;
use rust_decimal::Decimal;

/// The keyword arguments of Sure's `build_schedule`, at the defaults of that helper.
struct Built {
    principal: &'static str,
    annual_rate: &'static str,
    term_months: i32,
    start_date: NaiveDate,
    currency: &'static str,
}

impl Default for Built {
    fn default() -> Self {
        Self {
            principal: "500000",
            annual_rate: "3.5",
            term_months: 360,
            start_date: date(2026, 1, 1),
            currency: "USD",
        }
    }
}

/// `build_schedule(...)`: no rate resolver, and the default day count.
fn build_schedule(args: Built) -> AmortizationSchedule {
    AmortizationSchedule::new(NewSchedule {
        principal: dec(args.principal),
        annual_rate: dec(args.annual_rate),
        term_months: args.term_months,
        start_date: args.start_date,
        currency: args.currency,
        rate_resolver: None,
        day_count_convention: None,
    })
    .expect("the schedule builds")
}

/// `loan_account(interest_rate:, term_months:, rate_type:).loan`: a mortgage on a 500,000 USD
/// account, in memory.
fn loan_account(interest_rate: &str, term_months: i32, rate_type: &str) -> Loan {
    memory_loan(
        "USD",
        dec("500000"),
        &LoanAttrs {
            subtype: Some("mortgage".to_string()),
            interest_rate: Some(dec(interest_rate)),
            term_months: Some(term_months),
            rate_type: Some(rate_type.to_string()),
            ..LoanAttrs::default()
        },
    )
}

/// Sure: test/models/loan/amortization_schedule_test.rb: "builds one payment per month of the term"
#[test]
fn builds_one_payment_per_month_of_the_term() {
    let schedule = build_schedule(Built::default());

    assert_eq!(schedule.payments().len(), 360);
    assert_eq!(
        schedule.payments().first().expect("a first payment").number,
        1
    );
    assert_eq!(
        schedule.payments().last().expect("a last payment").number,
        360
    );
}

/// Sure: test/models/loan/amortization_schedule_test.rb: "level payment matches the standard amortization formula"
#[test]
fn level_payment_matches_the_standard_amortization_formula() {
    assert_eq!(
        build_schedule(Built::default()).periodic_payment().amount(),
        dec("2245.22")
    );
}

/// Sure: test/models/loan/amortization_schedule_test.rb: "first payment is mostly interest and last payment is mostly principal"
#[test]
fn first_payment_is_mostly_interest_and_last_payment_is_mostly_principal() {
    let schedule = build_schedule(Built::default());
    let first = schedule.payments().first().expect("a first payment");
    let last = schedule.payments().last().expect("a last payment");

    // 500,000 at 3.5% => 1,458.33 of interest in month one.
    assert_eq!(first.interest.amount(), dec("1458.33"));
    assert_eq!(first.principal.amount(), dec("786.89"));
    assert!(first.interest.amount() > first.principal.amount());
    assert!(last.principal.amount() > last.interest.amount());
}

/// Sure: test/models/loan/amortization_schedule_test.rb: "amortizes down to exactly zero"
#[test]
fn amortizes_down_to_exactly_zero() {
    let schedule = build_schedule(Built::default());

    assert_eq!(
        schedule
            .payments()
            .last()
            .expect("a last payment")
            .ending_balance
            .amount(),
        dec("0")
    );
}

/// Sure: test/models/loan/amortization_schedule_test.rb: "principal portions sum to the original principal"
#[test]
fn principal_portions_sum_to_the_original_principal() {
    let schedule = build_schedule(Built::default());
    let total_principal: Decimal = schedule
        .payments()
        .iter()
        .map(|payment| payment.principal.amount())
        .sum();

    assert_eq!(total_principal, dec("500000"));
}

/// Sure: test/models/loan/amortization_schedule_test.rb: "total paid is principal plus total interest"
#[test]
fn total_paid_is_principal_plus_total_interest() {
    let schedule = build_schedule(Built::default());

    // Slightly above the naive payment*term figure because interest is rounded to cents every
    // month, exactly as a lender's table does.
    assert_eq!(schedule.total_interest().amount(), dec("308281.36"));
    assert_eq!(
        schedule.principal() + schedule.total_interest().amount(),
        schedule.total_paid().amount()
    );
}

/// Sure: test/models/loan/amortization_schedule_test.rb: "payment dates step monthly from origination"
#[test]
fn payment_dates_step_monthly_from_origination() {
    let schedule = build_schedule(Built {
        start_date: date(2026, 1, 31),
        ..Built::default()
    });

    assert_eq!(schedule.payments()[0].date, date(2026, 2, 28));
    assert_eq!(schedule.payments()[1].date, date(2026, 3, 31));
}

/// Sure: test/models/loan/amortization_schedule_test.rb: "payoff date is the last payment date"
#[test]
fn payoff_date_is_the_last_payment_date() {
    let schedule = build_schedule(Built {
        start_date: date(2026, 1, 1),
        term_months: 12,
        ..Built::default()
    });

    assert_eq!(schedule.payoff_date(), Some(date(2027, 1, 1)));
}

/// Sure: test/models/loan/amortization_schedule_test.rb: "handles a zero-interest loan with straight-line principal"
#[test]
fn handles_a_zero_interest_loan_with_straight_line_principal() {
    let schedule = build_schedule(Built {
        annual_rate: "0",
        term_months: 10,
        principal: "1000",
        ..Built::default()
    });

    assert_eq!(schedule.periodic_payment().amount(), dec("100"));
    assert!(
        schedule
            .payments()
            .iter()
            .all(|payment| payment.interest.amount().is_zero())
    );
    assert_eq!(schedule.total_interest().amount(), dec("0"));
    assert_eq!(
        schedule
            .payments()
            .last()
            .expect("a last payment")
            .ending_balance
            .amount(),
        dec("0")
    );
}

/// Sure: test/models/loan/amortization_schedule_test.rb: "rounds to whole units for a currency without minor units"
#[test]
fn rounds_to_whole_units_for_a_currency_without_minor_units() {
    let schedule = build_schedule(Built {
        currency: "JPY",
        principal: "1000000",
        annual_rate: "2",
        term_months: 12,
        ..Built::default()
    });

    assert!(
        schedule
            .payments()
            .iter()
            .all(|payment| payment.payment.amount().fract().is_zero())
    );
    assert_eq!(
        schedule
            .payments()
            .last()
            .expect("a last payment")
            .ending_balance
            .amount(),
        dec("0")
    );
}

/// Sure: test/models/loan/amortization_schedule_test.rb: "returns no payments when the term is zero"
#[test]
fn returns_no_payments_when_the_term_is_zero() {
    assert!(
        build_schedule(Built {
            term_months: 0,
            ..Built::default()
        })
        .payments()
        .is_empty()
    );
    assert_eq!(
        build_schedule(Built {
            term_months: 0,
            ..Built::default()
        })
        .payoff_date(),
        None
    );
    assert_eq!(
        build_schedule(Built {
            term_months: 0,
            ..Built::default()
        })
        .periodic_payment()
        .amount(),
        dec("0")
    );
    assert_eq!(
        build_schedule(Built {
            principal: "0",
            ..Built::default()
        })
        .periodic_payment()
        .amount(),
        dec("0")
    );
}

/// Sure: test/models/loan/amortization_schedule_test.rb: "keeps the periods it built when rounding clears the balance early"
#[test]
fn keeps_the_periods_it_built_when_rounding_clears_the_balance_early() {
    // 10 over 51 months rounds to a 0.20 payment, which pays the loan off in 50.
    let schedule = build_schedule(Built {
        principal: "10",
        annual_rate: "0",
        term_months: 51,
        ..Built::default()
    });
    let last = schedule.payments().last().expect("a last payment");

    assert_eq!(schedule.payments().len(), 50);
    assert_eq!(last.ending_balance.amount(), dec("0"));
    assert_eq!(schedule.total_paid().amount(), dec("10"));
    assert_eq!(Some(last.date), schedule.payoff_date());
}

/// Sure: test/models/loan/amortization_schedule_test.rb: "payment_for finds the payment landing in a given month"
#[test]
fn payment_for_finds_the_payment_landing_in_a_given_month() {
    let schedule = build_schedule(Built {
        start_date: date(2026, 1, 1),
        term_months: 12,
        ..Built::default()
    });

    assert_eq!(
        schedule
            .payment_for(date(2026, 4, 17))
            .expect("April 2026 is in the term")
            .number,
        3
    );
    assert!(schedule.payment_for(date(2030, 1, 1)).is_none());
}

/// Sure: test/models/loan/amortization_schedule_test.rb: "builds from a loan record"
#[test]
fn builds_from_a_loan_record() {
    let loan = loan_account("3.5", 360, "fixed");

    assert_eq!(
        AmortizationSchedule::for_loan(&loan)
            .expect("the loan is amortizable")
            .periodic_payment()
            .amount(),
        dec("2245.22")
    );
}

/// Sure: test/models/loan/amortization_schedule_test.rb: "is buildable for a variable rate loan"
///
/// Reversed by #104 in Sure: a variable loan was excluded while a schedule could only be built off
/// one rate. It now re-amortises at each recorded change.
#[test]
fn is_buildable_for_a_variable_rate_loan() {
    let loan = loan_account("3.5", 360, "variable");

    assert!(AmortizationSchedule::for_loan(&loan).is_some());
}

/// Sure: test/models/loan/amortization_schedule_test.rb: "is buildable for a provider's own rate type"
///
/// A rate type outside the form's vocabulary is still a rate type, and such a loan is variable
/// rather than unknown.
#[test]
fn is_buildable_for_a_provider_s_own_rate_type() {
    let loan = loan_account("3.5", 360, "teaser");

    assert!(AmortizationSchedule::for_loan(&loan).is_some());
}

/// Sure: test/models/loan/amortization_schedule_test.rb: "is not buildable for a blank rate type"
#[test]
fn is_not_buildable_for_a_blank_rate_type() {
    let loan = loan_account("3.5", 360, "");

    assert!(AmortizationSchedule::for_loan(&loan).is_none());
}
