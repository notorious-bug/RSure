//! `Holding::ReverseCalculator`: starts from the provider's snapshot of today's holdings and walks
//! back day by day, undoing each day's trades and splits. It also replays the trades forward to
//! book the lots and cost basis, seeding the position the trades do not explain from the snapshot.

use std::collections::{HashMap, HashSet};

use chrono::NaiveDate;
use kernel::db::Db;
use kernel::models::SecuritySplit;
use rust_decimal::Decimal;
use uuid::Uuid;

use super::cost_book::{
    CalcInputs, CalculationResult, CostBook, Portfolio, effective_price, is_internal_movement,
    load_inputs, lots_and_disposals, manual_cost, quantity_of, ratio_of, set_quantity,
    split_ratios_of,
};
use super::gapfill::gapfill;
use super::holding_data::HoldingData;
use super::lot_book::{CostBasisMethod, LotBook, OPENING_RESIDUAL_BOUND};
use super::portfolio_cache::EntryTrade;
use super::portfolio_snapshot::PortfolioSnapshot;
use super::split;
use super::trade_helpers::ManualCostBasis;

const ZERO: Decimal = Decimal::ZERO;

/// One record per cost-basis change: the date, the average cost after it, and whether the cost is
/// unknown (the book's answer for the calculation's method).
type CostBasisRecord = (NaiveDate, Option<Decimal>, bool);

