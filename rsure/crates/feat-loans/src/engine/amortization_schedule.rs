//! Sure: app/models/loan/amortization_schedule.rb
//!
//! A constant-payment ("French") amortisation schedule for a loan. The period walk lives in
//! [`Simulator`]; this module owns what a schedule is: the dates, the term, and the presentation of a
//! run as [`Payment`] rows.
//!
//! The schedule is computed once, in [`AmortizationSchedule::new`], and is a plain value afterwards.
//! Sure memoises it on the loan; here `Loan::amortization_schedule` builds it on each call.

use chrono::{Datelike, Months, NaiveDate};
use kernel::money::{Money, round};
use rust_decimal::Decimal;

use crate::engine::amortization_math::ArgumentError;
use crate::engine::rate_resolver::RateResolver;
use crate::engine::simulation_result::{PaymentRow, SimulationResult};
use crate::engine::simulator::{PaymentAmount, ReAmortisationEvents, Simulator, SimulatorParams};
use crate::loan::Loan;

/// Sure's `Loan::AmortizationSchedule::Payment`.
#[derive(Debug, Clone, PartialEq)]
pub struct Payment {
    pub number: usize,
    pub date: NaiveDate,
    pub payment: Money,
    pub principal: Money,
    pub interest: Money,
    pub ending_balance: Money,
}

/// The keyword arguments of Sure's `AmortizationSchedule.new`.
pub struct NewSchedule<'a> {
    pub principal: Decimal,
    /// An annual percentage.
    pub annual_rate: Decimal,
    pub term_months: i32,
    pub start_date: NaiveDate,
    pub currency: &'a str,
    /// Set for a variable loan, so its recorded rate changes reach the simulator.
    pub rate_resolver: Option<RateResolver>,
    /// `None` is the default convention.
    pub day_count_convention: Option<&'a str>,
}

/// Sure's `Loan::AmortizationSchedule`.
#[derive(Debug, Clone, PartialEq)]
pub struct AmortizationSchedule {
    principal: Decimal,
    annual_rate: Decimal,
    term_months: i32,
    start_date: NaiveDate,
    currency: String,
    rate_resolver: Option<RateResolver>,
    simulation: SimulationResult,
    payments: Vec<Payment>,
}

impl AmortizationSchedule {
    /// Sure's `AmortizationSchedule#initialize`. The principal is rounded to the currency here: a
    /// balance carrying more units than the currency has would otherwise lose its residue in the first
    /// period, and the principal portions would sum to less than the loan. A term the simulator
    /// refuses is returned as its `ArgumentError`.
    pub fn new(args: NewSchedule<'_>) -> Result<Self, ArgumentError> {
        let NewSchedule {
            principal,
            annual_rate,
            term_months,
            start_date,
            currency,
            rate_resolver,
            day_count_convention,
        } = args;
        let precision = currency_precision(currency);
        let principal = round(principal, precision);

        let simulation = if term_months > 0 && principal > Decimal::ZERO {
            simulate(&Run {
                principal,
                annual_rate,
                term_months,
                start_date,
                precision,
                rate_resolver: rate_resolver.as_ref(),
                day_count_convention,
            })?
        } else {
            // Nothing to amortise: the simulator refuses an empty schedule, so the empty run is
            // answered here, as Sure does.
            SimulationResult::new(Vec::new(), precision, true, Decimal::ZERO)
        };

        let payments = simulation
            .payments
            .iter()
            .map(|row| payment_from_row(row, currency))
            .collect();

        Ok(Self {
            principal,
            annual_rate,
            term_months,
            start_date,
            currency: currency.to_string(),
            rate_resolver,
            simulation,
            payments,
        })
    }

    /// Sure's `AmortizationSchedule.for(loan)`: `None` unless the loan is amortizable. The rate
    /// resolver is supplied only for a variable loan, which is what a fixed loan's schedule runs on.
    ///
    /// Panics if the loan's stored day-count convention is one the engine does not implement: the
    /// model only stores the conventions the engine knows.
    pub fn for_loan(loan: &Loan) -> Option<Self> {
        if !loan.is_amortizable() {
            return None;
        }
        let (
            Some(annual_rate),
            Some(term_months),
            Some(currency),
            Some(start_date),
            Some(principal),
        ) = (
            loan.interest_rate,
            loan.term_months,
            loan.currency(),
            loan.origination_date(),
            loan.original_balance(),
        )
        else {
            return None;
        };

        Some(
            Self::new(NewSchedule {
                principal: principal.amount(),
                annual_rate,
                term_months,
                start_date,
                currency,
                rate_resolver: loan
                    .is_variable_rate_type()
                    .then(|| RateResolver::for_loan(loan)),
                day_count_convention: Some(loan.day_count_convention.as_str()),
            })
            .expect("a loan's stored day-count convention is one the engine implements"),
        )
    }

    pub fn principal(&self) -> Decimal {
        self.principal
    }

