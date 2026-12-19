//! Port of `app/models/trade.rb`: the trade-level answers the gain reports read, the label and
//! exchange-rate rules, and the update validations.
//!
//! A trade is addressed by its entry id. Sure's `Trade` is the entryable behind an `Entry`, and
//! the answers below need both rows, so `TradeRecord` carries them together.

pub mod conversion;
pub mod create_form;
pub mod entry_writes;
pub mod search;

use std::collections::{HashMap, HashSet};

use chrono::{NaiveDate, NaiveDateTime};
use kernel::db::Db;
use kernel::models::{Entry, Holding as HoldingRow, Trade};
use kernel::money::Money;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::engine::holding_lots::{self, DisposalRow, SaleRef};
use crate::engine::portfolio_cache::RateBook;
use crate::engine::trade_helpers::{internal_movement, trade_exchange_rate};
use crate::holding::{Holding, Trend};

/// `Trade::BUY_LABEL`, `Trade::SELL_LABEL` and `Trade::TRANSFER_LABEL`.
pub const BUY_LABEL: &str = "Buy";
pub const SELL_LABEL: &str = "Sell";
pub const TRANSFER_LABEL: &str = "Transfer";

/// `Trade.investment_activity_label` for a blank input is no label at all.
pub fn normalize_activity_label(label: Option<&str>) -> Option<String> {
    label
        .map(str::trim)
        .filter(|label| !label.is_empty())
        .map(str::to_string)
}

/// `Trade#label_for_side`: a Buy or Sell (or no label) follows the side; any other activity is
/// kept as it is.
pub fn label_for_side(label: Option<&str>, sell: bool) -> String {
    let side = if sell { SELL_LABEL } else { BUY_LABEL };
    match label {
        None | Some("") | Some(BUY_LABEL) | Some(SELL_LABEL) => side.to_string(),
        Some(other) => other.to_string(),
    }
}

/// `Trade.build_name(type, qty, ticker)`: "Buy 10.0 shares of AAPL". The quantity is printed as
/// Ruby's `BigDecimal#to_s("F")` does, with a `.0` on a whole number, and without its sign.
pub fn build_name(kind: &str, qty: Decimal, ticker: &str) -> String {
    let side = if kind.eq_ignore_ascii_case("sell") {
        SELL_LABEL
    } else {
        BUY_LABEL
    };
    format!("{side} {} shares of {ticker}", ruby_decimal(qty.abs()))
}

fn ruby_decimal(value: Decimal) -> String {
    let text = value.normalize().to_string();
    if text.contains('.') {
        text
    } else {
        format!("{text}.0")
    }
}

/// `Trade#exchange_rate=`: stores the rate as a number in `extra`. Blank removes it. Text that is
/// not a finite number is kept as typed and flagged, so validation can refuse it.
pub fn exchange_rate_extra(extra: &Value, input: Option<&str>) -> Value {
    let mut extra = extra.as_object().cloned().unwrap_or_default();
    extra.remove("exchange_rate_invalid");
    let text = input.map(str::trim).unwrap_or("");
    if text.is_empty() {
        extra.remove("exchange_rate");
    } else {
        match text.parse::<f64>().ok().filter(|value| value.is_finite()) {
            Some(number) => {
                extra.insert("exchange_rate".into(), json!(number));
            }
            None => {
                extra.insert("exchange_rate".into(), json!(text));
                extra.insert("exchange_rate_invalid".into(), json!(true));
            }
        }
    }
    Value::Object(extra)
}

/// `validates :exchange_rate`: a number, greater than zero.
pub fn validate_exchange_rate(extra: &Value) -> Result<(), &'static str> {
    if extra.get("exchange_rate_invalid") == Some(&json!(true)) {
        return Err("must be a number");
    }
    match extra.get("exchange_rate").and_then(Value::as_f64) {
        Some(rate) if rate <= 0.0 => Err("must be greater than 0"),
        _ => Ok(()),
    }
}

/// `Trade#realized_gain_loss` is unknown, or the cost is known but the proceeds cannot convert.
#[derive(Debug, Clone, PartialEq)]
enum Realized {
    Unknown,
    Unconvertible,
    Gain(Trend),
}

