//! Sure: app/models/loan/simulator.rb
//!
//! The period engine. It walks a payment schedule, charging interest and applying payments, and
//! returns a [`SimulationResult`]. It takes values and callables rather than a loan, so the
//! contracted schedule and a projection from today's balance share one loop.
//!
//! Accrual is monthly: one interest charge per period, on the balance outstanding when the period
//! opened. Interest for a period accrues at the rate in force when the period opened; the payment
//! is sized at the rate in force on the payment date. Reading one rate for both would re-rate the
//! period ending on a change.

use chrono::NaiveDate;
use rust_decimal::Decimal;

use super::amortization_math::{
    AccrualFactorArgs, ArgumentError, DayCountConvention, LevelPaymentArgs, StepArgs,
    accrual_factor, level_payment, monthly_rate, step,
};
use super::simulation_result::{PaymentRow, SimulationResult};

/// Sure's `Loan::Simulator::MAX_PERIODS`: a longer schedule is refused, not truncated.
pub use crate::loan::MAX_PERIODS;

/// How the repayment behaves from one period to the next.
///
/// - `Reamortize`: sized from the balance in front of it, and re-sized whenever the sizing rate
///   moves.
/// - `Hold`: one figure, seeded or sized on the first period, held to the end whatever the rate does.
/// - `Scheduled`: asked for every period from a callable, regardless of the balance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaymentStrategy {
    Reamortize,
    Hold,
    Scheduled,
}

/// Sure's `Loan::Simulator::PAYMENT_STRATEGIES`.
pub const PAYMENT_STRATEGIES: [PaymentStrategy; 3] = [
    PaymentStrategy::Reamortize,
    PaymentStrategy::Hold,
    PaymentStrategy::Scheduled,
];

impl PaymentStrategy {
    /// The strategy named by Sure's symbol (`reamortize`, `hold`, `scheduled`).
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "reamortize" => Some(Self::Reamortize),
            "hold" => Some(Self::Hold),
            "scheduled" => Some(Self::Scheduled),
            _ => None,
        }
    }
}

/// A rate change effective on `date`, as Sure's re-amortisation event hash (`date:`, `rate:`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ReAmortisationEvent {
    pub date: NaiveDate,
    /// An annual percentage.
    pub rate: Decimal,
}

/// What a [`PaymentAmount::Scheduled`] callable is asked each period.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScheduledPaymentArgs {
    pub index: usize,
    pub balance: Decimal,
    /// A monthly rate as a fraction.
    pub sizing_rate: Decimal,
    pub remaining_payments: usize,
}

/// The callable that lists the re-amortisation events over a schedule's first and last dates.
pub type ReAmortisationEvents<'a> =
    Box<dyn Fn(NaiveDate, NaiveDate) -> Vec<ReAmortisationEvent> + 'a>;

/// The repayment a run is given: nothing (the simulator sizes it), a fixed figure, or a callable
/// asked every period.
pub enum PaymentAmount<'a> {
    None,
    Fixed(Decimal),
    Scheduled(Box<dyn Fn(ScheduledPaymentArgs) -> Decimal + 'a>),
}

/// The keyword arguments of Sure's `Loan::Simulator.new`.
///
/// `payment_strategy` and `day_count_convention` are symbols in Sure, so they arrive as strings and
/// are parsed in [`Simulator::new`]: an unknown one is refused there, as Sure refuses it.
pub struct SimulatorParams<'a> {
    pub starting_balance: Decimal,
    pub accrual_start_date: NaiveDate,
    pub payment_schedule: Vec<NaiveDate>,
    /// The annual percentage in force on a date, as the rate curve gives it.
    pub accrual_rate_for: Box<dyn Fn(NaiveDate) -> Decimal + 'a>,
    pub currency_precision: u32,
    pub re_amortisation_events: Option<ReAmortisationEvents<'a>>,
    /// `None` is Sure's default, `reamortize`.
    pub payment_strategy: Option<&'a str>,
    pub payment_amount: PaymentAmount<'a>,
    pub settle_at_schedule_end: bool,
    /// `None` is the default convention, `thirty_360`.
    pub day_count_convention: Option<&'a str>,
}

