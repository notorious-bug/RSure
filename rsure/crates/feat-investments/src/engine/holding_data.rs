//! `Holding::HoldingData`: one day's figures a calculator produces.
//!
//! `cost_basis_unknown` is not the same as a `None` `cost_basis`. `None` means "this calculation
//! produced nothing", and the materializer is right to leave an earlier figure standing. Unknown
//! means "this position contains a transfer, so no cost basis can be known here", and a stale
//! calculated figure has to go.

use chrono::NaiveDate;
use rust_decimal::Decimal;
use uuid::Uuid;

pub use super::split::{QTY_SCALE, Ratio, scale, unscale};

/// One day's holding figures. Calculators produce these; gapfill fills the days between them.
#[derive(Debug, Clone, PartialEq)]
pub struct HoldingData {
    pub account_id: Uuid,
    pub security_id: Uuid,
    pub date: NaiveDate,
    pub qty: Decimal,
    pub price: Decimal,
    pub currency: String,
    pub amount: Decimal,
    pub cost_basis: Option<Decimal>,
    pub cost_basis_unknown: bool,
    /// True when the calculator priced the holding at 1:1 for want of an exchange rate.
    pub price_at_parity: bool,
}
