//! `Holding::PortfolioCache`: the trades, prices and splits the holding calculators read for one
//! account, loaded once. `load` runs the queries; `from_parts` builds the price table from them
//! without a database; every getter is a plain method over the loaded data.
//!
//! Sure's `Date.current` is the `today` argument everywhere.

use std::collections::{HashMap, HashSet};

use chrono::{Duration, NaiveDate};
use kernel::db::Db;
use kernel::fx::NEAREST_RATE_LOOKBACK_DAYS;
use kernel::models::{Entry, Holding, Security, SecurityPrice, SecuritySplit, Trade};
use kernel::money::{ExchangeError, Money};
use rust_decimal::Decimal;
use sqlx::PgConnection;
use uuid::Uuid;

use super::holding_data::{Ratio, scale, unscale};
use super::trade_helpers::internal_movement;

const ZERO: Decimal = Decimal::ZERO;

/// The account fields the cache reads: `Account#start_date`, the currency and the cost-basis method.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountCtx {
    pub id: Uuid,
    pub family_id: Uuid,
    pub currency: String,
    /// The day before the account's earliest entry, or before `today` when it has none.
    pub start_date: NaiveDate,
    pub cost_basis_method: String,
}

impl AccountCtx {
    pub async fn load(db: &Db, account_id: Uuid, today: NaiveDate) -> sqlx::Result<AccountCtx> {
        Self::load_in(&mut *db.acquire().await?, account_id, today).await
    }

    /// [`AccountCtx::load`] on the caller's connection, inside its transaction.
    pub async fn load_in(
        conn: &mut PgConnection,
        account_id: Uuid,
        today: NaiveDate,
    ) -> sqlx::Result<AccountCtx> {
        let (id, family_id, currency, cost_basis_method, first_entry_date): (
            Uuid,
            Uuid,
            Option<String>,
            String,
            Option<NaiveDate>,
        ) = sqlx::query_as(
            "SELECT a.id, a.family_id, a.currency, a.cost_basis_method::text, \
                    (SELECT MIN(e.date) FROM entries e WHERE e.account_id = a.id) \
             FROM accounts a WHERE a.id = $1",
        )
        .bind(account_id)
        .fetch_one(conn)
        .await?;
        let currency =
            currency.ok_or_else(|| sqlx::Error::Decode("account without a currency".into()))?;
        Ok(AccountCtx {
            id,
            family_id,
            currency,
            start_date: first_entry_date.unwrap_or(today) - Duration::days(1),
            cost_basis_method,
        })
    }
}

/// The stored exchange rates a synchronous conversion needs, into one target currency.
#[derive(Debug, Clone, Default)]
pub struct RateBook {
    /// `from` currency, then the date of each stored positive rate.
    rates: HashMap<String, HashMap<String, std::collections::BTreeMap<NaiveDate, Decimal>>>,
}

impl RateBook {
    /// Every stored positive rate from `currencies` into `to`. Loads all dates, since a conversion
    /// can ask for any day of the account's history.
    pub async fn load(db: &Db, currencies: &[String], to: &str) -> sqlx::Result<RateBook> {
        Self::load_in(&mut *db.acquire().await?, currencies, to).await
    }

    /// [`RateBook::load`] on the caller's connection, inside its transaction.
    pub async fn load_in(
        conn: &mut PgConnection,
        currencies: &[String],
        to: &str,
    ) -> sqlx::Result<RateBook> {
        if currencies.is_empty() {
            return Ok(RateBook::default());
        }
        let rows: Vec<(String, String, NaiveDate, Decimal)> = sqlx::query_as(
            "SELECT from_currency, to_currency, date, rate FROM exchange_rates \
             WHERE from_currency = ANY($1) AND to_currency = $2 AND rate > 0",
        )
        .bind(currencies)
        .bind(to)
        .fetch_all(conn)
        .await?;
        let mut book = RateBook::default();
        for (from, target, date, rate) in rows {
            book.rates
                .entry(from)
                .or_default()
                .entry(target)
                .or_default()
                .insert(date, rate);
        }
        Ok(book)
    }

    /// `kernel::fx::find_rate`'s rule, from the loaded rows: the day's rate, else the nearest
    /// earlier one within [`NEAREST_RATE_LOOKBACK_DAYS`].
    pub fn rate(&self, from: &str, to: &str, date: NaiveDate) -> Option<Decimal> {
        let by_date = self.rates.get(from)?.get(to)?;
        let earliest = date - Duration::days(NEAREST_RATE_LOOKBACK_DAYS);
        by_date
            .range(earliest..=date)
            .next_back()
            .map(|(_, rate)| *rate)
    }

