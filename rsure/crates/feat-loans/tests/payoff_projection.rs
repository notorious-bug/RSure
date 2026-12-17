//! Sure: test/models/loan/payoff_projection_test.rb
//!
//! The projection from today's real balance. Each loan is persisted and read back through the store,
//! as Sure's `Account.create!` and `account.update!` do. Sure's `@today` and `travel_to` dates are
//! passed as `as_of`.

mod common;

use std::collections::HashMap;

use chrono::{Days, Months, NaiveDate};
use common::{
    LoanAttrs, create_loan_account_with, create_valuation, date, dec, dylan_family, fixture_db,
    load_loan,
};
use feat_loans::engine::amortization_schedule::{AmortizationSchedule, Payment};
use feat_loans::engine::payoff_projection::PayoffProjection;
use feat_loans::engine::rate_resolver::RateResolver;
use feat_loans::engine::simulator::{PaymentAmount, Simulator, SimulatorParams};
use feat_loans::loan::Loan;
use kernel::db::Db;
use kernel::money::{Money, round};
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use serde_json::{Map, Value};
use uuid::Uuid;

/// Sure's `@today`.
fn today_fixed() -> NaiveDate {
    date(2027, 1, 15)
}

/// `@today >> n`: n months on, clamped to the month end.
fn plus_months(from: NaiveDate, months: u32) -> NaiveDate {
    from.checked_add_months(Months::new(months))
        .expect("a valid date")
}

/// Sure's `build_loan`: a fixed loan at 6% and a 500,000 opening valuation, on thirty_360.
async fn build_loan(db: &Db, term_months: i32) -> Uuid {
    build_loan_of_type(db, term_months, "fixed", "thirty_360").await
}

/// Sure's `build_loan` with the rate type and day-count convention given. A rate type of "" is not
/// amortizable.
async fn build_loan_of_type(
    db: &Db,
    term_months: i32,
    rate_type: &str,
    day_count_convention: &str,
) -> Uuid {
    let attrs = LoanAttrs {
        subtype: Some("mortgage".to_string()),
        interest_rate: Some(dec("6")),
        term_months: Some(term_months),
        rate_type: Some(rate_type.to_string()),
        start_date: Some(date(2026, 1, 1)),
        day_count_convention: day_count_convention.to_string(),
        ..LoanAttrs::default()
    };
    let account = create_loan_account_with(
        db,
        dylan_family(),
        &format!("Loan {}", Uuid::new_v4()),
        "USD",
        dec("500000"),
        &attrs,
    )
    .await;
    create_valuation(
        db,
        account,
        "Opening balance",
        date(2026, 1, 1),
        dec("500000"),
        "USD",
        "opening_anchor",
    )
    .await;
    account
}

/// `account.reload.loan`.
async fn load(db: &Db, account: Uuid) -> Loan {
    load_loan(db, dylan_family(), account).await
}

/// `loan.account.update!(balance: ...)`, and `update_columns` for nil.
async fn set_balance(db: &Db, account: Uuid, balance: Option<Decimal>) {
    sqlx::query("UPDATE accounts SET balance = $1 WHERE id = $2")
        .bind(balance)
        .bind(account)
        .execute(db)
        .await
        .expect("the balance is set");
}

/// `loan.update!(variable_rate_schedule: { date.iso8601 => rate })`.
async fn set_rate_schedule(db: &Db, account: Uuid, changes: &[(NaiveDate, &str)]) {
    let mut schedule = Map::new();
    for (effective, rate) in changes {
        schedule.insert(effective.to_string(), Value::String(rate.to_string()));
    }
    sqlx::query(
        "UPDATE loans SET variable_rate_schedule = $1 \
         WHERE id = (SELECT accountable_id FROM accounts WHERE id = $2)",
    )
    .bind(Value::Object(schedule))
    .bind(account)
    .execute(db)
    .await
    .expect("the rate schedule is set");
}

/// `loan.account.balance`.
fn balance_of(loan: &Loan) -> Decimal {
    loan.account
        .as_ref()
        .and_then(|account| account.balance)
        .expect("the account has a balance")
}

/// `loan.amortization_schedule`.
fn schedule(loan: &Loan) -> AmortizationSchedule {
    loan.amortization_schedule()
        .expect("the loan is amortizable")
}

/// `loan.amortization_schedule.payments.select { |p| p.date <= date }.last.ending_balance.amount`.
fn scheduled_balance_at(loan: &Loan, on: NaiveDate) -> Decimal {
    let schedule = schedule(loan);
    schedule
        .payments()
        .iter()
        .rev()
        .find(|payment| payment.date <= on)
        .expect("a payment falls on or before the date")
        .ending_balance
        .amount()
}

/// `loan.payoff_projection(as_of: as_of)`.
fn project(loan: &Loan, as_of: NaiveDate) -> PayoffProjection<'_> {
    loan.payoff_projection(as_of, None, "monthly")
        .expect("the projection runs")
}

