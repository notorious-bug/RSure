//! Sure: test/models/loan/day_count_convention_test.rb (the tests that need only
//! `AmortizationMath`, `Simulator`, the schedule and the premium, and the model validation of the convention).
//!
//! A lender accrues interest on a stated basis, and `actual/365` -- standard for UK and Australian
//! mortgages -- charges by the length of the month. The load-bearing test is not any of the
//! `actual/365` figures. It is that the DEFAULT still charges exactly what it charged before: this
//! engine is the single accrual point for every loan figure in the product, so a default that moved
//! would silently restate every schedule.

mod common;

use chrono::{Months, NaiveDate};
use common::{
    LoanAttrs, create_loan_account_with, date, dec, dylan_family, fixture_db, load_loan,
    memory_loan, today,
};
use feat_loans::engine::amortization_math::{
    AccrualFactorArgs, ArgumentError, DayCountConvention, LevelPaymentArgs, accrual_factor,
    level_payment,
};
use feat_loans::engine::amortization_schedule::{AmortizationSchedule, NewSchedule};
use feat_loans::engine::simulation_result::{PaymentRow, SimulationResult};
use feat_loans::engine::simulator::{PaymentAmount, Simulator, SimulatorParams};
use feat_loans::loan::{DEFAULT_DAY_COUNT_CONVENTION, Loan, LoanAttribute};
use kernel::db::Db;
use kernel::money::round;
use kernel::test_support::identify;
use rust_decimal::Decimal;
use uuid::Uuid;

/// `BALANCE = 300_000`.
const BALANCE: &str = "300000";
/// `RATE = 6`.
const RATE: &str = "6";

/// `date >> n`: months added, clamped to the end of the month.
fn months_after(start: NaiveDate, months: u32) -> NaiveDate {
    start
        .checked_add_months(Months::new(months))
        .expect("a valid date")
}

/// The params every test starts from: `currency_precision: 2`, the rate given, and the
/// keyword arguments at their Ruby defaults.
fn base_params<'a>(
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

/// `interest_for(from, to, convention)`: one period, so the figure asserted is the charge for
/// exactly that span. `None` is the unspecified (default) convention.
fn interest_for(
    from: NaiveDate,
    to: NaiveDate,
    convention: Option<&str>,
) -> Result<Decimal, ArgumentError> {
    let mut params = base_params(dec(BALANCE), from, vec![to], |_| dec(RATE));
    params.day_count_convention = convention;
    Simulator::new(params)?
        .run()
        .map(|result| result.payments[0].interest_payment)
}

/// `simulate(schedule:, convention:, accrual_start:)` at the file's balance and rate.
fn simulate_from(
    schedule: &[NaiveDate],
    convention: Option<&str>,
    accrual_start: NaiveDate,
) -> SimulationResult {
    let mut params = base_params(dec(BALANCE), accrual_start, schedule.to_vec(), |_| {
        dec(RATE)
    });
    params.day_count_convention = convention;
    Simulator::new(params)
        .expect("the params are valid")
        .run()
        .expect("the run succeeds")
}

/// `simulate(schedule:, convention:)`: the accrual starts 31 days before the first payment.
fn simulate(schedule: &[NaiveDate], convention: Option<&str>) -> SimulationResult {
    let accrual_start = schedule[0] - chrono::Duration::days(31);
    simulate_from(schedule, convention, accrual_start)
}

/// The distinct values of `values`, in first-seen order (Ruby's `uniq`).
fn unique(values: impl IntoIterator<Item = Decimal>) -> Vec<Decimal> {
    let mut unique: Vec<Decimal> = Vec::new();
    for value in values {
        if !unique.contains(&value) {
            unique.push(value);
        }
    }
    unique
}

