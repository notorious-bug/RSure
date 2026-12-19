//! The cost book the holding calculators build, and the loaded inputs they read.
//!
//! [`CostBook`] is the part of [`LotBook`] the calculators call. The calculators are generic over
//! a book factory, so a test can hand them another book where Sure stubs `Holding::LotBook.new`.

use std::collections::{HashMap, HashSet};

use chrono::{NaiveDate, NaiveDateTime};
use kernel::db::Db;
use rust_decimal::Decimal;
use sqlx::PgConnection;
use uuid::Uuid;

use kernel::models::{SecuritySplit, Trade};

use super::gapfill::SplitRatios;
use super::holding_data::{HoldingData, Ratio};
use super::lot_book::{Disposal, Lot, LotBook, LotRank};
use super::portfolio_cache::{AccountCtx, EntryTrade, PortfolioCache};
use super::trade_helpers::{
    self, ManualCostBases, ManualCostBasis, ManualLotCosts, load_manual_cost_bases_in,
    load_manual_lot_costs_in,
};

/// The lot-book operations the calculators use. Arguments and results mirror [`LotBook`].
pub trait CostBook {
    fn apply(
        &mut self,
        price: Option<Decimal>,
        qty: Option<Decimal>,
        source_id: Option<Uuid>,
        acquired_on: Option<NaiveDate>,
        lot_source_id: Option<Uuid>,
    );
    fn add_unknown(
        &mut self,
        qty: Option<Decimal>,
        source_id: Option<Uuid>,
        acquired_on: Option<NaiveDate>,
    );
    fn split(&mut self, ratio: Ratio);
    fn average_cost(&self) -> Option<Decimal>;
    fn unpriced(&self) -> bool;
    fn unknown_cost(&self) -> bool;
    fn settle_opening(&mut self, target: Decimal, bound: Decimal);
    /// Sets the cost of the units a user's per-unit figure covers (see [`LotBook::restate`]).
    fn restate(
        &mut self,
        unit_cost: Decimal,
        held_qty: Decimal,
        covered_qty: Option<Decimal>,
        entered: Option<&LotRank<'_>>,
    );
    /// The open lots, for a book that keeps them.
    fn open_lots(&self) -> Vec<Lot>;
    fn open_qty(&self) -> Decimal;
    fn shortfall(&self) -> Decimal;
    /// Every lot booked, open or closed.
    fn ledger(&self) -> Vec<Lot>;
    /// What each sale took from which lot.
    fn disposals(&self) -> Vec<Disposal>;
}

impl CostBook for LotBook {
    fn apply(
        &mut self,
        price: Option<Decimal>,
        qty: Option<Decimal>,
        source_id: Option<Uuid>,
        acquired_on: Option<NaiveDate>,
        lot_source_id: Option<Uuid>,
    ) {
        LotBook::apply(self, price, qty, source_id, acquired_on, lot_source_id)
    }

    fn add_unknown(
        &mut self,
        qty: Option<Decimal>,
        source_id: Option<Uuid>,
        acquired_on: Option<NaiveDate>,
    ) {
        LotBook::add_unknown(self, qty, source_id, acquired_on)
    }

    fn split(&mut self, ratio: Ratio) {
        LotBook::split(self, ratio)
    }

    fn average_cost(&self) -> Option<Decimal> {
        LotBook::average_cost(self)
    }

    fn unpriced(&self) -> bool {
        LotBook::unpriced(self)
    }

    fn unknown_cost(&self) -> bool {
        LotBook::unknown_cost(self)
    }

    fn settle_opening(&mut self, target: Decimal, bound: Decimal) {
        LotBook::settle_opening(self, target, bound)
    }

    fn restate(
        &mut self,
        unit_cost: Decimal,
        held_qty: Decimal,
        covered_qty: Option<Decimal>,
        entered: Option<&LotRank<'_>>,
    ) {
        LotBook::restate(self, unit_cost, held_qty, covered_qty, entered)
    }