/// A trade with its entry, as the trade-level answers read them. The `preloaded_*` fields are the
/// batch results `preload_basis_holdings` and `preload_exchange_rates` leave for each trade; when
/// they are unset, the answer is looked up.
#[derive(Debug, Clone)]
pub struct TradeRecord {
    pub entry: Entry,
    pub trade: Trade,
    pub account_currency: String,
    /// Whether the trade's account sells by fifo.
    pub fifo: bool,
    /// The account's holdings the basis is chosen from. `Some(vec![])` means none were loaded.
    preloaded_holdings: Option<Vec<Holding>>,
    /// Exchange rates by (from, to, date), authoritative for the keys they hold.
    preloaded_exchange_rates: Option<HashMap<(String, String, NaiveDate), Decimal>>,
    /// The basis holding's average cost per unit, for a basis with no stored cost.
    preloaded_avg_cost: Option<Option<Money>>,
}

impl TradeRecord {
    /// `Trade.find`: the trade of an entry, with its account's currency and cost basis method.
    pub async fn find(db: &Db, entry_id: Uuid) -> sqlx::Result<TradeRecord> {
        let entry: Entry = sqlx::query_as("SELECT * FROM entries WHERE id = $1")
            .bind(entry_id)
            .fetch_one(db)
            .await?;
        let trade_id = entry.entryable_id.ok_or(sqlx::Error::RowNotFound)?;
        let trade: Trade = sqlx::query_as("SELECT * FROM trades WHERE id = $1")
            .bind(trade_id)
            .fetch_one(db)
            .await?;
        let (currency, fifo): (Option<String>, bool) = sqlx::query_as(
            "SELECT currency, cost_basis_method::text = 'fifo' FROM accounts WHERE id = $1",
        )
        .bind(entry.account_id)
        .fetch_one(db)
        .await?;
        Ok(TradeRecord {
            entry,
            trade,
            account_currency: currency.unwrap_or_default(),
            fifo,
            preloaded_holdings: None,
            preloaded_exchange_rates: None,
            preloaded_avg_cost: None,
        })
    }

    /// `Trade#set_preloaded_holdings`: the account's holdings the basis is chosen from.
    pub fn set_preloaded_holdings(&mut self, rows: Vec<HoldingRow>) {
        self.preloaded_holdings = Some(rows.into_iter().map(Holding::from_row).collect());
    }

    /// `Trade#set_preloaded_exchange_rates`.
    pub fn set_preloaded_exchange_rates(
        &mut self,
        rates: HashMap<(String, String, NaiveDate), Decimal>,
    ) {
        self.preloaded_exchange_rates = Some(rates);
    }

    /// `Trade#internal_movement?`.
    pub fn internal_movement(&self) -> bool {
        internal_movement(self.trade.investment_activity_label.as_deref())
    }

    /// A sale that is not an internal movement: the units it takes out, if it takes any out.
    fn disposal_units(&self) -> Option<Decimal> {
        let qty = self.trade.qty?;
        (qty.is_sign_negative() && !qty.is_zero() && !self.internal_movement()).then(|| qty.abs())
    }

    /// `Trade#disposal?`.
    pub fn is_disposal(&self) -> bool {
        self.disposal_units().is_some()
    }

    fn sale_date(&self) -> NaiveDate {
        self.entry.date.unwrap_or_default()
    }

    fn sale_created_at(&self) -> NaiveDateTime {
        self.entry.created_at
    }

    fn trade_currency(&self) -> String {
        self.trade
            .currency
            .clone()
            .unwrap_or_else(|| self.account_currency.clone())
    }

    /// `Trade#basis_holding`: the holding of the sale's security on or before its date. On the
    /// same date the account's currency wins, then the lower id.
    pub async fn basis_holding(&self, db: &Db) -> sqlx::Result<Option<Holding>> {
        if let Some(holdings) = &self.preloaded_holdings {
            return Ok(self.pick_basis(holdings));
        }
        let row: Option<HoldingRow> = sqlx::query_as(
            "SELECT * FROM holdings WHERE account_id = $1 AND security_id = $2 AND date <= $3 \
             ORDER BY date DESC, (currency = $4) DESC, id ASC LIMIT 1",
        )
        .bind(self.entry.account_id)
        .bind(self.trade.security_id)
        .bind(self.sale_date())
        .bind(&self.account_currency)
        .fetch_optional(db)
        .await?;
        Ok(row.map(Holding::from_row))
    }