    /// `Money#exchange_to` over the loaded rates: at `custom_rate` when given, else at the stored
    /// rate. Same currency returns the amount unchanged.
    pub fn exchange(
        &self,
        money: Money,
        to: &str,
        date: NaiveDate,
        custom_rate: Option<Decimal>,
    ) -> Result<Money, ExchangeError> {
        let rate = custom_rate.or_else(|| self.rate(&money.currency().iso_code, to, date));
        money.exchange_with(to, rate, date)
    }
}

/// A price in a currency on a date: `Security::Price` as the cache hands it out.
#[derive(Debug, Clone, PartialEq)]
pub struct PriceQuote {
    pub security_id: Uuid,
    pub date: NaiveDate,
    pub price: Decimal,
    pub currency: String,
}

/// `Holding::PortfolioCache::SecurityNotFound`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error(
    "Security id={security_id} not found in portfolio cache for account {account_id}.  This should not happen unless securities were preloaded incorrectly."
)]
pub struct SecurityNotFound {
    pub security_id: Uuid,
    pub account_id: Uuid,
}

/// A trade entry with its trade, the unit the cache orders and groups.
#[derive(Debug, Clone, PartialEq)]
pub struct EntryTrade {
    pub entry: Entry,
    pub trade: Trade,
    pub date: NaiveDate,
}

/// A price with the priority it ranks at on its day (lower wins) and the source it came from.
#[derive(Debug, Clone, PartialEq)]
struct Ranked {
    price: PriceQuote,
    priority: u8,
    source: &'static str,
    /// A calculated row priced 1:1 for want of a rate, which its price carries over.
    at_parity: bool,
}

#[derive(Debug, Clone)]
struct CachedSecurity {
    security: Security,
    prices_by_date: HashMap<NaiveDate, Ranked>,
    prices_by_date_and_source: HashMap<(NaiveDate, &'static str), Ranked>,
    barrier_dates: HashSet<NaiveDate>,
    priced_trade_on_barrier: HashMap<NaiveDate, Ranked>,
    calculated_holding_dates: HashSet<NaiveDate>,
    passed_over_holdings: Vec<Holding>,
    carried_dates: HashSet<NaiveDate>,
}

/// What `load` reads, handed to [`PortfolioCache::from_parts`].
#[derive(Debug, Clone)]
pub struct CacheParts {
    pub account: AccountCtx,
    pub today: NaiveDate,
    pub use_holdings: bool,
    /// Every trade of the account, oldest first (`Entry.chronological`).
    pub trades: Vec<EntryTrade>,
    pub securities: Vec<Security>,
    /// Prices of the securities, within the account's history up to today.
    pub db_prices: Vec<SecurityPrice>,
    /// The account's holdings, oldest first. Only read when `use_holdings`.
    pub holdings: Vec<Holding>,
    /// Every split of the securities, oldest ex-date first, whatever the date.
    pub splits: Vec<SecuritySplit>,
    /// The latest stored price before the account's history, per security.
    pub earlier_prices: Vec<SecurityPrice>,
    pub rates: RateBook,
}

/// Holding::PortfolioCache.
#[derive(Debug, Clone)]
pub struct PortfolioCache {
    account: AccountCtx,
    today: NaiveDate,
    rates: RateBook,
    security_order: Vec<Uuid>,
    securities: HashMap<Uuid, CachedSecurity>,
    /// Replay order: a day's trades with the same date and created_at replay purchases first.
    trades: Vec<EntryTrade>,
    trades_by_date: HashMap<NaiveDate, Vec<usize>>,
    all_splits: Vec<SecuritySplit>,
    history_splits: Vec<SecuritySplit>,
    split_ratios: HashMap<(Uuid, NaiveDate), Ratio>,
}

/// The splits of the cache, read by ex-date and security.
struct SplitIndex<'a> {
    all: &'a [SecuritySplit],
}

impl SplitIndex<'_> {
    /// Product of the ratios of the splits of `security_id` that go ex after `from`, up to and
    /// including `to`. One when `from` is not before `to`.
    fn factor(&self, security_id: Uuid, from: NaiveDate, to: NaiveDate) -> Ratio {
        if from >= to {
            return Ratio::ONE;
        }
        self.all
            .iter()
            .filter(|s| s.security_id == security_id && s.ex_date > from && s.ex_date <= to)
            .fold(Ratio::ONE, |factor, s| factor * ratio_of(s))
    }

    fn recorded_on(&self, security_id: Uuid, date: NaiveDate) -> bool {
        self.all
            .iter()
            .any(|s| s.security_id == security_id && s.ex_date == date)
    }
}