/// Every row charges its opening balance for the days since the previous payment over 365, and
/// February (28 days) charges less than a flat twelfth would -- so a run that fell back to 1/12
/// cannot pass.
fn assert_day_counted(rows: &[PaymentRow]) {
    let mut previous = date(2025, 12, 1);
    for row in rows {
        let days = (row.payment_date - previous).num_days();
        assert_eq!(
            round(
                row.beginning_balance * dec(RATE) / dec("100") * Decimal::from(days) / dec("365"),
                2
            ),
            row.interest_payment,
            "the period ending {} should charge {} days over 365",
            row.payment_date,
            days
        );
        previous = row.payment_date;
    }

    let february = rows
        .iter()
        .find(|row| row.payment_date == date(2026, 3, 1))
        .expect("a row on 1 March");
    assert!(
        february.interest_payment < round(february.beginning_balance * dec(RATE) / dec("1200"), 2)
    );
}

/// The final row pays exactly its opening balance plus its own charge, hand computed on actual/365
/// from the row's own dates, and leaves nothing owing.
fn assert_final_row_settles(result: &SimulationResult) {
    assert!(result.converged());
    let final_row = result.payments.last().expect("a payment");
    let previous = &result.payments[result.payments.len() - 2];
    let days = (final_row.payment_date - previous.payment_date).num_days();
    let charge = round(
        final_row.beginning_balance * dec(RATE) / dec("100") * Decimal::from(days) / dec("365"),
        2,
    );

    assert_eq!(charge, final_row.interest_payment);
    assert_eq!(
        final_row.beginning_balance + charge,
        final_row.payment_amount
    );
    assert_eq!(dec("0"), final_row.ending_balance);
}

/// `simulate_strategy(strategy, payment_amount)`: 12 months from 1 December 2025 on actual/365.
fn simulate_strategy(strategy: &str, payment_amount: PaymentAmount<'_>) -> SimulationResult {
    let schedule: Vec<NaiveDate> = (1..=12)
        .map(|n| months_after(date(2025, 12, 1), n))
        .collect();
    let mut params = base_params(dec(BALANCE), date(2025, 12, 1), schedule, |_| dec(RATE));
    params.payment_strategy = Some(strategy);
    params.payment_amount = payment_amount;
    params.day_count_convention = Some("actual_365");
    Simulator::new(params)
        .expect("the params are valid")
        .run()
        .expect("the run succeeds")
}

/// Sure: test/models/loan/day_count_convention_test.rb: "actual/365 charges by the length of the month"
///
/// 300,000 at 6% is 18,000 a year, so each figure below is 18,000 x days/denominator. Computed by
/// hand from the convention, not read back out of the engine.
#[test]
fn actual_365_charges_by_the_length_of_the_month() {
    assert_eq!(
        dec("1528.77"),
        interest_for(date(2026, 1, 1), date(2026, 2, 1), Some("actual_365"))
            .expect("a valid period"),
        "January is 31 days: 18000 x 31/365"
    );
    assert_eq!(
        dec("1380.82"),
        interest_for(date(2026, 2, 1), date(2026, 3, 1), Some("actual_365"))
            .expect("a valid period"),
        "February is 28 days: 18000 x 28/365"
    );
    assert_eq!(
        dec("1479.45"),
        interest_for(date(2026, 4, 1), date(2026, 5, 1), Some("actual_365"))
            .expect("a valid period"),
        "April is 30 days: 18000 x 30/365"
    );
}

/// Sure: test/models/loan/day_count_convention_test.rb: "the two actual conventions differ on a leap February"
///
/// The leap day is the residue that does not cancel over a year, and the two actual conventions
/// part company on it: actual/365 charges a 366th day at the same daily rate, actual/actual spreads
/// the year over 366.
#[test]
fn the_two_actual_conventions_differ_on_a_leap_february() {
    assert_eq!(
        dec("1430.14"),
        interest_for(date(2028, 2, 1), date(2028, 3, 1), Some("actual_365"))
            .expect("a valid period"),
        "29 days over 365"
    );
    assert_eq!(
        dec("1426.23"),
        interest_for(date(2028, 2, 1), date(2028, 3, 1), Some("actual_actual"))
            .expect("a valid period"),
        "29 days over 366"
    );
}

