//! Sure: test/models/loan_progress_test.rb
//!
//! Progress through the term, the instalment the loan is on, and paydown. The loan is persisted and read
//! back through the store, as Sure's test reads it. Sure's `travel_to` dates are passed as `as_of`.

mod common;

use common::{
    LoanAttrs, create_loan_account_with, create_valuation, date, dec, dylan_family, fixture_db,
    load_loan, today,
};
use feat_loans::loan::Loan;
use kernel::db::Db;
use uuid::Uuid;

/// Sure's `setup`: 12,000 over 12 months at 0%, so 1,000 of principal a month and every figure below is
/// hand-computable.
async fn setup(db: &Db) -> (Uuid, Loan) {
    let attrs = LoanAttrs {
        subtype: Some("auto".to_string()),
        interest_rate: Some(dec("0")),
        term_months: Some(12),
        rate_type: Some("fixed".to_string()),
        start_date: Some(date(2026, 1, 15)),
        ..LoanAttrs::default()
    };
    let account_id = create_loan_account_with(
        db,
        dylan_family(),
        "Progress Loan",
        "USD",
        dec("12000"),
        &attrs,
    )
    .await;
    let loan = load_loan(db, dylan_family(), account_id).await;
    (account_id, loan)
}

/// Sure's `reloaded_loan`: a fresh read through the account, because `balance_paid_ratio` asks the
/// account for its balance.
async fn reloaded_loan(db: &Db, account_id: Uuid) -> Loan {
    load_loan(db, dylan_family(), account_id).await
}

/// Sure's `record_balance`: the fixture's opening valuation (what was borrowed, dated after nothing else),
/// then the account's balance column moved directly. Each test records once.
async fn record_balance(db: &Db, account_id: Uuid, amount: &str) {
    create_valuation(
        db,
        account_id,
        "Valuation",
        date(2026, 1, 15),
        dec("12000"),
        "USD",
        "reconciliation",
    )
    .await;
    sqlx::query("UPDATE accounts SET balance = $2 WHERE id = $1")
        .bind(account_id)
        .bind(dec(amount))
        .execute(db)
        .await
        .expect("the balance updates");
}

/// Sure's `assert_in_delta`'s test: `expected` is within `delta` of `actual`. Callers assert on it.
fn within_delta(expected: f64, actual: f64, delta: f64) -> bool {
    (expected - actual).abs() <= delta
}

/// Sure: test/models/loan_progress_test.rb: "a month counts once it has been served in full"
#[tokio::test]
async fn a_month_counts_once_it_has_been_served_in_full() {
    // Originated on 15 January, the loan is not one month in on 1 February -- it is on 15 February.
    let db = fixture_db().await;
    let (_, loan) = setup(&db).await;

    assert_eq!(loan.months_elapsed(date(2026, 1, 15)), 0);
    assert_eq!(loan.months_elapsed(date(2026, 2, 14)), 0);
    assert_eq!(loan.months_elapsed(date(2026, 2, 15)), 1);
    assert_eq!(loan.months_elapsed(date(2026, 7, 20)), 6);
}

/// Sure: test/models/loan_progress_test.rb: "nothing has elapsed before the loan was drawn down"
#[tokio::test]
async fn nothing_has_elapsed_before_the_loan_was_drawn_down() {
    let db = fixture_db().await;
    let (_, loan) = setup(&db).await;

    assert_eq!(loan.months_elapsed(date(2025, 12, 1)), 0);
}

/// Sure: test/models/loan_progress_test.rb: "a loan past its term is finished, not overrun"
#[tokio::test]
async fn a_loan_past_its_term_is_finished_not_overrun() {
    // Elapsed is clamped to the term and remaining floors at zero: a loan running past its last payment
    // is finished, not further in than it can be.
    let db = fixture_db().await;
    let (_, loan) = setup(&db).await;
    let past = date(2028, 1, 15);

    assert_eq!(loan.months_elapsed(past), 12);
    assert_eq!(loan.remaining_months(past), Some(0));
    assert_eq!(loan.is_finished(past), Some(true));
    assert_eq!(loan.is_finished(date(2026, 7, 15)), Some(false));
    assert_eq!(loan.remaining_months(date(2026, 7, 15)), Some(6));
}

/// Sure: test/models/loan_progress_test.rb: "a loan with no term has no remaining months to report"
#[tokio::test]
async fn a_loan_with_no_term_has_no_remaining_months_to_report() {
    let db = fixture_db().await;
    let (_, mut loan) = setup(&db).await;
    loan.term_months = None;

    assert_eq!(loan.remaining_months(today()), None);
    assert_eq!(loan.is_finished(today()), None);
}

