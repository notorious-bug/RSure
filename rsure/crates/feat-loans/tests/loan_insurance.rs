//! Sure: test/models/loan_insurance_test.rb
//!
//! The premium is charged alongside the instalment, on the schedule the loan runs. The loans are built
//! in memory: a policy reads no ledger.

mod common;

use common::{LoanAttrs, date, dec, memory_loan};
use feat_loans::loan::Loan;
use rust_decimal::Decimal;

/// Sure's `build_loan(insurance_rate:, insurance_rate_type:, balance:, term:, rate:)`. `rate` is an
/// annual percentage. A 12,000 loan over 12 months at 0% repays 1,000 a month, so every outstanding
/// balance is a round number and each premium is hand-computable.
fn build_loan(
    insurance_rate: Option<&str>,
    insurance_rate_type: Option<&str>,
    balance: i64,
    term: i32,
    rate: &str,
) -> Loan {
    memory_loan(
        "USD",
        Decimal::from(balance),
        &LoanAttrs {
            subtype: Some("mortgage".to_string()),
            interest_rate: Some(dec(rate)),
            term_months: Some(term),
            rate_type: Some("fixed".to_string()),
            start_date: Some(date(2026, 1, 1)),
            insurance_rate: insurance_rate.map(dec),
            insurance_rate_type: insurance_rate_type.map(str::to_string),
            ..LoanAttrs::default()
        },
    )
}

/// The premium amounts of a loan's policy, oldest first.
fn premium_amounts(loan: &Loan) -> Vec<Decimal> {
    loan.insurance()
        .expect("the loan carries a premium")
        .premiums()
        .iter()
        .map(|premium| premium.amount.amount())
        .collect()
}

/// Sure: test/models/loan_insurance_test.rb: "a level-term premium is charged on the original principal every period"
#[test]
fn a_level_term_premium_is_charged_on_the_original_principal_every_period() {
    // A level-term premium is charged on what was borrowed, for the life of the loan, so it does not
    // fall as the loan is repaid: 12,000 * 0.1% = 12 every month, twelve times.
    let loan = build_loan(Some("1.2"), Some("level_term"), 12_000, 12, "0");

    let amounts = premium_amounts(&loan);

    assert_eq!(amounts.len(), 12);
    assert_eq!(
        amounts,
        vec![dec("12"); 12],
        "a level premium does not decrease"
    );
    assert_eq!(loan.total_insurance().amount(), dec("144"));
}

/// Sure: test/models/loan_insurance_test.rb: "a decreasing premium follows the outstanding balance"
#[test]
fn a_decreasing_premium_follows_the_outstanding_balance() {
    // A decreasing premium is charged on what is still outstanding at the START of the period: 12,000
    // in month one, then 11,000, and so on to 1,000.
    let loan = build_loan(Some("1.2"), Some("decreasing_life"), 12_000, 12, "0");

    let amounts = premium_amounts(&loan);

    let expected: Vec<Decimal> = (1..=12).map(|month| Decimal::from(13 - month)).collect();
    assert_eq!(amounts, expected);
    assert_eq!(
        loan.total_insurance().amount(),
        dec("78"),
        "12 + 11 + ... + 1"
    );
}

/// Sure: test/models/loan_insurance_test.rb: "a premium with no type recorded is read as decreasing"
#[test]
fn a_premium_with_no_type_recorded_is_read_as_decreasing() {
    // A rate with no type recorded is read as decreasing, which never overstates the cost of a policy
    // the borrower has not described.
    let loan = build_loan(Some("1.2"), None, 12_000, 12, "0");

    assert_eq!(loan.total_insurance().amount(), dec("78"));
    assert!(
        !loan
            .insurance()
            .expect("the loan carries a premium")
            .is_level_term()
    );
}

/// Sure: test/models/loan_insurance_test.rb: "no premium is recorded, so there is nothing to charge"
#[test]
fn no_premium_is_recorded_so_there_is_nothing_to_charge() {
    let loan = build_loan(None, None, 12_000, 12, "0");

    assert!(loan.insurance().is_none());
    assert_eq!(
        loan.total_insurance().amount(),
        dec("0"),
        "money, not nil, so a view can add it"
    );
    assert_eq!(loan.total_insurance().currency().iso_code, "USD");
}

/// Sure: test/models/loan_insurance_test.rb: "the total cost is the schedule's total plus the premium"
#[test]
fn the_total_cost_is_the_schedule_s_total_plus_the_premium() {
    // The cost of the loan is what the schedule has the borrower repay, plus the premium beside it.
    // The premium is NOT inside the instalment, so it has to be added. Measured as a delta: the same
    // loan with and without the policy.
    let mut loan = build_loan(None, None, 12_000, 12, "6");
    let schedule = loan.amortization_schedule().expect("the loan amortises");

    assert!(
        schedule.total_interest().amount() > Decimal::ZERO,
        "or this proves nothing about interest"
    );
    assert_eq!(
        loan.total_cost(),
        Some(schedule.total_paid()),
        "no premium: the Schedule tab's figure exactly"
    );

    let uninsured = loan.total_cost().expect("the loan amortises");
    loan.insurance_rate = Some(dec("1.2"));
    loan.insurance_rate_type = Some("level_term".to_string());

    assert_eq!(
        (loan.total_cost().expect("the loan amortises") - uninsured).amount(),
        dec("144"),
        "the policy adds its premium and nothing else; a level premium does not care what the interest rate is"
    );
}

/// Sure: test/models/loan_insurance_test.rb: "a loan with nothing to amortise has no cost to report"
#[test]
fn a_loan_with_nothing_to_amortise_has_no_cost_to_report() {
    let loan = build_loan(Some("1.2"), Some("level_term"), 12_000, 0, "0");

    assert!(loan.amortization_schedule().is_none());
    assert!(loan.insurance().is_none());
    assert!(
        loan.total_cost().is_none(),
        "nil rather than a cost with no interest in it"
    );
}

/// Sure: test/models/loan_insurance_test.rb: "changing a rate drops the memoised premium"
#[test]
fn changing_a_rate_drops_the_memoised_premium() {
    // The memo has to drop when either the premium's own inputs or the schedule's change, or a loan
    // re-read after an edit answers with the old policy. The premium is computed afresh on each read,
    // so the figures below must follow each edit.
    let mut loan = build_loan(Some("1.2"), Some("level_term"), 12_000, 12, "0");

    assert_eq!(loan.total_insurance().amount(), dec("144"));

    loan.insurance_rate = Some(dec("2.4"));
    assert_eq!(
        loan.total_insurance().amount(),
        dec("288"),
        "the premium's own input"
    );

    loan.insurance_rate_type = Some("decreasing_life".to_string());
    assert_eq!(loan.total_insurance().amount(), dec("156"), "and its type");

    loan.term_months = Some(6);
    assert_eq!(
        loan.insurance()
            .expect("the loan carries a premium")
            .premiums()
            .len(),
        6,
        "and the schedule it is charged against"
    );
}