/// Sure: test/models/loan/day_count_convention_test.rb: "the default charges a flat twelfth, whatever the month holds"
///
/// 30/360 reduces to 1/12 exactly, which is the whole reason it is the default.
#[test]
fn the_default_charges_a_flat_twelfth_whatever_the_month_holds() {
    for iso in ["2026-01-01", "2026-02-01", "2026-04-01", "2028-02-01"] {
        let from = NaiveDate::parse_from_str(iso, "%Y-%m-%d").expect("a valid date");
        assert_eq!(
            dec("1500"),
            interest_for(from, months_after(from, 1), Some("thirty_360")).expect("a valid period"),
            "{iso} should charge 18000/12 regardless of month length"
        );
    }
}

/// Sure: test/models/loan/day_count_convention_test.rb: "30/360 charges a partial period by its own days"
#[test]
fn thirty_360_charges_a_partial_period_by_its_own_days() {
    let factor = accrual_factor(AccrualFactorArgs {
        annual_percentage: dec(RATE),
        period_start: date(2026, 2, 15),
        period_end: date(2026, 3, 1),
        day_count_convention: DayCountConvention::Thirty360,
        full_period: false,
    })
    .expect("a valid period");

    assert_eq!(
        (dec(RATE) / dec("100")) * (dec("16") / dec("360")),
        factor,
        "15 February to 1 March is 16 thirty-360 days"
    );
}

/// Sure: test/models/loan/day_count_convention_test.rb: "30/360 keeps a scheduled period at a flat twelfth"
#[test]
fn thirty_360_keeps_a_scheduled_period_at_a_flat_twelfth() {
    let factor = accrual_factor(AccrualFactorArgs {
        annual_percentage: dec(RATE),
        period_start: date(2026, 2, 15),
        period_end: date(2026, 3, 1),
        day_count_convention: DayCountConvention::Thirty360,
        full_period: true,
    })
    .expect("a valid period");

    assert_eq!(dec(RATE) / dec("100") / dec("12"), factor);
}

/// Sure: test/models/loan/day_count_convention_test.rb: "an unspecified convention is the default one"
#[test]
fn an_unspecified_convention_is_the_default_one() {
    let from = date(2026, 2, 1);

    assert_eq!(
        interest_for(from, months_after(from, 1), Some("thirty_360")).expect("a valid period"),
        interest_for(from, months_after(from, 1), None).expect("a valid period")
    );
}

/// Sure: test/models/loan/day_count_convention_test.rb: "a default loan produces the schedule it produced before, row for row"
///
/// The negative test the whole change rests on. The simulator is the single accrual point upstream,
/// so a default that charged anything other than a flat 1/12 would restate every existing schedule.
/// Row for row, not merely in total.
#[test]
fn a_default_loan_produces_the_schedule_it_produced_before_row_for_row() {
    let schedule: Vec<NaiveDate> = (1..=12)
        .map(|n| months_after(date(2026, 1, 1), n))
        .collect();

    let baseline = simulate(&schedule, None);
    let explicit = simulate(&schedule, Some("thirty_360"));

    assert_eq!(12, baseline.payments.len());
    for (index, (was, now)) in baseline
        .payments
        .iter()
        .zip(explicit.payments.iter())
        .enumerate()
    {
        assert_eq!(
            was,
            now,
            "period {} moved between the implicit and explicit default",
            index + 1
        );
    }

    // And against the arithmetic itself, so the test does not merely compare the engine with
    // itself: every period is the flat twelfth on its opening balance.
    for (index, payment) in baseline.payments.iter().enumerate() {
        let opening = if index == 0 {
            dec(BALANCE)
        } else {
            baseline.payments[index - 1].ending_balance
        };
        assert_eq!(
            round(opening * dec(RATE) / dec("100") / dec("12"), 2),
            payment.interest_payment,
            "period {} is not a flat twelfth of the opening balance",
            index + 1
        );
    }
}