/// Sure: test/models/loan_progress_test.rb: "the remaining balance comes from the schedule"
#[tokio::test]
async fn the_remaining_balance_comes_from_the_schedule() {
    // Read off the schedule rather than re-derived, so it cannot drift from the table beside it.
    let db = fixture_db().await;
    let (_, loan) = setup(&db).await;

    assert_eq!(
        loan.remaining_balance_at(1).expect("payment 1").amount(),
        dec("11000")
    );
    assert_eq!(
        loan.remaining_balance_at(6).expect("payment 6").amount(),
        dec("6000")
    );
    assert_eq!(
        loan.remaining_balance_at(12).expect("payment 12").amount(),
        dec("0")
    );
    assert!(
        loan.remaining_balance_at(13).is_none(),
        "there is no thirteenth payment"
    );
    assert!(loan.remaining_balance_at(0).is_none());
}

/// Sure: test/models/loan_progress_test.rb: "one instalment splits into principal, interest and premium"
#[tokio::test]
async fn one_instalment_splits_into_principal_interest_and_premium() {
    let db = fixture_db().await;
    let (_, mut loan) = setup(&db).await;
    loan.insurance_rate = Some(dec("1.2"));
    loan.insurance_rate_type = Some("level_term".to_string());

    let breakdown = loan
        .payment_breakdown(Some(1), today())
        .expect("payment 1 exists");

    assert_eq!(breakdown.number, 1);
    assert_eq!(breakdown.principal.amount(), dec("1000"));
    assert_eq!(
        breakdown.interest.amount(),
        dec("0"),
        "a 0% loan charges none"
    );
    assert_eq!(breakdown.insurance.amount(), dec("12"));
    assert_eq!(breakdown.total.amount(), dec("1012"));
    assert!(
        within_delta(1_000.0 / 1_012.0, breakdown.ratios.principal, 0.0001),
        "principal ratio {}",
        breakdown.ratios.principal
    );
    assert!(
        within_delta(12.0 / 1_012.0, breakdown.ratios.insurance, 0.0001),
        "insurance ratio {}",
        breakdown.ratios.insurance
    );
}

/// Sure: test/models/loan_progress_test.rb: "the breakdown defaults to the payment the loan is on"
#[tokio::test]
async fn the_breakdown_defaults_to_the_payment_the_loan_is_on() {
    // The default is the instalment the loan is CURRENTLY on, which is the one a borrower is about to
    // pay, not the one they last paid. Sure's `travel_to 2026-04-20` is the `as_of`.
    let db = fixture_db().await;
    let (_, loan) = setup(&db).await;

    let breakdown = loan
        .payment_breakdown(None, date(2026, 4, 20))
        .expect("the loan is on an instalment");
    assert_eq!(breakdown.number, 4);
}

/// Sure: test/models/loan_progress_test.rb: "a finished loan has no current instalment to break down"
#[tokio::test]
async fn a_finished_loan_has_no_current_instalment_to_break_down() {
    // A finished loan is on no instalment. Defaulting to months_elapsed + 1 asks for payment 13 of 12,
    // and the clamp would answer with the final payment, presenting a paid instalment as current.
    let db = fixture_db().await;
    let (_, loan) = setup(&db).await;

    let finished_on = date(2027, 2, 15);
    assert_eq!(
        loan.is_finished(finished_on),
        Some(true),
        "precondition: past the twelfth payment"
    );
    assert!(loan.payment_breakdown(None, finished_on).is_none());

    let month_before = date(2026, 12, 20);
    assert_eq!(
        loan.is_finished(month_before),
        Some(false),
        "the month before, the loan is still running"
    );
    assert_eq!(
        loan.payment_breakdown(None, month_before)
            .expect("the loan is on its last instalment")
            .number,
        12,
        "and is on its last payment"
    );
}

/// Sure: test/models/loan_progress_test.rb: "a loan whose schedule ended before its term has no current instalment"
#[tokio::test]
async fn a_loan_whose_schedule_ended_before_its_term_has_no_current_instalment() {
    // The schedule is shorter than term_months. Once its last payment is behind the borrower there is no
    // current instalment, even though the term is still running; the clamp would otherwise present the
    // final, paid one as current.
    let db = fixture_db().await;
    let (_, loan) = setup(&db).await;
    let schedule = loan.amortization_schedule().expect("the loan amortises");
    let short = &schedule.payments()[..10];

    assert_eq!(
        loan.payment_breakdown_over(short, None, date(2026, 10, 20))
            .expect("on an instalment")
            .number,
        10,
        "still on its last payment"
    );
    assert_eq!(
        loan.is_finished(date(2026, 11, 20)),
        Some(false),
        "precondition: the term runs on"
    );
    assert!(
        loan.payment_breakdown_over(short, None, date(2026, 11, 20))
            .is_none(),
        "but the schedule has nothing left"
    );
}

