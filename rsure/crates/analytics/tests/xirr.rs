//! Port of Sure's `test/models/portfolio/xirr_test.rb`.
//!
//! Tests that stub the solver with Mocha are skipped (see the report): there is no seam to stub
//! in a compiled crate. Each test that reaches a private Ruby method calls the `#[doc(hidden)]`
//! solver method of the same name.

use analytics::portfolio::xirr::{DAYS_PER_YEAR, Flow, RATE_CEILING, Xirr, XirrError};
use chrono::NaiveDate;
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;

fn d(year: i32, month: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(year, month, day).unwrap()
}

fn f(value: Decimal) -> f64 {
    value.to_f64().unwrap()
}

fn close(actual: f64, expected: f64, delta: f64, message: &str) {
    assert!(
        (actual - expected).abs() <= delta,
        "{message}: expected {expected}, got {actual} (delta {delta})"
    );
}

fn annual(flows: Vec<(NaiveDate, f64)>) -> Result<Decimal, XirrError> {
    Xirr::rate_of(flows, DAYS_PER_YEAR)
}

fn xirr(flows: Vec<(NaiveDate, f64)>) -> Xirr {
    Xirr::new(flows, DAYS_PER_YEAR).unwrap()
}

// Money that only ever went one way has no rate of return.
#[test]
fn raises_when_the_series_never_changes_sign() {
    let flows = vec![(d(2026, 1, 1), -1_000.0), (d(2026, 6, 1), -1_000.0)];

    assert!(matches!(
        annual(flows.clone()),
        Err(XirrError::NoSignChange)
    ));
    assert!(
        Xirr::rate_or_none(flows, DAYS_PER_YEAR).is_none(),
        "the render path must degrade to nil rather than raise"
    );
}

#[test]
fn solves_a_simple_one_year_doubling() {
    let rate = annual(vec![(d(2026, 1, 1), -1_000.0), (d(2027, 1, 1), 2_000.0)]).unwrap();

    close(f(rate), 1.0, 0.0005, "1000 -> 2000 over one year is 100%");
}

#[test]
fn solves_a_flat_series_at_zero() {
    let rate = annual(vec![(d(2026, 1, 1), -1_000.0), (d(2027, 1, 1), 1_000.0)]).unwrap();

    close(f(rate), 0.0, 0.0005, "flat series");
}

#[test]
fn solves_an_irregular_series_with_a_mid_period_contribution() {
    let rate = annual(vec![
        (d(2026, 1, 1), -1_000.0),
        (d(2026, 7, 2), -1_000.0),
        (d(2027, 1, 1), 2_200.0),
    ])
    .unwrap();

    close(f(rate), 0.1346, 0.002, "irregular series");
}

#[test]
fn handles_a_loss() {
    let rate = annual(vec![(d(2026, 1, 1), -1_000.0), (d(2027, 1, 1), 500.0)]).unwrap();

    close(f(rate), -0.5, 0.0005, "a loss");
}

#[test]
fn falls_back_to_bisection_when_newton_leaves_the_domain() {
    let flows = vec![(d(2026, 1, 1), -1_000.0), (d(2027, 1, 1), 500.0)];
    let x = xirr(flows);

    assert!(
        x.newton_rate().is_none(),
        "the fixture must defeat Newton, or this proves nothing"
    );
    close(f(x.rate().unwrap()), -0.5, 0.0005, "bisection finds -50%");
}

#[test]
fn newton_hands_a_stalled_step_to_bisection_rather_than_reporting_it() {
    let flows = vec![
        (d(2026, 1, 1), -50_000.0),
        (d(2027, 1, 1), 500.0),
        (d(2028, 1, 1), 20_000.0),
        (d(2029, 1, 1), -100.0),
    ];
    let x = xirr(flows);

    assert!(
        x.newton_rate().is_none(),
        "a small step without a small residual is not a solution"
    );

    let rate = f(x.rate().unwrap());
    let below = x.present_value(rate - 1e-8);
    let above = x.present_value(rate + 1e-8);

    assert!(
        below * above < 0.0,
        "the reported rate must sit on a sign change, i.e. on a root"
    );
}

