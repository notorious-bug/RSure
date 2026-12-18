//! Sure: app/models/loan/simulation_result.rb
//!
//! The result of one simulator run. It is independent of persistence: a live schedule and a payoff
//! projection both read from it.

use chrono::NaiveDate;
use rust_decimal::Decimal;

/// One row of a schedule: Sure's payment hash, with the same keys as fields.
#[derive(Debug, Clone, PartialEq)]
pub struct PaymentRow {
    pub payment_number: usize,
    pub payment_date: NaiveDate,
    /// The annual rate the interest column was computed with (the period's opening rate).
    pub interest_rate: Decimal,
    /// The annual rate the payment was sized at (the rate in force on the payment date).
    pub sizing_rate: Decimal,
    pub payment_amount: Decimal,
    pub principal_payment: Decimal,
    pub interest_payment: Decimal,
    pub beginning_balance: Decimal,
    pub ending_balance: Decimal,
}

/// Sure's `Loan::SimulationResult`.
#[derive(Debug, Clone, PartialEq)]
pub struct SimulationResult {
    pub payments: Vec<PaymentRow>,
    /// The balance left when the run stopped; zero for a converged run.
    pub balloon_amount: Decimal,
    pub total_interest: Decimal,
    converged: bool,
}

impl SimulationResult {
    pub fn new(
        payments: Vec<PaymentRow>,
        currency_precision: u32,
        converged: bool,
        balloon_amount: Decimal,
    ) -> Self {
        let total_interest = kernel::money::round(
            payments
                .iter()
                .map(|payment| payment.interest_payment)
                .sum::<Decimal>(),
            currency_precision,
        );
        Self {
            payments,
            balloon_amount: kernel::money::round(balloon_amount, currency_precision),
            total_interest,
            converged,
        }
    }

    pub fn converged(&self) -> bool {
        self.converged
    }

    /// `None` for a run that ended with a balance outstanding: a balloon quoted as a payoff date is
    /// the reading that costs someone money.
    pub fn payoff_date(&self) -> Option<NaiveDate> {
        if !self.converged {
            return None;
        }
        self.payments.last().map(|payment| payment.payment_date)
    }

    pub fn payment_count(&self) -> usize {
        self.payments.len()
    }
}