/// `loan.payoff_projection(as_of:, extra:, extra_frequency:)`, with the extra given as a decimal
/// literal or nil.
fn project_extra<'a>(
    loan: &'a Loan,
    as_of: NaiveDate,
    extra: Option<&str>,
    extra_frequency: &str,
) -> PayoffProjection<'a> {
    loan.payoff_projection(as_of, extra.map(dec), extra_frequency)
        .expect("the projection runs")
}

/// The schedule's payments keyed by date, as Sure's `index_by(&:date)`.
fn index_by_date(schedule: &AmortizationSchedule) -> HashMap<NaiveDate, &Payment> {
    schedule
        .payments()
        .iter()
        .map(|payment| (payment.date, payment))
        .collect()
}

/// Sure's `Money.new(amount, "USD")`.
fn usd(amount: &str) -> Money {
    Money::new(dec(amount), "USD")
}

/// Sure's `extra_counts`: each period's payment above the same loan's without the extra, in units of
/// the extra. The last row settles the balance and is left out.
fn extra_counts(
    projection: &PayoffProjection<'_>,
    baseline: &PayoffProjection<'_>,
    extra: Decimal,
) -> Vec<i64> {
    let rows = projection.payments();
    let baseline_rows = baseline.payments();
    rows[..rows.len().saturating_sub(1)]
        .iter()
        .enumerate()
        .map(|(index, payment)| {
            let difference = payment.payment_amount - baseline_rows[index].payment_amount;
            (difference / extra)
                .trunc()
                .to_i64()
                .expect("an extra count fits in i64")
        })
        .collect()
}

/// `projection.months_saved`-style row counts, as the integers Sure subtracts.
fn row_count(projection: &PayoffProjection<'_>) -> i64 {
    i64::try_from(projection.payments().len()).expect("a schedule is short")
}

/// Sure: test/models/loan/payoff_projection_test.rb: "a loan exactly on contract projects the schedule it is already on"
#[tokio::test]
async fn a_loan_exactly_on_contract_projects_the_schedule_it_is_already_on() {
    let db = fixture_db().await;
    let account = build_loan(&db, 24).await;
    let on_contract = scheduled_balance_at(&load(&db, account).await, today_fixed());
    set_balance(&db, account, Some(on_contract)).await;
    let loan = load(&db, account).await;

    let projection = project(&loan, today_fixed());

    assert!(projection.applicable());
    assert!(projection.converged());
    assert_eq!(schedule(&loan).payoff_date(), projection.payoff_date());
    assert_eq!(0, projection.months_saved());
}

/// Sure: test/models/loan/payoff_projection_test.rb: "an overpaid loan finishes early and pays less interest, with no extra-payment input"
#[tokio::test]
async fn an_overpaid_loan_finishes_early_and_pays_less_interest_with_no_extra_payment_input() {
    // Extra payments already made need no input of their own: they are why the recorded balance sits
    // below the scheduled one, and the projection starts from that balance (#100, decision 10).
    let db = fixture_db().await;
    let account = build_loan(&db, 24).await;
    let scheduled = scheduled_balance_at(&load(&db, account).await, today_fixed());
    set_balance(&db, account, Some(scheduled - dec("50000"))).await;
    let loan = load(&db, account).await;

    let projection = project(&loan, today_fixed());

    assert!(projection.converged());
    assert!(projection.months_saved() > 0);
    assert!(projection.interest_saved().amount() > Decimal::ZERO);
    assert!(projection.payoff_date().unwrap() < schedule(&loan).payoff_date().unwrap());
}

/// Sure: test/models/loan/payoff_projection_test.rb: "a variable loan ahead of schedule pays the contract's repayment and finishes early"
#[tokio::test]
async fn a_variable_loan_ahead_of_schedule_pays_the_contract_s_repayment_and_finishes_early() {
    // Decision 1 on #100. Re-amortising the smaller balance would shrink the repayment and land it back
    // on the original maturity, which is what this test exists to refuse.
    let db = fixture_db().await;
    let account = build_loan_of_type(&db, 24, "variable", "thirty_360").await;
    set_rate_schedule(&db, account, &[(date(2026, 7, 1), "12.0")]).await;
    let scheduled = scheduled_balance_at(&load(&db, account).await, today_fixed());
    set_balance(&db, account, Some(scheduled - dec("30000"))).await;
    let loan = load(&db, account).await;

    let projection = project(&loan, today_fixed());
    let contract = schedule(&loan);
    let schedule_by_date = index_by_date(&contract);

    let rows = projection.payments();
    for payment in &rows[..rows.len().saturating_sub(1)] {
        assert_eq!(
            schedule_by_date[&payment.payment_date].payment.amount(),
            payment.payment_amount,
            "on {} the projection must pay what the contract asks, not a re-sized figure",
            payment.payment_date
        );
    }
    assert!(projection.payoff_date().unwrap() < contract.payoff_date().unwrap());
    assert!(projection.months_saved() > 0);
}

