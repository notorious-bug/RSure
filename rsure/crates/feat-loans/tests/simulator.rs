//! Sure: test/models/loan/simulator_test.rb (pure engine tests: no database).

mod common;

use std::cell::RefCell;

use chrono::{Months, NaiveDate};
use common::{date, dec};
use feat_loans::engine::simulation_result::SimulationResult;
use feat_loans::engine::simulator::{
    MAX_PERIODS, PaymentAmount, ReAmortisationEvent, Simulator, SimulatorParams,
};
use rust_decimal::Decimal;

/// `Date.new(y, m, d) >> n`: months added, clamped to the end of the month.
fn months_after(start: NaiveDate, months: u32) -> NaiveDate {
    start
        .checked_add_months(Months::new(months))
        .expect("a valid date")
}

/// `SCHEDULE = (1..12).map { |n| Date.new(2026, 1, 1) >> n }`.
fn schedule() -> Vec<NaiveDate> {
    (1..=12)
        .map(|n| months_after(date(2026, 1, 1), n))
        .collect()
}

/// The params every test starts from: `currency_precision: 2` and the other keyword arguments at
/// their Ruby defaults. Tests override the fields they vary.
fn params<'a>(
    starting_balance: Decimal,
    accrual_start_date: NaiveDate,
    payment_schedule: Vec<NaiveDate>,
    accrual_rate_for: impl Fn(NaiveDate) -> Decimal + 'a,
) -> SimulatorParams<'a> {
    SimulatorParams {
        starting_balance,
        accrual_start_date,
        payment_schedule,
        accrual_rate_for: Box::new(accrual_rate_for),
        currency_precision: 2,
        re_amortisation_events: None,
        payment_strategy: None,
        payment_amount: PaymentAmount::None,
        settle_at_schedule_end: true,
        day_count_convention: None,
    }
}

/// `Loan::Simulator.new(...).run`.
fn run(params: SimulatorParams<'_>) -> SimulationResult {
    Simulator::new(params)
        .expect("the params are valid")
        .run()
        .expect("the run succeeds")
}

/// `run_simulation(starting_balance:, rate:)`: the 12-month schedule at a flat rate.
fn run_simulation(starting_balance: Decimal, rate: Decimal) -> SimulationResult {
    run(params(
        starting_balance,
        date(2026, 1, 1),
        schedule(),
        move |_| rate,
    ))
}

/// The row paying on `payment_date`.
fn row_on(
    result: &SimulationResult,
    payment_date: NaiveDate,
) -> &feat_loans::engine::simulation_result::PaymentRow {
    result
        .payments
        .iter()
        .find(|payment| payment.payment_date == payment_date)
        .expect("a payment on that date")
}

/// Sure: test/models/loan/simulator_test.rb: "runs one payment per scheduled date and amortises to zero"
#[test]
fn runs_one_payment_per_scheduled_date_and_amortises_to_zero() {
    let result = run_simulation(dec("12000"), dec("6"));

    assert_eq!(12, result.payment_count());
    assert_eq!(
        dec("0"),
        result.payments.last().expect("a payment").ending_balance
    );
    assert_eq!(Some(date(2027, 1, 1)), result.payoff_date());
}

/// Sure: test/models/loan/simulator_test.rb: "principal payments sum to the starting balance"
#[test]
fn principal_payments_sum_to_the_starting_balance() {
    let result = run_simulation(dec("12000"), dec("6"));

    assert_eq!(
        dec("12000"),
        result
            .payments
            .iter()
            .map(|payment| payment.principal_payment)
            .sum::<Decimal>()
    );
}

/// Sure: test/models/loan/simulator_test.rb: "the final period settles the balance exactly, whatever the rounding"
///
/// Every run in this engine clears the balance: the level payment is sized from the balance and
/// the periods remaining, and the final period settles exactly. Pinned so that a later change which
/// CAN leave a balance outstanding has to confront this test rather than slip past it.
#[test]
fn the_final_period_settles_the_balance_exactly_whatever_the_rounding() {
    for (balance, rate) in [
        (dec("12000"), dec("6")),
        (dec("10"), dec("0")),
        (dec("999999"), dec("17.25")),
        (dec("1"), dec("3.5")),
    ] {
        let result = run_simulation(balance, rate);

        assert_eq!(
            dec("0"),
            result.payments.last().expect("a payment").ending_balance,
            "{balance} at {rate}% left a balance outstanding"
        );
        assert_eq!(
            balance,
            result
                .payments
                .iter()
                .map(|payment| payment.principal_payment)
                .sum::<Decimal>(),
            "{balance} at {rate}% did not repay its principal exactly"
        );
    }
}

