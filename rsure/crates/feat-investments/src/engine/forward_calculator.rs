//! `Holding::ForwardCalculator`: builds each security's position day by day from the account's
//! first day, applying splits at the open of their ex-date and then the day's trades, and prices
//! every position the cache has a price for. Gapfill fills the days between.

use std::collections::{HashMap, HashSet};

use chrono::NaiveDate;
use kernel::db::Db;
use rust_decimal::Decimal;
use uuid::Uuid;

use super::cost_book::{
    CalcInputs, CalculationResult, CostBook, Portfolio, effective_price, is_internal_movement,
    load_inputs, lots_and_disposals, manual_cost, quantity_of, set_quantity, split_ratios_of,
};
use super::gapfill::gapfill;
use super::holding_data::HoldingData;
use super::lot_book::{CostBasisMethod, LotBook};
use super::portfolio_cache::EntryTrade;
use super::split;

const ZERO: Decimal = Decimal::ZERO;

/// Sure's `Holding::ForwardCalculator`. `F` is the book factory: Sure's `Holding::LotBook.new`
/// in production, a stand-in where a test needs one.
pub struct ForwardCalculator<'a, B, F> {
    inputs: &'a CalcInputs,
    security_ids: Option<&'a [Uuid]>,
    today: NaiveDate,
    method: CostBasisMethod,
    new_book: F,
    books: HashMap<Uuid, B>,
    /// Securities whose position has taken in a transfer of unknown cost.
    transferred: HashSet<Uuid>,
}