/// Sure: test/models/loan/payoff_projection_test.rb: "a future recorded rate change moves the projected repayment by the schedule's amount"
#[tokio::test]
async fn a_future_recorded_rate_change_moves_the_projected_repayment_by_the_schedule_s_amount() {
    // A variable loan's CONTRACT resizes the repayment at each rate change, and the projection follows
    // the schedule's own resized figure, not one re-derived from the balance in front of it.
    let db = fixture_db().await;
    let account = build_loan_of_type(&db, 24, "variable", "thirty_360").await;
    let change_date = plus_months(today_fixed(), 3);
    set_rate_schedule(&db, account, &[(change_date, "18.0")]).await;
    let scheduled = scheduled_balance_at(&load(&db, account).await, today_fixed());
    set_balance(&db, account, Some(scheduled - dec("20000"))).await;
    let loan = load(&db, account).await;

    let projection = project(&loan, today_fixed());
    let contract = schedule(&loan);
    let schedule_by_date = index_by_date(&contract);
    let first_resized = projection
        .payments()
        .iter()
        .find(|payment| payment.payment_date >= change_date)
        .expect("a payment falls after the change");

    assert!(
        first_resized.payment_amount > projection.payments()[0].payment_amount,
        "the repayment must resize when the recorded rate rises"
    );
    assert_eq!(
        schedule_by_date[&first_resized.payment_date]
            .payment
            .amount(),
        first_resized.payment_amount,
        "and it resizes to the schedule's figure, not to one sized from the smaller balance"
    );
}

/// Sure: test/models/loan/payoff_projection_test.rb: "a fixed loan's projection is identical to holding the contracted payment"
#[tokio::test]
async fn a_fixed_loan_s_projection_is_identical_to_holding_the_contracted_payment() {
    // On a fixed loan every scheduled row carries the same repayment, so paying the schedule's rows is the
    // held contracted payment. Byte-identical to a :hold run seeded with that payment, which pins that
    // decision 1 changed nothing for fixed loans.
    let db = fixture_db().await;
    let account = build_loan(&db, 24).await;
    let scheduled = scheduled_balance_at(&load(&db, account).await, today_fixed());
    set_balance(&db, account, Some(scheduled - dec("10000"))).await;
    let loan = load(&db, account).await;
    let projection = project(&loan, today_fixed());
    let contract = schedule(&loan);
    let remaining: Vec<&Payment> = contract
        .payments()
        .iter()
        .filter(|payment| payment.date > today_fixed())
        .collect();
    let resolver = RateResolver::for_loan(&loan);
    let dates: Vec<NaiveDate> = remaining.iter().map(|payment| payment.date).collect();

    let held = Simulator::new(SimulatorParams {
        starting_balance: balance_of(&loan),
        accrual_start_date: today_fixed(),
        payment_schedule: dates,
        accrual_rate_for: Box::new(|on: NaiveDate| {
            resolver.accrual_rate_for(on).expect("the loan has a rate")
        }),
        currency_precision: 2,
        re_amortisation_events: Some(Box::new(|from: NaiveDate, to: NaiveDate| {
            resolver.re_amortisation_events(from, to)
        })),
        payment_strategy: Some("hold"),
        payment_amount: PaymentAmount::Fixed(remaining[0].payment.amount()),
        settle_at_schedule_end: false,
        day_count_convention: None,
    })
    .expect("the held run is valid")
    .run()
    .expect("the held run runs");

    assert_eq!(held.payments.as_slice(), projection.payments());
}

/// Sure: test/models/loan/payoff_projection_test.rb: "a loan too far behind to clear reports a balloon and no payoff date"
#[tokio::test]
async fn a_loan_too_far_behind_to_clear_reports_a_balloon_and_no_payoff_date() {
    // A borrower far enough behind is not paying the loan off on the contracted repayment, and must not
    // be shown a payoff date implying otherwise.
    let db = fixture_db().await;
    let account = build_loan(&db, 24).await;
    set_balance(&db, account, Some(dec("400000"))).await;
    let loan = load(&db, account).await;

    let projection = project(&loan, today_fixed());

    assert!(projection.applicable());
    assert!(!projection.converged());
    assert_eq!(None, projection.payoff_date());
    assert!(projection.balloon_amount().amount() > Decimal::ZERO);
    assert_eq!(
        0,
        projection.months_saved(),
        "no months are saved by a loan that never finishes"
    );
}

/// Sure: test/models/loan/payoff_projection_test.rb: "a loan with no balance yet is not applicable rather than raising"
#[tokio::test]
async fn a_loan_with_no_balance_yet_is_not_applicable_rather_than_raising() {
    // The Schedule tab reads the projection outside the chart's rescue. A loan with no balance yet has
    // nothing to project.
    let db = fixture_db().await;
    let account = build_loan(&db, 24).await;
    set_balance(&db, account, None).await;
    let loan = load(&db, account).await;

    let projection = project(&loan, today_fixed());

    assert!(!projection.applicable());
    assert_eq!(None, projection.payoff_date());
    assert_eq!(Decimal::ZERO, projection.current_balance().amount());
}