/// Sure: test/models/loan/simulator_test.rb: "a one-period loan at a positive rate settles principal and interest together"
#[test]
fn a_one_period_loan_at_a_positive_rate_settles_principal_and_interest_together() {
    let result = run(params(
        dec("1000"),
        date(2026, 1, 1),
        vec![date(2026, 2, 1)],
        |_| dec("12"),
    ));

    assert_eq!(dec("1010"), result.payments[0].payment_amount);
    assert_eq!(dec("0"), result.payments[0].ending_balance);
}

/// Sure: test/models/loan/simulator_test.rb: "a 360-period zero-rate loan remains outstanding before its final payment"
#[test]
fn a_360_period_zero_rate_loan_remains_outstanding_before_its_final_payment() {
    let schedule: Vec<NaiveDate> = (1..=360)
        .map(|month| months_after(date(2026, 1, 1), month))
        .collect();
    let result = run(params(dec("360000"), date(2026, 1, 1), schedule, |_| {
        dec("0")
    }));

    assert_eq!(
        dec("180000"),
        result.payments[179].ending_balance,
        "the 180th payment must not trigger early settlement at a zero rate"
    );
    assert_eq!(
        dec("0"),
        result.payments.last().expect("a payment").ending_balance
    );
    assert_eq!(360, result.payment_count());
}

/// Sure: test/models/loan/simulator_test.rb: "interest accrues at the rate in force when the period opened, not when it closed"
///
/// Interest for a period accrues at the rate in force when the period OPENED. A rate effective on
/// the period's closing date belongs to the next window -- the month being billed ran entirely at
/// the old rate.
#[test]
fn interest_accrues_at_the_rate_in_force_when_the_period_opened_not_when_it_closed() {
    let change_date = date(2026, 4, 1);
    let result = run(params(
        dec("12000"),
        date(2026, 1, 1),
        schedule(),
        move |day| {
            if day < change_date {
                dec("6")
            } else {
                dec("24")
            }
        },
    ));

    // The period closing ON the change date (1 Mar -> 1 Apr) ran entirely at 6%.
    let closing_on_change = row_on(&result, change_date);
    let beginning = closing_on_change.beginning_balance;
    assert_eq!(
        kernel::money::round(beginning * dec("6") / dec("100") / dec("12"), 2),
        closing_on_change.interest_payment,
        "the month ending on the rate change must be billed at the old rate"
    );

    // The next period (1 Apr -> 1 May) opened at 24% and is billed at it.
    let following = row_on(&result, date(2026, 5, 1));
    assert_eq!(
        kernel::money::round(
            following.beginning_balance * dec("24") / dec("100") / dec("12"),
            2
        ),
        following.interest_payment,
        "the month opening on the rate change must be billed at the new rate"
    );
}

/// Sure: test/models/loan/simulator_test.rb: "reamortize resizes the payment when the rate moves; hold does not"
#[test]
fn reamortize_resizes_the_payment_when_the_rate_moves_hold_does_not() {
    let change_date = date(2026, 4, 1);
    let rate_for = move |day: NaiveDate| {
        if day < change_date {
            dec("6")
        } else {
            dec("24")
        }
    };

    let reamortized_params = {
        let mut params = params(dec("12000"), date(2026, 1, 1), schedule(), rate_for);
        params.payment_strategy = Some("reamortize");
        params
    };
    let reamortized = run(reamortized_params);
    let held = run({
        let mut params = params(dec("12000"), date(2026, 1, 1), schedule(), rate_for);
        params.payment_strategy = Some("hold");
        params
    });

    let first_payment = |result: &SimulationResult| result.payments[0].payment_amount;
    let after_change = |result: &SimulationResult| row_on(result, change_date).payment_amount;

    assert!(
        after_change(&reamortized) > first_payment(&reamortized),
        "a reamortising loan resizes its repayment upward when the rate rises"
    );
    assert_eq!(
        first_payment(&held),
        after_change(&held),
        "a held loan keeps the contracted repayment through a rate change"
    );
}