/// A trade or a split, in the order it took effect.
enum Event<'e> {
    Split(&'e SecuritySplit),
    Trade(&'e EntryTrade),
    /// A figure the user locked, applied after its date's trades.
    Lock(&'e ManualCostBasis),
}

/// Sure's `Holding::ReverseCalculator`. `F` is the book factory, as on the forward calculator.
pub struct ReverseCalculator<'a, B, F> {
    inputs: &'a CalcInputs,
    snapshot: &'a PortfolioSnapshot,
    security_ids: Option<&'a [Uuid]>,
    today: NaiveDate,
    method: CostBasisMethod,
    new_book: F,
    books: HashMap<Uuid, B>,
    /// Per security, the cost basis after each event, oldest first.
    cost_basis_records: HashMap<Uuid, Vec<CostBasisRecord>>,
    /// Per security, the spans `[start, end)` that hold transferred-in units of unknown cost. An
    /// `end` of `None` is a span still open at the last trade.
    unknown_spans: HashMap<Uuid, Vec<(NaiveDate, Option<NaiveDate>)>>,
    /// Securities whose provider quantity is below what their trades add up to.
    clamped: HashSet<Uuid>,
    starting: Option<Portfolio>,
}

impl<'a, B, F> ReverseCalculator<'a, B, F>
where
    B: CostBook,
    F: FnMut(CostBasisMethod) -> B,
{
    pub fn new(
        inputs: &'a CalcInputs,
        snapshot: &'a PortfolioSnapshot,
        security_ids: Option<&'a [Uuid]>,
        today: NaiveDate,
        new_book: F,
    ) -> Self {
        let method = CostBasisMethod::from_stored(&inputs.account.cost_basis_method);
        ReverseCalculator {
            inputs,
            snapshot,
            security_ids,
            today,
            method,
            new_book,
            books: HashMap::new(),
            cost_basis_records: HashMap::new(),
            unknown_spans: HashMap::new(),
            clamped: HashSet::new(),
            starting: None,
        }
    }

    /// Runs the calculation: the cost basis first, then the holdings walk, then gapfill.
    pub fn calculate(&mut self) -> CalculationResult {
        self.precompute_cost_basis();
        let holdings = self.calculate_holdings();
        let holdings = gapfill(&holdings, &split_ratios_of(&self.inputs.cache), self.today);
        let (lots_by_security, lot_disposals_by_security) = lots_and_disposals(&self.books);
        CalculationResult {
            holdings,
            lots_by_security,
            lot_disposals_by_security,
            clamped_security_ids: self.clamped.clone(),
        }
    }

    fn book(&mut self, security_id: Uuid) -> &mut B {
        let method = self.method;
        let new_book = &mut self.new_book;
        self.books
            .entry(security_id)
            .or_insert_with(|| new_book(method))
    }

    /// The snapshot brought forward to today: each quantity carried through the splits between the
    /// day it was observed and today. A split that went ex after the snapshot was taken has already
    /// changed the count the provider reported, and the walk below starts from today's count.
    fn starting_portfolio(&mut self) -> Portfolio {
        if let Some(portfolio) = &self.starting {
            return portfolio.clone();
        }
        let inputs = self.inputs;
        let dates = self.snapshot.effective_dates();
        let portfolio: Portfolio = self
            .snapshot
            .to_h()
            .iter()
            .map(|&(security_id, qty)| {
                let factor = inputs.cache.split_factor_between(
                    security_id,
                    dates.get(&security_id).copied(),
                    Some(self.today),
                );
                if factor.is_one() {
                    (security_id, qty)
                } else {
                    (security_id, split::scale(qty, factor))
                }
            })
            .collect();
        self.starting = Some(portfolio.clone());
        portfolio
    }

    /// Walks from the close of today back to the start of the account's history.
    fn calculate_holdings(&mut self) -> Vec<HoldingData> {
        let inputs = self.inputs;
        let start = inputs.account.start_date;
        let mut current = self.starting_portfolio();
        let mut holdings = Vec::new();

        let mut date = self.today;
        while date >= start {
            let trades = inputs.cache.get_trades(Some(date));
            let reversed = transform_portfolio(&current, &trades, true);
            let previous = self.undo_splits(&reversed, date);
            let source = (date == self.today).then_some("holding");
            holdings.extend(self.build_holdings(&current, date, source));
            current = previous;
            date = match date.pred_opt() {
                Some(day) => day,
                None => break,
            };
        }
        holdings
    }

    /// Walking back past the close of `date`: a split that went ex on `date` is undone too, since
    /// it took effect at that day's open.
    fn undo_splits(&self, portfolio: &Portfolio, date: NaiveDate) -> Portfolio {
        portfolio
            .iter()
            .map(
                |&(security_id, qty)| match self.inputs.cache.get_split_ratio(security_id, date) {
                    Some(ratio) => (security_id, split::unscale(qty, ratio)),
                    None => (security_id, qty),
                },
            )
            .collect()
    }

    fn build_holdings(
        &mut self,
        portfolio: &Portfolio,
        date: NaiveDate,
        source: Option<&str>,
    ) -> Vec<HoldingData> {
        let inputs = self.inputs;
        let mut holdings = Vec::new();
        for &(security_id, qty) in portfolio {
            if self
                .security_ids
                .is_some_and(|wanted| !wanted.contains(&security_id))
            {
                continue;
            }

            let quote = inputs
                .cache
                .get_price(security_id, date, source)
                .expect("a portfolio security is in the cache");
            let Some(quote) = quote else {
                continue;
            };

            holdings.push(HoldingData {
                account_id: inputs.account.id,
                security_id,
                date,
                qty,
                price: quote.price,
                currency: quote.currency,
                amount: qty * quote.price,
                cost_basis: self.cost_basis_for(security_id, date),
                cost_basis_unknown: self.transferred_by(security_id, date)
                    || self.clamped.contains(&security_id),
                price_at_parity: inputs.cache.price_at_parity(security_id, date, source),
            });
        }
        holdings
    }

    /// Replays the trades and splits from the seeded opening position, booking each lot and
    /// recording the cost basis after every event. Public so a test can seed the cost basis
    /// without running the holdings walk.
    pub fn precompute_cost_basis(&mut self) {
        self.cost_basis_records.clear();
        self.unknown_spans.clear();
        self.books.clear();
        let inputs = self.inputs;
        let mut open_unknown_start: HashMap<Uuid, NaiveDate> = HashMap::new();

        // Replay order, as the cache gives it. A scheduled trade has not happened yet, so it
        // explains none of today's position; a scoped run replays only its own securities.
        let trades: Vec<&EntryTrade> = inputs
            .cache
            .get_trades(None)
            .into_iter()
            .filter(|entry| entry.date <= self.today)
            .filter(|entry| {
                self.security_ids
                    .is_none_or(|ids| ids.contains(&entry.trade.security_id))
            })
            .collect();
        let events = replay_events(&trades, inputs);

        // A reverse-synced account can hold shares before its first imported trade. Seed each
        // running position by walking the snapshot back through every imported trade and split.
        let snapshot = self.starting_portfolio();
        let mut positions: HashMap<Uuid, Decimal> = HashMap::new();
        for entry in &trades {
            positions.insert(
                entry.trade.security_id,
                quantity_of(&snapshot, entry.trade.security_id),
            );
        }
        let traded: HashSet<Uuid> = positions.keys().copied().collect();
        // A position no imported trade touches still runs through the replay: splits restate its
        // units, and a figure the user locked on it applies.
        for &(security_id, qty) in &snapshot {
            if positions.contains_key(&security_id)
                || self
                    .security_ids
                    .is_some_and(|wanted| !wanted.contains(&security_id))
            {
                continue;
            }
            positions.insert(security_id, qty);
        }
        for event in events.iter().rev() {
            match event {
                Event::Split(split_row) => {
                    let security_id = split_row.security_id;
                    if let Some(position) = positions.get(&security_id).copied() {
                        positions
                            .insert(security_id, split::unscale(position, ratio_of(split_row)));
                    }
                }
                Event::Trade(entry) => {
                    let security_id = entry.trade.security_id;
                    let position = positions.get(&security_id).copied().unwrap_or(ZERO);
                    positions.insert(security_id, position - entry.trade.qty.unwrap_or(ZERO));
                }
                Event::Lock(_) => {}
            }
        }
        // The snapshot covers the whole account; a scoped run books only its own.
        let mut baselines = snapshot.clone();
        for (security_id, position) in &positions {
            set_quantity(&mut baselines, *security_id, *position);
        }
        if let Some(wanted) = self.security_ids {
            baselines.retain(|(security_id, _)| wanted.contains(security_id));
        }
        self.open_lots(&baselines, &traded);

        let events = with_manual_cost_bases(events, inputs);
        for event in &events {
            match event {
                Event::Lock(lock) => {
                    let security_id = lock.security_id;
                    let held = positions.get(&security_id).copied().unwrap_or(ZERO);
                    if held <= ZERO {
                        continue;
                    }
                    let book = self.book(security_id);
                    inputs.restate_at_manual_cost_basis(book, lock, held);
                    let all_costed = book.open_lots().iter().all(|lot| lot.unit_cost.is_some());
                    self.record_cost_basis(security_id, lock.date);
                    // The user costed the units held, transferred-in ones included.
                    if all_costed && let Some(start) = open_unknown_start.remove(&security_id) {
                        self.unknown_spans
                            .entry(security_id)
                            .or_default()
                            .push((start, Some(lock.date)));
                    }
                }
                Event::Split(split_row) => {
                    let security_id = split_row.security_id;
                    let Some(position) = positions.get(&security_id).copied() else {
                        continue;
                    };
                    let ratio = ratio_of(split_row);
                    positions.insert(security_id, split::scale(position, ratio));
                    self.book(security_id).split(ratio);
                    self.record_cost_basis(security_id, split_row.ex_date);
                }
                Event::Trade(entry) => {
                    let trade = &entry.trade;
                    let security_id = trade.security_id;
                    let qty = trade.qty.unwrap_or(ZERO);
                    let previous = positions.get(&security_id).copied().unwrap_or(ZERO);
                    positions.insert(security_id, previous + qty);
                    let manual = manual_cost(inputs, entry);

                    if is_internal_movement(trade) && manual.is_none() {
                        // Inbound transfers make the basis unknown from that date on, unless
                        // the user has said what the lot cost; outbound transfers only remove
                        // units, so relieve them at the running average.
                        if qty > ZERO {
                            open_unknown_start.entry(security_id).or_insert(entry.date);
                            self.book(security_id).add_unknown(
                                Some(qty),
                                Some(entry.entry.id),
                                Some(entry.date),
                            );
                        } else {
                            let price = effective_price(inputs, trade, entry.date);
                            self.book(security_id)
                                .apply(price, Some(qty), None, None, None);
                        }
                        self.record_cost_basis(security_id, entry.date);
                    } else {
                        let price = manual.or_else(|| effective_price(inputs, trade, entry.date));
                        self.book(security_id).apply(
                            price,
                            Some(qty),
                            Some(entry.entry.id),
                            Some(entry.date),
                            trade.lot_source_entry_id,
                        );
                        self.record_cost_basis(security_id, entry.date);
                    }

                    // Close an open unknown span only on a genuine downward crossing through
                    // zero: a position that was already non-positive never held these units.
                    let now = positions.get(&security_id).copied().unwrap_or(ZERO);
                    if previous > ZERO
                        && now <= ZERO
                        && let Some(start) = open_unknown_start.remove(&security_id)
                    {
                        self.unknown_spans
                            .entry(security_id)
                            .or_default()
                            .push((start, Some(entry.date)));
                    }
                }
            }
        }

        // Spans still open at the last trade stay unknown through to the present.
        for (security_id, start) in open_unknown_start {
            self.unknown_spans
                .entry(security_id)
                .or_default()
                .push((start, None));
        }

        // Splitting the snapshot back and forward again rounds; the opening lot takes it (or the
        // last open lot, once sold), so the lots add up to the provider's quantity.
        for (security_id, qty) in &snapshot {
            if !self.books.contains_key(security_id) {
                continue;
            }
            self.book(*security_id)
                .settle_opening(*qty, OPENING_RESIDUAL_BOUND);
        }
    }

    /// Books the units held before the first imported trade (or, with no trades, all the provider
    /// reports) as the opening lot. A traded position whose provider quantity is below its trades'
    /// total has nothing to open and is clamped. A shortfall within the drift a split's rounding
    /// leaves is not a clamp: the trades still explain the position.
    fn open_lots(&mut self, baselines: &Portfolio, traded: &HashSet<Uuid>) {
        self.clamped = HashSet::new();
        let residual = -OPENING_RESIDUAL_BOUND;
        for &(security_id, qty) in baselines {
            if qty <= residual && traded.contains(&security_id) {
                self.clamped.insert(security_id);
            } else {
                self.book(security_id).add_unknown(Some(qty), None, None);
            }
        }
    }

    /// [date, cost basis, whether the cost is unknown]: under fifo, whether an open lot's cost is;
    /// under average, whether the pool took an unpriced buy.
    fn record_cost_basis(&mut self, security_id: Uuid, date: NaiveDate) {
        let fifo = self.method == CostBasisMethod::Fifo;
        let (average, unknown) = {
            let book = self.book(security_id);
            let unknown = if fifo {
                book.unknown_cost()
            } else {
                book.unpriced()
            };
            (book.average_cost(), unknown)
        };
        self.cost_basis_records
            .entry(security_id)
            .or_default()
            .push((date, average, unknown));
    }

    /// Whether the position's cost is unknown on `date` because of a transfer in. Under fifo the
    /// book's own answer on the day counts; under average the span stays unknown until the position
    /// closes.
    fn transferred_by(&self, security_id: Uuid, date: NaiveDate) -> bool {
        let recorded = self
            .cost_basis_record(security_id, date)
            .is_some_and(|(_, _, unknown)| *unknown);
        if self.method == CostBasisMethod::Fifo {
            return recorded;
        }
        recorded
            || self.unknown_spans.get(&security_id).is_some_and(|spans| {
                spans
                    .iter()
                    .any(|(start, stop)| *start <= date && stop.is_none_or(|stop| date < stop))
            })
    }

    /// The average cost on `date`, nil while the basis is unknown or the position is clamped.
    pub fn cost_basis_for(&self, security_id: Uuid, date: NaiveDate) -> Option<Decimal> {
        if self.transferred_by(security_id, date) || self.clamped.contains(&security_id) {
            return None;
        }
        self.cost_basis_record(security_id, date)
            .and_then(|(_, average, _)| *average)
    }

    /// The last cost-basis record on or before `date`.
    fn cost_basis_record(&self, security_id: Uuid, date: NaiveDate) -> Option<&CostBasisRecord> {
        let records = self.cost_basis_records.get(&security_id)?;
        let count = records.partition_point(|(recorded, _, _)| *recorded <= date);
        count.checked_sub(1).map(|index| &records[index])
    }
}

/// Trades (and each trade's quantity change, reversed when walking back) applied to a portfolio.
fn transform_portfolio(previous: &Portfolio, trades: &[&EntryTrade], reverse: bool) -> Portfolio {
    let mut next = previous.clone();
    for entry in trades {
        let security_id = entry.trade.security_id;
        let mut change = entry.trade.qty.unwrap_or(ZERO);
        if reverse {
            change = -change;
        }
        let value = quantity_of(&next, security_id) + change;
        set_quantity(&mut next, security_id, value);
    }
    next
}

/// Trades and splits in the order they took effect. A split goes first on its ex-date: it happens
/// at the open, and that day's trades are already in post-split shares.
fn replay_events<'e>(trades: &[&'e EntryTrade], inputs: &'e CalcInputs) -> Vec<Event<'e>> {
    let mut events: Vec<(NaiveDate, u8, usize, Event<'e>)> = trades
        .iter()
        .enumerate()
        .map(|(index, entry)| (entry.date, 1, index, Event::Trade(entry)))
        .collect();
    events.extend(
        inputs
            .cache
            .get_splits()
            .iter()
            .map(|split_row| (split_row.ex_date, 0, 0, Event::Split(split_row))),
    );
    events.sort_by_key(|(date, kind, index, _)| (*date, *kind, *index));
    events.into_iter().map(|(_, _, _, event)| event).collect()
}

/// The replay's events with each locked figure placed after its date's trades, as the basis of
/// the units held at the end of that day.
fn with_manual_cost_bases<'e>(events: Vec<Event<'e>>, inputs: &'e CalcInputs) -> Vec<Event<'e>> {
    let locks: Vec<&ManualCostBasis> = inputs
        .manual_cost_bases
        .values()
        .flat_map(|by_date| by_date.values())
        .collect();
    if locks.is_empty() {
        return events;
    }

    let mut keyed: Vec<(NaiveDate, u8, usize, Event<'e>)> = events
        .into_iter()
        .enumerate()
        .map(|(index, event)| {
            let date = match &event {
                Event::Split(split_row) => split_row.ex_date,
                Event::Trade(entry) => entry.date,
                Event::Lock(lock) => lock.date,
            };
            (date, 0, index, event)
        })
        .collect();
    keyed.extend(
        locks
            .into_iter()
            .map(|lock| (lock.date, 1, 0, Event::Lock(lock))),
    );
    keyed.sort_by_key(|(date, kind, index, _)| (*date, *kind, *index));
    keyed.into_iter().map(|(_, _, _, event)| event).collect()
}

/// The reverse calculation for `account_id` as of `today`, from `snapshot`, with the lot book Sure
/// uses.
pub async fn calculate(
    db: &Db,
    account_id: Uuid,
    today: NaiveDate,
    security_ids: Option<&[Uuid]>,
    snapshot: &PortfolioSnapshot,
) -> sqlx::Result<CalculationResult> {
    let inputs = load_inputs(db, account_id, today, true, security_ids).await?;
    let mut calculator =
        ReverseCalculator::new(&inputs, snapshot, security_ids, today, LotBook::new);
    Ok(calculator.calculate())
}
