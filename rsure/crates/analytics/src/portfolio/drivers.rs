//! Port of `app/models/portfolio/drivers.rb`: where a period's change in portfolio value came from.
//!
//! The components reconcile exactly to the period's change in value:
//!
//! ```text
//! external_net + composition + income - fees + market + revaluations + fx_effect
//!   == value_close - value_open
//! ```
//!
//! Two things are easy to get wrong. First, `balances.net_market_flows` is the change in an
//! investment account's holdings value less its trades, and zero for every other account type; a
//! manually valued account's whole move lands in the adjustments, which are reported here as
//! `revaluations`. Second, `fx_effect` is measured, not inferred: defining it as the residual of the
//! equation above would make [`Drivers::reconciles`] a tautology, and a portfolio whose value moved
//! for no recorded reason would report the whole move as currency movement. `unexplained` carries
//! that gap openly.

use chrono::NaiveDate;
use kernel::money::Currency;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::portfolio::daily_returns::Row;

/// One minor unit. A multi-currency family accumulates sub-cent residue by construction, so at
/// exact zero an ordinary residual of 0.004 would raise the "these figures do not reconcile" banner.
pub const RECONCILE_TOLERANCE: Decimal = Decimal::from_parts(1, 0, 0, false, 2);

/// One unit of the currency's smallest denomination where that is coarser than a cent: JPY, KRW and
/// CLP have no minor unit, so a residual of 0.3 JPY is dust there. Never finer than the cent.
pub fn tolerance_for(currency: &str) -> Decimal {
    let step = Currency::find(currency).map_or(RECONCILE_TOLERANCE, Currency::step);
    step.max(RECONCILE_TOLERANCE)
}

/// The plain values a cached performance keeps.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DriverValues {
    pub value_open: Decimal,
    pub value_close: Decimal,
    pub change: Decimal,
    pub external_net: Decimal,
    pub composition: Decimal,
    pub income: Decimal,
    pub fees: Decimal,
    pub market: Decimal,
    pub revaluations: Decimal,
    pub fx_effect: Decimal,
    pub unexplained: Decimal,
    /// A count rather than the dates, so the cached values stay plain.
    pub suppressed_days: usize,
}

/// The drivers of a series' rows (oldest first: the first row opens the period, the last closes it).
#[derive(Debug, Clone)]
pub struct Drivers<'a> {
    rows: &'a [Row],
    currency: String,
}

impl<'a> Drivers<'a> {
    pub fn new(rows: &'a [Row], currency: &str) -> Self {
        Self {
            rows,
            currency: currency.to_string(),
        }
    }

    fn sum(&self, field: impl Fn(&Row) -> Decimal) -> Decimal {
        self.rows.iter().map(field).sum()
    }

    pub fn value_open(&self) -> Decimal {
        self.rows
            .first()
            .map(|row| row.value_open)
            .unwrap_or_default()
    }

    pub fn value_close(&self) -> Decimal {
        self.rows
            .last()
            .map(|row| row.value_close)
            .unwrap_or_default()
    }

    pub fn change(&self) -> Decimal {
        self.value_close() - self.value_open()
    }

    /// Net external contribution: deposits and transfers in, less withdrawals.
    pub fn external_net(&self) -> Decimal {
        self.sum(|row| row.external_flow)
    }

    /// Dividends and interest thrown off by the holdings, whether stored as a trade or as a
    /// transaction.
    pub fn income(&self) -> Decimal {
        self.sum(|row| row.income)
    }

    /// Reported as a positive magnitude; it reduces the change. Includes commissions recorded on
    /// trades (the fee entries, plus a buy's or sell's `trades.fee` when its entry amount includes
    /// it), which the daily series moves from `market` to here.
    pub fn fees(&self) -> Decimal {
        self.sum(|row| row.fees)
    }

    /// Market movement on trade-tracked accounts.
    pub fn market(&self) -> Decimal {
        self.sum(|row| row.market)
    }

    /// Valuation and reconciliation movement. For a valuation-tracked account this carries the
    /// entire market move.
    pub fn revaluations(&self) -> Decimal {
        self.sum(|row| row.revaluations)
    }

    /// Measured per day from the rate change, not inferred.
    pub fn fx_effect(&self) -> Decimal {
        self.sum(|row| row.fx_effect)
    }

    /// Value that entered the scope (an account's opening position arriving mid-period) less value
    /// that left it (an account's balance carried out at its cut-off). A change in what the scope
    /// contains, not in what it is worth.
    pub fn composition(&self) -> Decimal {
        self.sum(|row| row.composition_flow)
    }

    /// What the named components do not account for. Expected to be zero, and a real assertion
    /// because nothing defines it to be.
    pub fn unexplained(&self) -> Decimal {
        self.change()
            - (self.external_net() + self.composition() + self.income() - self.fees()
                + self.market()
                + self.revaluations()
                + self.fx_effect())
    }

    /// One "the holdings moved" figure for callers that do not care which shape the account is.
    pub fn market_including_revaluations(&self) -> Decimal {
        self.market() + self.revaluations()
    }

    /// Days the daily series suppressed. Exposed because neither `unexplained` nor `reconciles` can
    /// see them: a day is suppressed for a non-positive denominator, or for a security journal it
    /// could not value, whose value then stays in `market` while the identity still holds.
    pub fn suppressed_dates(&self) -> Vec<NaiveDate> {
        self.rows
            .iter()
            .filter(|row| row.suppressed)
            .map(|row| row.date)
            .collect()
    }

    /// True when no day in the period was suppressed, the only case in which every component is
    /// known to describe every day.
    pub fn is_complete(&self) -> bool {
        self.suppressed_dates().is_empty()
    }

    pub fn values(&self) -> DriverValues {
        DriverValues {
            value_open: self.value_open(),
            value_close: self.value_close(),
            change: self.change(),
            external_net: self.external_net(),
            composition: self.composition(),
            income: self.income(),
            fees: self.fees(),
            market: self.market(),
            revaluations: self.revaluations(),
            fx_effect: self.fx_effect(),
            unexplained: self.unexplained(),
            suppressed_days: self.suppressed_dates().len(),
        }
    }

    /// A real check: `unexplained` is measured independently of the components it is compared
    /// against, so this is false when the decomposition does not hold.
    pub fn reconciles(&self) -> bool {
        self.reconciles_within(tolerance_for(&self.currency))
    }

    pub fn reconciles_within(&self, tolerance: Decimal) -> bool {
        self.unexplained().abs() <= tolerance
    }
}