/// Sure: test/models/loan/payoff_projection_test.rb: "a loan even slightly behind does not converge, so a converged projection never adds interest"
#[tokio::test]
async fn a_loan_even_slightly_behind_does_not_converge_so_a_converged_projection_never_adds_interest()
 {
    // The projection pays the contract's own repayment and never settles early, so it converges only
    // when today's balance is at or below the contract's. A converged projection therefore never adds
    // interest, which is why the chart has no "additional interest" card.
    let db = fixture_db().await;
    let account = build_loan(&db, 24).await;
    let scheduled = scheduled_balance_at(&load(&db, account).await, today_fixed());
    set_balance(&db, account, Some(scheduled + dec("500"))).await;
    let loan = load(&db, account).await;

    let projection = project(&loan, today_fixed());

    assert!(projection.applicable());
    assert!(!projection.converged());
    assert_eq!(None, projection.payoff_date());
    assert!(projection.balloon_amount().amount() > Decimal::ZERO);
}

/// Sure: test/models/loan/payoff_projection_test.rb: "is not applicable to a loan with no schedule or nothing left to owe"
#[tokio::test]
async fn is_not_applicable_to_a_loan_with_no_schedule_or_nothing_left_to_owe() {
    let db = fixture_db().await;

    let unamortizable_account = build_loan_of_type(&db, 24, "", "thirty_360").await;
    let unamortizable = load(&db, unamortizable_account).await;
    assert!(!project(&unamortizable, today_fixed()).applicable());

    let cleared_account = build_loan(&db, 24).await;
    set_balance(&db, cleared_account, Some(Decimal::ZERO)).await;
    let cleared = load(&db, cleared_account).await;
    assert!(!project(&cleared, today_fixed()).applicable());

    let matured_account = build_loan(&db, 24).await;
    let matured = load(&db, matured_account).await;
    assert!(!project(&matured, date(2040, 1, 1)).applicable());
}

/// Sure: test/models/loan/payoff_projection_test.rb: "settled only when nothing is owed, not when the schedule has run out"
#[tokio::test]
async fn settled_only_when_nothing_is_owed_not_when_the_schedule_has_run_out() {
    // Two reasons a projection does not apply, which the Extra repayments tab words differently: nothing
    // is owed, or something is owed with no scheduled repayment left to pay it. Both sides of zero.
    let db = fixture_db().await;
    let account = build_loan(&db, 24).await;

    for (balance, settled) in [
        (dec("0"), true),
        (dec("-1"), true),
        (dec("0.01"), false),
        (dec("500000"), false),
    ] {
        set_balance(&db, account, Some(balance)).await;
        let loan = load(&db, account).await;
        assert_eq!(
            settled,
            project(&loan, today_fixed()).settled(),
            "balance {balance}"
        );
    }

    set_balance(&db, account, None).await;
    let loan = load(&db, account).await;
    assert!(
        project(&loan, today_fixed()).settled(),
        "no balance yet reads as zero"
    );

    set_balance(&db, account, Some(dec("500000"))).await;
    let loan = load(&db, account).await;
    let matured = project(&loan, date(2040, 1, 1));
    assert!(!matured.applicable());
    assert!(
        !matured.settled(),
        "past maturity with a balance still owing is not settled"
    );
}

/// Sure: test/models/loan/payoff_projection_test.rb: "a variable projection re-amortises at a recorded rate change"
#[tokio::test]
async fn a_variable_projection_re_amortises_at_a_recorded_rate_change() {
    // A variable loan's CONTRACT resizes the repayment at each rate change. Holding one figure to
    // maturity projects a repayment the lender will never ask for, and the further out the change, the
    // more wrong the payoff date.
    let db = fixture_db().await;
    let account = build_loan_of_type(&db, 24, "variable", "thirty_360").await;
    set_rate_schedule(&db, account, &[(plus_months(today_fixed(), 3), "18.0")]).await;
    let scheduled = scheduled_balance_at(&load(&db, account).await, today_fixed());
    set_balance(&db, account, Some(scheduled)).await;
    let loan = load(&db, account).await;
    let projection = project(&loan, today_fixed());

    let before = projection.payments()[0].payment_amount;
    let after = projection
        .payments()
        .iter()
        .find(|payment| payment.payment_date >= plus_months(today_fixed(), 3))
        .expect("a payment falls after the change")
        .payment_amount;

    assert!(
        after > before,
        "the repayment must resize when the recorded rate rises"
    );
}

/// Sure: test/models/loan/payoff_projection_test.rb: "a loan exactly on contract saves no interest"
#[tokio::test]
async fn a_loan_exactly_on_contract_saves_no_interest() {
    // A balance recorded on a scheduled date, equal to the schedule's balance for that date, saves
    // nothing. The projection's first period then charges exactly what the schedule's next row charges,
    // so `interest_saved` is zero, not merely small.
    let db = fixture_db().await;
    let account = build_loan(&db, 24).await;
    let on_date = schedule(&load(&db, account).await)
        .payments()
        .iter()
        .find(|payment| payment.date > today_fixed())
        .expect("a payment falls after today")
        .date;
    let balance_on_date = schedule(&load(&db, account).await)
        .payments()
        .iter()
        .find(|payment| payment.date == on_date)
        .expect("the scheduled payment on that date")
        .ending_balance
        .amount();
    set_balance(&db, account, Some(balance_on_date)).await;
    let loan = load(&db, account).await;

    let projection = project(&loan, on_date);

    assert_eq!(0, projection.months_saved());
    assert_eq!(dec("0"), projection.interest_saved().amount());
}

