//! The lots of a single security in one account, built as its trades are
//! applied in chronological order. Port of Sure's `Holding::LotBook`.
//!
//! Every acquisition is one lot, keyed by its source entry, with its own
//! quantity, acquisition date and per-unit cost. A transfer-in is a lot whose
//! cost nothing here knows. Under the average method a disposal relieves every
//! open lot pro rata, so each lot keeps its own cost and only its quantity
//! shrinks. Under fifo it consumes the oldest lot first, and each sale records
//! what it took from which lot as a disposal.
//!
//! The figure the calculators report, [`LotBook::average_cost`], comes from a
//! running pool of priced acquisitions rather than from the lots. A transfer-in
//! stays outside the pool.
//!
//! A sale beyond the open lots is a shortfall the next acquisitions fill before
//! they open a lot, so the open lots always sum to the position.
//!
//! Prices are expected in the account's currency (callers convert before
//! applying), so the book itself is currency-agnostic.

use std::collections::VecDeque;

use chrono::NaiveDate;
use kernel::money::round;
use rust_decimal::Decimal;
use uuid::Uuid;

use crate::engine::split::{self, QTY_SCALE, Ratio};

/// The cost-basis method stored on `accounts.cost_basis_method`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CostBasisMethod {
    Average,
    Fifo,
}

impl CostBasisMethod {
    /// Reads the stored text. Only "fifo" selects fifo; anything else is average.
    pub fn from_stored(value: &str) -> Self {
        if value == "fifo" {
            CostBasisMethod::Fifo
        } else {
            CostBasisMethod::Average
        }
    }
}

/// A drift this small is the 18-place rounding of a split that does not divide
/// evenly; anything wider is a real difference.
pub const OPENING_RESIDUAL_BOUND: Decimal = Decimal::from_parts(1, 0, 0, false, 12);

/// An open or closed lot. `source_id` and `unit_cost` are `None` for the
/// opening lot; `unit_cost` is also `None` for a transfer-in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Lot {
    pub source_id: Option<Uuid>,
    pub acquired_on: Option<NaiveDate>,
    pub qty: Decimal,
    pub unit_cost: Option<Decimal>,
}

/// Units taken out of one lot by a sale. `lot_source_id` and `unit_cost` are
/// `None` for units sold beyond what was held until an acquisition covers them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Disposal {
    pub sale_id: Uuid,
    pub lot_source_id: Option<Uuid>,
    pub qty: Decimal,
    pub unit_cost: Option<Decimal>,
}

#[derive(Debug, Clone)]
pub struct LotBook {
    fifo: bool,
    lots: Vec<Lot>,
    disposals: Vec<Disposal>,
    closed: Vec<Lot>,
    shortfall: Decimal,
    /// Shortfalls waiting for an acquisition, each with the index of the
    /// disposal it belongs to, or `None` for a transfer out.
    uncovered: VecDeque<(Option<usize>, Decimal)>,
    total_cost: Decimal,
    total_qty: Decimal,
    unknown: bool,
}

impl LotBook {
    pub fn new(method: CostBasisMethod) -> Self {
        LotBook {
            fifo: method == CostBasisMethod::Fifo,
            lots: Vec::new(),
            disposals: Vec::new(),
            closed: Vec::new(),
            shortfall: Decimal::ZERO,
            uncovered: VecDeque::new(),
            total_cost: Decimal::ZERO,
            total_qty: Decimal::ZERO,
            unknown: false,
        }
    }

    pub fn lots(&self) -> &[Lot] {
        &self.lots
    }

    pub fn shortfall(&self) -> Decimal {
        self.shortfall
    }