/// Sure: test/models/loan/simulator_test.rb: "a re-amortisation event sizes the payment from its own effective date"
#[test]
fn a_re_amortisation_event_sizes_the_payment_from_its_own_effective_date() {
    let mut params = params(dec("12000"), date(2026, 1, 1), schedule(), |_| dec("6"));
    params.re_amortisation_events = Some(Box::new(|_, _| {
        vec![ReAmortisationEvent {
            date: date(2026, 7, 1),
            rate: dec("24"),
        }]
    }));
    let result = run(params);

    let before = row_on(&result, date(2026, 6, 1));
    let on = row_on(&result, date(2026, 7, 1));

    assert!(on.payment_amount > before.payment_amount);
    // Two rates on the row that closes on the change: the period accrued at the old rate and the
    // payment was sized at the new one. `interest_rate` is the one the interest column was
    // computed with, so a reader who recomputes beginning_balance * rate / 12 gets the row's own
    // figure.
    assert_eq!(dec("24"), on.sizing_rate);
    assert_eq!(dec("6"), on.interest_rate);
    assert_eq!(
        kernel::money::round(
            on.beginning_balance * on.interest_rate / dec("100") / dec("12"),
            2
        ),
        on.interest_payment
    );
    assert_eq!(dec("6"), before.interest_rate);
    // This run's accrual curve is flat at 6%; only the sizing events move, so the rows after the
    // change still accrue at 6 and size at 24.
    let after = row_on(&result, date(2026, 8, 1));
    assert_eq!(dec("6"), after.interest_rate);
    assert_eq!(dec("24"), after.sizing_rate);
}

/// Sure: test/models/loan/simulator_test.rb: "scheduled asks the callable every period and keeps its answer whatever the balance"
///
/// The strategy a projection uses. Asked every period, and never re-sized off the balance: a
/// borrower ahead of schedule keeps paying what the contract asks and finishes early.
#[test]
fn scheduled_asks_the_callable_every_period_and_keeps_its_answer_whatever_the_balance() {
    let asked: RefCell<Vec<(usize, Decimal)>> = RefCell::new(Vec::new());
    let mut params = params(dec("12000"), date(2026, 1, 1), schedule(), |_| dec("6"));
    params.payment_strategy = Some("scheduled");
    params.payment_amount = PaymentAmount::Scheduled(Box::new(|args| {
        asked.borrow_mut().push((args.index, args.balance));
        dec("2000")
    }));
    params.settle_at_schedule_end = false;
    let result = run(params);
    let asked = asked.into_inner();

    assert!(
        result.payment_count() < schedule().len(),
        "2,000 a month clears 12,000 well inside a year"
    );
    assert!(result.converged());
    assert_eq!(
        (0..result.payment_count()).collect::<Vec<usize>>(),
        asked
            .iter()
            .map(|(index, _)| *index)
            .collect::<Vec<usize>>(),
        "one call per period walked, in order"
    );
    assert_eq!(
        result.payments[0].ending_balance, asked[1].1,
        "each call sees the running balance"
    );
    for payment in &result.payments[..result.payments.len() - 1] {
        assert_eq!(
            dec("2000"),
            payment.payment_amount,
            "the callable's answer is the payment, not a level payment re-derived from the balance"
        );
    }
}

/// Sure: test/models/loan/simulator_test.rb: "scheduled needs a callable, and the other strategies need a number"
#[test]
fn scheduled_needs_a_callable_and_the_other_strategies_need_a_number() {
    let mut scheduled_number = params(dec("12000"), date(2026, 1, 1), schedule(), |_| dec("6"));
    scheduled_number.payment_strategy = Some("scheduled");
    scheduled_number.payment_amount = PaymentAmount::Fixed(dec("1000"));
    assert!(Simulator::new(scheduled_number).is_err());

    let mut hold_callable = params(dec("12000"), date(2026, 1, 1), schedule(), |_| dec("6"));
    hold_callable.payment_strategy = Some("hold");
    hold_callable.payment_amount = PaymentAmount::Scheduled(Box::new(|_| dec("1000")));
    assert!(Simulator::new(hold_callable).is_err());

    let mut scheduled_callable = params(dec("12000"), date(2026, 1, 1), schedule(), |_| dec("6"));
    scheduled_callable.payment_strategy = Some("scheduled");
    scheduled_callable.payment_amount = PaymentAmount::Scheduled(Box::new(|_| dec("1000")));
    assert!(Simulator::new(scheduled_callable).is_ok());
}