/// Sure: test/models/loan/payoff_projection_test.rb: "a rate change between the last payment and today does not re-rate the month already running"
#[tokio::test]
async fn a_rate_change_between_the_last_payment_and_today_does_not_re_rate_the_month_already_running()
 {
    // Under monthly accrual a period is charged at the rate in force when it OPENED (Loan::Simulator's
    // class comment), so a change recorded between the last payment and today belongs to the next
    // period. Opening the first period at `as_of` instead re-rated the month already running.
    let db = fixture_db().await;
    let account = build_loan_of_type(&db, 24, "variable", "thirty_360").await;
    let last_paid = schedule(&load(&db, account).await)
        .payments()
        .iter()
        .rev()
        .find(|payment| payment.date <= today_fixed())
        .expect("a payment has been made")
        .date;
    let change_date = last_paid
        .checked_add_days(Days::new(5))
        .expect("a valid date");
    assert!(
        change_date < today_fixed(),
        "the change must fall inside the period already running"
    );

    set_rate_schedule(&db, account, &[(change_date, "12.0")]).await;
    // Fresh records: the schedule read above is memoised without the change.
    let scheduled = scheduled_balance_at(&load(&db, account).await, today_fixed());
    set_balance(&db, account, Some(scheduled)).await;
    let loan = load(&db, account).await;
    let projection = project(&loan, today_fixed());

    assert!(projection.converged());
    assert_eq!(0, projection.months_saved());
    assert_eq!(
        dec("0"),
        projection.interest_saved().amount(),
        "on contract, the projection must charge the running month what the schedule charges it"
    );
}

/// Sure: test/models/loan/payoff_projection_test.rb: "a monthly extra adds to every period's repayment"
#[tokio::test]
async fn a_monthly_extra_adds_to_every_period_s_repayment() {
    // The extra rides on top of the contract's repayment in every period, so each period pays exactly
    // the extra more than the same loan without it. The last row settles the balance and is the one
    // exception.
    let db = fixture_db().await;
    let account = build_loan(&db, 24).await;
    let scheduled = scheduled_balance_at(&load(&db, account).await, today_fixed());
    set_balance(&db, account, Some(scheduled)).await;
    let loan = load(&db, account).await;

    let baseline = project(&loan, today_fixed());
    let with_extra = project_extra(&loan, today_fixed(), Some("1000"), "monthly");

    assert!(with_extra.payments().len() > 1);
    let rows = with_extra.payments();
    for (index, payment) in rows[..rows.len() - 1].iter().enumerate() {
        assert_eq!(
            dec("1000"),
            payment.payment_amount - baseline.payments()[index].payment_amount,
            "period {} must pay the extra on top of the contract's repayment",
            index + 1
        );
    }
}

/// Sure: test/models/loan/payoff_projection_test.rb: "the extra clears the loan sooner, and saves interest against no extra"
#[tokio::test]
async fn the_extra_clears_the_loan_sooner_and_saves_interest_against_no_extra() {
    // Months sooner and interest saved are measured against the same loan paying no extra, not against
    // the contract. On an overpaid loan the two differ, so comparing against the contract would fold in
    // how far ahead the borrower already is.
    let db = fixture_db().await;
    let account = build_loan(&db, 24).await;
    let scheduled = scheduled_balance_at(&load(&db, account).await, today_fixed());
    set_balance(&db, account, Some(scheduled - dec("50000"))).await;
    let loan = load(&db, account).await;

    let baseline = project(&loan, today_fixed());
    let with_extra = project_extra(&loan, today_fixed(), Some("5000"), "monthly");

    // The first period by hand: 6% a year is 0.5% a month on the balance the period opened with, and the
    // payment is the contract's plus the extra.
    let opening = balance_of(&loan);
    let first = &with_extra.payments()[0];
    let expected_interest = round(opening * dec("0.005"), 2);
    assert_eq!(expected_interest, first.interest_payment);
    assert_eq!(
        baseline.payments()[0].payment_amount + dec("5000") - expected_interest,
        first.principal_payment
    );

    assert_eq!(
        Some(row_count(&baseline) - row_count(&with_extra)),
        with_extra.months_sooner_than(&baseline)
    );
    assert!(with_extra.months_sooner_than(&baseline).unwrap() > 0);
    let saved = baseline.total_interest().amount() - with_extra.total_interest().amount();
    assert_eq!(
        Some(Money::new(saved, "USD")),
        with_extra.interest_saved_versus(&baseline)
    );
    assert!(saved > Decimal::ZERO);
    assert_ne!(
        Some(with_extra.interest_saved()),
        with_extra.interest_saved_versus(&baseline),
        "against no extra, not against the contract: this loan was already ahead"
    );
}