impl<'a, B, F> ForwardCalculator<'a, B, F>
where
    B: CostBook,
    F: FnMut(CostBasisMethod) -> B,
{
    pub fn new(
        inputs: &'a CalcInputs,
        security_ids: Option<&'a [Uuid]>,
        today: NaiveDate,
        new_book: F,
    ) -> Self {
        let method = CostBasisMethod::from_stored(&inputs.account.cost_basis_method);
        ForwardCalculator {
            inputs,
            security_ids,
            today,
            method,
            new_book,
            books: HashMap::new(),
            transferred: HashSet::new(),
        }
    }

    /// Runs the calculation and returns its holdings, lots and disposals.
    pub fn calculate(&mut self) -> CalculationResult {
        self.calculate_observed(&mut |_: NaiveDate, _: Uuid, _: Decimal, _: Decimal| {})
    }

    /// [`Self::calculate`], also reporting each day's quantity and open lot quantity for every
    /// security in the portfolio (date, security, quantity, open lot quantity). The test hook for
    /// the partition check in Sure's lot book tests.
    pub fn calculate_observed(
        &mut self,
        observe: &mut dyn FnMut(NaiveDate, Uuid, Decimal, Decimal),
    ) -> CalculationResult {
        let inputs = self.inputs;
        let mut current = self.empty_portfolio();
        let mut holdings = Vec::new();

        let mut date = inputs.account.start_date;
        while date <= self.today {
            let trades = inputs.cache.get_trades(Some(date));
            let opening = self.apply_splits(&current, date);
            let next = self.apply_trades(&opening, &trades);
            self.apply_manual_cost_bases(&next, date);
            holdings.extend(self.build_holdings(&next, date, observe));
            current = next;
            date = match date.succ_opt() {
                Some(day) => day,
                None => break,
            };
        }

        let holdings = gapfill(&holdings, &split_ratios_of(&self.inputs.cache), self.today);
        let (lots_by_security, lot_disposals_by_security) = lots_and_disposals(&self.books);
        CalculationResult {
            holdings,
            lots_by_security,
            lot_disposals_by_security,
            clamped_security_ids: HashSet::new(),
        }
    }

    fn book(&mut self, security_id: Uuid) -> &mut B {
        let method = self.method;
        let new_book = &mut self.new_book;
        self.books
            .entry(security_id)
            .or_insert_with(|| new_book(method))
    }

    /// Every security the cache knows, at zero.
    fn empty_portfolio(&self) -> Portfolio {
        self.inputs
            .cache
            .get_securities()
            .into_iter()
            .map(|security| (security.id, ZERO))
            .collect()
    }

    /// A split takes effect at the open of its ex-date, before that day's trades, which are
    /// already in post-split shares. It scales the position and its lot book together, so total
    /// cost carries across unchanged.
    fn apply_splits(&mut self, opening: &Portfolio, date: NaiveDate) -> Portfolio {
        let mut portfolio = Portfolio::with_capacity(opening.len());
        for &(security_id, qty) in opening {
            match self.inputs.cache.get_split_ratio(security_id, date) {
                None => portfolio.push((security_id, qty)),
                Some(ratio) => {
                    self.book(security_id).split(ratio);
                    portfolio.push((security_id, split::scale(qty, ratio)));
                }
            }
        }
        portfolio
    }

    /// Applies the day's trades in order and returns the resulting portfolio.
    ///
    /// Buys raise a security's weighted-average cost basis; sells relieve quantity at the running
    /// average and a full liquidation resets it. The running position is tracked trade by trade,
    /// so an inbound transfer's "unknown" mark releases the moment the position hits zero, even
    /// when a same-day sell-off and repurchase net back to a positive end-of-day quantity.
    fn apply_trades(&mut self, opening: &Portfolio, trade_entries: &[&EntryTrade]) -> Portfolio {
        let mut portfolio = opening.clone();

        for entry in trade_entries {
            let trade = &entry.trade;
            let security_id = trade.security_id;
            let qty = trade.qty.unwrap_or(ZERO);
            let previous = quantity_of(&portfolio, security_id);
            let manual = manual_cost(self.inputs, entry);

            if is_internal_movement(trade) && manual.is_none() {
                // An inbound transfer brings in units at a price nothing here knows, so the
                // position's basis is unknowable, unless the user has said what its lot cost.
                // An outbound transfer only removes units, so it is relieved at the running
                // average like a sale.
                if qty > ZERO {
                    self.transferred.insert(security_id);
                    self.book(security_id).add_unknown(
                        Some(qty),
                        Some(entry.entry.id),
                        Some(entry.date),
                    );
                } else {
                    let price = effective_price(self.inputs, trade, entry.date);
                    self.book(security_id)
                        .apply(price, Some(qty), None, None, None);
                }
            } else {
                let price = manual.or_else(|| effective_price(self.inputs, trade, entry.date));
                self.book(security_id).apply(
                    price,
                    Some(qty),
                    Some(entry.entry.id),
                    Some(entry.date),
                    trade.lot_source_entry_id,
                );
            }

            let now = previous + qty;
            set_quantity(&mut portfolio, security_id, now);

            // Release the "unknown" mark only on a genuine downward crossing through zero.
            if previous > ZERO && now <= ZERO {
                self.transferred.remove(&security_id);
            }
        }

        portfolio
    }

    /// A figure the user locked for a date is the basis of the units held at the end of it,
    /// including transferred-in units nothing else could cost. The position is unknown again
    /// only while a lot of unknown cost that entered after the figure is still held.
    fn apply_manual_cost_bases(&mut self, portfolio: &Portfolio, date: NaiveDate) {
        let inputs = self.inputs;
        for (security_id, by_date) in &inputs.manual_cost_bases {
            let Some(lock) = by_date.get(&date) else {
                continue;
            };
            let qty = quantity_of(portfolio, *security_id);
            if qty <= ZERO {
                continue;
            }
            let book = self.book(*security_id);
            inputs.restate_at_manual_cost_basis(book, lock, qty);
            if book.open_lots().iter().all(|lot| lot.unit_cost.is_some()) {
                self.transferred.remove(security_id);
            }
        }
    }

    fn build_holdings(
        &mut self,
        portfolio: &Portfolio,
        date: NaiveDate,
        observe: &mut dyn FnMut(NaiveDate, Uuid, Decimal, Decimal),
    ) -> Vec<HoldingData> {
        let mut holdings = Vec::new();
        for &(security_id, qty) in portfolio {
            if self
                .security_ids
                .is_some_and(|wanted| !wanted.contains(&security_id))
            {
                continue;
            }

            let open_qty = self.book(security_id).open_qty();
            observe(date, security_id, qty, open_qty);

            let quote = self
                .inputs
                .cache
                .get_price(security_id, date, None)
                .expect("a portfolio security is in the cache");
            let Some(quote) = quote else {
                continue;
            };

            holdings.push(HoldingData {
                account_id: self.inputs.account.id,
                security_id,
                date,
                qty,
                price: quote.price,
                currency: quote.currency,
                amount: qty * quote.price,
                cost_basis: self.cost_basis_for(security_id),
                cost_basis_unknown: self.cost_unknown(security_id),
                price_at_parity: self.inputs.cache.price_at_parity(security_id, date, None),
            });
        }
        holdings
    }

    /// The current weighted-average cost, or nil while the basis is unknown.
    fn cost_basis_for(&mut self, security_id: Uuid) -> Option<Decimal> {
        if self.cost_unknown(security_id) {
            return None;
        }
        self.book(security_id).average_cost()
    }

    /// Under fifo a transfer-in or an unpriced buy stops mattering once its lot is sold, so the
    /// book answers. Under average either is unknown until the position closes.
    fn cost_unknown(&mut self, security_id: Uuid) -> bool {
        if self.method == CostBasisMethod::Fifo {
            return self.book(security_id).unknown_cost();
        }
        self.transferred.contains(&security_id) || self.book(security_id).unpriced()
    }
}

/// The forward calculation for `account_id` as of `today`, with the lot book Sure uses.
pub async fn calculate(
    db: &Db,
    account_id: Uuid,
    today: NaiveDate,
    security_ids: Option<&[Uuid]>,
) -> sqlx::Result<CalculationResult> {
    let inputs = load_inputs(db, account_id, today, false, security_ids).await?;
    let mut calculator = ForwardCalculator::new(&inputs, security_ids, today, LotBook::new);
    Ok(calculator.calculate())
}