/// A validated simulator, ready to run.
pub struct Simulator<'a> {
    starting_balance: Decimal,
    accrual_start_date: NaiveDate,
    payment_schedule: Vec<NaiveDate>,
    accrual_rate_for: Box<dyn Fn(NaiveDate) -> Decimal + 'a>,
    /// The re-amortisation events, sorted by effective date.
    re_amortisation_rates: Vec<(NaiveDate, Decimal)>,
    currency_precision: u32,
    payment_strategy: PaymentStrategy,
    payment_amount: PaymentAmount<'a>,
    settle_at_schedule_end: bool,
    day_count_convention: DayCountConvention,
}

impl<'a> Simulator<'a> {
    /// Validates the params, refusing what Sure refuses with the same messages.
    pub fn new(params: SimulatorParams<'a>) -> Result<Self, ArgumentError> {
        let SimulatorParams {
            starting_balance,
            accrual_start_date,
            payment_schedule,
            accrual_rate_for,
            currency_precision,
            re_amortisation_events,
            payment_strategy,
            payment_amount,
            settle_at_schedule_end,
            day_count_convention,
        } = params;

        let (Some(first), Some(last)) = (payment_schedule.first(), payment_schedule.last()) else {
            return Err(ArgumentError(
                "payment schedule must not be empty".to_string(),
            ));
        };
        if payment_schedule.len() > MAX_PERIODS as usize {
            return Err(ArgumentError(format!(
                "payment schedule has {} periods ({first} to {last}), more than the {MAX_PERIODS} allowed",
                payment_schedule.len()
            )));
        }

        let payment_strategy = match payment_strategy {
            None => PaymentStrategy::Reamortize,
            Some(name) => PaymentStrategy::parse(name)
                .ok_or_else(|| ArgumentError(format!("unsupported payment strategy: :{name}")))?,
        };

        let scheduled_callable = matches!(payment_amount, PaymentAmount::Scheduled(_));
        if (payment_strategy == PaymentStrategy::Scheduled) != scheduled_callable {
            return Err(ArgumentError(
                ":scheduled takes a callable payment_amount; the other strategies take a number"
                    .to_string(),
            ));
        }

        let day_count_convention = match day_count_convention {
            None => DayCountConvention::default(),
            Some(name) => DayCountConvention::parse(name).ok_or_else(|| {
                let expected = DayCountConvention::ALL
                    .iter()
                    .map(|convention| convention.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                ArgumentError(format!(
                    "unsupported day-count convention: :{name} (expected one of {expected})"
                ))
            })?,
        };

        // The events are asked for once, over the schedule's span, as Sure's memoised lookup does.
        let mut re_amortisation_rates: Vec<(NaiveDate, Decimal)> = match re_amortisation_events {
            Some(events) => events(*first, *last)
                .into_iter()
                .map(|event| (event.date, event.rate))
                .collect(),
            None => Vec::new(),
        };
        re_amortisation_rates.sort_by_key(|(date, _)| *date);

        Ok(Self {
            starting_balance,
            accrual_start_date,
            payment_schedule,
            accrual_rate_for,
            re_amortisation_rates,
            currency_precision,
            payment_strategy,
            payment_amount,
            settle_at_schedule_end,
            day_count_convention,
        })
    }

    /// Walks the schedule and returns its rows. A run that cannot charge a period (its end before its
    /// start) is refused.
    pub fn run(&self) -> Result<SimulationResult, ArgumentError> {
        let length = self.payment_schedule.len();
        let mut balance = self.starting_balance;
        let mut payments: Vec<PaymentRow> = Vec::with_capacity(length);
        let mut payment: Option<Decimal> = None;
        let mut previous_sizing_rate: Option<Decimal> = None;

        for index in 0..length {
            if balance <= Decimal::ZERO {
                break;
            }

            let payment_date = self.payment_schedule[index];
            let period_start = if index == 0 {
                self.accrual_start_date
            } else {
                self.payment_schedule[index - 1]
            };

            // Opening rate charges the period; closing rate sizes the payment.
            //
            // The day count applies to the charge, not to the sizing: `level_payment` is an annuity
            // over one constant periodic rate, so a factor that moved with the month length would
            // make the payment differ every period.
            let accrual_annual = (self.accrual_rate_for)(period_start);
            let accrual_rate = accrual_factor(AccrualFactorArgs {
                annual_percentage: accrual_annual,
                period_start,
                period_end: payment_date,
                day_count_convention: self.day_count_convention,
                full_period: true,
            })?;
            let sizing_annual = self.rate_on(payment_date);
            let sizing_rate = monthly_rate(sizing_annual);

            // One charge per period under monthly accrual, on the balance the period opened with.
            let interest = kernel::money::round(balance * accrual_rate, self.currency_precision);
            let remaining_payments = length - index;

            let period_payment = if let PaymentAmount::Scheduled(ask) = &self.payment_amount {
                // The contract's repayment for this period, whatever the balance: sizing from the
                // balance would shrink a borrower who is ahead back onto the original maturity.
                ask(ScheduledPaymentArgs {
                    index,
                    balance,
                    sizing_rate,
                    remaining_payments,
                })
            } else {
                // A supplied figure seeds the run, so a projection opens on the contracted repayment.
                let seed = match &self.payment_amount {
                    PaymentAmount::Fixed(seed) => Some(*seed),
                    _ => None,
                };
                payment = payment.or(seed);
                // `previous_sizing_rate` is `None` on the first period: the opening rate is not a
                // rate change, so a seeded repayment is not overwritten on its first period.
                let rate_moved =
                    previous_sizing_rate.is_some_and(|previous| sizing_rate != previous);
                if payment.is_none()
                    || (self.payment_strategy == PaymentStrategy::Reamortize && rate_moved)
                {
                    // When the period straddles a change (accrued at the old rate, sized at the new),
                    // the sizing is told what this period actually charged.
                    let first_period_interest =
                        (sizing_rate != monthly_rate(accrual_annual)).then_some(interest);
                    payment = Some(level_payment(LevelPaymentArgs {
                        balance,
                        monthly_rate: sizing_rate,
                        remaining_payments,
                        currency_precision: self.currency_precision,
                        first_period_interest,
                    }));
                }
                payment.expect("every non-scheduled strategy sets a payment before it is walked")
            };
            previous_sizing_rate = Some(sizing_rate);

            let final_period = (self.settle_at_schedule_end && index == length - 1)
                || period_payment >= balance + interest;

            let split = step(StepArgs {
                balance,
                payment: period_payment,
                monthly_rate: accrual_rate,
                currency_precision: self.currency_precision,
                final_period,
                interest: Some(interest),
            });

            payments.push(PaymentRow {
                payment_number: index + 1,
                payment_date,
                interest_rate: accrual_annual,
                sizing_rate: sizing_annual,
                payment_amount: split.payment_amount,
                principal_payment: split.principal_payment,
                interest_payment: split.interest_payment,
                beginning_balance: split.beginning_balance,
                ending_balance: split.ending_balance,
            });

            balance = split.ending_balance;
        }

        Ok(SimulationResult::new(
            payments,
            self.currency_precision,
            balance.is_zero(),
            balance,
        ))
    }

    /// The annual rate on a payment date: a re-amortisation event effective by then, otherwise the
    /// rate curve.
    fn rate_on(&self, date: NaiveDate) -> Decimal {
        self.re_amortisation_rates
            .iter()
            .rev()
            .find(|(effective, _)| *effective <= date)
            .map_or_else(|| (self.accrual_rate_for)(date), |(_, rate)| *rate)
    }
}