    fn pick_basis(&self, holdings: &[Holding]) -> Option<Holding> {
        let sale_date = self.sale_date();
        holdings
            .iter()
            .filter(|holding| {
                holding.row.security_id == self.trade.security_id && holding.row.date <= sale_date
            })
            .max_by_key(|holding| {
                (
                    holding.row.date,
                    holding.row.currency == self.account_currency,
                    std::cmp::Reverse(holding.row.id),
                )
            })
            .cloned()
    }

    /// The lots the sale took, when its account is fifo and the lots are readable (`in_partition`).
    async fn lot_disposals(&self, db: &Db) -> sqlx::Result<Option<Vec<DisposalRow>>> {
        if !self.fifo {
            return Ok(None);
        }
        let sale = SaleRef {
            sale_entry_id: self.entry.id,
            account_id: self.entry.account_id,
            security_id: self.trade.security_id,
            fifo: true,
        };
        let mut by_sale = holding_lots::readable_by_sale(db, &[sale]).await?;
        Ok(by_sale.remove(&self.entry.id))
    }

    /// `Trade#realized_gain_loss`: the proceeds (price times units, less the fee) against the cost of
    /// the units, both in the basis currency. None when the cost or the conversion is unknown.
    pub async fn realized_gain_loss(&self, db: &Db) -> sqlx::Result<Option<Trend>> {
        Ok(match self.realize(db).await? {
            Realized::Gain(trend) => Some(trend),
            Realized::Unknown | Realized::Unconvertible => None,
        })
    }

    /// `Trade#realized_gain_unconvertible?`: the cost is known, but the proceeds have no rate.
    pub async fn realized_gain_unconvertible(&self, db: &Db) -> sqlx::Result<bool> {
        Ok(matches!(self.realize(db).await?, Realized::Unconvertible))
    }

    async fn realize(&self, db: &Db) -> sqlx::Result<Realized> {
        let Some(units) = self.disposal_units() else {
            return Ok(Realized::Unknown);
        };
        let Some(price) = self.trade.price else {
            return Ok(Realized::Unknown);
        };

        let (cost, cost_currency) = match self.lot_disposals(db).await? {
            Some(rows) if !rows.is_empty() => {
                let taken: Decimal = rows.iter().map(|row| row.qty).sum();
                if taken != units {
                    return Ok(Realized::Unknown);
                }
                let Some(costs) = rows
                    .iter()
                    .map(|row| row.unit_cost.map(|unit| unit * row.qty))
                    .collect::<Option<Vec<_>>>()
                else {
                    return Ok(Realized::Unknown);
                };
                (costs.iter().sum::<Decimal>(), rows[0].currency.clone())
            }
            // Under fifo the snapshot is the open lots' mean after the sale, not what this sale
            // consumed, so without the lot record the gain is unknown.
            _ if self.fifo => return Ok(Realized::Unknown),
            _ => {
                let Some(basis) = self.basis_holding(db).await? else {
                    return Ok(Realized::Unknown);
                };
                let per_unit = match basis.stored_avg_cost() {
                    Some(money) => money,
                    None => match self.preloaded_avg_cost {
                        Some(Some(money)) => money,
                        Some(None) => return Ok(Realized::Unknown),
                        None => match basis.avg_cost_before(db, self.entry.id).await? {
                            Some(money) => money,
                            None => return Ok(Realized::Unknown),
                        },
                    },
                };
                (per_unit.amount() * units, basis.row.currency.clone())
            }
        };

        let trade_currency = self.trade_currency();
        let gross = price * units - self.trade.fee;
        let Some(proceeds) = self
            .convert(db, gross, &trade_currency, &cost_currency)
            .await?
        else {
            return Ok(Realized::Unconvertible);
        };
        Ok(Realized::Gain(Trend::new(
            Money::new(proceeds, &cost_currency),
            Money::new(cost, &cost_currency),
        )))
    }