#[test]
fn the_same_series_scaled_up_or_down_solves_to_the_same_rate() {
    let shape = vec![
        (d(2026, 1, 1), -1_000.0),
        (d(2027, 1, 1), -250.0),
        (d(2028, 1, 1), 1_400.0),
    ];
    let scaled = |factor: f64| -> Vec<(NaiveDate, f64)> {
        shape
            .iter()
            .map(|(date, amount)| (*date, amount * factor))
            .collect()
    };

    let ordinary = f(annual(shape.clone()).unwrap());
    let tiny = f(annual(scaled(1e-12)).unwrap());
    let huge = f(annual(scaled(1e9)).unwrap());

    close(
        ordinary,
        tiny,
        1e-9,
        "the same question in picodollars has the same answer",
    );
    close(
        ordinary,
        huge,
        1e-9,
        "and so does the same question in billions",
    );

    close(
        f(annual(vec![(d(2026, 1, 1), -1e-12), (d(2027, 1, 1), 2e-12)]).unwrap()),
        1.0,
        0.0005,
        "a doubling is 100% whether the amounts are 1e-12 or 1",
    );

    let billion = xirr(vec![
        (d(2026, 1, 1), -1_000_000_000.0),
        (d(2027, 1, 1), 1_100_000_000.0),
    ]);
    close(
        billion.newton_rate().unwrap(),
        0.1,
        1e-9,
        "the 10% year on a billion is Newton's own answer",
    );
}

#[test]
fn newton_solves_a_steep_series_whose_root_lies_beyond_the_bisection_bracket() {
    let rate = annual(vec![(d(2026, 1, 1), -1_000.0), (d(2026, 1, 31), 5_000.0)]).unwrap();

    let expected = 5.0_f64.powf(365.0 / 30.0) - 1.0;
    assert!(expected > RATE_CEILING);
    close(
        f(rate),
        expected,
        expected * 1e-6,
        "a fivefold gain in 30 days",
    );
}

#[test]
fn raises_when_every_flow_falls_on_one_date() {
    let flows = vec![(d(2026, 3, 2), -1_000.0), (d(2026, 3, 2), 1_000.0)];

    assert!(matches!(annual(flows.clone()), Err(XirrError::NoDuration)));
    assert!(Xirr::rate_or_none(flows, DAYS_PER_YEAR).is_none());
}

#[test]
fn flows_on_one_date_are_summed_before_the_sign_change_guard() {
    let flows = vec![
        (d(2026, 1, 1), -1_000.0),
        (d(2026, 1, 1), 1_000.0),
        (d(2027, 1, 1), 100.0),
    ];

    assert!(matches!(
        annual(flows.clone()),
        Err(XirrError::NoSignChange)
    ));
    assert!(Xirr::rate_or_none(flows, DAYS_PER_YEAR).is_none());
}

#[test]
fn a_netted_series_and_the_same_series_written_out_agree() {
    let start = d(2026, 1, 1);
    let finish = d(2027, 1, 1);

    let written_out = xirr(vec![(start, 500.0), (start, -1_500.0), (finish, 2_000.0)]);
    let pre_netted = xirr(vec![(start, -1_000.0), (finish, 2_000.0)]);

    close(
        f(pre_netted.rate().unwrap()),
        f(written_out.rate().unwrap()),
        1e-12,
        "pre-netted and written-out agree",
    );
    close(
        f(written_out.rate().unwrap()),
        1.0,
        0.0005,
        "and both are the doubling",
    );

    assert_eq!(pre_netted.sign_changes(), written_out.sign_changes());
    assert!(
        !written_out.ambiguous(),
        "one deposit and one withdrawal is one sign change"
    );
}

#[test]
fn a_date_whose_flows_net_to_nothing_drops_out() {
    let start = d(2026, 1, 1);
    let x = xirr(vec![
        (start, -1_000.0),
        (d(2026, 6, 1), 750.0),
        (d(2026, 6, 1), -750.0),
        (d(2027, 1, 1), 2_000.0),
    ]);

    let dates: Vec<NaiveDate> = x.flows().iter().map(|flow| flow.date).collect();
    assert_eq!(dates, vec![start, d(2027, 1, 1)]);
    close(
        f(x.rate().unwrap()),
        1.0,
        0.0005,
        "the netted day adds no term",
    );
}

#[test]
fn a_root_sitting_exactly_on_a_bracket_endpoint_is_returned_not_walked_past() {
    let x = xirr(vec![(d(2026, 1, 1), -1.0), (d(2027, 1, 1), f64::EPSILON)]);

    let low = x.low_endpoint().expect("an endpoint exists");
    close(
        x.present_value(low),
        0.0,
        1e-12,
        "the fixture must solve at the endpoint",
    );
    assert!(
        f(x.rate().unwrap()) < -0.99,
        "losing everything is about -100%, not the top of the bracket"
    );
}