/// Sure: test/models/loan/day_count_convention_test.rb: "a rate change inside a period re-sizes once, on the period's day-counted charge"
///
/// A rate change INSIDE a period, on a day count: the period accrues at the opening rate for its
/// actual days and the payment is re-sized at the new rate, told what that period really charged.
/// Every other row keeps its payment -- the day count varies the charge, never the sizing.
#[test]
fn a_rate_change_inside_a_period_re_sizes_once_on_the_period_s_day_counted_charge() {
    let schedule: Vec<NaiveDate> = (1..=120)
        .map(|n| months_after(date(2026, 1, 1), n))
        .collect();
    let change = date(2026, 6, 15);
    let mut params = base_params(dec(BALANCE), date(2026, 1, 1), schedule, move |day| {
        if day < change { dec(RATE) } else { dec("8") }
    });
    params.day_count_convention = Some("actual_365");
    let rows = Simulator::new(params)
        .expect("the params are valid")
        .run()
        .expect("the run succeeds")
        .payments;
    let straddle = rows
        .iter()
        .position(|row| row.payment_date == date(2026, 7, 1))
        .expect("a row on 1 July");
    let opening = rows[straddle].beginning_balance;

    assert_eq!(
        level_payment(LevelPaymentArgs {
            balance: dec(BALANCE),
            monthly_rate: dec(RATE) / dec("100") / dec("12"),
            remaining_payments: 120,
            currency_precision: 2,
            first_period_interest: None,
        }),
        rows[0].payment_amount,
        "the opening payment is the plain level payment: no rate moved in period 1"
    );
    assert_eq!(
        round(opening * dec(RATE) / dec("100") * dec("30") / dec("365"), 2),
        rows[straddle].interest_payment,
        "June accrues 30 days at the opening 6%, on actual/365"
    );
    assert_eq!(
        level_payment(LevelPaymentArgs {
            balance: opening,
            monthly_rate: dec("8") / dec("100") / dec("12"),
            remaining_payments: 120 - straddle,
            currency_precision: 2,
            first_period_interest: Some(rows[straddle].interest_payment),
        }),
        rows[straddle].payment_amount,
        "the re-sized payment covers what June actually charged"
    );
    assert_eq!(
        vec![rows[0].payment_amount],
        unique(rows[..straddle].iter().map(|row| row.payment_amount)),
        "no row before the change is re-sized"
    );
    assert_eq!(
        vec![rows[straddle].payment_amount],
        unique(
            rows[straddle..rows.len() - 1]
                .iter()
                .map(|row| row.payment_amount)
        ),
        "no row after the change is re-sized again"
    );
}

/// Sure: test/models/loan/day_count_convention_test.rb: "a period that ends before it starts is refused on an actual convention"
///
/// A period that ends before it starts is a caller's mistake. Under an actual convention it would
/// charge negative interest, so it is refused instead.
#[test]
fn a_period_that_ends_before_it_starts_is_refused_on_an_actual_convention() {
    assert!(matches!(
        interest_for(date(2026, 2, 1), date(2026, 1, 1), Some("actual_365")),
        Err(ArgumentError(_))
    ));
    assert!(matches!(
        interest_for(date(2026, 2, 1), date(2026, 1, 1), Some("actual_actual")),
        Err(ArgumentError(_))
    ));
}

