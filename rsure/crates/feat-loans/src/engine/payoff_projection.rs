//! Sure: app/models/loan/payoff_projection.rb
//!
//! Where the loan is heading from today's real balance, rather than from the contract. It pays the
//! contract's own repayment in each remaining period, re-sized wherever the contract re-sizes, against
//! the balance actually owed. An optional hypothetical extra rides on top of that repayment. The run
//! stops at the original maturity: extending it would invent a term the borrower never agreed to.

use chrono::NaiveDate;
use kernel::money::Money;
use rust_decimal::Decimal;

use super::amortization_math::ArgumentError;
use super::amortization_schedule::{AmortizationSchedule, Payment};
use super::rate_resolver::RateResolver;
use super::simulation_result::{PaymentRow, SimulationResult};
use super::simulator::{PaymentAmount, ScheduledPaymentArgs, Simulator, SimulatorParams};
use crate::loan::Loan;

/// Sure's `PayoffProjection::EXTRA_FREQUENCIES`.
pub const EXTRA_FREQUENCIES: [&str; 3] = ["weekly", "fortnightly", "monthly"];

/// Days between dated extras. Monthly is not dated: it rides on every repayment.
fn extra_interval_days(frequency: &str) -> Option<i64> {
    match frequency {
        "weekly" => Some(7),
        "fortnightly" => Some(14),
        _ => None,
    }
}

/// A row of the revised schedule: the Schedule tab's columns, with the period's extra beside the
/// repayment it rides on.
#[derive(Debug, Clone, PartialEq)]
pub struct RevisedRow {
    pub number: usize,
    pub date: NaiveDate,
    pub payment: Money,
    pub extra: Money,
    pub principal: Money,
    pub interest: Money,
    pub ending_balance: Money,
}

/// Sure's `Loan::PayoffProjection`. The run is built in [`PayoffProjection::new`], so every accessor
/// reads a value rather than computing it on demand.
#[derive(Debug)]
pub struct PayoffProjection<'a> {
    currency: &'a str,
    current_balance: Decimal,
    applicable: bool,
    /// The contract's rows still ahead, in order. The projection walks exactly these dates.
    remaining: Vec<Payment>,
    /// `None` unless the projection applies.
    simulation: Option<SimulationResult>,
}

/// What the projection's repayment callable and its extras read, gathered so the simulator takes one
/// borrow rather than the schedule and every input separately.
struct Walk<'b> {
    as_of: NaiveDate,
    extra: Option<Decimal>,
    frequency: &'static str,
    remaining: &'b [Payment],
    dates: &'b [NaiveDate],
}

impl<'a> PayoffProjection<'a> {
    /// Sure's `PayoffProjection.new`. Refuses a frequency the form does not offer, with Sure's message.
    pub fn new(
        loan: &'a Loan,
        as_of: NaiveDate,
        extra: Option<Decimal>,
        extra_frequency: &str,
    ) -> Result<Self, ArgumentError> {
        let frequency = EXTRA_FREQUENCIES
            .into_iter()
            .find(|frequency| *frequency == extra_frequency)
            .ok_or_else(|| {
                ArgumentError(format!("Unknown extra frequency: {extra_frequency:?}"))
            })?;

        let currency = loan
            .currency()
            .expect("a loan's projection reads its account");
        let current_balance = loan
            .account
            .as_ref()
            .and_then(|account| account.balance)
            .unwrap_or(Decimal::ZERO);
        let schedule = loan.amortization_schedule();

        let remaining: Vec<Payment> = schedule.as_ref().map_or_else(Vec::new, |schedule| {
            schedule
                .payments()
                .iter()
                .filter(|payment| payment.date > as_of)
                .cloned()
                .collect()
        });
        let dates: Vec<NaiveDate> = remaining.iter().map(|payment| payment.date).collect();
        let contracted_payment = remaining.first().map(|payment| payment.payment.amount());
        let applicable = schedule.is_some()
            && current_balance > Decimal::ZERO
            && !remaining.is_empty()
            && contracted_payment.is_some_and(|payment| payment > Decimal::ZERO);

        let simulation = match schedule.as_ref() {
            Some(schedule) if applicable => {
                let walk = Walk {
                    as_of,
                    extra,
                    frequency,
                    remaining: &remaining,
                    dates: &dates,
                };
                Some(run(loan, schedule, current_balance, &walk)?)
            }
            _ => None,
        };

        Ok(Self {
            currency,
            current_balance,
            applicable,
            remaining,
            simulation,
        })
    }

