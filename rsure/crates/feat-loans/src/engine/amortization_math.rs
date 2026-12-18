//! Sure: app/models/loan/amortization_math.rb
//!
//! Shared per-period amortisation math. The contracted schedule sizes payments from the original
//! balance over the original term, and a re-amortisation part-way through sizes them from the
//! balance then outstanding over the periods still remaining. Two callers, one formula.

use chrono::{Datelike, NaiveDate};
use rust_decimal::Decimal;

/// The `ArgumentError` Sure raises; the message is Sure's.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct ArgumentError(pub String);

const PERCENT: Decimal = Decimal::ONE_HUNDRED;

/// Sure's `Loan::Simulator::DAY_COUNT_CONVENTIONS`, with `Thirty360` the default.
///
/// `Thirty360` is the flat 1/12 this engine has always charged, so a loan that chooses no
/// convention produces the schedule it produced before. `ActualActual` is not a substitute for it:
/// it charges 31/365 in January and 28/365 in February, and only reaches 1/12 over a whole year.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DayCountConvention {
    #[default]
    Thirty360,
    Actual365,
    ActualActual,
}

impl DayCountConvention {
    pub const ALL: [DayCountConvention; 3] = [
        DayCountConvention::Thirty360,
        DayCountConvention::Actual365,
        DayCountConvention::ActualActual,
    ];

    /// The convention named by Sure's symbol (`thirty_360`, `actual_365`, `actual_actual`).
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "thirty_360" => Some(Self::Thirty360),
            "actual_365" => Some(Self::Actual365),
            "actual_actual" => Some(Self::ActualActual),
            _ => None,
        }
    }

    /// Sure's symbol for this convention.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Thirty360 => "thirty_360",
            Self::Actual365 => "actual_365",
            Self::ActualActual => "actual_actual",
        }
    }
}

/// The keyword arguments of `accrual_factor`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AccrualFactorArgs {
    /// An annual percentage: `6` is 6%.
    pub annual_percentage: Decimal,
    pub period_start: NaiveDate,
    pub period_end: NaiveDate,
    pub day_count_convention: DayCountConvention,
    /// A full scheduled period is a flat twelfth under 30/360; a partial one charges its own days.
    pub full_period: bool,
}

/// The keyword arguments of `level_payment`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LevelPaymentArgs {
    pub balance: Decimal,
    /// A monthly rate as a fraction: `0.005` is 0.5% a month.
    pub monthly_rate: Decimal,
    pub remaining_payments: usize,
    pub currency_precision: u32,
    /// The interest actually charged this period, when it accrued at a different rate from the
    /// one the payment is sized at (see `level_payment`).
    pub first_period_interest: Option<Decimal>,
}

/// The keyword arguments of `step`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StepArgs {
    pub balance: Decimal,
    pub payment: Decimal,
    pub monthly_rate: Decimal,
    pub currency_precision: u32,
    /// Settles the remaining principal exactly rather than leaving rounding dust.
    pub final_period: bool,
    /// The interest for the period; when `None` it is `balance * monthly_rate`, rounded.
    pub interest: Option<Decimal>,
}

/// One period's split, as `step` returns it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Step {
    pub payment_amount: Decimal,
    pub principal_payment: Decimal,
    pub interest_payment: Decimal,
    pub beginning_balance: Decimal,
    pub ending_balance: Decimal,
}

/// Sure's `monthly_rate`: an annual percentage divided by 100, then by 12. The two divisions are
/// kept in this order so the results match the schedules this product has always produced.
pub fn monthly_rate(annual_percentage: Decimal) -> Decimal {
    (annual_percentage / PERCENT) / Decimal::from(12)
}

/// How much of a year one period charges, under the convention.
///
/// Under 30/360 a full scheduled period is a flat twelfth. A period cut short is not a full month,
/// so it charges its own 30/360 days.
pub fn accrual_factor(args: AccrualFactorArgs) -> Result<Decimal, ArgumentError> {
    let AccrualFactorArgs {
        annual_percentage,
        period_start,
        period_end,
        day_count_convention,
        full_period,
    } = args;

    if period_end < period_start {
        return Err(ArgumentError(format!(
            "period ends ({period_end}) before it starts ({period_start})"
        )));
    }

    let rate = annual_percentage / PERCENT;
    Ok(match day_count_convention {
        DayCountConvention::Thirty360 => {
            if full_period {
                monthly_rate(annual_percentage)
            } else {
                rate * thirty_360_year_fraction(period_start, period_end)
            }
        }
        DayCountConvention::Actual365 => {
            (rate * Decimal::from((period_end - period_start).num_days())) / Decimal::from(365)
        }
        DayCountConvention::ActualActual => {
            rate * actual_actual_year_fraction(period_start, period_end)
        }
    })
}

/// US 30/360 day fraction for a part-month period. A 31st start counts as the 30th, and a 31st end
/// does too when the start is already the 30th.
pub fn thirty_360_year_fraction(period_start: NaiveDate, period_end: NaiveDate) -> Decimal {
    let mut start_day = period_start.day();
    let mut end_day = period_end.day();
    if start_day == 31 {
        start_day = 30;
    }
    if end_day == 31 && start_day == 30 {
        end_day = 30;
    }

    let years = i64::from(period_end.year()) - i64::from(period_start.year());
    let months = i64::from(period_end.month()) - i64::from(period_start.month());
    let days = 360 * years + 30 * months + (i64::from(end_day) - i64::from(start_day));

    Decimal::from(days) / Decimal::from(360)
}