    pub fn annual_rate(&self) -> Decimal {
        self.annual_rate
    }

    pub fn term_months(&self) -> i32 {
        self.term_months
    }

    pub fn start_date(&self) -> NaiveDate {
        self.start_date
    }

    pub fn currency(&self) -> &str {
        &self.currency
    }

    /// Every scheduled payment, oldest first. Empty when there is nothing to amortise; shorter than
    /// the term when rounding clears the balance early.
    pub fn payments(&self) -> &[Payment] {
        &self.payments
    }

    /// The level payment the schedule opens with. Read off the first simulated payment rather than
    /// re-derived from the base rate, so a change effective on the first payment date is what is quoted.
    pub fn periodic_payment(&self) -> Money {
        self.payments.first().map_or_else(
            || Money::new(Decimal::ZERO, &self.currency),
            |payment| payment.payment,
        )
    }

    /// What the loan costs in interest over its life.
    pub fn total_interest(&self) -> Money {
        Money::new(self.simulation.total_interest, &self.currency)
    }

    /// Principal plus total interest: everything the borrower pays.
    pub fn total_paid(&self) -> Money {
        Money::new(
            self.payments
                .iter()
                .map(|payment| payment.payment.amount())
                .sum::<Decimal>(),
            &self.currency,
        )
    }

    /// The date of the final payment, or `None` when there is nothing to amortise.
    pub fn payoff_date(&self) -> Option<NaiveDate> {
        self.payments.last().map(|payment| payment.date)
    }

    /// The scheduled payment falling in the same calendar month as `date`, if any.
    pub fn payment_for(&self, date: NaiveDate) -> Option<&Payment> {
        self.payments.iter().find(|payment| {
            payment.date.year() == date.year() && payment.date.month() == date.month()
        })
    }

    /// The repayment in force on `as_of`: the next scheduled payment on or after it. `None` once the
    /// schedule has run out.
    pub fn payment_in_force(&self, as_of: NaiveDate) -> Option<Money> {
        self.payments
            .iter()
            .find(|payment| payment.date >= as_of)
            .map(|payment| payment.payment)
    }

    /// True when the repayment is re-sized at some payment after the first. Asked of the run rather
    /// than of the recorded changes: a change to the same rate, or one effective on the first payment,
    /// moves nothing in-term.
    pub fn re_amortising(&self) -> bool {
        self.rate_resolver.is_some()
            && self
                .simulation
                .payments
                .windows(2)
                .any(|pair| pair[0].sizing_rate != pair[1].sizing_rate)
    }
}

/// What the simulation of one schedule needs, gathered so [`simulate`] takes one argument.
struct Run<'a> {
    principal: Decimal,
    annual_rate: Decimal,
    term_months: i32,
    start_date: NaiveDate,
    precision: u32,
    rate_resolver: Option<&'a RateResolver>,
    day_count_convention: Option<&'a str>,
}

/// Runs the simulator over one payment per month of the term, stepping from origination. `>>` in
/// Sure clamps to the month end, and so does `checked_add_months`.
fn simulate(run: &Run<'_>) -> Result<SimulationResult, ArgumentError> {
    let payment_schedule: Vec<NaiveDate> = (1..=run.term_months)
        .map(|number| {
            run.start_date
                .checked_add_months(Months::new(number.unsigned_abs()))
                .expect("a valid date")
        })
        .collect();

    let annual_rate = run.annual_rate;
    let rate_resolver = run.rate_resolver;
    let accrual_rate_for = move |date: NaiveDate| {
        rate_resolver.map_or(annual_rate, |resolver| {
            resolver.accrual_rate_for(date).unwrap_or(annual_rate)
        })
    };
    let re_amortisation_events: Option<ReAmortisationEvents<'_>> = rate_resolver.map(|resolver| {
        Box::new(move |from: NaiveDate, to: NaiveDate| resolver.re_amortisation_events(from, to))
            as ReAmortisationEvents<'_>
    });

    Simulator::new(SimulatorParams {
        starting_balance: run.principal,
        accrual_start_date: run.start_date,
        payment_schedule,
        accrual_rate_for: Box::new(accrual_rate_for),
        currency_precision: run.precision,
        re_amortisation_events,
        payment_strategy: None,
        payment_amount: PaymentAmount::None,
        settle_at_schedule_end: true,
        day_count_convention: run.day_count_convention,
    })?
    .run()
}

fn payment_from_row(row: &PaymentRow, currency: &str) -> Payment {
    Payment {
        number: row.payment_number,
        date: row.payment_date,
        payment: Money::new(row.payment_amount, currency),
        principal: Money::new(row.principal_payment, currency),
        interest: Money::new(row.interest_payment, currency),
        ending_balance: Money::new(row.ending_balance, currency),
    }
}

/// The currency's precision: Sure's `Money::Currency.new(currency).default_precision`.
fn currency_precision(currency: &str) -> u32 {
    Money::new(Decimal::ZERO, currency)
        .currency()
        .default_precision
}