    /// False when there is nothing to project: no schedule, nothing left to owe, no payments
    /// remaining, or no repayment to hold.
    pub fn applicable(&self) -> bool {
        self.applicable
    }

    /// True when nothing is owed. A loan past its last scheduled repayment with a balance still owing is
    /// not settled, and the Extra repayments tab says so differently.
    pub fn settled(&self) -> bool {
        self.current_balance <= Decimal::ZERO
    }

    pub fn current_balance(&self) -> Money {
        self.money(self.current_balance)
    }

    pub fn payments(&self) -> &[PaymentRow] {
        self.simulation
            .as_ref()
            .map_or(&[], |simulation| simulation.payments.as_slice())
    }

    pub fn payoff_date(&self) -> Option<NaiveDate> {
        self.simulation
            .as_ref()
            .and_then(|simulation| simulation.payoff_date())
    }

    /// The projection as the Extra repayments tab's revised schedule. The last row settles whatever is
    /// left, so its two figures can each be less.
    pub fn revised_schedule(&self) -> Vec<RevisedRow> {
        self.payments()
            .iter()
            .enumerate()
            .map(|(index, row)| {
                let scheduled = &self.remaining[index];
                let contracted = scheduled.payment.amount().min(row.payment_amount);
                RevisedRow {
                    number: scheduled.number,
                    date: row.payment_date,
                    payment: self.money(contracted),
                    extra: self.money(row.payment_amount - contracted),
                    principal: self.money(row.principal_payment),
                    interest: self.money(row.interest_payment),
                    ending_balance: self.money(row.ending_balance),
                }
            })
            .collect()
    }

    pub fn total_interest(&self) -> Money {
        self.money(
            self.simulation
                .as_ref()
                .map_or(Decimal::ZERO, |simulation| simulation.total_interest),
        )
    }

    /// False when the contracted repayment does not clear the balance by the original maturity.
    pub fn converged(&self) -> bool {
        self.simulation
            .as_ref()
            .is_some_and(|simulation| simulation.converged())
    }

    pub fn balloon_amount(&self) -> Money {
        self.money(
            self.simulation
                .as_ref()
                .map_or(Decimal::ZERO, |simulation| simulation.balloon_amount),
        )
    }

    /// Positive means the loan finishes earlier than the contract said. Zero for a run that never clears
    /// the balance, since it walks every remaining date.
    pub fn months_saved(&self) -> i64 {
        if !self.applicable {
            return 0;
        }
        count(self.remaining.len()) - count(self.payments().len())
    }

    /// Positive means less interest than the contract's remaining interest.
    pub fn interest_saved(&self) -> Money {
        if !self.applicable {
            return self.money(Decimal::ZERO);
        }
        let remaining_contracted_interest: Decimal = self
            .remaining
            .iter()
            .map(|payment| payment.interest.amount())
            .sum();
        self.money(remaining_contracted_interest - self.total_interest().amount())
    }

    /// What is still to repay from today: the balance plus the interest of every remaining period. None
    /// for a run that never clears, since a balloon would still be owed on top.
    pub fn total_cost(&self) -> Option<Money> {
        self.converged()
            .then(|| self.current_balance() + self.total_interest())
    }

    /// How much less this projection costs from today than `other`.
    pub fn total_cost_saved_versus(&self, other: &PayoffProjection<'_>) -> Option<Money> {
        if !(self.converged() && other.converged()) {
            return None;
        }
        Some(other.total_cost()? - self.total_cost()?)
    }

    /// How much sooner this projection clears the loan than `other`, a projection of the same loan on
    /// the same `as_of`. None unless both clear the loan.
    pub fn months_sooner_than(&self, other: &PayoffProjection<'_>) -> Option<i64> {
        if !(self.converged() && other.converged()) {
            return None;
        }
        Some(count(other.payments().len()) - count(self.payments().len()))
    }

