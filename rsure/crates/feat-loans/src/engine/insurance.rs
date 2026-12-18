//! Sure: app/models/loan/insurance.rb
//!
//! The borrower's insurance premium, period by period. It is charged alongside the instalment and
//! never inside it: the amortisation repays principal and interest only, so its rows agree with a
//! lender's own table.
//!
//! - `level_term`: charged on the original principal for the life of the loan, so the same every month.
//! - `decreasing_life`: charged on the balance outstanding at the start of the period. This is also
//!   the reading when no type is recorded, because it never overstates the cost of a policy the
//!   borrower has not described.
//!
//! The rate is annual and in percent, charged monthly at a twelfth of it.

use chrono::NaiveDate;
use kernel::money::{Money, round};
use rust_decimal::Decimal;

use crate::engine::amortization_schedule::AmortizationSchedule;
use crate::loan::Loan;

/// Sure's `Loan::Insurance::LEVEL_TERM`.
pub const LEVEL_TERM: &str = "level_term";

/// Sure's `Loan::Insurance::DECREASING_LIFE`.
pub const DECREASING_LIFE: &str = "decreasing_life";

/// Sure's `Loan::Insurance::RATE_TYPES`.
pub const RATE_TYPES: [&str; 2] = [LEVEL_TERM, DECREASING_LIFE];

const MONTHS_PER_YEAR: i64 = 12;

/// Sure's `Loan::Insurance::Premium`: the premium charged against one scheduled payment.
#[derive(Debug, Clone, PartialEq)]
pub struct Premium {
    pub number: usize,
    pub date: NaiveDate,
    pub amount: Money,
}

/// Sure's `Loan::Insurance`. The premiums are computed once, as Sure memoises them.
#[derive(Debug, Clone, PartialEq)]
pub struct Insurance {
    level_term: bool,
    currency: String,
    premiums: Vec<Premium>,
}

impl Insurance {
    /// Sure's `Loan::Insurance.for(loan)`. `None` when the loan carries no premium, or there is no
    /// schedule to charge it against.
    pub fn for_loan(loan: &Loan) -> Option<Self> {
        let annual_rate = loan.insurance_rate.filter(|rate| *rate > Decimal::ZERO)?;
        let schedule = loan.amortization_schedule()?;
        let principal = loan.original_balance()?;
        let currency = loan.currency()?.to_string();

        Some(Self::new(
            &schedule,
            annual_rate,
            loan.insurance_rate_type.as_deref() == Some(LEVEL_TERM),
            principal,
            currency,
        ))
    }

    fn new(
        schedule: &AmortizationSchedule,
        annual_rate: Decimal,
        level_term: bool,
        principal: Money,
        currency: String,
    ) -> Self {
        let precision = Money::new(Decimal::ZERO, &currency)
            .currency()
            .default_precision;
        let monthly_rate = annual_rate / Decimal::from(100 * MONTHS_PER_YEAR);

        // The base of a decreasing premium is the balance at the START of the period, so the
        // opening balance is read before this period's ending balance replaces it.
        let mut opening = principal.amount();
        let premiums = schedule
            .payments()
            .iter()
            .map(|payment| {
                let base = if level_term {
                    principal.amount()
                } else {
                    opening
                };
                opening = payment.ending_balance.amount();

                Premium {
                    number: payment.number,
                    date: payment.date,
                    amount: Money::new(round(base * monthly_rate, precision), &currency),
                }
            })
            .collect();

        Self {
            level_term,
            currency,
            premiums,
        }
    }

    /// One premium per scheduled payment, oldest first.
    pub fn premiums(&self) -> &[Premium] {
        &self.premiums
    }

    /// What the policy costs over the life of the loan.
    pub fn total(&self) -> Money {
        Money::new(
            self.premiums
                .iter()
                .map(|premium| premium.amount.amount())
                .sum::<Decimal>(),
            &self.currency,
        )
    }

    /// The premium charged against a given scheduled payment number, if the schedule holds one.
    pub fn premium_for(&self, number: usize) -> Option<&Premium> {
        self.premiums
            .iter()
            .find(|premium| premium.number == number)
    }

    /// Sure's `level_term?`.
    pub fn is_level_term(&self) -> bool {
        self.level_term
    }
}