/// Sure: test/models/loan/day_count_convention_test.rb: "a varying day count does not resize the payment every period"
///
/// The design decision that keeps the payment level. The level payment is an annuity formula over
/// one constant periodic rate; if the day count reached the sizing, the rate would differ every
/// month and reamortize would rebuild the payment every period. The charge varies, the contracted
/// payment does not.
#[test]
fn a_varying_day_count_does_not_resize_the_payment_every_period() {
    let schedule: Vec<NaiveDate> = (1..=12)
        .map(|n| months_after(date(2026, 1, 1), n))
        .collect();

    let result = simulate(&schedule, Some("actual_365"));
    // The final period settles the balance, so its amount legitimately differs; every period
    // before it is the contracted payment.
    let contracted = unique(
        result.payments[..result.payments.len() - 1]
            .iter()
            .map(|payment| payment.payment_amount),
    );

    assert_eq!(
        1,
        contracted.len(),
        "the payment was resized as the month length changed: {contracted:?}"
    );

    // And it is the SAME payment the default sizes, because sizing never sees the day count. If
    // the straddle correction (`first_period_interest`) were keyed on the derived factors rather
    // than on the rates, a constant-rate loan would look like a rate change every month and this
    // would move.
    let default_payment = simulate(&schedule, Some("thirty_360")).payments[0].payment_amount;
    assert_eq!(
        default_payment, contracted[0],
        "the day count reached the payment sizing"
    );
}

/// Sure: test/models/loan/day_count_convention_test.rb: "an unsupported convention is refused rather than silently defaulted"
#[test]
fn an_unsupported_convention_is_refused_rather_than_silently_defaulted() {
    let schedule = [date(2026, 2, 1)];
    let mut params = base_params(
        dec(BALANCE),
        schedule[0] - chrono::Duration::days(31),
        schedule.to_vec(),
        |_| dec(RATE),
    );
    params.day_count_convention = Some("actual_360");
    let result = Simulator::new(params);
    assert!(result.is_err(), "an unsupported convention is refused");
    let error = result.err().expect("the refusal carries its error");

    assert!(
        error.0.contains("unsupported day-count convention"),
        "message was: {}",
        error.0
    );
}

/// Sure: test/models/loan/day_count_convention_test.rb: "an actual/actual period crossing New Year uses each year's own denominator"
///
/// actual/actual measures each calendar year against its own length, so a period crossing New Year
/// is two fractions. 15 Dec 2027 to 15 Jan 2028 is 17 days of 2027 over 365 plus 14 days of 2028
/// over 366 -- taking the opening year's denominator for all 31 would put the 2028 days over 365.
#[test]
fn an_actual_actual_period_crossing_new_year_uses_each_year_s_own_denominator() {
    let from = date(2027, 12, 15);
    let to = date(2028, 1, 15);

    let expected = round(
        dec("300000") * dec("0.06") * ((dec("17") / dec("365")) + (dec("14") / dec("366"))),
        2,
    );
    let naive = round(dec("300000") * dec("0.06") * dec("31") / dec("365"), 2);

    assert_ne!(
        naive, expected,
        "the two approaches must differ, or this test proves nothing"
    );
    assert_eq!(
        expected,
        interest_for(from, to, Some("actual_actual")).expect("a valid period")
    );
}

/// Sure: test/models/loan/day_count_convention_test.rb: "actual/365 is indifferent to the year boundary"
///
/// The same period on actual/365 is unaffected: that convention has one denominator by definition,
/// so the year boundary is not a boundary for it.
#[test]
fn actual_365_is_indifferent_to_the_year_boundary() {
    let expected = round(dec("300000") * dec("0.06") * dec("31") / dec("365"), 2);

    assert_eq!(
        expected,
        interest_for(date(2027, 12, 15), date(2028, 1, 15), Some("actual_365"))
            .expect("a valid period")
    );
}

