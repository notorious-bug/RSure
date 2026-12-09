//! Port of Sure's `app/models/portfolio/xirr.rb`: the money-weighted rate of return of an
//! irregularly timed series of cash flows.
//!
//! Newton-Raphson first, then a bisection fallback over the whole range and then over sub-brackets.
//! Ruby's solver runs in Float, and so does this one: the iteration works on `f64` and only the
//! returned rate is converted to a `Decimal` (Sure does the same with `BigDecimal(result.to_s)`).
//! Flow amounts arrive as `f64` because Sure converts each one with `to_f` before solving.
//!
//! Sums use Ruby's `Enumerable#sum` algorithm (Kahan-Babuska compensated), see [`ruby_sum`]: a plain
//! fold would give a different answer for the same flows written in a different order.
//!
//! `ambiguous()` is a conservative bound from Descartes' rule (sign changes), not a root count.
//! The root returned is the one the search reaches from its 10% start.

use std::cell::OnceCell;
use std::collections::BTreeMap;

use chrono::NaiveDate;
use rust_decimal::Decimal;

pub const DAYS_PER_YEAR: f64 = 365.0;
const MAX_NEWTON_ITERATIONS: usize = 50;
const MAX_BISECTION_ITERATIONS: usize = 200;
const BRACKET_SCAN_STEPS: usize = 128;
/// The upper end of the bracket. It only has to contain the root, not be a plausible return.
pub const RATE_CEILING: f64 = 1.0e7;
/// The residual tolerance is relative to the nominal size of the series, see `residual_tolerance`.
const RELATIVE_RESIDUAL_TOLERANCE: f64 = 1e-12;
/// Rate accuracy at which Newton and bisection stop. A rate, not a present value.
pub const RATE_TOLERANCE: f64 = 1e-9;

/// One cash flow. Money out of the investor is negative, money back is positive.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Flow {
    pub date: NaiveDate,
    pub amount: f64,
}

impl From<(NaiveDate, f64)> for Flow {
    fn from((date, amount): (NaiveDate, f64)) -> Self {
        Flow { date, amount }
    }
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum XirrError {
    /// The flows never change sign, so no rate exists. Callers render "not available".
    #[error("cash flows never change sign")]
    NoSignChange,
    /// Neither method reached the tolerance inside its iteration cap.
    #[error("XIRR did not converge")]
    Convergence,
    /// Every flow falls on the same date, so no time passes and no annual rate exists.
    #[error("cash flows all fall on one date")]
    NoDuration,
    /// `days_per_unit` must be a positive, finite number of days.
    #[error("days_per_unit must be a positive, finite number of days")]
    InvalidUnit,
    /// The solved rate does not fit a `Decimal`. Sure's BigDecimal would hold it; this port does not.
    #[error("the rate is outside the range a decimal can hold")]
    OutOfRange,
}

#[derive(Debug, Clone)]
pub struct Xirr {
    /// Flows summed per date, zero dates removed, sorted by date.
    flows: Vec<Flow>,
    /// Distinct dates of the caller's flows, before same-date flows are summed.
    distinct_input_dates: usize,
    days_per_unit: f64,
    low_endpoint_cache: OnceCell<Option<f64>>,
    residual_tolerance_cache: OnceCell<f64>,
}

impl Xirr {
    /// `days_per_unit` is the length of the unit the rate is expressed in: [`DAYS_PER_YEAR`] for an
    /// annual rate, or the period's own length for a period return.
    pub fn new(
        flows: impl IntoIterator<Item = impl Into<Flow>>,
        days_per_unit: f64,
    ) -> Result<Self, XirrError> {
        if !(days_per_unit.is_finite() && days_per_unit > 0.0) {
            return Err(XirrError::InvalidUnit);
        }

        let moves: Vec<Flow> = flows
            .into_iter()
            .map(Into::into)
            .filter(|flow: &Flow| flow.amount != 0.0)
            .collect();

        let mut dates: Vec<NaiveDate> = moves.iter().map(|flow| flow.date).collect();
        dates.sort();
        dates.dedup();

        Ok(Self {
            flows: aggregate(&moves),
            distinct_input_dates: dates.len(),
            days_per_unit,
            low_endpoint_cache: OnceCell::new(),
            residual_tolerance_cache: OnceCell::new(),
        })
    }

    /// The rate of the flows, solved in one call.
    pub fn rate_of(
        flows: impl IntoIterator<Item = impl Into<Flow>>,
        days_per_unit: f64,
    ) -> Result<Decimal, XirrError> {
        Self::new(flows, days_per_unit)?.rate()
    }