/// Actual/actual: each calendar year's days are measured against that year's own length, so a
/// period crossing New Year is two fractions.
pub fn actual_actual_year_fraction(period_start: NaiveDate, period_end: NaiveDate) -> Decimal {
    let mut fraction = Decimal::ZERO;
    let mut cursor = period_start;

    while cursor < period_end {
        let next_year_start = NaiveDate::from_ymd_opt(cursor.year() + 1, 1, 1)
            .expect("the first day of a following year is a valid date");
        let segment_end = next_year_start.min(period_end);
        let days = Decimal::from((segment_end - cursor).num_days());
        let denominator = if is_leap_year(cursor.year()) {
            Decimal::from(366)
        } else {
            Decimal::from(365)
        };

        fraction += days / denominator;
        cursor = segment_end;
    }

    fraction
}

/// The level payment that amortises `balance` to zero over `remaining_payments` periods at
/// `monthly_rate`: the standard annuity formula, and the figure a lender quotes.
///
/// A zero rate is an interest-free loan: the balance divided by the periods left.
///
/// `first_period_interest` is for a resize on a rate change. The period that closes on the change
/// accrued at the OLD rate, while the annuity formula assumes every remaining period, this one
/// included, accrues at `monthly_rate`. Sized that way the payment over-covers the first period and
/// the final settlement becomes a discount of thousands. Given the interest actually charged this
/// period, the figure returned covers it and amortises what is left over the remaining periods at
/// `monthly_rate`, level to maturity.
pub fn level_payment(args: LevelPaymentArgs) -> Decimal {
    let LevelPaymentArgs {
        balance,
        monthly_rate,
        remaining_payments,
        currency_precision,
        first_period_interest,
    } = args;

    if remaining_payments == 0 || balance <= Decimal::ZERO {
        return Decimal::ZERO;
    }

    if let Some(first_period_interest) = first_period_interest {
        let later = remaining_payments - 1;
        let annuity = if later == 0 {
            Decimal::ZERO
        } else if monthly_rate.is_zero() {
            Decimal::from(later as u64)
        } else {
            match pow(Decimal::ONE + monthly_rate, later) {
                Some(later_growth) => (later_growth - Decimal::ONE) / (monthly_rate * later_growth),
                // Growth beyond Decimal's range: (g - 1) / (r * g) is 1 / r to well under a cent.
                None => Decimal::ONE / monthly_rate,
            }
        };
        return round(
            (balance + first_period_interest) / (Decimal::ONE + annuity),
            currency_precision,
        );
    }

    if monthly_rate.is_zero() {
        return round(
            balance / Decimal::from(remaining_payments as u64),
            currency_precision,
        );
    }

    let Some(growth) = pow(Decimal::ONE + monthly_rate, remaining_payments) else {
        // Growth beyond Decimal's range: g / (g - 1) is 1 to well under a cent, so the payment is
        // the interest alone.
        return round(balance * monthly_rate, currency_precision);
    };
    round(
        (balance * monthly_rate * growth) / (growth - Decimal::ONE),
        currency_precision,
    )
}

/// One period's interest/principal split for a fixed payment against a given balance.
///
/// `final_period` settles the remaining principal exactly and re-derives the payment from it, so
/// the last payment of a schedule can differ from the level payment by a few cents.
pub fn step(args: StepArgs) -> Step {
    let StepArgs {
        balance,
        payment,
        monthly_rate,
        currency_precision,
        final_period,
        interest,
    } = args;

    let interest = interest.unwrap_or_else(|| round(balance * monthly_rate, currency_precision));
    let principal = if final_period {
        balance
    } else {
        payment - interest
    };

    let mut ending_balance = round(balance - principal, currency_precision);
    if ending_balance < Decimal::ZERO {
        ending_balance = Decimal::ZERO;
    }

    Step {
        payment_amount: if final_period {
            round(principal + interest, currency_precision)
        } else {
            round(payment, currency_precision)
        },
        principal_payment: round(principal, currency_precision),
        interest_payment: round(interest, currency_precision),
        beginning_balance: round(balance, currency_precision),
        ending_balance,
    }
}

/// Rounds half away from zero, as Ruby's `BigDecimal#round` does.
fn round(value: Decimal, decimal_places: u32) -> Decimal {
    kernel::money::round(value, decimal_places)
}

/// `base ** exponent` for a whole exponent, by repeated squaring (rust_decimal's `maths` feature
/// is not enabled in this workspace). `None` when the result does not fit a `Decimal`.
fn pow(base: Decimal, exponent: usize) -> Option<Decimal> {
    let mut result = Decimal::ONE;
    let mut square = base;
    let mut remaining = exponent;
    while remaining > 0 {
        if remaining & 1 == 1 {
            result = result.checked_mul(square)?;
        }
        remaining >>= 1;
        if remaining > 0 {
            square = square.checked_mul(square)?;
        }
    }
    Some(result)
}

fn is_leap_year(year: i32) -> bool {
    NaiveDate::from_ymd_opt(year, 2, 29).is_some()
}