#[test]
fn an_ordinary_loss_is_solved_however_many_units_it_spans() {
    let start = d(2026, 1, 1);

    let weekly = Xirr::rate_of(
        vec![(start, -1_000.0), (start + chrono::Days::new(364), 700.0)],
        7.0,
    )
    .unwrap();
    close(
        f(weekly),
        (700.0_f64 / 1_000.0).powf(7.0 / 364.0) - 1.0,
        1e-9,
        "52 weekly units: a 30% loss has a rate, and this is it",
    );

    let daily = Xirr::rate_of(
        vec![(start, -1_000.0), (start + chrono::Days::new(100), 500.0)],
        1.0,
    )
    .unwrap();
    close(
        f(daily),
        (500.0_f64 / 1_000.0).powf(1.0 / 100.0) - 1.0,
        1e-9,
        "100 daily units: likewise",
    );
}

#[test]
fn a_near_total_loss_over_one_unit_is_solved_rather_than_refused() {
    let rate = annual(vec![(d(2026, 1, 1), -1_000.0), (d(2027, 1, 1), 0.0001)]).unwrap();

    close(
        f(rate),
        -0.9999999,
        1e-9,
        "0.0001 back on 1,000 in one year",
    );
}

#[test]
fn a_span_too_long_to_evaluate_at_minus_a_half_is_solved_above_it() {
    let start = d(2006, 1, 1);

    let daily = Xirr::rate_of(
        vec![(start, -1_000.0), (start + chrono::Days::new(1_095), 900.0)],
        1.0,
    )
    .unwrap();
    close(
        f(daily),
        (900.0_f64 / 1_000.0).powf(1.0 / 1_095.0) - 1.0,
        1e-9,
        "1,095 daily units: a 10% loss over three years has a rate",
    );

    let weekly = Xirr::rate_of(
        vec![(start, -1_000.0), (start + chrono::Days::new(7_600), 900.0)],
        7.0,
    )
    .unwrap();
    close(
        f(weekly),
        (900.0_f64 / 1_000.0).powf(7.0 / 7_600.0) - 1.0,
        1e-9,
        "1,085 weekly units: likewise",
    );
}

#[test]
fn an_endpoint_above_minus_a_half_is_still_a_negative_rate_the_objective_can_be_evaluated_at() {
    let start = d(2006, 1, 1);
    let x = Xirr::new(
        vec![(start, -1_000.0), (start + chrono::Days::new(1_095), 900.0)],
        1.0,
    )
    .unwrap();
    let endpoint = x.low_endpoint();

    let endpoint = endpoint.expect("a series this class can solve must have an endpoint");
    assert!(
        endpoint > -0.5,
        "nothing at or below -0.5 can be evaluated at 1,095 units"
    );
    assert!(endpoint < 0.0, "it is still the low end of the bracket");
    assert!(
        x.present_value(endpoint).is_finite(),
        "an endpoint bisection cannot evaluate is not an endpoint"
    );
    assert!(
        endpoint < f(x.rate().unwrap()),
        "and the root has to be inside the bracket it opens"
    );
}

#[test]
fn the_low_endpoint_is_derived_from_the_series_not_fixed() {
    let start = d(2026, 1, 1);

    let short = xirr(vec![
        (start, -1_000.0),
        (start + chrono::Days::new(365), 500.0),
    ]);
    let long = xirr(vec![
        (start, -1_000.0),
        (start + chrono::Days::new(365 * 60), 500.0),
    ]);

    let short_end = short.low_endpoint().unwrap();
    let long_end = long.low_endpoint().unwrap();

    assert!(
        short_end < -0.99999,
        "one unit of span can be evaluated hard against -1"
    );
    assert!(
        long_end > short_end,
        "sixty units cannot, and the endpoint has to back off"
    );
    assert!(
        long_end < 0.0,
        "but it is still a low end, not a positive rate"
    );

    assert!(short.present_value(short_end).is_finite());
    assert!(long.present_value(long_end).is_finite());
}

// The solver's final branch has no fixture: a series that changes sign almost always has a root
// inside the bracket. The Mocha stub that forced both solvers to return nil is not portable, so
// this checks the public contract only: a series with a root is solved, never refused.
#[test]
fn a_series_with_a_root_is_solved_or_refused_never_guessed() {
    let flows = vec![(d(2026, 1, 1), -1_000.0), (d(2027, 1, 1), 2_000.0)];

    let rate = annual(flows.clone()).unwrap();
    close(f(rate), 1.0, 0.0005, "a root exists, so there is an answer");
}