/// Sure: test/models/loan_progress_test.rb: "the current instalment is the one for the date asked about"
#[tokio::test]
async fn the_current_instalment_is_the_one_for_the_date_asked_about() {
    // The reference date is the caller's, like every other progress reader's.
    let db = fixture_db().await;
    let (_, loan) = setup(&db).await;

    assert_eq!(
        loan.payment_breakdown(None, date(2026, 4, 20))
            .expect("on an instalment")
            .number,
        4
    );
    assert_eq!(
        loan.payment_breakdown(None, date(2026, 7, 20))
            .expect("on an instalment")
            .number,
        7
    );
    assert!(
        loan.payment_breakdown(None, date(2027, 2, 15)).is_none(),
        "finished by then"
    );
}

/// Sure: test/models/loan_progress_test.rb: "a payment number past the end clamps to the last instalment"
#[tokio::test]
async fn a_payment_number_past_the_end_clamps_to_the_last_instalment() {
    let db = fixture_db().await;
    let (_, loan) = setup(&db).await;

    assert_eq!(
        loan.payment_breakdown(Some(99), today())
            .expect("clamped to the last payment")
            .number,
        12
    );
}

/// Sure: test/models/loan_progress_test.rb: "a loan with nothing to amortise has no breakdown"
#[tokio::test]
async fn a_loan_with_nothing_to_amortise_has_no_breakdown() {
    let db = fixture_db().await;
    let (_, mut loan) = setup(&db).await;
    loan.term_months = Some(0);

    assert!(loan.payment_breakdown(None, today()).is_none());
}

/// Sure: test/models/loan_progress_test.rb: "paydown is measured against the balance, not the schedule"
#[tokio::test]
async fn paydown_is_measured_against_the_balance_not_the_schedule() {
    // Measured against the account's balance, not the schedule: the schedule says what was promised,
    // the balance says what happened.
    let db = fixture_db().await;
    let (account_id, loan) = setup(&db).await;

    assert_eq!(loan.balance_paid_ratio(), Some(0.0));

    record_balance(&db, account_id, "3000").await;

    let reloaded = reloaded_loan(&db, account_id).await;
    assert_eq!(
        reloaded
            .original_balance()
            .expect("the account has a balance")
            .amount(),
        dec("12000"),
        "the opening balance stands"
    );
    let ratio = reloaded.balance_paid_ratio().expect("a paydown");
    assert!(within_delta(0.75, ratio, 0.0001), "paydown {ratio}");

    let segments = reloaded.to_donut_segments().expect("the ring has segments");
    assert!(
        within_delta(0.75, segments[0].amount, 0.0001),
        "paid segment {}",
        segments[0].amount
    );
    assert!(
        within_delta(0.25, segments[1].amount, 0.0001),
        "unused segment {}",
        segments[1].amount
    );
}

/// Sure: test/models/loan_progress_test.rb: "a debt recorded negative reads the same as one recorded positive"
#[tokio::test]
async fn a_debt_recorded_negative_reads_the_same_as_one_recorded_positive() {
    // A negative balance is the same debt written with the other sign, which imports and manual entry
    // both produce.
    let db = fixture_db().await;
    let (account_id, _) = setup(&db).await;

    record_balance(&db, account_id, "-3000").await;

    let ratio = reloaded_loan(&db, account_id)
        .await
        .balance_paid_ratio()
        .expect("a paydown");
    assert!(within_delta(0.75, ratio, 0.0001), "paydown {ratio}");
}

/// Sure: test/models/loan_progress_test.rb: "a cleared loan is fully repaid"
#[tokio::test]
async fn a_cleared_loan_is_fully_repaid() {
    let db = fixture_db().await;
    let (account_id, _) = setup(&db).await;

    record_balance(&db, account_id, "0").await;

    assert_eq!(
        reloaded_loan(&db, account_id).await.balance_paid_ratio(),
        Some(1.0)
    );
}

/// Sure: test/models/loan_progress_test.rb: "owing more than was borrowed is not negative progress"
#[tokio::test]
async fn owing_more_than_was_borrowed_is_not_negative_progress() {
    // A balance above what was borrowed -- arrears, capitalised interest, a redraw -- is no progress
    // rather than negative progress.
    let db = fixture_db().await;
    let (account_id, _) = setup(&db).await;

    record_balance(&db, account_id, "15000").await;

    assert_eq!(
        reloaded_loan(&db, account_id).await.balance_paid_ratio(),
        Some(0.0)
    );
}