/// Sure: test/models/loan/day_count_convention_test.rb: "an actual/actual period leaving a leap year uses each year's own denominator"
///
/// The same boundary with the leap year on the OPENING side: 15 Dec 2028 to 15 Jan 2029 is 17 days
/// of 2028 over 366 plus 14 days of 2029 over 365. The test above has the leap year closing the
/// period; this one catches an implementation that takes either end's denominator for the whole span.
#[test]
fn an_actual_actual_period_leaving_a_leap_year_uses_each_year_s_own_denominator() {
    let from = date(2028, 12, 15);
    let to = date(2029, 1, 15);

    let expected = round(
        dec("300000") * dec("0.06") * ((dec("17") / dec("366")) + (dec("14") / dec("365"))),
        2,
    );
    let opening_year_only = round(dec("300000") * dec("0.06") * dec("31") / dec("366"), 2);
    let closing_year_only = round(dec("300000") * dec("0.06") * dec("31") / dec("365"), 2);

    assert_ne!(
        opening_year_only, expected,
        "must differ from the opening year's denominator alone"
    );
    assert_ne!(
        closing_year_only, expected,
        "must differ from the closing year's denominator alone"
    );
    assert_eq!(
        expected,
        interest_for(from, to, Some("actual_actual")).expect("a valid period")
    );
}

/// Sure: test/models/loan/day_count_convention_test.rb: "the settling row absorbs an actual/365 shortfall below the contracted payment"
///
/// The payment is sized on the nominal monthly rate, so on actual/365 the periods charge a little
/// more or a little less than that sizing assumed and the last row absorbs the difference. February
/// and March (59 days) charge less than two flat twelfths, so the final payment falls BELOW the
/// contracted one; December and January (62 days) charge more, so it rises ABOVE it. Either way the
/// loan closes at zero.
#[test]
fn the_settling_row_absorbs_an_actual_365_shortfall_below_the_contracted_payment() {
    let result = simulate_from(
        &[date(2026, 3, 1), date(2026, 4, 1)],
        Some("actual_365"),
        date(2026, 2, 1),
    );
    let contracted = result.payments[0].payment_amount;
    let final_payment = result.payments[1].payment_amount;

    assert!(
        final_payment < contracted,
        "59 days of actual/365 charge less than two flat twelfths"
    );
    assert_final_row_settles(&result);
}

/// Sure: test/models/loan/day_count_convention_test.rb: "the settling row absorbs an actual/365 excess above the contracted payment"
#[test]
fn the_settling_row_absorbs_an_actual_365_excess_above_the_contracted_payment() {
    let result = simulate_from(
        &[date(2026, 1, 1), date(2026, 2, 1)],
        Some("actual_365"),
        date(2025, 12, 1),
    );
    let contracted = result.payments[0].payment_amount;
    let final_payment = result.payments[1].payment_amount;

    assert!(
        final_payment > contracted,
        "62 days of actual/365 charge more than two flat twelfths"
    );
    assert_final_row_settles(&result);
}

/// Sure: test/models/loan/day_count_convention_test.rb: ":hold keeps its seeded repayment while actual/365 varies the charge"
///
/// :hold and :scheduled take their payment from the caller, not from sizing, so a day count reaching
/// them is a separate path from :reamortize. Each row must still be charged its own days while the
/// payment stays what was asked.
#[test]
fn hold_keeps_its_seeded_repayment_while_actual_365_varies_the_charge() {
    let rows = simulate_strategy("hold", PaymentAmount::Fixed(dec("2000"))).payments;

    assert_eq!(
        vec![dec("2000")],
        unique(rows[..rows.len() - 1].iter().map(|row| row.payment_amount)),
        "the seeded repayment was re-sized"
    );
    assert_day_counted(&rows);
}

/// Sure: test/models/loan/day_count_convention_test.rb: ":scheduled pays what it is asked each period while actual/365 varies the charge"
#[test]
fn scheduled_pays_what_it_is_asked_each_period_while_actual_365_varies_the_charge() {
    let rows = simulate_strategy(
        "scheduled",
        PaymentAmount::Scheduled(Box::new(|args| {
            dec("2000") + Decimal::from(args.index as u64)
        })),
    )
    .payments;

    assert_eq!(
        (0..rows.len() - 1)
            .map(|index| dec("2000") + Decimal::from(index as u64))
            .collect::<Vec<Decimal>>(),
        rows[..rows.len() - 1]
            .iter()
            .map(|row| row.payment_amount)
            .collect::<Vec<Decimal>>(),
        "a period paid something other than what the callable asked"
    );
    assert_day_counted(&rows);
}