#[test]
fn a_series_with_two_valid_rates_returns_the_one_the_search_reaches_and_says_it_is_ambiguous() {
    let flows = vec![
        (d(2026, 1, 1), -1_000.0),
        (d(2027, 1, 1), 2_700.0),
        (d(2028, 1, 1), -1_800.0),
    ];
    let x = xirr(flows);

    close(
        x.present_value(0.2),
        0.0,
        1e-9,
        "0.2 must actually solve it",
    );
    close(
        x.present_value(0.5),
        0.0,
        1e-9,
        "and so must 0.5, or there is one root",
    );

    close(
        f(x.rate().unwrap()),
        0.2,
        1e-9,
        "the lower root is the one reached",
    );
    assert!(
        x.ambiguous(),
        "two sign changes, so the figure is one of several"
    );
    assert_eq!(x.sign_changes(), 2);
}

#[test]
fn a_series_whose_roots_both_sit_inside_the_bracket_is_solved_not_refused() {
    let flows = vec![
        (d(2026, 1, 1), 1.0),
        (d(2027, 1, 1), -5.0),
        (d(2028, 1, 1), 3.0),
    ];
    let x = xirr(flows);
    let low = x.low_endpoint().unwrap();

    assert!(
        x.present_value(low) * x.present_value(RATE_CEILING) > 0.0,
        "the premise: no sign change across the widest bracket"
    );
    assert!(
        x.newton_rate().is_none(),
        "and Newton does not reach either root from 10%"
    );

    let lower_root = (3.0 - 13.0_f64.sqrt()) / 2.0;
    close(
        f(x.rate().unwrap()),
        lower_root,
        1e-8,
        "the scan walks up from the low end, so it reaches the lower root",
    );
    assert!(
        x.ambiguous(),
        "two sign changes, so the caller is told there may be another"
    );
}

#[test]
fn a_rate_near_minus_one_is_accepted_on_bracket_width_not_on_its_residual() {
    let x = xirr(vec![
        (d(2026, 1, 1), -1.0),
        (d(2027, 1, 1), -1_000_000.0),
        (d(2028, 1, 1), 1.0),
    ]);
    let rate = f(x.rate().unwrap());

    close(
        rate,
        -0.999999,
        1e-9,
        "the closed-form root of 1 - 1e6 u + u**2 at u = 1 / (1 + r)",
    );

    let residual = x.present_value(rate);
    assert!(
        residual.abs() > x.residual_tolerance(),
        "the premise: the residual there is nowhere near zero"
    );
    assert!(
        x.present_value(rate - 1e-9) * x.present_value(rate + 1e-9) < 0.0,
        "and yet the root is inside one RATE_TOLERANCE of the answer"
    );
}

// Ruby's Enumerable#sum compensates float summation (Kahan-Babuska); a plain fold does not.
#[test]
fn the_order_of_same_date_flows_does_not_change_the_answer() {
    let orderings: [[f64; 3]; 6] = [
        [-1e16, 1.0, 1e16],
        [-1e16, 1e16, 1.0],
        [1.0, -1e16, 1e16],
        [1.0, 1e16, -1e16],
        [1e16, -1e16, 1.0],
        [1e16, 1.0, -1e16],
    ];

    let rates: Vec<f64> = orderings
        .iter()
        .map(|amounts| {
            let mut flows: Vec<(NaiveDate, f64)> = amounts
                .iter()
                .map(|amount| (d(2026, 1, 1), *amount))
                .collect();
            flows.push((d(2027, 1, 1), -2.0));
            f(annual(flows).unwrap())
        })
        .collect();

    let first = rates[0];
    assert!(
        rates.iter().all(|rate| *rate == first),
        "six orderings, one answer: {rates:?}"
    );
    close(first, 1.0, 0.0005, "1 in and 2 out a year later is 100%");
}

#[test]
fn ambiguous_is_an_upper_bound_so_it_can_flag_a_series_with_one_root() {
    let x = xirr(vec![
        (d(2026, 1, 1), -1_000.0),
        (d(2027, 1, 1), 2_000.0),
        (d(2028, 1, 1), -1_000.0),
    ]);

    close(x.present_value(0.0), 0.0, 1e-9, "0 solves it");

    // 1e-5 rather than 1e-9: the double root makes the present value fall with the square of the
    // rate, so the residual buys only sqrt(e) of accuracy here.
    close(
        f(x.rate().unwrap()),
        0.0,
        1e-5,
        "and it is the only rate that does",
    );
    assert_eq!(x.sign_changes(), 2);
    assert!(
        x.ambiguous(),
        "two sign changes, so the bound says 'possibly', not 'is'"
    );
}

#[test]
fn an_ordinary_series_is_not_ambiguous() {
    let x = xirr(vec![
        (d(2026, 1, 1), -1_000.0),
        (d(2026, 6, 1), -500.0),
        (d(2027, 1, 1), 1_800.0),
    ]);

    assert_eq!(x.sign_changes(), 1);
    assert!(!x.ambiguous());
}