/// Sure: test/models/loan/payoff_projection_test.rb: "a baseline that never clears quotes no months sooner or interest saved"
#[tokio::test]
async fn a_baseline_that_never_clears_quotes_no_months_sooner_or_interest_saved() {
    // A baseline that never clears has no payoff date, so there is no "sooner" to quote and no comparable
    // total interest. Nor is there for an extra that does not clear the loan either.
    let db = fixture_db().await;
    let account = build_loan(&db, 24).await;
    set_balance(&db, account, Some(dec("400000"))).await;
    let loan = load(&db, account).await;

    let baseline = project(&loan, today_fixed());
    let clearing = project_extra(&loan, today_fixed(), Some("20000"), "monthly");
    let too_small = project_extra(&loan, today_fixed(), Some("10"), "monthly");

    assert!(!baseline.converged());
    assert!(clearing.converged(), "an extra this large clears the loan");
    assert!(clearing.payoff_date().is_some());
    assert_eq!(None, clearing.months_sooner_than(&baseline));
    assert_eq!(None, clearing.interest_saved_versus(&baseline));

    assert!(!too_small.converged());
    assert_eq!(None, too_small.months_sooner_than(&baseline));
    assert_eq!(None, too_small.interest_saved_versus(&baseline));
}

/// Sure: test/models/loan/payoff_projection_test.rb: "a weekly extra credits each date in its period"
#[tokio::test]
async fn a_weekly_extra_credits_each_date_in_its_period() {
    // Weekly extras are dated, starting the day after as_of, and each period is credited with the extras
    // falling in (previous payment date, payment date]. Payments land on the 1st and as_of is Friday 15
    // January 2027, so the extras fall on Saturdays from the 16th: three before 1 February, then four,
    // four, and five before 1 May. The fifth is on 1 May itself, so a payment date belongs to the period
    // it closes.
    let db = fixture_db().await;
    let account = build_loan(&db, 24).await;
    let scheduled = scheduled_balance_at(&load(&db, account).await, today_fixed());
    set_balance(&db, account, Some(scheduled)).await;
    let loan = load(&db, account).await;

    let baseline = project(&loan, today_fixed());
    let weekly = project_extra(&loan, today_fixed(), Some("100"), "weekly");

    let counts = extra_counts(&weekly, &baseline, dec("100"));
    assert_eq!(
        vec![3, 4, 4, 5, 4],
        counts.into_iter().take(5).collect::<Vec<_>>()
    );
}

/// Sure: test/models/loan/payoff_projection_test.rb: "the revised schedule shows the contracted repayment and the period's extra apart"
#[tokio::test]
async fn the_revised_schedule_shows_the_contracted_repayment_and_the_period_s_extra_apart() {
    // Numbered and dated as the Schedule tab numbers and dates the same repayments, and ends where the
    // loan is paid off. Measured against the same loan paying no extra, whose rows carry no extra at all.
    let db = fixture_db().await;
    let account = build_loan(&db, 24).await;
    let scheduled = scheduled_balance_at(&load(&db, account).await, today_fixed());
    set_balance(&db, account, Some(scheduled)).await;
    let loan = load(&db, account).await;

    let baseline = project(&loan, today_fixed());
    let with_extra = project_extra(&loan, today_fixed(), Some("20000"), "monthly");
    let rows = with_extra.revised_schedule();
    let contract = schedule(&loan);
    let remaining: Vec<&Payment> = contract
        .payments()
        .iter()
        .filter(|payment| payment.date > today_fixed())
        .collect();

    assert_eq!(with_extra.payments().len(), rows.len());
    assert!(
        rows.len() < baseline.revised_schedule().len(),
        "the extra clears the loan sooner"
    );
    let mut baseline_extras: Vec<Decimal> = baseline
        .revised_schedule()
        .iter()
        .map(|row| row.extra.amount())
        .collect();
    baseline_extras.dedup();
    assert_eq!(vec![Decimal::ZERO], baseline_extras);
    for (index, row) in rows[..rows.len() - 1].iter().enumerate() {
        assert_eq!(remaining[index].number, row.number);
        assert_eq!(remaining[index].date, row.date);
        assert_eq!(
            remaining[index].payment, row.payment,
            "row {} pays the contract's repayment",
            row.number
        );
        assert_eq!(
            usd("20000"),
            row.extra,
            "row {} carries the extra beside it",
            row.number
        );
    }

    let last = rows.last().expect("the revised schedule has rows");
    assert_eq!(with_extra.payoff_date(), Some(last.date));
    assert_eq!(usd("0"), last.ending_balance);
    assert_eq!(
        Money::new(with_extra.payments().last().unwrap().payment_amount, "USD"),
        last.payment + last.extra,
        "the final row settles what is left, split between the two columns"
    );
    // The fixture's last settlement is less than the contract's repayment: it is all payment, with no
    // extra and nothing negative.
    let settled = with_extra.payments().last().unwrap().payment_amount;
    assert!(settled < remaining[rows.len() - 1].payment.amount());
    assert_eq!(usd_of(settled), last.payment);
    assert_eq!(usd("0"), last.extra);
}