    /// The render-path variant: `None` wherever [`Xirr::rate_of`] fails.
    pub fn rate_or_none(
        flows: impl IntoIterator<Item = impl Into<Flow>>,
        days_per_unit: f64,
    ) -> Option<Decimal> {
        Self::rate_of(flows, days_per_unit).ok()
    }

    pub fn flows(&self) -> &[Flow] {
        &self.flows
    }

    pub fn days_per_unit(&self) -> f64 {
        self.days_per_unit
    }

    /// How many times the series changes sign once same-date flows are summed.
    pub fn sign_changes(&self) -> usize {
        self.flows
            .windows(2)
            .filter(|pair| (pair[0].amount > 0.0) != (pair[1].amount > 0.0))
            .count()
    }

    /// True when the series MAY have more than one rate. A bound, not a count: see the module docs.
    pub fn ambiguous(&self) -> bool {
        self.sign_changes() > 1
    }

    /// The money-weighted rate per `days_per_unit`, as a `Decimal` (0.0725 == 7.25%).
    pub fn rate(&self) -> Result<Decimal, XirrError> {
        if self.distinct_input_dates == 1 {
            return Err(XirrError::NoDuration);
        }
        if self.sign_changes() == 0 {
            return Err(XirrError::NoSignChange);
        }

        let result = self
            .newton_rate()
            .or_else(|| self.bisection_rate())
            .ok_or(XirrError::Convergence)?;

        // `{:e}` is the shortest round-trip form, the digits Ruby's Float#to_s prints. A Decimal holds
        // 28 decimal places, so a rate such as 5e-17 does not fit that form; it is rounded to 28
        // places instead (a tiny rate then reads as zero, where BigDecimal in Sure keeps the tail).
        if let Ok(rate) = Decimal::from_scientific(&format!("{result:e}")) {
            return Ok(rate);
        }
        format!("{result:.28}")
            .parse()
            .map_err(|_| XirrError::OutOfRange)
    }

    /// Newton-Raphson from a 10% start. `None` when it leaves the domain, stalls off a root or
    /// does not converge within its cap, so the caller falls back to bisection.
    #[doc(hidden)]
    pub fn newton_rate(&self) -> Option<f64> {
        let mut rate = 0.1_f64;

        for _ in 0..MAX_NEWTON_ITERATIONS {
            let value = self.present_value(rate);
            if value.abs() < self.residual_tolerance() {
                return Some(rate);
            }

            let derivative = self.present_value_derivative(rate);
            if derivative == 0.0 || !derivative.is_finite() {
                return None;
            }

            let next_rate = rate - value / derivative;
            let floor = self.low_endpoint().unwrap_or(-1.0);
            if !next_rate.is_finite() || next_rate <= floor {
                return None;
            }

            // A small step means Newton stopped moving, which is not the same as solving. Confirm
            // the residual, and hand over to bisection when it fails.
            if (next_rate - rate).abs() < RATE_TOLERANCE {
                return if self.present_value(next_rate).abs() < self.residual_tolerance() {
                    Some(next_rate)
                } else {
                    None
                };
            }

            rate = next_rate;
        }

        None
    }

    /// Bisection over the whole range, then over sub-brackets when the range shows no sign change.
    #[doc(hidden)]
    pub fn bisection_rate(&self) -> Option<f64> {
        let low = self.low_endpoint()?;
        self.bisect(low, RATE_CEILING)
            .or_else(|| self.bisect_sub_brackets(low, RATE_CEILING))
    }

    /// Present value of every flow at `rate`. The root of this is the answer.
    #[doc(hidden)]
    pub fn present_value(&self, rate: f64) -> f64 {
        ruby_sum(
            self.terms()
                .map(|(units, amount)| amount / (1.0 + rate).powf(units)),
        )
    }

    /// The low end of the bracket: as close to -1 as this series' arithmetic can be evaluated.
    /// `None` when no endpoint below zero can be. Derived, not fixed, because where the power
    /// `(1 + r) ** units` underflows depends on the span.
    #[doc(hidden)]
    pub fn low_endpoint(&self) -> Option<f64> {
        *self
            .low_endpoint_cache
            .get_or_init(|| self.derive_low_endpoint())
    }

    /// The residual that counts as zero for this series: a fraction of its nominal size, so the
    /// same series in cents and in millions gives the same answer.
    #[doc(hidden)]
    pub fn residual_tolerance(&self) -> f64 {
        *self.residual_tolerance_cache.get_or_init(|| {
            RELATIVE_RESIDUAL_TOLERANCE * ruby_sum(self.flows.iter().map(|flow| flow.amount.abs()))
        })
    }