// The Ruby test asserts the exposed array and each Flow are frozen and that `<<` raises FrozenError.
// In Rust `flows()` returns `&[Flow]`, so mutation is a compile error; this keeps the figures
// readable from that borrow.
#[test]
fn the_flows_a_caller_can_see_cannot_be_changed_underneath_the_figures() {
    let x = xirr(vec![(d(2026, 1, 1), -1_000.0), (d(2027, 1, 1), 2_000.0)]);

    close(
        f(x.rate().unwrap()),
        1.0,
        0.0005,
        "the rate before anything is read",
    );

    let flows: &[Flow] = x.flows();
    assert_eq!(flows.len(), 2);
    assert!(flows.iter().all(|flow| flow.amount.is_finite()));
}

#[test]
fn ignores_zero_amounts() {
    let rate = annual(vec![
        (d(2026, 1, 1), -1_000.0),
        (d(2026, 6, 1), 0.0),
        (d(2027, 1, 1), 2_000.0),
    ])
    .unwrap();

    close(f(rate), 1.0, 0.0005, "a zero flow changes nothing");
}

#[test]
fn accepts_flow_objects_as_well_as_pairs() {
    let flows = vec![
        Flow {
            date: d(2026, 1, 1),
            amount: -1_000.0,
        },
        Flow {
            date: d(2027, 1, 1),
            amount: 2_000.0,
        },
    ];

    close(
        f(Xirr::rate_of(flows, DAYS_PER_YEAR).unwrap()),
        1.0,
        0.0005,
        "flow objects",
    );
}

#[test]
fn orders_flows_by_date_regardless_of_input_order() {
    let unordered = annual(vec![(d(2027, 1, 1), 2_000.0), (d(2026, 1, 1), -1_000.0)]).unwrap();

    close(f(unordered), 1.0, 0.0005, "input order does not matter");
}

#[test]
fn the_rate_is_annualised_unless_a_unit_is_asked_for() {
    let flows = vec![(d(2026, 1, 1), -1_000.0), (d(2027, 1, 1), 2_000.0)];

    close(
        f(annual(flows.clone()).unwrap()),
        1.0,
        0.0005,
        "annual by default",
    );
    assert_eq!(xirr(flows).days_per_unit(), DAYS_PER_YEAR);
}

#[test]
fn a_period_rate_and_the_annual_rate_are_the_same_root_in_different_units() {
    let start = d(2026, 3, 2);
    let flows = vec![
        (start, -1_000.0),
        (start + chrono::Days::new(10), -500.0),
        (start + chrono::Days::new(30), 1_600.0),
    ];

    let annual_rate = f(annual(flows.clone()).unwrap());
    let period_rate = f(Xirr::rate_of(flows, 30.0).unwrap());

    close(
        annual_rate,
        (1.0 + period_rate).powf(365.0 / 30.0) - 1.0,
        1e-9,
        "(1 + period) ** (days / 365) == 1 + annual",
    );
}

#[test]
fn a_short_period_rate_is_reported_where_the_annual_form_cannot_be_solved() {
    let start = d(2026, 3, 2);
    let flows = vec![(start, -1_000.0), (start + chrono::Days::new(1), 2_000.0)];

    assert!(
        Xirr::rate_or_none(flows.clone(), DAYS_PER_YEAR).is_none(),
        "the annual form is expected to be unreachable here"
    );
    close(
        f(Xirr::rate_of(flows.clone(), 1.0).unwrap()),
        1.0,
        1e-9,
        "daily unit",
    );
    close(
        f(Xirr::rate_or_none(flows, 1.0).unwrap()),
        1.0,
        1e-9,
        "rate_or_none forwards the unit",
    );
}

#[test]
fn a_unit_that_is_not_a_positive_finite_number_of_days_is_refused() {
    let flows = vec![(d(2026, 1, 1), -1_000.0), (d(2027, 1, 1), 2_000.0)];

    assert!(matches!(
        Xirr::new(flows.clone(), 0.0),
        Err(XirrError::InvalidUnit)
    ));
    assert!(matches!(
        Xirr::new(flows.clone(), -30.0),
        Err(XirrError::InvalidUnit)
    ));
    assert!(matches!(
        Xirr::new(flows.clone(), f64::INFINITY),
        Err(XirrError::InvalidUnit)
    ));
    assert!(matches!(
        Xirr::new(flows, f64::NAN),
        Err(XirrError::InvalidUnit)
    ));
}