/// Sure: test/models/loan/day_count_convention_test.rb: "a loan's stored convention reaches the schedule it produces"
///
/// The column is worthless if it does not reach the engine. This walks the whole path a real loan
/// takes, from the stored row through the loan to its schedule.
#[tokio::test]
async fn a_loan_s_stored_convention_reaches_the_schedule_it_produces() {
    let db = fixture_db().await;
    store_account_currency(&db, identify("loan"), "USD").await;
    let loan = load_loan(&db, dylan_family(), identify("loan")).await;

    store_day_count_convention(&db, loan.id, "thirty_360").await;
    let default_first = first_interest(&load_loan(&db, dylan_family(), identify("loan")).await);

    store_day_count_convention(&db, loan.id, "actual_365").await;
    let actual_first = first_interest(&load_loan(&db, dylan_family(), identify("loan")).await);

    assert_ne!(
        default_first, actual_first,
        "changing the loan's convention did not change its schedule"
    );
}

/// Sure: test/models/loan/day_count_convention_test.rb: "a loan stored on actual/actual is scheduled on actual/actual"
///
/// The stored-loan test above walks actual/365 only, which would pass if the column reached the engine
/// as "any actual convention". A leap January is where the two actual conventions part.
#[tokio::test]
async fn a_loan_stored_on_actual_actual_is_scheduled_on_actual_actual() {
    let db = fixture_db().await;
    let account_id = create_loan_account_with(
        &db,
        dylan_family(),
        "Actual/actual",
        "USD",
        dec(BALANCE),
        &LoanAttrs {
            subtype: Some("mortgage".to_string()),
            interest_rate: Some(dec(RATE)),
            term_months: Some(12),
            rate_type: Some("fixed".to_string()),
            start_date: Some(date(2024, 1, 1)),
            initial_balance: Some(dec(BALANCE)),
            day_count_convention: "actual_actual".to_string(),
            ..LoanAttrs::default()
        },
    )
    .await;
    let stored = load_loan(&db, dylan_family(), account_id).await;

    let first = first_interest(&stored);

    assert_eq!(stored.day_count_convention, "actual_actual");
    assert_eq!(
        first,
        dec("1524.59"),
        "January 2024 is 31 days over 366: 18000 x 31/366"
    );
    assert_ne!(
        first,
        dec("1528.77"),
        "31/365 would mean the loan ran on actual/365"
    );
    assert_ne!(
        first,
        dec("1500"),
        "a flat twelfth would mean the convention never arrived"
    );
}

/// Sure: test/models/loan/day_count_convention_test.rb: "a schedule from the last day of January charges each month's own days"
///
/// The schedule steps every date from the start, so a loan written on 31 January pays on each month's
/// last day. Under an actual convention those clamped dates are the charge.
#[test]
fn a_schedule_from_the_last_day_of_january_charges_each_month_s_own_days() {
    let schedule = AmortizationSchedule::new(NewSchedule {
        principal: dec(BALANCE),
        annual_rate: dec(RATE),
        term_months: 4,
        start_date: date(2028, 1, 31),
        currency: "USD",
        rate_resolver: None,
        day_count_convention: Some("actual_365"),
    })
    .expect("the schedule builds");
    let rows = schedule.payments();

    assert_eq!(
        rows.iter().map(|row| row.date).collect::<Vec<NaiveDate>>(),
        vec![
            date(2028, 2, 29),
            date(2028, 3, 31),
            date(2028, 4, 30),
            date(2028, 5, 31),
        ]
    );

    let mut opening = dec(BALANCE);
    for (days, row) in [29_i64, 31, 30, 31].into_iter().zip(rows) {
        assert_eq!(
            round(
                opening * dec(RATE) / dec("100") * Decimal::from(days) / dec("365"),
                2
            ),
            row.interest.amount(),
            "the period ending {} should charge {} days over 365",
            row.date,
            days
        );
        opening = row.ending_balance.amount();
    }
}