    fn open_lots(&self) -> Vec<Lot> {
        LotBook::lots(self).to_vec()
    }

    fn open_qty(&self) -> Decimal {
        LotBook::open_qty(self)
    }

    fn shortfall(&self) -> Decimal {
        LotBook::shortfall(self)
    }

    fn ledger(&self) -> Vec<Lot> {
        LotBook::ledger(self).copied().collect()
    }

    fn disposals(&self) -> Vec<Disposal> {
        LotBook::disposals(self).copied().collect()
    }
}

/// What a calculator run returns: the holdings after gapfill, and the lots, disposals and clamped
/// securities the calculation left behind.
#[derive(Debug, Clone, Default)]
pub struct CalculationResult {
    pub holdings: Vec<HoldingData>,
    pub lots_by_security: HashMap<Uuid, Vec<Lot>>,
    pub lot_disposals_by_security: HashMap<Uuid, Vec<Disposal>>,
    pub clamped_security_ids: HashSet<Uuid>,
}

/// Everything a calculator reads from the database, loaded once.
#[derive(Debug, Clone)]
pub struct CalcInputs {
    pub account: AccountCtx,
    pub cache: PortfolioCache,
    pub manual_lot_costs: ManualLotCosts,
    /// The per-share figures the user locked, by security and date.
    pub manual_cost_bases: ManualCostBases,
    /// When each trade entry was created, by entry id.
    pub trade_entry_created_at: HashMap<Uuid, NaiveDateTime>,
    /// Each trade entry's place in the order it was entered.
    pub trade_entry_order: HashMap<Uuid, i64>,
}

impl CalcInputs {
    /// Whether the trade entry `source_id` was created after `time`.
    pub fn entered_after(&self, source_id: Option<Uuid>, time: NaiveDateTime) -> bool {
        source_id
            .and_then(|id| self.trade_entry_created_at.get(&id))
            .is_some_and(|created_at| *created_at > time)
    }

    /// `restate_at_manual_cost_basis`: restates a security's lot book at the user's figure for the
    /// `held` units at the end of its date. Units in lots from trades entered after the figure
    /// keep their own cost, whatever the trades' dates: a sale entered later relieves every lot,
    /// so the units the figure still covers are what is held less what those later lots still
    /// hold, never more than the quantity it was set for. A lock from before the time was
    /// recorded covers the quantity it was set for.
    pub fn restate_at_manual_cost_basis<B: CostBook>(
        &self,
        book: &mut B,
        lock: &ManualCostBasis,
        held: Decimal,
    ) {
        let mut covered = lock.qty.map_or(held, |qty| qty.min(held));
        if let Some(locked_at) = lock.locked_at {
            let entered_later: Decimal = book
                .open_lots()
                .iter()
                .filter(|lot| self.entered_after(lot.source_id, locked_at))
                .map(|lot| lot.qty)
                .sum();
            covered = covered.min(held - entered_later);
            covered = covered.max(Decimal::ZERO).min(held);
        }
        let rank = |lot: &Lot| {
            lot.source_id
                .and_then(|id| self.trade_entry_order.get(&id).copied())
        };
        book.restate(lock.cost, held, Some(covered), Some(&rank));
    }
}

/// The split ratios of the cache's history, by security and ex-date, as gapfill reads them.
pub fn split_ratios_of(cache: &PortfolioCache) -> SplitRatios {
    cache
        .get_splits()
        .iter()
        .map(|split| {
            let ratio = Ratio::new(i64::from(split.numerator), i64::from(split.denominator))
                .expect("security_splits terms are positive");
            ((split.security_id, split.ex_date), ratio)
        })
        .collect()
}

/// The ratio a split row stands for.
pub fn ratio_of(split: &SecuritySplit) -> Ratio {
    Ratio::new(i64::from(split.numerator), i64::from(split.denominator))
        .expect("security_splits terms are positive")
}

/// Quantity by security, in the order the securities were first seen. Sure's portfolio hash, whose
/// order is the order holdings come out in.
pub type Portfolio = Vec<(Uuid, Decimal)>;