    /// The disposals with units still in them.
    pub fn disposals(&self) -> impl Iterator<Item = &Disposal> + '_ {
        self.disposals
            .iter()
            .filter(|disposal| disposal.qty > Decimal::ZERO)
    }

    /// Every lot booked, open or closed; a closed lot is at qty 0.
    pub fn ledger(&self) -> impl Iterator<Item = &Lot> + '_ {
        self.closed.iter().chain(self.lots.iter())
    }

    /// Applies a trade by its signed quantity: positive is a buy, negative a sell.
    pub fn apply(
        &mut self,
        price: Option<Decimal>,
        qty: Option<Decimal>,
        source_id: Option<Uuid>,
        acquired_on: Option<NaiveDate>,
        lot_source_id: Option<Uuid>,
    ) {
        let Some(qty) = qty else {
            return;
        };
        if qty.is_zero() {
            return;
        }

        if qty > Decimal::ZERO {
            self.buy(price, Some(qty), source_id, acquired_on);
        } else {
            self.sell(Some(qty), source_id, lot_source_id);
        }
    }

    pub fn buy(
        &mut self,
        price: Option<Decimal>,
        qty: Option<Decimal>,
        source_id: Option<Uuid>,
        acquired_on: Option<NaiveDate>,
    ) {
        let Some(qty) = qty else {
            return;
        };
        if qty <= Decimal::ZERO {
            return;
        }

        // Units that cover a sale beyond what was held close that position;
        // only the rest is held, so only the rest joins the pool.
        let held = qty - qty.min(self.shortfall);
        self.add_lot(source_id, acquired_on, qty, price);
        if held <= Decimal::ZERO {
            return;
        }

        if price.is_none() {
            self.unknown = true;
        }
        if let Some(price) = price {
            self.total_cost += price * held;
        }
        self.total_qty += held;
    }

    /// Units that arrived by internal movement, at a cost nothing here knows.
    pub fn add_unknown(
        &mut self,
        qty: Option<Decimal>,
        source_id: Option<Uuid>,
        acquired_on: Option<NaiveDate>,
    ) {
        let Some(qty) = qty else {
            return;
        };
        if qty <= Decimal::ZERO {
            return;
        }

        self.add_lot(source_id, acquired_on, qty, None);
    }

    /// A sale with no `sale_id` (a transfer out) consumes lots without
    /// recording a disposal: it realises nothing.
    pub fn sell(
        &mut self,
        qty: Option<Decimal>,
        sale_id: Option<Uuid>,
        lot_source_id: Option<Uuid>,
    ) {
        let Some(qty) = qty else {
            return;
        };
        if qty.is_zero() {
            return;
        }

        if self.fifo {
            self.consume_oldest(qty.abs(), sale_id, lot_source_id);
        } else {
            self.relieve_lots(qty.abs());
        }
        if self.total_qty.is_zero() {
            return;
        }

        // Relieve at the current average cost so the per-share average is
        // unchanged. Guard against over-selling more than is currently held.
        let relieved_qty = qty.abs().min(self.total_qty);
        self.total_cost -= (self.total_cost / self.total_qty) * relieved_qty;
        self.total_qty -= relieved_qty;

        if self.total_qty <= Decimal::ZERO {
            self.reset();
        }
    }

    /// A split changes the share count and not the money invested, so total
    /// cost stays and the per-share average moves by the inverse of the ratio.
    /// Each lot is restated the same way.
    pub fn split(&mut self, ratio: Ratio) {
        self.total_qty = split::scale(self.total_qty, ratio);
        self.shortfall = split::scale(self.shortfall, ratio);
        // A cover after the split is in other shares than the sale it would
        // price, so a sale short across a split keeps its unknown cost.
        self.uncovered.clear();

        let numerator = Decimal::from(ratio.numerator());
        let denominator = Decimal::from(ratio.denominator());
        let target = split::scale(self.open_qty(), ratio);
        self.rescale_lots(target, |lot| Lot {
            qty: split::scale(lot.qty, ratio),
            unit_cost: lot.unit_cost.map(|cost| cost * denominator / numerator),
            ..lot
        });
    }

    /// Current weighted-average cost per share, or `None` when nothing is held
    /// or the cost of what is held is unknown.
    pub fn average_cost(&self) -> Option<Decimal> {
        if self.fifo {
            return self.lot_average_cost();
        }
        if self.total_qty.is_zero() || self.unknown {
            return None;
        }

        Some(self.total_cost / self.total_qty)
    }

    /// Whether the pool took a buy at a price nothing here knows, which leaves
    /// the average unknown until the position closes.
    pub fn unpriced(&self) -> bool {
        self.unknown
    }

    /// Whether an open lot was brought in at a cost nothing here knows.
    pub fn unknown_cost(&self) -> bool {
        self.lots
            .iter()
            .any(|lot| lot.source_id.is_some() && lot.unit_cost.is_none())
    }

    /// Gives an open lot the drift between the open lots and `target`, when it
    /// is no more than `bound`: the opening lot, or the last open lot once a
    /// sale has taken the opening one. No sale or disposal is recorded.
    pub fn settle_opening(&mut self, target: Decimal, bound: Decimal) {
        let drift = target - self.open_qty();
        if drift.is_zero() || drift.abs() > bound {
            return;
        }

        let index = match self.lots.iter().position(|lot| lot.source_id.is_none()) {
            Some(index) => index,
            None => match self.lots.len().checked_sub(1) {
                Some(index) => index,
                None => return,
            },
        };
        let lot = &mut self.lots[index];
        if lot.qty + drift <= Decimal::ZERO {
            return;
        }
        lot.qty += drift;
    }

    pub fn open_qty(&self) -> Decimal {
        self.lots.iter().map(|lot| lot.qty).sum()
    }

    fn reset(&mut self) {
        self.total_cost = Decimal::ZERO;
        self.total_qty = Decimal::ZERO;
        self.unknown = false;
    }

    fn add_lot(
        &mut self,
        source_id: Option<Uuid>,
        acquired_on: Option<NaiveDate>,
        qty: Decimal,
        unit_cost: Option<Decimal>,
    ) {
        let filled = qty.min(self.shortfall);
        self.shortfall -= filled;
        if filled > Decimal::ZERO {
            self.cover(filled, source_id, unit_cost);
        }

        let lot = Lot {
            source_id,
            acquired_on,
            qty: qty - filled,
            unit_cost,
        };
        if lot.qty > Decimal::ZERO {
            self.lots.push(lot);
        } else {
            self.closed.push(lot);
        }
    }

    /// Mean of the open lots a trade acquired, weighted by quantity. `None`
    /// when there are none, or when one of them has no known cost.
    fn lot_average_cost(&self) -> Option<Decimal> {
        let acquired: Vec<&Lot> = self
            .lots
            .iter()
            .filter(|lot| lot.source_id.is_some())
            .collect();
        if acquired.is_empty() {
            return None;
        }

        let mut cost = Decimal::ZERO;
        let mut qty = Decimal::ZERO;
        for lot in acquired {
            cost += lot.qty * lot.unit_cost?;
            qty += lot.qty;
        }
        Some(cost / qty)
    }

    /// Lots are booked in the order they were acquired, the opening lot first,
    /// so the oldest is the first open one. A named lot is taken out of turn,
    /// and what is left of it keeps its place.
    fn consume_oldest(&mut self, qty: Decimal, sale_id: Option<Uuid>, named: Option<Uuid>) {
        let named_index =
            named.and_then(|name| self.lots.iter().position(|lot| lot.source_id == Some(name)));
        let order: Vec<usize> = named_index
            .into_iter()
            .chain((0..self.lots.len()).filter(|index| Some(*index) != named_index))
            .collect();

        let mut left = qty;
        let mut taken = vec![Decimal::ZERO; self.lots.len()];
        for index in order {
            let lot = self.lots[index];
            taken[index] = left.min(lot.qty);
            left -= taken[index];
            if taken[index] > Decimal::ZERO {
                self.record_disposal(sale_id, lot.source_id, taken[index], lot.unit_cost);
            }
        }

        let mut open = Vec::new();
        for (index, lot) in self.lots.iter().enumerate() {
            let rest = Lot {
                qty: lot.qty - taken[index],
                ..*lot
            };
            if rest.qty > Decimal::ZERO {
                open.push(rest);
            } else {
                self.closed.push(rest);
            }
        }
        self.lots = open;

        if left > Decimal::ZERO {
            self.shortfall += left;
            let index = self.record_disposal(sale_id, None, left, None);
            self.uncovered.push_back((index, left));
        }
    }

    /// Returns the disposal's index, or `None` when nothing was recorded.
    fn record_disposal(
        &mut self,
        sale_id: Option<Uuid>,
        lot_source_id: Option<Uuid>,
        qty: Decimal,
        unit_cost: Option<Decimal>,
    ) -> Option<usize> {
        let sale_id = sale_id?;
        self.disposals.push(Disposal {
            sale_id,
            lot_source_id,
            qty,
            unit_cost,
        });
        Some(self.disposals.len() - 1)
    }

    /// Moves `qty` of the oldest shortfall onto the acquisition that filled it,
    /// at its cost. A covered part leaves its disposal at a lower quantity.
    fn cover(&mut self, qty: Decimal, source_id: Option<Uuid>, unit_cost: Option<Decimal>) {
        let mut left = qty;
        while left > Decimal::ZERO {
            let Some(&(index, short)) = self.uncovered.front() else {
                break;
            };

            let taken = left.min(short);
            if let Some(index) = index {
                self.disposals[index].qty -= taken;
                let covered = Disposal {
                    lot_source_id: source_id,
                    qty: taken,
                    unit_cost,
                    ..self.disposals[index]
                };
                self.disposals.push(covered);
            }

            let remaining = short - taken;
            if remaining > Decimal::ZERO {
                if let Some(front) = self.uncovered.front_mut() {
                    front.1 = remaining;
                }
            } else {
                self.uncovered.pop_front();
            }
            left -= taken;
        }
    }

    /// Pro-rata relief across every open lot; an oversell closes them all and
    /// leaves the excess as a shortfall.
    fn relieve_lots(&mut self, qty: Decimal) {
        let open = self.open_qty();
        if qty > open {
            self.shortfall += qty - open;
        }
        if open.is_zero() {
            return;
        }

        let remaining = open - qty.min(open);
        self.rescale_lots(remaining, |lot| Lot {
            qty: round(lot.qty * remaining / open, QTY_SCALE),
            ..lot
        });
    }

    /// Restates each lot with `restate`, then settles the rounding left from
    /// the last lot back, so the lots always sum to exactly `target`. When
    /// `target` is zero every lot is closed without being restated.
    fn rescale_lots(&mut self, target: Decimal, mut restate: impl FnMut(Lot) -> Lot) {
        let mut scaled: Vec<Lot> = self
            .lots
            .iter()
            .map(|lot| {
                if target.is_zero() {
                    Lot {
                        qty: Decimal::ZERO,
                        ..*lot
                    }
                } else {
                    restate(*lot)
                }
            })
            .collect();

        if target > Decimal::ZERO {
            let drift = target - scaled.iter().map(|lot| lot.qty).sum::<Decimal>();
            settle_drift(&mut scaled, drift);
        }

        let (open, closed): (Vec<Lot>, Vec<Lot>) =
            scaled.into_iter().partition(|lot| lot.qty > Decimal::ZERO);
        self.lots = open;
        self.closed.extend(closed.into_iter().map(|lot| Lot {
            qty: Decimal::ZERO,
            ..lot
        }));
    }
}

/// A negative drift can exceed the last lot, which may have rounded to zero,
/// so no lot gives up more than it holds.
fn settle_drift(lots: &mut [Lot], mut drift: Decimal) {
    for lot in lots.iter_mut().rev() {
        if drift.is_zero() {
            break;
        }

        let correction = if drift > Decimal::ZERO {
            drift
        } else {
            -(lot.qty.min(-drift))
        };
        lot.qty += correction;
        drift -= correction;
    }
}