    /// The amount in `to` on the sale's date. A trade's own rate applies to the account's currency;
    /// otherwise a preloaded rate is used for its key, and the stored rates answer the rest.
    async fn convert(
        &self,
        db: &Db,
        amount: Decimal,
        from: &str,
        to: &str,
    ) -> sqlx::Result<Option<Decimal>> {
        if from == to {
            return Ok(Some(amount));
        }
        if to == self.account_currency
            && let Some(rate) = trade_exchange_rate(&self.trade)
        {
            return Ok((rate > Decimal::ZERO).then(|| amount * rate));
        }
        let key = (from.to_string(), to.to_string(), self.sale_date());
        if let Some(rate) = self
            .preloaded_exchange_rates
            .as_ref()
            .and_then(|rates| rates.get(&key))
        {
            return Ok((*rate > Decimal::ZERO).then(|| amount * rate));
        }
        // A rate is this day's or none: a neighbouring day's rate is not the sale's, so the stored
        // rate is read for the exact date, in either direction.
        let date = self.sale_date();
        let direct: Option<Decimal> = sqlx::query_scalar(
            "SELECT rate FROM exchange_rates WHERE from_currency = $1 AND to_currency = $2 \
               AND date = $3 AND rate > 0",
        )
        .bind(from)
        .bind(to)
        .bind(date)
        .fetch_optional(db)
        .await?;
        if let Some(rate) = direct {
            return Ok(Some(amount * rate));
        }
        let inverse: Option<Decimal> = sqlx::query_scalar(
            "SELECT rate FROM exchange_rates WHERE from_currency = $2 AND to_currency = $1 \
               AND date = $3 AND rate > 0",
        )
        .bind(from)
        .bind(to)
        .bind(date)
        .fetch_optional(db)
        .await?;
        Ok(inverse.map(|rate| amount / rate))
    }

    /// `Trade#unrealized_gain_loss`: a purchase's quote against its price plus its fee. The quote is
    /// the security's current price, passed in by the caller, in its own currency; it is converted
    /// to the trade's at `today`. None when no rate converts it.
    pub async fn unrealized_gain_loss(
        &self,
        db: &Db,
        quote: Option<Money>,
        today: NaiveDate,
    ) -> sqlx::Result<Option<Trend>> {
        let Some(qty) = self.trade.qty.filter(|qty| *qty > Decimal::ZERO) else {
            return Ok(None);
        };
        let (Some(quote), Some(price)) = (quote, self.trade.price) else {
            return Ok(None);
        };
        let trade_currency = self.trade_currency();
        let quote_currency = quote.currency().iso_code.to_string();
        let quote_in_trade = if quote_currency == trade_currency {
            quote.amount()
        } else {
            let rates = RateBook::load(db, &[quote_currency], &trade_currency).await?;
            match rates.exchange(quote, &trade_currency, today, None) {
                Ok(converted) => converted.amount(),
                Err(_) => return Ok(None),
            }
        };
        let previous = price * qty + self.trade.fee;
        Ok(Some(Trend::new(
            Money::new(quote_in_trade * qty, &trade_currency),
            Money::new(previous, &trade_currency),
        )))
    }

    /// `Trade#lot_choices`: the acquisitions a fifo sale may name. An acquisition of the same
    /// security in the account, entered on or before the sale, and not a lot an earlier sale
    /// emptied. The sale's stored choice always stays offered.
    pub async fn lot_choices(&self, db: &Db) -> sqlx::Result<Vec<Uuid>> {
        if !self.fifo || !self.is_disposal() {
            return Ok(Vec::new());
        }
        let sale_date = self.sale_date();
        let sale_created = self.sale_created_at();
        let rows: Vec<(Uuid, NaiveDate, NaiveDateTime)> = sqlx::query_as(
            "SELECT e.id, e.date, e.created_at FROM entries e \
             JOIN trades t ON t.id = e.entryable_id \
             WHERE e.account_id = $1 AND e.entryable_type = 'Trade' AND t.security_id = $2 \
               AND t.qty > 0 \
             ORDER BY e.date, e.created_at, e.id",
        )
        .bind(self.entry.account_id)
        .bind(self.trade.security_id)
        .fetch_all(db)
        .await?;
        let emptied = self.emptied_before_sale(db).await?;
        let stored = self.trade.lot_source_entry_id;
        Ok(rows
            .into_iter()
            .filter(|(id, date, created)| {
                Some(*id) == stored
                    || ((*date < sale_date || (*date == sale_date && *created <= sale_created))
                        && !emptied.contains(id))
            })
            .map(|(id, _, _)| id)
            .collect())
    }