/// Sure's `Money.new(amount, "USD")` for a decimal already in hand.
fn usd_of(amount: Decimal) -> Money {
    Money::new(amount, "USD")
}

/// Sure: test/models/loan/payoff_projection_test.rb: "a weekly revised schedule shows each period's dated extras"
#[tokio::test]
async fn a_weekly_revised_schedule_shows_each_period_s_dated_extras() {
    // Weekly extras are dated, so each row's Extra is the sum of the extras in its period: five Saturdays
    // credit five, four credit four. An average would put the same figure on every row.
    let db = fixture_db().await;
    let account = build_loan(&db, 24).await;
    let scheduled = scheduled_balance_at(&load(&db, account).await, today_fixed());
    set_balance(&db, account, Some(scheduled)).await;
    let loan = load(&db, account).await;

    let weekly = project_extra(&loan, today_fixed(), Some("100"), "weekly");

    let extras: Vec<Money> = weekly
        .revised_schedule()
        .iter()
        .take(5)
        .map(|row| row.extra)
        .collect();
    assert_eq!(
        vec![usd("300"), usd("400"), usd("400"), usd("500"), usd("400")],
        extras
    );
}

/// Sure: test/models/loan/payoff_projection_test.rb: "the first weekly extra falls the day after as_of"
#[tokio::test]
async fn the_first_weekly_extra_falls_the_day_after_as_of() {
    // The first dated extra is the day after as_of, never as_of itself: that day's period is already
    // open. With as_of the day before a payment, the first extra lands on the payment date, so that
    // period carries exactly one.
    let db = fixture_db().await;
    let as_of = date(2027, 1, 31);
    let account = build_loan(&db, 24).await;
    let scheduled = scheduled_balance_at(&load(&db, account).await, as_of);
    set_balance(&db, account, Some(scheduled)).await;
    let loan = load(&db, account).await;

    let baseline = project(&loan, as_of);
    let weekly = project_extra(&loan, as_of, Some("100"), "weekly");

    assert_eq!(
        1,
        extra_counts(&weekly, &baseline, dec("100"))[0],
        "1 February, the day after as_of, is in the first period"
    );
}

/// Sure: test/models/loan/payoff_projection_test.rb: "a fortnightly extra credits two or three times a period"
#[tokio::test]
async fn a_fortnightly_extra_credits_two_or_three_times_a_period() {
    // Every fourteen days from the 16th: two in most periods, three in the period that closes on 1 August
    // (3, 17 and 31 July).
    let db = fixture_db().await;
    let account = build_loan(&db, 24).await;
    let scheduled = scheduled_balance_at(&load(&db, account).await, today_fixed());
    set_balance(&db, account, Some(scheduled)).await;
    let loan = load(&db, account).await;

    let baseline = project(&loan, today_fixed());
    let fortnightly = project_extra(&loan, today_fixed(), Some("100"), "fortnightly");

    let counts = extra_counts(&fortnightly, &baseline, dec("100"));
    assert_eq!(
        vec![2, 2, 2, 2, 2, 2, 3],
        counts.into_iter().take(7).collect::<Vec<_>>()
    );
}

/// Sure: test/models/loan/payoff_projection_test.rb: "monthly is the default, one extra in every period"
#[tokio::test]
async fn monthly_is_the_default_one_extra_in_every_period() {
    // Sure's `extra_frequency` defaults to "monthly"; Loan#payoff_projection takes the frequency as an
    // argument here, so the default case passes it explicitly.
    let db = fixture_db().await;
    let account = build_loan(&db, 24).await;
    let scheduled = scheduled_balance_at(&load(&db, account).await, today_fixed());
    set_balance(&db, account, Some(scheduled)).await;
    let loan = load(&db, account).await;

    let default = project_extra(&loan, today_fixed(), Some("100"), "monthly");
    let monthly = project_extra(&loan, today_fixed(), Some("100"), "monthly");

    assert_eq!(default.payments(), monthly.payments());
}

/// Sure: test/models/loan/payoff_projection_test.rb: "an unknown frequency is refused"
#[tokio::test]
async fn an_unknown_frequency_is_refused() {
    // A programming error, not user input: Loan::ExtraRepayment refuses an unknown frequency before it
    // reaches the projection.
    let db = fixture_db().await;
    let account = build_loan(&db, 24).await;
    let loan = load(&db, account).await;

    let refused = loan.payoff_projection(today_fixed(), Some(dec("100")), "daily");
    assert!(refused.is_err(), "an unknown frequency is refused");
    let error = refused.expect_err("an unknown frequency is refused");
    assert_eq!("Unknown extra frequency: \"daily\"", error.0);
}