/// Sure: test/models/loan/simulator_test.rb: "a resized payment stays level through the final settlement"
///
/// A resized payment must stay level to maturity. The period that closes on a rate change accrued
/// at the OLD rate, but the annuity formula assumes every remaining period, this one included,
/// accrues at the new one. Codex's example on we-promise/sure#3473: 500,000 over 24 months, 6% to
/// 18% at month six, level 24,394.64, final 19,156.02.
#[test]
fn a_resized_payment_stays_level_through_the_final_settlement() {
    let change_date = date(2026, 7, 1);
    for effective in [change_date, date(2026, 6, 20)] {
        let schedule: Vec<NaiveDate> = (1..=24)
            .map(|n| months_after(date(2026, 1, 1), n))
            .collect();
        let mut params = params(dec("500000"), date(2026, 1, 1), schedule, move |day| {
            if day < effective { dec("6") } else { dec("18") }
        });
        params.re_amortisation_events = Some(Box::new(move |_, _| {
            vec![ReAmortisationEvent {
                date: effective,
                rate: dec("18"),
            }]
        }));
        let result = run(params);

        let resized = result
            .payments
            .iter()
            .find(|payment| payment.payment_date >= effective)
            .expect("a payment on or after the change")
            .payment_amount;
        let final_payment = result.payments.last().expect("a payment").payment_amount;
        assert!(resized > result.payments[0].payment_amount);
        assert!(
            (resized - final_payment).abs() <= dec("1.0"),
            "change effective {effective}: the final payment must settle within rounding of the level payment"
        );
        assert_eq!(
            dec("500000"),
            result
                .payments
                .iter()
                .map(|payment| payment.principal_payment)
                .sum::<Decimal>()
        );
    }
}

/// Sure: test/models/loan/simulator_test.rb: "refuses an empty payment schedule rather than inventing a run"
#[test]
fn refuses_an_empty_payment_schedule_rather_than_inventing_a_run() {
    let result = Simulator::new(params(dec("1000"), date(2026, 1, 1), Vec::new(), |_| {
        dec("5")
    }));
    assert!(result.is_err(), "an empty schedule is refused");
    let error = result.err().expect("the refusal carries its error");
    assert!(
        error.0.contains("must not be empty"),
        "message was: {}",
        error.0
    );
}

/// Sure: test/models/loan/simulator_test.rb: "refuses an unknown payment strategy"
#[test]
fn refuses_an_unknown_payment_strategy() {
    let mut params = params(dec("1000"), date(2026, 1, 1), schedule(), |_| dec("5"));
    params.payment_strategy = Some("guess");

    assert!(Simulator::new(params).is_err());
}

/// Sure: test/models/loan/simulator_test.rb: "refuses a schedule longer than it will walk rather than truncating it"
///
/// Truncating a longer schedule would return totals and a payoff date for a loan nobody asked for,
/// and drop the remaining balance without saying so.
#[test]
fn refuses_a_schedule_longer_than_it_will_walk_rather_than_truncating_it() {
    let over: Vec<NaiveDate> = (1..=MAX_PERIODS + 1)
        .map(|n| months_after(date(2026, 1, 1), n as u32))
        .collect();

    let result = Simulator::new(params(dec("100000"), date(2026, 1, 1), over, |_| dec("5")));
    assert!(result.is_err(), "an over-long schedule is refused");
    let error = result.err().expect("the refusal carries its error");
    // The message carries the schedule it refused, so a report of it says which run tripped the
    // guard rather than only restating the limit.
    assert!(
        error
            .0
            .contains("has 1201 periods (2026-02-01 to 2126-02-01), more than the 1200 allowed"),
        "message was: {}",
        error.0
    );
}
