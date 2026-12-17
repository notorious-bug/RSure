//! The loan engine: Sure's `Loan::*` classes (`app/models/loan/`). Every function here is pure
//! over a [`crate::loan::Loan`] value and explicit dates ("today" is always an argument); the
//! ones that read the ledger take a database handle.

pub mod amortization_math;
pub mod amortization_schedule;
pub mod extra_repayment;
pub mod insurance;
pub mod paid_breakdown;
pub mod payoff_chart;
pub mod payoff_projection;
pub mod principal_payments;
pub mod rate_resolver;
pub mod simulation_result;
pub mod simulator;