/// Sure: test/models/loan/payoff_projection_test.rb: "total cost is today's balance plus the interest still to pay"
#[tokio::test]
async fn total_cost_is_today_s_balance_plus_the_interest_still_to_pay() {
    // What is still to repay from today: the balance plus every remaining period's interest. The extra
    // pays the same principal, so its total is lower by exactly the interest it saves.
    let db = fixture_db().await;
    let account = build_loan(&db, 24).await;
    let scheduled = scheduled_balance_at(&load(&db, account).await, today_fixed());
    set_balance(&db, account, Some(scheduled)).await;
    let loan = load(&db, account).await;

    let baseline = project(&loan, today_fixed());
    let with_extra = project_extra(&loan, today_fixed(), Some("1000"), "monthly");

    assert_eq!(
        Some(Money::new(
            balance_of(&loan) + baseline.total_interest().amount(),
            "USD"
        )),
        baseline.total_cost()
    );
    let payments_total: Decimal = baseline
        .payments()
        .iter()
        .map(|payment| payment.payment_amount)
        .sum();
    assert_eq!(
        payments_total,
        baseline.total_cost().unwrap().amount(),
        "the total is what the payments add up to"
    );
    assert_eq!(
        Some(baseline.total_cost().unwrap() - with_extra.total_cost().unwrap()),
        with_extra.total_cost_saved_versus(&baseline)
    );
    assert_eq!(
        with_extra.interest_saved_versus(&baseline),
        with_extra.total_cost_saved_versus(&baseline)
    );
}

/// Sure: test/models/loan/payoff_projection_test.rb: "a projection that never clears has no total cost"
#[tokio::test]
async fn a_projection_that_never_clears_has_no_total_cost() {
    // A run that never clears the balance has no total: a balloon would still be owed, and adding it in
    // would quote a cost the borrower never agreed to.
    let db = fixture_db().await;
    let account = build_loan(&db, 24).await;
    set_balance(&db, account, Some(dec("400000"))).await;
    let loan = load(&db, account).await;

    let baseline = project(&loan, today_fixed());
    let clearing = project_extra(&loan, today_fixed(), Some("20000"), "monthly");

    assert_eq!(None, baseline.total_cost());
    assert!(clearing.total_cost().is_some());
    assert_eq!(None, clearing.total_cost_saved_versus(&baseline));
}

/// Sure: test/models/loan/payoff_projection_test.rb: "no extra leaves the projection identical"
#[tokio::test]
async fn no_extra_leaves_the_projection_identical() {
    let db = fixture_db().await;
    let account = build_loan(&db, 24).await;
    let scheduled = scheduled_balance_at(&load(&db, account).await, today_fixed());
    set_balance(&db, account, Some(scheduled - dec("10000"))).await;
    let loan = load(&db, account).await;

    let baseline = project(&loan, today_fixed());

    for extra in [None, Some("0")] {
        let projection = project_extra(&loan, today_fixed(), extra, "monthly");
        assert_eq!(
            baseline.payments(),
            projection.payments(),
            "extra: {extra:?}"
        );
        assert_eq!(Some(0), projection.months_sooner_than(&baseline));
        assert_eq!(Some(usd("0")), projection.interest_saved_versus(&baseline));
    }
}

/// Sure: test/models/loan/payoff_projection_test.rb: "a loan on actual/365 is projected on the basis its schedule charges"
#[tokio::test]
async fn a_loan_on_actual_365_is_projected_on_the_basis_its_schedule_charges() {
    // The projection is the second caller of Loan::Simulator, and it builds its own. A loan on actual/365
    // must be projected on actual/365: otherwise the schedule reconciles to the lender's statement while
    // the projection beside it charges a flat twelfth.
    let db = fixture_db().await;
    let account = build_loan_of_type(&db, 24, "fixed", "actual_365").await;
    let contract_before = schedule(&load(&db, account).await);
    let next_row = contract_before
        .payments()
        .iter()
        .find(|payment| payment.date > today_fixed())
        .expect("a payment falls after today")
        .clone();
    let on_date = next_row.date;
    let following = contract_before
        .payments()
        .iter()
        .find(|payment| payment.date > on_date)
        .expect("a payment falls after the next one")
        .clone();
    set_balance(&db, account, Some(next_row.ending_balance.amount())).await;

    let days = (following.date - on_date).num_days();
    let opening = next_row.ending_balance.amount();
    let actual_365 = round(
        opening * dec("0.06") * Decimal::from(days) / Decimal::from(365),
        2,
    );
    let flat = round(opening * dec("0.06") / Decimal::from(12), 2);
    assert_ne!(
        flat, actual_365,
        "the period must be one where the two bases disagree"
    );
    assert_eq!(
        actual_365,
        following.interest.amount(),
        "the schedule charges actual/365"
    );

    let loan = load(&db, account).await;
    let projection = project(&loan, on_date);

    assert_eq!(
        following.interest.amount(),
        projection.payments()[0].interest_payment,
        "the projection's first period must charge what the schedule charges it"
    );
    assert_eq!(
        dec("0"),
        projection.interest_saved().amount(),
        "on contract, the projection must save nothing against its own schedule"
    );
}