/// The quantity of `security_id` in `portfolio`, zero when it has none.
pub fn quantity_of(portfolio: &Portfolio, security_id: Uuid) -> Decimal {
    portfolio
        .iter()
        .find(|(id, _)| *id == security_id)
        .map(|(_, qty)| *qty)
        .unwrap_or(Decimal::ZERO)
}

/// Sets the quantity of `security_id`, adding the security when the portfolio lacks it.
pub fn set_quantity(portfolio: &mut Portfolio, security_id: Uuid, qty: Decimal) {
    match portfolio.iter_mut().find(|(id, _)| *id == security_id) {
        Some(entry) => entry.1 = qty,
        None => portfolio.push((security_id, qty)),
    }
}

/// `effective_trade_price` over the inputs' account and rates.
pub fn effective_price(inputs: &CalcInputs, trade: &Trade, date: NaiveDate) -> Option<Decimal> {
    trade_helpers::effective_trade_price(&inputs.account, inputs.cache.rates(), trade, date)
}

/// `manual_unit_cost` for an acquisition entry, from the account's manual lot costs.
pub fn manual_cost(inputs: &CalcInputs, entry: &EntryTrade) -> Option<Decimal> {
    trade_helpers::manual_unit_cost(&inputs.manual_lot_costs, entry.entry.id, &entry.trade)
}

/// `Trade#internal_movement?` for the trade's label.
pub fn is_internal_movement(trade: &Trade) -> bool {
    trade_helpers::internal_movement(trade.investment_activity_label.as_deref())
}

/// The lots and disposals the book holds, keyed by security, as the calculators report them.
pub fn lots_and_disposals<B: CostBook>(
    books: &HashMap<Uuid, B>,
) -> (HashMap<Uuid, Vec<Lot>>, HashMap<Uuid, Vec<Disposal>>) {
    let lots = books
        .iter()
        .map(|(id, book)| (*id, book.ledger()))
        .collect();
    let disposals = books
        .iter()
        .map(|(id, book)| (*id, book.disposals()))
        .collect();
    (lots, disposals)
}

/// Loads the account, its portfolio cache and the manual lot costs for a calculator run. The
/// calculators themselves are pure over the result.
pub async fn load_inputs(
    db: &Db,
    account_id: Uuid,
    today: NaiveDate,
    use_holdings: bool,
    security_ids: Option<&[Uuid]>,
) -> sqlx::Result<CalcInputs> {
    let mut conn = db.acquire().await?;
    load_inputs_in(&mut conn, account_id, today, use_holdings, security_ids).await
}

/// [`load_inputs`] on the caller's connection, inside its transaction: every read goes through it,
/// so the calculators see what the transaction has written and no second pool connection is taken.
pub async fn load_inputs_in(
    conn: &mut PgConnection,
    account_id: Uuid,
    today: NaiveDate,
    use_holdings: bool,
    security_ids: Option<&[Uuid]>,
) -> sqlx::Result<CalcInputs> {
    let account = AccountCtx::load_in(conn, account_id, today).await?;
    let cache = PortfolioCache::load_in(conn, &account, use_holdings, security_ids, today).await?;
    let manual_lot_costs = load_manual_lot_costs_in(conn, account_id).await?;
    let manual_cost_bases =
        load_manual_cost_bases_in(conn, &account, cache.rates(), security_ids).await?;
    let mut entries: Vec<&EntryTrade> = cache.get_trades(None);
    let trade_entry_created_at = entries
        .iter()
        .map(|entry| (entry.entry.id, entry.entry.created_at))
        .collect();
    entries.sort_by_key(|entry| (entry.entry.created_at, entry.entry.id));
    let trade_entry_order = entries
        .iter()
        .enumerate()
        .map(|(index, entry)| (entry.entry.id, index as i64))
        .collect();
    Ok(CalcInputs {
        account,
        cache,
        manual_lot_costs,
        manual_cost_bases,
        trade_entry_created_at,
        trade_entry_order,
    })
}