    /// The interest this projection saves against `other`, on the same terms as
    /// [`Self::months_sooner_than`].
    pub fn interest_saved_versus(&self, other: &PayoffProjection<'_>) -> Option<Money> {
        if !(self.converged() && other.converged()) {
            return None;
        }
        Some(other.total_interest() - self.total_interest())
    }

    fn money(&self, amount: Decimal) -> Money {
        Money::new(amount, self.currency)
    }
}

impl Walk<'_> {
    /// Sure's `scheduled_payment_for`: the contract's repayment for period `index` plus that period's
    /// extra. Past the last row, the last amount holds.
    fn payment_for(&self, index: usize) -> Decimal {
        let row = self
            .remaining
            .get(index)
            .or(self.remaining.last())
            .expect("a projection that runs has remaining payments");
        row.payment.amount() + self.extra_for(index)
    }

    /// The extra paid in period `index`. Weekly and fortnightly extras are credited to the period
    /// running from the previous payment date (exclusive) to its own (inclusive). The first extra falls
    /// the day after `as_of`, so the first period runs from `as_of`.
    fn extra_for(&self, index: usize) -> Decimal {
        let Some(extra) = self.extra else {
            return Decimal::ZERO;
        };
        let Some(interval) = extra_interval_days(self.frequency) else {
            return extra;
        };
        let Some(&closes) = self.dates.get(index) else {
            return Decimal::ZERO;
        };
        let opens = if index == 0 {
            self.as_of
        } else {
            self.dates[index - 1]
        };
        let dated = self.dated_extras_through(closes, interval)
            - self.dated_extras_through(opens, interval);
        extra * Decimal::from(dated)
    }

    /// How many dated extras fall on or before `date`: the first is the day after `as_of`, then one
    /// every `interval` days.
    fn dated_extras_through(&self, date: NaiveDate, interval: i64) -> i64 {
        let first = self
            .as_of
            .succ_opt()
            .expect("the day after as_of is a representable date");
        if date < first {
            0
        } else {
            (date - first).num_days() / interval + 1
        }
    }
}

/// Sure's `simulation`: the simulator run from today's balance, paying the contract's repayment in
/// each remaining period. The first period opens where the schedule's does, so a rate change recorded
/// inside the running month does not re-rate it.
fn run(
    loan: &Loan,
    schedule: &AmortizationSchedule,
    balance: Decimal,
    walk: &Walk<'_>,
) -> Result<SimulationResult, ArgumentError> {
    let currency = loan
        .currency()
        .expect("a loan's projection reads its account");
    let precision = Money::new(Decimal::ZERO, currency)
        .currency()
        .default_precision;
    let period_start = schedule
        .payments()
        .iter()
        .rev()
        .find(|payment| payment.date <= walk.as_of)
        .map_or(schedule.start_date(), |payment| payment.date);
    let resolver = RateResolver::for_loan(loan);

    Simulator::new(SimulatorParams {
        starting_balance: balance,
        accrual_start_date: period_start,
        payment_schedule: walk.dates.to_vec(),
        accrual_rate_for: Box::new(|date: NaiveDate| {
            resolver.accrual_rate_for(date).unwrap_or(Decimal::ZERO)
        }),
        currency_precision: precision,
        re_amortisation_events: Some(Box::new(|from: NaiveDate, to: NaiveDate| {
            resolver.re_amortisation_events(from, to)
        })),
        payment_strategy: Some("scheduled"),
        payment_amount: PaymentAmount::Scheduled(Box::new(|args: ScheduledPaymentArgs| {
            walk.payment_for(args.index)
        })),
        // A projection that cannot clear the balance must say so. Settling the final payment
        // regardless would manufacture a payoff date for a loan the contract no longer pays off.
        settle_at_schedule_end: false,
        // Charged on the same basis as the schedule it is compared with.
        day_count_convention: Some(loan.day_count_convention.as_str()),
    })?
    .run()
}

/// A row count as the signed integer the month comparisons use.
fn count(rows: usize) -> i64 {
    i64::try_from(rows).expect("a schedule has at most MAX_PERIODS rows")
}
