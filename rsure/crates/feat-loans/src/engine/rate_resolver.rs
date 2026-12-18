//! Sure: app/models/loan/rate_resolver.rb
//!
//! Answers "what rate applies?" for a loan without making the simulator depend on the loan. A fixed
//! loan answers its own rate for every date; a variable loan reads its recorded rate changes.
//!
//! Two questions, because a rate change moves two things on different days:
//! [`RateResolver::accrual_rate_for`] is the rate a period accrues at, asked at the period's opening
//! date, and [`RateResolver::re_amortisation_events`] are the dates the repayment is resized, applied
//! on the payment date.

use chrono::NaiveDate;
use rust_decimal::Decimal;

use crate::engine::simulator::ReAmortisationEvent;
use crate::loan::Loan;

/// Sure's `Loan::RateResolver`. It owns the rate changes it reads, so a schedule can hold one
/// without borrowing the loan.
#[derive(Debug, Clone, PartialEq)]
pub struct RateResolver {
    base_rate: Option<Decimal>,
    variable: bool,
    /// Oldest first, as `Loan::variable_rates` returns them.
    rate_changes: Vec<(NaiveDate, Decimal)>,
}

impl RateResolver {
    /// Sure's `RateResolver.for(loan)`. The loan's rate changes are read once, here.
    pub fn for_loan(loan: &Loan) -> Self {
        Self {
            base_rate: loan.interest_rate,
            variable: loan.is_variable_rate_type(),
            rate_changes: loan.variable_rates(),
        }
    }

    /// The rate in force on `date`: the latest change effective on or before it, falling back to the
    /// loan's own rate before any change applies. `None` only for a loan with no rate.
    pub fn accrual_rate_for(&self, date: NaiveDate) -> Option<Decimal> {
        if !self.variable {
            return self.base_rate;
        }
        self.rate_changes
            .iter()
            .rev()
            .find(|(effective, _)| *effective <= date)
            .map(|(_, rate)| *rate)
            .or(self.base_rate)
    }

    /// Every recorded change inside `[from_date, to_date]`. Both bounds are inclusive: a change
    /// effective on the final payment date still resizes that payment.
    pub fn re_amortisation_events(
        &self,
        from_date: NaiveDate,
        to_date: NaiveDate,
    ) -> Vec<ReAmortisationEvent> {
        if !self.variable {
            return Vec::new();
        }
        self.rate_changes
            .iter()
            .filter(|(effective, _)| *effective >= from_date && *effective <= to_date)
            .map(|(date, rate)| ReAmortisationEvent {
                date: *date,
                rate: *rate,
            })
            .collect()
    }
}