/// Stores a loan's day-count convention, as Sure's `loan.update!(day_count_convention:)` does.
async fn store_day_count_convention(db: &Db, loan_id: Uuid, convention: &str) {
    sqlx::query("UPDATE loans SET day_count_convention = $1 WHERE id = $2")
        .bind(convention)
        .bind(loan_id)
        .execute(db)
        .await
        .expect("the convention is stored");
}

/// `account.update!(currency:)`.
async fn store_account_currency(db: &Db, account_id: Uuid, currency: &str) {
    sqlx::query("UPDATE accounts SET currency = $1 WHERE id = $2")
        .bind(currency)
        .bind(account_id)
        .execute(db)
        .await
        .expect("the currency is stored");
}

/// The first scheduled interest charge of a stored loan.
fn first_interest(loan: &Loan) -> Decimal {
    let schedule = loan
        .amortization_schedule()
        .expect("the loan is amortizable");
    schedule.payments()[0].interest.amount()
}

/// Sure's `insured_loan(convention)`: the 300,000 loan at 6% over 360 months, with a decreasing premium of
/// 1.2% a year, on the given convention.
fn insured_loan(convention: &str) -> Loan {
    memory_loan(
        "USD",
        dec(BALANCE),
        &LoanAttrs {
            subtype: Some("mortgage".to_string()),
            interest_rate: Some(dec(RATE)),
            term_months: Some(360),
            rate_type: Some("fixed".to_string()),
            start_date: Some(date(2026, 1, 1)),
            insurance_rate: Some(dec("1.2")),
            insurance_rate_type: Some("decreasing_life".to_string()),
            day_count_convention: convention.to_string(),
            ..LoanAttrs::default()
        },
    )
}

/// Sure: test/models/loan/day_count_convention_test.rb: "changing the convention restates a decreasing premium without a reload"
#[test]
fn changing_the_convention_restates_a_decreasing_premium_without_a_reload() {
    let mut loan = insured_loan("actual_365");
    let on_actual = loan.total_insurance();

    loan.day_count_convention = "thirty_360".to_string();

    assert_eq!(
        insured_loan("thirty_360").total_insurance(),
        loan.total_insurance()
    );
    assert_ne!(
        on_actual,
        loan.total_insurance(),
        "the two conventions should charge different premiums on this loan"
    );
}

/// Sure: test/models/loan/day_count_convention_test.rb: "a loan defaults to the convention that preserves today's arithmetic"
#[test]
fn a_loan_defaults_to_the_convention_that_preserves_today_s_arithmetic() {
    assert_eq!(Loan::default().day_count_convention, "thirty_360");
    assert_eq!(DEFAULT_DAY_COUNT_CONVENTION, "thirty_360");
}

/// Sure: test/models/loan/day_count_convention_test.rb: "the column refuses a convention the engine does not implement"
///
/// Sure runs this on the `loans(:one)` fixture. The same model validation runs here on an in-memory
/// loan with the convention set.
#[test]
fn the_column_refuses_a_convention_the_engine_does_not_implement() {
    let loan = memory_loan(
        "USD",
        dec("500000"),
        &LoanAttrs {
            day_count_convention: "actual_360".to_string(),
            ..LoanAttrs::default()
        },
    );

    let errors = loan.validate(today());
    assert!(!errors.is_empty(), "assert_not loan.valid?");
    let day_count_errors: Vec<String> = errors
        .iter()
        .filter(|error| error.attribute == LoanAttribute::DayCountConvention)
        .map(ToString::to_string)
        .collect();
    assert!(
        day_count_errors
            .iter()
            .any(|message| message == "is not included in the list"),
        "{day_count_errors:?} should include \"is not included in the list\""
    );
}