    /// Each flow as (units elapsed from the first flow, amount).
    fn terms(&self) -> impl Iterator<Item = (f64, f64)> + '_ {
        let first = self.flows.first().map(|flow| flow.date);
        self.flows.iter().map(move |flow| {
            let days = first.map_or(0, |first| (flow.date - first).num_days());
            (days as f64 / self.days_per_unit, flow.amount)
        })
    }

    fn present_value_derivative(&self, rate: f64) -> f64 {
        ruby_sum(self.terms().map(|(units, amount)| {
            if units == 0.0 {
                0.0
            } else {
                -units * amount / (1.0 + rate).powf(units + 1.0)
            }
        }))
    }

    fn derive_low_endpoint(&self) -> Option<f64> {
        // Start one Float tick above -1 and back away by doubling.
        let mut distance = f64::EPSILON;
        while distance < 1.0 {
            let candidate = -1.0 + distance;
            if self.present_value(candidate).is_finite() {
                return Some(candidate);
            }
            distance *= 2.0;
        }

        // Doubling stops at -0.5. Halving the gap to zero covers (-0.5, 0) with the same guarantee.
        let mut gap = 0.5_f64;
        while gap > f64::EPSILON {
            gap /= 2.0;
            let candidate = -gap;
            if self.present_value(candidate).is_finite() {
                return Some(candidate);
            }
        }

        None
    }

    fn bisect(&self, mut low: f64, mut high: f64) -> Option<f64> {
        let mut low_value = self.present_value(low);
        let high_value = self.present_value(high);
        if !(low_value.is_finite() && high_value.is_finite()) {
            return None;
        }

        let tolerance = self.residual_tolerance();
        // An endpoint can be the root; the sign test below cannot see it.
        if low_value.abs() < tolerance {
            return Some(low);
        }
        if high_value.abs() < tolerance {
            return Some(high);
        }
        if low_value * high_value > 0.0 {
            return None;
        }

        for _ in 0..MAX_BISECTION_ITERATIONS {
            let mid = (low + high) / 2.0;
            let mid_value = self.present_value(mid);

            // Accept on the residual or on bracket width. Near -1 the residual stops measuring rate
            // accuracy, and the width is the stronger claim.
            if mid_value.abs() < tolerance || (high - low).abs() < RATE_TOLERANCE {
                return Some(mid);
            }

            if low_value * mid_value < 0.0 {
                high = mid;
            } else {
                low = mid;
                low_value = mid_value;
            }
        }

        None
    }

    /// Walks up from `low` in geometric steps of `1 + r`, so it reaches the lowest root first.
    fn bisect_sub_brackets(&self, low: f64, high: f64) -> Option<f64> {
        let ratio = ((1.0 + high) / (1.0 + low)).powf(1.0 / BRACKET_SCAN_STEPS as f64);

        let mut previous = low;
        let mut previous_value = self.present_value(previous);

        for _ in 0..BRACKET_SCAN_STEPS {
            let rate = ((1.0 + previous) * ratio) - 1.0;
            let value = self.present_value(rate);
            if !value.is_finite() {
                return None;
            }

            let root = (previous_value * value <= 0.0)
                .then(|| self.bisect(previous, rate))
                .flatten();
            if let Some(root) = root {
                return Some(root);
            }

            previous = rate;
            previous_value = value;
        }

        None
    }
}

/// Flows on one date are summed; a date whose flows net to nothing drops out with the zeros.
fn aggregate(moves: &[Flow]) -> Vec<Flow> {
    let mut by_date: BTreeMap<NaiveDate, Vec<f64>> = BTreeMap::new();
    for flow in moves {
        by_date.entry(flow.date).or_default().push(flow.amount);
    }

    by_date
        .into_iter()
        .map(|(date, amounts)| Flow {
            date,
            amount: ruby_sum(amounts),
        })
        .filter(|flow| flow.amount != 0.0)
        .collect()
}

/// Ruby's `Enumerable#sum` over Floats: Kahan-Babuska compensated summation, with Ruby's handling of
/// NaN and infinities. The compensation makes a day's total independent of the order its flows are
/// listed in; a plain fold loses a unit of +1 among 1e16-sized terms.
fn ruby_sum(values: impl IntoIterator<Item = f64>) -> f64 {
    let mut total = 0.0_f64;
    let mut compensation = 0.0_f64;

    for x in values {
        if total.is_nan() {
            continue;
        }
        if x.is_nan() {
            total = x;
            continue;
        }
        if x.is_infinite() {
            total = if total.is_infinite() && x.is_sign_negative() != total.is_sign_negative() {
                f64::NAN
            } else {
                x
            };
            continue;
        }
        if total.is_infinite() {
            continue;
        }

        let next = total + x;
        if total.abs() >= x.abs() {
            compensation += (total - next) + x;
        } else {
            compensation += (x - next) + total;
        }
        total = next;
    }

    total + compensation
}