fn ratio_of(split: &SecuritySplit) -> Ratio {
    Ratio::new(i64::from(split.numerator), i64::from(split.denominator))
        .expect("security_splits terms are positive")
}

fn is_positive(price: Option<Decimal>) -> bool {
    price.is_some_and(|p| p > ZERO)
}

fn is_sell(trade: &EntryTrade) -> bool {
    trade.trade.qty.is_some_and(|q| q < ZERO)
}

fn trade_currency(trade: &EntryTrade) -> String {
    trade.trade.currency.clone().unwrap_or_default()
}

/// Labels a trade at no price can carry and still be unpriced shares: a movement the holding
/// adds or moves units by, which nobody observed to be worth nothing.
fn unpriced_share_label(label: Option<&str>) -> bool {
    internal_movement(label)
        || matches!(
            label,
            Some(
                "Buy"
                    | "Dividend"
                    | "Reinvestment"
                    | "Interest"
                    | "Fee"
                    | "Contribution"
                    | "Withdrawal"
            )
        )
}

/// Labels a trade at no price can carry when it is a split booked as a trade.
fn split_like_label(label: Option<&str>) -> bool {
    matches!(label, None | Some("Other"))
}

fn is_unpriced(trade: &EntryTrade) -> bool {
    !is_positive(trade.trade.price)
        && unpriced_share_label(trade.trade.investment_activity_label.as_deref())
}

/// The `source` value a price is ranked under, or None for a source nothing stores.
fn source_key(source: &str) -> Option<&'static str> {
    match source {
        "db" => Some("db"),
        "trade" => Some("trade"),
        "holding" => Some("holding"),
        _ => None,
    }
}

fn keep_lowest<K: std::hash::Hash + Eq>(map: &mut HashMap<K, Ranked>, key: K, ranked: &Ranked) {
    match map.get(&key) {
        Some(existing) if existing.priority <= ranked.priority => {}
        _ => {
            map.insert(key, ranked.clone());
        }
    }
}

impl PortfolioCache {
    /// Loads everything the cache reads for `account`. `security_ids` limits the securities
    /// priced (the trades' and, when `use_holdings`, the holdings' that are in the list).
    pub async fn load(
        db: &Db,
        account: &AccountCtx,
        use_holdings: bool,
        security_ids: Option<&[Uuid]>,
        today: NaiveDate,
    ) -> sqlx::Result<PortfolioCache> {
        let mut conn = db.acquire().await?;
        Self::load_in(&mut conn, account, use_holdings, security_ids, today).await
    }

    /// [`PortfolioCache::load`] on the caller's connection, inside its transaction, so it reads
    /// what the transaction has written and takes no second pool connection.
    pub async fn load_in(
        conn: &mut PgConnection,
        account: &AccountCtx,
        use_holdings: bool,
        security_ids: Option<&[Uuid]>,
        today: NaiveDate,
    ) -> sqlx::Result<PortfolioCache> {
        let trades = load_trades(conn, account.id).await?;
        let holdings = if use_holdings {
            load_holdings(conn, account.id).await?
        } else {
            Vec::new()
        };

        let mut ids: Vec<Uuid> = Vec::new();
        for trade in &trades {
            push_unique(&mut ids, trade.trade.security_id);
        }
        for holding in &holdings {
            push_unique(&mut ids, holding.security_id);
        }
        if let Some(wanted) = security_ids {
            ids.retain(|id| wanted.contains(id));
        }

        let securities = load_securities(conn, &ids).await?;
        let db_prices = load_prices(conn, &ids, account.start_date, today).await?;
        let splits = load_splits(conn, &ids).await?;

        let mut unpriced_ids: Vec<Uuid> = Vec::new();
        for trade in trades
            .iter()
            .filter(|t| t.trade.qty.unwrap_or(ZERO) != ZERO && is_unpriced(t))
        {
            let id = trade.trade.security_id;
            if ids.contains(&id) {
                push_unique(&mut unpriced_ids, id);
            }
        }
        let earlier_prices = load_earlier_prices(conn, &unpriced_ids, account.start_date).await?;

        let mut currencies: Vec<String> = trades.iter().map(trade_currency).collect();
        currencies.extend(db_prices.iter().map(|p| p.currency.clone()));
        currencies.extend(holdings.iter().map(|h| h.currency.clone()));
        currencies.sort();
        currencies.dedup();
        let rates = RateBook::load_in(conn, &currencies, &account.currency).await?;

        Ok(PortfolioCache::from_parts(CacheParts {
            account: account.clone(),
            today,
            use_holdings,
            trades,
            securities,
            db_prices,
            holdings,
            splits,
            earlier_prices,
            rates,
        }))
    }