    /// The acquisitions whose lots are empty, where every consumption of the position (a disposal
    /// of the lot, or a transfer out of the security in the account) is strictly before this sale.
    /// A transfer out records no lot, so the lots it emptied are judged by its date.
    async fn emptied_before_sale(&self, db: &Db) -> sqlx::Result<HashSet<Uuid>> {
        let rows: Vec<(Uuid,)> = sqlx::query_as(
            "SELECT l.source_entry_id FROM holding_lots l \
             WHERE l.account_id = $1 AND l.security_id = $2 AND l.source_entry_id IS NOT NULL \
               AND l.qty <= 0 \
               AND (EXISTS (SELECT 1 FROM holding_lot_disposals d WHERE d.lot_source_entry_id = l.source_entry_id) \
                 OR EXISTS (SELECT 1 FROM entries te JOIN trades tt ON tt.id = te.entryable_id \
                   WHERE te.account_id = $1 AND tt.security_id = $2 AND tt.qty < 0 \
                     AND tt.investment_activity_label = 'Transfer' \
                     AND (te.date < $3 OR (te.date = $3 AND te.created_at < $4)))) \
               AND NOT EXISTS ( \
                 SELECT 1 FROM holding_lot_disposals d JOIN entries se ON se.id = d.sale_entry_id \
                 WHERE d.lot_source_entry_id = l.source_entry_id \
                   AND NOT (se.date < $3 OR (se.date = $3 AND se.created_at < $4))) \
               AND NOT EXISTS ( \
                 SELECT 1 FROM entries te JOIN trades tt ON tt.id = te.entryable_id \
                 WHERE te.account_id = $1 AND tt.security_id = $2 AND tt.qty < 0 \
                   AND tt.investment_activity_label = 'Transfer' \
                   AND NOT (te.date < $3 OR (te.date = $3 AND te.created_at < $4)))",
        )
        .bind(self.entry.account_id)
        .bind(self.trade.security_id)
        .bind(self.sale_date())
        .bind(self.sale_created_at())
        .fetch_all(db)
        .await?;
        Ok(rows.into_iter().map(|(id,)| id).collect())
    }
}

/// `Trade.preload_basis_holdings`: one query for the holdings every disposal in the set may be
/// priced from, and the average cost of each basis that has no stored one.
pub async fn preload_basis_holdings(db: &Db, trades: &mut [TradeRecord]) -> sqlx::Result<()> {
    let disposals: Vec<usize> = trades
        .iter()
        .enumerate()
        .filter(|(_, trade)| trade.is_disposal())
        .map(|(index, _)| index)
        .collect();
    if disposals.is_empty() {
        return Ok(());
    }
    let account_ids: Vec<Uuid> = disposals
        .iter()
        .map(|i| trades[*i].entry.account_id)
        .collect();
    let security_ids: Vec<Uuid> = disposals
        .iter()
        .map(|i| trades[*i].trade.security_id)
        .collect();
    let latest = disposals
        .iter()
        .map(|i| trades[*i].sale_date())
        .max()
        .unwrap_or_default();
    let rows: Vec<HoldingRow> = sqlx::query_as(
        "SELECT * FROM holdings WHERE account_id = ANY($1) AND security_id = ANY($2) AND date <= $3",
    )
    .bind(&account_ids)
    .bind(&security_ids)
    .bind(latest)
    .fetch_all(db)
    .await?;
    let holdings: Vec<Holding> = rows.into_iter().map(Holding::from_row).collect();

    for index in disposals {
        let trade = &mut trades[index];
        let account = trade.entry.account_id;
        let own: Vec<Holding> = holdings
            .iter()
            .filter(|holding| holding.row.account_id == account)
            .cloned()
            .collect();
        trade.preloaded_holdings = Some(own);
        trade.preloaded_avg_cost = None;
        if let Some(basis) = trade.basis_holding(db).await?
            && basis.stored_avg_cost().is_none()
        {
            let average = basis.avg_cost_before(db, trade.entry.id).await?;
            trade.preloaded_avg_cost = Some(average);
        }
    }
    Ok(())
}