    /// Builds the cache from loaded rows, without a database.
    pub fn from_parts(parts: CacheParts) -> PortfolioCache {
        let CacheParts {
            account,
            today,
            use_holdings,
            trades: chronological,
            securities,
            db_prices,
            holdings,
            splits,
            earlier_prices,
            rates,
        } = parts;

        let mut replay = chronological.clone();
        replay.sort_by_key(|t: &EntryTrade| (t.date, t.entry.created_at, u8::from(is_sell(t))));
        let mut trades_by_date: HashMap<NaiveDate, Vec<usize>> = HashMap::new();
        for (index, trade) in replay.iter().enumerate() {
            trades_by_date.entry(trade.date).or_default().push(index);
        }

        let all_splits = splits;
        let index = SplitIndex { all: &all_splits };
        let start = account.start_date;
        let history_splits: Vec<SecuritySplit> = all_splits
            .iter()
            .filter(|s| s.ex_date >= start && s.ex_date <= today)
            .cloned()
            .collect();
        let split_ratios = history_splits
            .iter()
            .map(|s| ((s.security_id, s.ex_date), ratio_of(s)))
            .collect();

        let mut trades_by_security: HashMap<Uuid, Vec<&EntryTrade>> = HashMap::new();
        for trade in &chronological {
            trades_by_security
                .entry(trade.trade.security_id)
                .or_default()
                .push(trade);
        }
        let mut holdings_by_security: HashMap<Uuid, Vec<&Holding>> = HashMap::new();
        if use_holdings {
            for holding in &holdings {
                holdings_by_security
                    .entry(holding.security_id)
                    .or_default()
                    .push(holding);
            }
        }
        let mut prices_by_security: HashMap<Uuid, Vec<&SecurityPrice>> = HashMap::new();
        for price in &db_prices {
            if let Some(id) = price.security_id {
                prices_by_security.entry(id).or_default().push(price);
            }
        }

        let mut cache: HashMap<Uuid, CachedSecurity> = HashMap::new();
        let mut security_order = Vec::new();
        let mut unpriced_by_security: Vec<(Uuid, Vec<&EntryTrade>)> = Vec::new();

        for security in &securities {
            let id = security.id;
            let db_ranked: Vec<Ranked> = prices_by_security
                .get(&id)
                .map(|prices| {
                    prices
                        .iter()
                        .map(|p| Ranked {
                            price: PriceQuote {
                                security_id: id,
                                date: p.date,
                                price: p.price,
                                currency: p.currency.clone(),
                            },
                            priority: 1,
                            source: "db",
                            at_parity: false,
                        })
                        .collect()
                })
                .unwrap_or_default();

            let here: Vec<&EntryTrade> = trades_by_security
                .get(&id)
                .map(|list| {
                    list.iter()
                        .copied()
                        .filter(|t| t.trade.qty.unwrap_or(ZERO) != ZERO)
                        .collect()
                })
                .unwrap_or_default();
            let (unpriced, priced): (Vec<&EntryTrade>, Vec<&EntryTrade>) =
                here.into_iter().partition(|t| is_unpriced(t));
            if !unpriced.is_empty() {
                unpriced_by_security.push((id, unpriced.clone()));
            }
            let unpriced_dates: HashSet<NaiveDate> = unpriced.iter().map(|t| t.date).collect();

            let barrier_dates: HashSet<NaiveDate> = priced
                .iter()
                .filter(|t| {
                    !is_positive(t.trade.price)
                        && split_like_label(t.trade.investment_activity_label.as_deref())
                })
                .map(|t| t.date)
                .collect();

            let trade_prices: Vec<Ranked> = priced
                .iter()
                .map(|t| Ranked {
                    price: PriceQuote {
                        security_id: id,
                        date: t.date,
                        price: t.trade.price.unwrap_or(ZERO),
                        currency: trade_currency(t),
                    },
                    priority: 2,
                    source: "trade",
                    at_parity: false,
                })
                .collect();

            let mut priced_trade_on_barrier: HashMap<NaiveDate, Ranked> = HashMap::new();
            for ranked in &trade_prices {
                if barrier_dates.contains(&ranked.price.date)
                    && ranked.price.price > ZERO
                    && !priced_trade_on_barrier.contains_key(&ranked.price.date)
                {
                    priced_trade_on_barrier.insert(ranked.price.date, ranked.clone());
                }
            }

            // Provider rows first, so a provider snapshot wins a day it shares with a calculated
            // row where both rank the same. A provider row with no units marks a closed position.
            let mut security_holdings: Vec<&Holding> = holdings_by_security
                .get(&id)
                .map(|list| {
                    list.iter()
                        .copied()
                        .filter(|h| !(h.account_provider_id.is_some() && h.qty.is_zero()))
                        .collect()
                })
                .unwrap_or_default();
            security_holdings.sort_by_key(|h| u8::from(h.account_provider_id.is_none()));

            let calculated: HashSet<NaiveDate> = security_holdings
                .iter()
                .filter(|h| h.account_provider_id.is_none())
                .map(|h| h.date)
                .collect();
            let provider_dates: HashSet<NaiveDate> = security_holdings
                .iter()
                .filter(|h| h.account_provider_id.is_some())
                .map(|h| h.date)
                .collect();
            let calculated_holding_dates: HashSet<NaiveDate> =
                calculated.difference(&provider_dates).copied().collect();

            let carried_dates: HashSet<NaiveDate> = match unpriced_dates.iter().min() {
                Some(first_unpriced) => security_holdings
                    .iter()
                    .filter(|h| h.account_provider_id.is_none() && h.date > *first_unpriced)
                    .map(|h| h.date)
                    .collect(),
                None => HashSet::new(),
            };

            let passed_over = |h: &Holding| {
                h.account_provider_id.is_none()
                    && (!(h.price > ZERO)
                        || unpriced_dates.contains(&h.date)
                        || carried_dates.contains(&h.date))
            };
            let passed_over_holdings: Vec<Holding> = security_holdings
                .iter()
                .filter(|h| passed_over(h))
                .map(|h| (*h).clone())
                .collect();

            let holding_prices: Vec<Ranked> = if use_holdings {
                security_holdings
                    .iter()
                    .filter(|h| !passed_over(h))
                    .map(|h| Ranked {
                        price: PriceQuote {
                            security_id: id,
                            date: h.date,
                            price: h.price,
                            currency: h.currency.clone(),
                        },
                        priority: 3,
                        source: "holding",
                        at_parity: h.price_at_parity,
                    })
                    .collect()
            } else {
                Vec::new()
            };

            let mut prices_by_date: HashMap<NaiveDate, Ranked> = HashMap::new();
            let mut prices_by_date_and_source: HashMap<(NaiveDate, &'static str), Ranked> =
                HashMap::new();
            for ranked in db_ranked
                .iter()
                .chain(trade_prices.iter())
                .chain(holding_prices.iter())
            {
                keep_lowest(&mut prices_by_date, ranked.price.date, ranked);
                keep_lowest(
                    &mut prices_by_date_and_source,
                    (ranked.price.date, ranked.source),
                    ranked,
                );
            }

            security_order.push(id);
            cache.insert(
                id,
                CachedSecurity {
                    security: security.clone(),
                    prices_by_date,
                    prices_by_date_and_source,
                    barrier_dates,
                    priced_trade_on_barrier,
                    calculated_holding_dates,
                    passed_over_holdings,
                    carried_dates,
                },
            );
        }

        let mut earlier: HashMap<Uuid, PriceQuote> = HashMap::new();
        for price in &earlier_prices {
            if let Some(id) = price.security_id {
                earlier.insert(
                    id,
                    PriceQuote {
                        security_id: id,
                        date: price.date,
                        price: price.price,
                        currency: price.currency.clone(),
                    },
                );
            }
        }
        for (id, unpriced) in &unpriced_by_security {
            if let Some(cached) = cache.get_mut(id) {
                price_unpriced_trade_days(cached, *id, unpriced, earlier.get(id), &index);
            }
        }
        for id in &security_order {
            if let Some(cached) = cache.get_mut(id) {
                reprice_holding_source(cached, *id, &index);
            }
        }

        PortfolioCache {
            account,
            today,
            rates,
            security_order,
            securities: cache,
            trades: replay,
            trades_by_date,
            all_splits: all_splits.clone(),
            history_splits,
            split_ratios,
        }
    }

    /// Trades on `date` in replay order, or every trade when `date` is None.
    pub fn get_trades(&self, date: Option<NaiveDate>) -> Vec<&EntryTrade> {
        match date {
            None => self.trades.iter().collect(),
            Some(date) => self
                .trades_by_date
                .get(&date)
                .map(|indexes| indexes.iter().map(|&i| &self.trades[i]).collect())
                .unwrap_or_default(),
        }
    }

    /// The price of `security_id` on `date`, in the account's currency, from the source given or
    /// the best-ranked one. None when the day has none.
    pub fn get_price(
        &self,
        security_id: Uuid,
        date: NaiveDate,
        source: Option<&str>,
    ) -> Result<Option<PriceQuote>, SecurityNotFound> {
        let cached = self.securities.get(&security_id).ok_or(SecurityNotFound {
            security_id,
            account_id: self.account.id,
        })?;
        let ranked = match source.filter(|s| !s.is_empty()) {
            Some(source) => match source_key(source) {
                Some(key) => cached.prices_by_date_and_source.get(&(date, key)),
                None => None,
            },
            None => cached.prices_by_date.get(&date),
        };
        let Some(ranked) = ranked else {
            return Ok(None);
        };
        let quote = &ranked.price;
        let money = Money::new(quote.price, &quote.currency);
        // A price that cannot be converted keeps its own amount, as Sure does on a
        // Money::ConversionError.
        let converted = match self
            .rates
            .exchange(money, &self.account.currency, date, None)
        {
            Ok(money) => money.amount(),
            Err(_) => quote.price,
        };
        Ok(Some(PriceQuote {
            security_id,
            date: quote.date,
            price: converted,
            currency: self.account.currency.clone(),
        }))
    }

    /// True when [`PortfolioCache::get_price`] returns this price unconverted, at 1:1, for want
    /// of a rate. The price it returns is in the account's currency either way, so this is the
    /// only place that knows: a calculated row priced at parity carries its mark over, and a
    /// price that no rate converts is at parity too. False when the day has no price.
    pub fn price_at_parity(
        &self,
        security_id: Uuid,
        date: NaiveDate,
        source: Option<&str>,
    ) -> bool {
        let Some(cached) = self.securities.get(&security_id) else {
            return false;
        };
        let ranked = match source.filter(|s| !s.is_empty()) {
            Some(source) => source_key(source)
                .and_then(|key| cached.prices_by_date_and_source.get(&(date, key))),
            None => cached.prices_by_date.get(&date),
        };
        let Some(ranked) = ranked else {
            return false;
        };
        let money = Money::new(ranked.price.price, &ranked.price.currency);
        match self
            .rates
            .exchange(money, &self.account.currency, date, None)
        {
            Ok(_) => ranked.at_parity,
            Err(_) => true,
        }
    }

    /// The stored rates the cache converts with, for the trade helpers' conversions.
    pub fn rates(&self) -> &RateBook {
        &self.rates
    }

    /// The securities the cache prices, in load order.
    pub fn get_securities(&self) -> Vec<&Security> {
        self.security_order
            .iter()
            .filter_map(|id| self.securities.get(id).map(|c| &c.security))
            .collect()
    }

    /// The ratio of the split `security_id` goes ex on `date`, or None when it has none.
    pub fn get_split_ratio(&self, security_id: Uuid, date: NaiveDate) -> Option<Ratio> {
        self.split_ratios.get(&(security_id, date)).copied()
    }

    /// Every split within the account's history, oldest first.
    pub fn get_splits(&self) -> &[SecuritySplit] {
        &self.history_splits
    }

    /// How many shares one share held at the close of `from` has become by the close of `to`.
    /// Reads every split up to today, however early, so a snapshot older than the account's
    /// start is carried forward across the splits it missed. One when there are none, or when
    /// either bound is missing.
    pub fn split_factor_between(
        &self,
        security_id: Uuid,
        from: Option<NaiveDate>,
        to: Option<NaiveDate>,
    ) -> Ratio {
        let (Some(from), Some(to)) = (from, to) else {
            return Ratio::ONE;
        };
        if from >= to {
            return Ratio::ONE;
        }
        self.all_splits
            .iter()
            .filter(|s| {
                s.security_id == security_id
                    && s.ex_date <= self.today
                    && s.ex_date > from
                    && s.ex_date <= to
            })
            .fold(Ratio::ONE, |factor, s| factor * ratio_of(s))
    }
}

/// `unpriced_trade_days`: a day whose only price would have been an unpriced trade's takes the
/// nearest price the security has, carried across recorded splits in between.
fn price_unpriced_trade_days(
    cached: &mut CachedSecurity,
    security_id: Uuid,
    trades: &[&EntryTrade],
    earlier: Option<&PriceQuote>,
    splits: &SplitIndex<'_>,
) {
    let mut days: Vec<(NaiveDate, String)> = Vec::new();
    for trade in trades {
        if !days.iter().any(|(date, _)| *date == trade.date) {
            days.push((trade.date, trade_currency(trade)));
        }
    }
    days.retain(|(date, _)| !cached.prices_by_date.contains_key(date));
    if days.is_empty() {
        return;
    }

    let mut kept: HashMap<NaiveDate, Ranked> = HashMap::new();
    for (date, entry) in &cached.prices_by_date {
        if entry.source == "holding" && cached.calculated_holding_dates.contains(date) {
            continue;
        }
        if entry.source == "trade"
            && !is_positive(Some(entry.price.price))
            && cached.barrier_dates.contains(date)
            && splits.recorded_on(security_id, *date)
        {
            let provider = if cached.calculated_holding_dates.contains(date) {
                None
            } else {
                cached
                    .prices_by_date_and_source
                    .get(&(*date, "holding"))
                    .cloned()
            };
            if let Some(replacement) = cached
                .priced_trade_on_barrier
                .get(date)
                .cloned()
                .or(provider)
            {
                kept.insert(*date, replacement);
            }
        } else {
            kept.insert(*date, entry.clone());
        }
    }
    if let Some(earlier) = earlier {
        let stored = Ranked {
            price: earlier.clone(),
            priority: 1,
            source: "db",
            at_parity: false,
        };
        let replace = match kept.get(&earlier.date) {
            None => true,
            Some(existing) => existing.priority > stored.priority,
        };
        if replace {
            kept.insert(earlier.date, stored);
        }
    }
    let mut known: Vec<(NaiveDate, Ranked)> = kept.into_iter().collect();
    known.sort_by_key(|(date, _)| *date);

    let barrier_dates = cached.barrier_dates.clone();
    let filled: Vec<(NaiveDate, Ranked)> = days
        .into_iter()
        .map(|(date, currency)| {
            let nearest = nearest_known_price(security_id, &known, date, &barrier_dates, splits);
            let ranked = nearest.unwrap_or(Ranked {
                price: PriceQuote {
                    security_id,
                    date,
                    price: ZERO,
                    currency,
                },
                priority: 2,
                source: "trade",
                at_parity: false,
            });
            (date, ranked)
        })
        .collect();
    for (date, ranked) in filled {
        cached.prices_by_date.insert(date, ranked.clone());
        cached
            .prices_by_date_and_source
            .entry((date, ranked.source))
            .or_insert(ranked);
    }
}

/// The nearest price before `date`, else after it, scaled across the splits in between. Looking
/// forward, a day held by a trade at no price that might be a split is taken as zero.
fn nearest_known_price(
    security_id: Uuid,
    known: &[(NaiveDate, Ranked)],
    date: NaiveDate,
    barrier_dates: &HashSet<NaiveDate>,
    splits: &SplitIndex<'_>,
) -> Option<Ranked> {
    let later_index = known.partition_point(|(known_date, _)| *known_date <= date);
    if later_index > 0 {
        let (known_date, nearest) = &known[later_index - 1];
        let factor = splits.factor(security_id, *known_date, date);
        let amount = if factor.is_one() {
            nearest.price.price
        } else {
            unscale(nearest.price.price, factor)
        };
        return Some(Ranked {
            price: PriceQuote {
                security_id,
                date,
                price: amount,
                currency: nearest.price.currency.clone(),
            },
            priority: nearest.priority,
            source: nearest.source,
            at_parity: false,
        });
    }
    let (known_date, nearest) = known.first()?;
    let factor = splits.factor(security_id, date, *known_date);
    let amount =
        if barrier_dates.contains(known_date) && !splits.recorded_on(security_id, *known_date) {
            ZERO
        } else if factor.is_one() {
            nearest.price.price
        } else {
            scale(nearest.price.price, factor)
        };
    Some(Ranked {
        price: PriceQuote {
            security_id,
            date,
            price: amount,
            currency: nearest.price.currency.clone(),
        },
        priority: nearest.priority,
        source: nearest.source,
        at_parity: false,
    })
}

/// `reprice_holding_source`: a lookup for holding prices alone still finds a passed-over
/// calculated row's day, at the price worked out now.
fn reprice_holding_source(cached: &mut CachedSecurity, security_id: Uuid, splits: &SplitIndex<'_>) {
    let passed_over = cached.passed_over_holdings.clone();
    let mut known_dates: Option<Vec<NaiveDate>> = None;
    for holding in &passed_over {
        let key = (holding.date, "holding");
        if cached.prices_by_date_and_source.contains_key(&key) {
            continue;
        }
        let mut price: Option<PriceQuote> = cached
            .prices_by_date
            .get(&holding.date)
            .map(|ranked| ranked.price.clone());
        if price.is_none() && cached.carried_dates.contains(&holding.date) {
            let known = known_dates.get_or_insert_with(|| {
                let mut dates: Vec<NaiveDate> = cached.prices_by_date.keys().copied().collect();
                dates.sort();
                dates
            });
            let index = known.partition_point(|date| *date < holding.date);
            if index > 0 {
                let carried = cached.prices_by_date[&known[index - 1]].price.clone();
                let factor = splits.factor(security_id, carried.date, holding.date);
                let amount = if factor.is_one() {
                    carried.price
                } else {
                    unscale(carried.price, factor)
                };
                price = Some(PriceQuote {
                    security_id,
                    date: holding.date,
                    price: amount,
                    currency: carried.currency,
                });
            }
        }
        let price = price.unwrap_or_else(|| PriceQuote {
            security_id,
            date: holding.date,
            price: holding.price,
            currency: holding.currency.clone(),
        });
        cached.prices_by_date_and_source.insert(
            key,
            Ranked {
                price,
                priority: 3,
                source: "holding",
                at_parity: false,
            },
        );
    }
}

fn push_unique(ids: &mut Vec<Uuid>, id: Uuid) {
    if !ids.contains(&id) {
        ids.push(id);
    }
}

async fn load_trades(conn: &mut PgConnection, account_id: Uuid) -> sqlx::Result<Vec<EntryTrade>> {
    let entries: Vec<Entry> = sqlx::query_as(
        "SELECT * FROM entries WHERE account_id = $1 AND entryable_type = 'Trade' \
         ORDER BY date, created_at, id",
    )
    .bind(account_id)
    .fetch_all(&mut *conn)
    .await?;
    let trade_ids: Vec<Uuid> = entries.iter().filter_map(|e| e.entryable_id).collect();
    let trades: Vec<Trade> = sqlx::query_as("SELECT * FROM trades WHERE id = ANY($1)")
        .bind(&trade_ids)
        .fetch_all(conn)
        .await?;
    let mut by_id: HashMap<Uuid, Trade> = trades.into_iter().map(|t| (t.id, t)).collect();

    let mut result = Vec::with_capacity(entries.len());
    for entry in entries {
        let Some(trade) = entry.entryable_id.and_then(|id| by_id.remove(&id)) else {
            continue;
        };
        let date = entry
            .date
            .ok_or_else(|| sqlx::Error::Decode("trade entry without a date".into()))?;
        result.push(EntryTrade { entry, trade, date });
    }
    Ok(result)
}

async fn load_holdings(conn: &mut PgConnection, account_id: Uuid) -> sqlx::Result<Vec<Holding>> {
    sqlx::query_as("SELECT * FROM holdings WHERE account_id = $1 ORDER BY date, id")
        .bind(account_id)
        .fetch_all(conn)
        .await
}

async fn load_securities(conn: &mut PgConnection, ids: &[Uuid]) -> sqlx::Result<Vec<Security>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut securities: Vec<Security> =
        sqlx::query_as("SELECT * FROM securities WHERE id = ANY($1)")
            .bind(ids)
            .fetch_all(conn)
            .await?;
    securities.sort_by_key(|s| ids.iter().position(|id| *id == s.id));
    Ok(securities)
}

async fn load_prices(
    conn: &mut PgConnection,
    ids: &[Uuid],
    start: NaiveDate,
    today: NaiveDate,
) -> sqlx::Result<Vec<SecurityPrice>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as(
        "SELECT * FROM security_prices WHERE security_id = ANY($1) AND date BETWEEN $2 AND $3 \
         ORDER BY date, id",
    )
    .bind(ids)
    .bind(start)
    .bind(today)
    .fetch_all(conn)
    .await
}

async fn load_splits(conn: &mut PgConnection, ids: &[Uuid]) -> sqlx::Result<Vec<SecuritySplit>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as("SELECT * FROM security_splits WHERE security_id = ANY($1) ORDER BY ex_date, id")
        .bind(ids)
        .fetch_all(conn)
        .await
}

async fn load_earlier_prices(
    conn: &mut PgConnection,
    ids: &[Uuid],
    before: NaiveDate,
) -> sqlx::Result<Vec<SecurityPrice>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as(
        "SELECT DISTINCT ON (security_id) * FROM security_prices \
         WHERE security_id = ANY($1) AND date < $2 \
         ORDER BY security_id, date DESC",
    )
    .bind(ids)
    .bind(before)
    .fetch_all(conn)
    .await
}