/// `Trade.preload_exchange_rates`: the rates every disposal's proceeds need on its date, in one
/// query. Each disposal's basis currency is the one its preloaded basis holding is carried in.
pub async fn preload_exchange_rates(db: &Db, trades: &mut [TradeRecord]) -> sqlx::Result<()> {
    let mut keys: Vec<(String, String, NaiveDate)> = Vec::new();
    for trade in trades.iter() {
        if !trade.is_disposal() {
            continue;
        }
        let Some(holdings) = &trade.preloaded_holdings else {
            continue;
        };
        let Some(basis) = trade.pick_basis(holdings) else {
            continue;
        };
        let from = trade.trade_currency();
        let to = basis.row.currency.clone();
        if from != to {
            let key = (from, to, trade.sale_date());
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
    }
    if keys.is_empty() {
        return Ok(());
    }
    let from: Vec<String> = keys.iter().map(|k| k.0.clone()).collect();
    let to: Vec<String> = keys.iter().map(|k| k.1.clone()).collect();
    let dates: Vec<NaiveDate> = keys.iter().map(|k| k.2).collect();
    let rows: Vec<(String, String, NaiveDate, Decimal)> = sqlx::query_as(
        "SELECT r.from_currency, r.to_currency, r.date, r.rate FROM exchange_rates r \
         JOIN unnest($1::text[], $2::text[], $3::date[]) AS k(from_c, to_c, day) \
           ON r.from_currency = k.from_c AND r.to_currency = k.to_c AND r.date = k.day \
         WHERE r.rate > 0",
    )
    .bind(&from)
    .bind(&to)
    .bind(&dates)
    .fetch_all(db)
    .await?;
    let mut rates: HashMap<(String, String, NaiveDate), Decimal> = rows
        .into_iter()
        .map(|(from, to, date, rate)| ((from, to, date), rate))
        .collect();
    // A key looked for and not found is an answer too: a zero rate reads as absent, so the sale
    // costs no lookup of its own. A key the preload never asked about still takes its lookup.
    for key in keys {
        rates.entry(key).or_insert(Decimal::ZERO);
    }
    for trade in trades.iter_mut() {
        trade.preloaded_exchange_rates = Some(rates.clone());
    }
    Ok(())
}

/// What `update` may change on a trade. None leaves the field as it is.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TradeChanges {
    pub qty: Option<Decimal>,
    pub price: Option<Decimal>,
    /// `Some(None)` clears the named lot.
    pub lot_source_entry_id: Option<Option<Uuid>>,
}

impl TradeChanges {
    /// A change that only names a lot (`Some` names it, `None` clears it).
    pub fn lot(lot: Option<Uuid>) -> TradeChanges {
        TradeChanges {
            lot_source_entry_id: Some(lot),
            ..TradeChanges::default()
        }
    }
}

/// Why a trade update was refused.
#[derive(Debug, thiserror::Error)]
pub enum TradeError {
    /// `lot_source_entry must be a lot choice`.
    #[error("lot source entry must be a lot choice")]
    LotSourceEntryInvalid,
    #[error(transparent)]
    Db(#[from] sqlx::Error),
}

/// `Trade#update!`: applies the changes and checks the lot the sale names. A stored lot on a trade
/// that no longer sells from one is dropped, and a newly named lot must be one of the choices.
pub async fn update(db: &Db, entry_id: Uuid, changes: TradeChanges) -> Result<(), TradeError> {
    let record = TradeRecord::find(db, entry_id).await?;
    let mut next = record.clone();
    if let Some(qty) = changes.qty {
        next.trade.qty = Some(qty);
    }
    if let Some(price) = changes.price {
        next.trade.price = Some(price);
    }
    let lot_changed = changes
        .lot_source_entry_id
        .is_some_and(|lot| lot != record.trade.lot_source_entry_id);
    if let Some(lot) = changes.lot_source_entry_id {
        next.trade.lot_source_entry_id = lot;
    }
    match next.trade.lot_source_entry_id {
        Some(lot) if lot_changed => {
            // The stored lot is judged as it is in the database, as Sure's validation does.
            if !record.lot_choices(db).await?.contains(&lot) {
                return Err(TradeError::LotSourceEntryInvalid);
            }
        }
        Some(_) if !next.is_disposal() => next.trade.lot_source_entry_id = None,
        _ => {}
    }
    sqlx::query(
        "UPDATE trades SET qty = $2, price = $3, lot_source_entry_id = $4, updated_at = now() \
         WHERE id = $1",
    )
    .bind(record.trade.id)
    .bind(next.trade.qty)
    .bind(next.trade.price)
    .bind(next.trade.lot_source_entry_id)
    .execute(db)
    .await?;
    Ok(())
}
