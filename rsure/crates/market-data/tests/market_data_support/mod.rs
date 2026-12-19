//! Shared helpers of the market data import tests: fake providers that record their calls, and
//! SQL that seeds families, accounts, securities, trades, holdings, prices and rates the way
//! Sure's fixtures and `create!` calls do.
#![allow(dead_code)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::{Duration, NaiveDate};
use kernel::db::Db;
use market_data::importer::today;
use market_data::provider::{
    ErrorKind, ExchangeRateProvider, Price, ProviderError, ProviderResult, Providers, Rate,
    SecurityInfo, SecurityMatch, SecurityProvider,
};
use rust_decimal::Decimal;
use uuid::Uuid;

/// `n.days.ago.to_date`.
pub fn days_ago(n: i64) -> NaiveDate {
    today() - Duration::days(n)
}

/// One `fetch_exchange_rates` call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RateCall {
    pub from: String,
    pub to: String,
    pub start: NaiveDate,
    pub end: NaiveDate,
}

/// An exchange-rate provider with canned rates per pair, or a canned error per pair.
pub struct FakeRates {
    name: &'static str,
    max_history: Option<i64>,
    rates: Mutex<HashMap<(String, String), Vec<Rate>>>,
    errors: Mutex<HashMap<(String, String), ProviderError>>,
    calls: Mutex<Vec<RateCall>>,
}

impl FakeRates {
    pub fn new() -> Arc<Self> {
        Self::with_max_history(None)
    }

    pub fn with_max_history(max_history: Option<i64>) -> Arc<Self> {
        Arc::new(Self {
            name: "frankfurter",
            max_history,
            rates: Mutex::new(HashMap::new()),
            errors: Mutex::new(HashMap::new()),
            calls: Mutex::new(Vec::new()),
        })
    }

    /// Canned rates for a pair; answered only for dates in the requested range.
    pub fn answer(&self, from: &str, to: &str, rates: Vec<(NaiveDate, Decimal)>) {
        let rates = rates
            .into_iter()
            .map(|(date, rate)| Rate {
                date,
                from: from.to_string(),
                to: to.to_string(),
                rate,
            })
            .collect();
        self.rates
            .lock()
            .unwrap()
            .insert((from.to_string(), to.to_string()), rates);
    }

    pub fn fail(&self, from: &str, to: &str, kind: ErrorKind) {
        self.errors.lock().unwrap().insert(
            (from.to_string(), to.to_string()),
            ProviderError::new("frankfurter", kind, "provider down"),
        );
    }

    pub fn calls(&self) -> Vec<RateCall> {
        self.calls.lock().unwrap().clone()
    }

    pub fn calls_for(&self, from: &str, to: &str) -> Vec<RateCall> {
        self.calls()
            .into_iter()
            .filter(|call| call.from == from && call.to == to)
            .collect()
    }
}

#[async_trait]
impl ExchangeRateProvider for FakeRates {
    fn name(&self) -> &'static str {
        self.name
    }

    async fn fetch_exchange_rate(
        &self,
        from: &str,
        to: &str,
        date: NaiveDate,
    ) -> ProviderResult<Rate> {
        self.fetch_exchange_rates(from, to, date, date)
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| ProviderError::new(self.name, ErrorKind::NotFound, "no rate"))
    }

    async fn fetch_exchange_rates(
        &self,
        from: &str,
        to: &str,
        start_date: NaiveDate,
        end_date: NaiveDate,
    ) -> ProviderResult<Vec<Rate>> {
        self.calls.lock().unwrap().push(RateCall {
            from: from.to_string(),
            to: to.to_string(),
            start: start_date,
            end: end_date,
        });
        let key = (from.to_string(), to.to_string());
        if let Some(error) = self.errors.lock().unwrap().get(&key) {
            return Err(error.clone());
        }
        Ok(self
            .rates
            .lock()
            .unwrap()
            .get(&key)
            .map(|rates| {
                rates
                    .iter()
                    .filter(|rate| rate.date >= start_date && rate.date <= end_date)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default())
    }

    fn max_history_days(&self) -> Option<i64> {
        self.max_history
    }
}

/// One call to a securities provider, with the window of a price call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecurityCall {
    pub method: &'static str,
    pub symbol: String,
    pub exchange_operating_mic: Option<String>,
    pub start: Option<NaiveDate>,
    pub end: Option<NaiveDate>,
}

/// A securities provider with canned prices and names per symbol. Symbols it has no answer for are
/// not found, and every call is recorded, so a test asserts what the import asked for the way Sure's
/// Mocha expectations do.
pub struct FakeSecurities {
    pub max_history: Option<i64>,
    prices: Mutex<HashMap<String, Vec<Price>>>,
    price_errors: Mutex<HashMap<String, ProviderError>>,
    names: Mutex<HashMap<String, String>>,
    calls: Mutex<Vec<SecurityCall>>,
}

impl FakeSecurities {
    pub fn new(max_history: Option<i64>) -> Arc<Self> {
        Arc::new(Self {
            max_history,
            prices: Mutex::new(HashMap::new()),
            price_errors: Mutex::new(HashMap::new()),
            names: Mutex::new(HashMap::new()),
            calls: Mutex::new(Vec::new()),
        })
    }

    /// Canned USD closing prices for a symbol, answered for dates in the requested range.
    pub fn answer_prices(&self, symbol: &str, prices: &[(NaiveDate, Decimal)]) {
        let prices = prices
            .iter()
            .map(|(date, price)| Price {
                symbol: symbol.to_string(),
                date: *date,
                price: *price,
                currency: "USD".to_string(),
                exchange_operating_mic: None,
            })
            .collect();
        self.prices
            .lock()
            .unwrap()
            .insert(symbol.to_string(), prices);
    }

    /// The price calls for a symbol fail with `kind` and `message`.
    pub fn fail_prices(&self, symbol: &str, kind: ErrorKind, message: &str) {
        self.price_errors.lock().unwrap().insert(
            symbol.to_string(),
            ProviderError::new("yahoo_finance", kind, message),
        );
    }

    /// The details of a symbol: its name, as `fetch_security_info` returns it.
    pub fn answer_name(&self, symbol: &str, name: &str) {
        self.names
            .lock()
            .unwrap()
            .insert(symbol.to_string(), name.to_string());
    }

    pub fn calls(&self) -> Vec<SecurityCall> {
        self.calls.lock().unwrap().clone()
    }

    /// The `fetch_security_prices` calls, in order.
    pub fn price_calls(&self) -> Vec<SecurityCall> {
        self.calls()
            .into_iter()
            .filter(|call| call.method == "fetch_security_prices")
            .collect()
    }

    /// The `fetch_security_info` calls, in order.
    pub fn info_calls(&self) -> Vec<SecurityCall> {
        self.calls()
            .into_iter()
            .filter(|call| call.method == "fetch_security_info")
            .collect()
    }

    fn record(
        &self,
        method: &'static str,
        symbol: &str,
        mic: Option<&str>,
        start: Option<NaiveDate>,
        end: Option<NaiveDate>,
    ) {
        self.calls.lock().unwrap().push(SecurityCall {
            method,
            symbol: symbol.to_string(),
            exchange_operating_mic: mic.map(str::to_string),
            start,
            end,
        });
    }
}

#[async_trait]
impl SecurityProvider for FakeSecurities {
    fn name(&self) -> &'static str {
        "yahoo_finance"
    }

    async fn search_securities(
        &self,
        _symbol: &str,
        _country_code: Option<&str>,
        _exchange_operating_mic: Option<&str>,
    ) -> ProviderResult<Vec<SecurityMatch>> {
        Ok(Vec::new())
    }

    async fn fetch_security_info(
        &self,
        symbol: &str,
        exchange_operating_mic: Option<&str>,
    ) -> ProviderResult<SecurityInfo> {
        self.record(
            "fetch_security_info",
            symbol,
            exchange_operating_mic,
            None,
            None,
        );
        let name = self.names.lock().unwrap().get(symbol).cloned();
        match name {
            Some(name) => Ok(SecurityInfo {
                symbol: symbol.to_string(),
                name: Some(name),
                exchange_operating_mic: exchange_operating_mic.map(str::to_string),
                ..Default::default()
            }),
            None => Err(ProviderError::new(
                self.name(),
                ErrorKind::NotFound,
                format!("no info for {symbol}"),
            )),
        }
    }

    async fn fetch_security_price(
        &self,
        symbol: &str,
        exchange_operating_mic: Option<&str>,
        date: NaiveDate,
    ) -> ProviderResult<Price> {
        self.record(
            "fetch_security_price",
            symbol,
            exchange_operating_mic,
            Some(date),
            Some(date),
        );
        self.fetch_security_prices(symbol, exchange_operating_mic, date, date)
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| ProviderError::new(self.name(), ErrorKind::NotFound, "no price"))
    }

    async fn fetch_security_prices(
        &self,
        symbol: &str,
        exchange_operating_mic: Option<&str>,
        start_date: NaiveDate,
        end_date: NaiveDate,
    ) -> ProviderResult<Vec<Price>> {
        self.record(
            "fetch_security_prices",
            symbol,
            exchange_operating_mic,
            Some(start_date),
            Some(end_date),
        );
        if let Some(error) = self.price_errors.lock().unwrap().get(symbol) {
            return Err(error.clone());
        }
        Ok(self
            .prices
            .lock()
            .unwrap()
            .get(symbol)
            .map(|prices| {
                prices
                    .iter()
                    .filter(|price| price.date >= start_date && price.date <= end_date)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default())
    }

    fn max_history_days(&self) -> Option<i64> {
        self.max_history
    }
}

/// The providers of an instance with the given fakes: Frankfurter-like rates and a Yahoo-like
/// securities provider, both enabled.
pub fn providers(rates: Option<Arc<FakeRates>>, securities: Vec<Arc<FakeSecurities>>) -> Providers {
    Providers {
        exchange_rates: rates.map(|r| r as Arc<dyn ExchangeRateProvider>),
        fail_fast_exchange_rates: None,
        configured_exchange_rate_provider: "frankfurter".to_string(),
        securities: securities
            .into_iter()
            .map(|s| s as Arc<dyn SecurityProvider>)
            .collect(),
        enabled_security_providers: vec!["yahoo_finance".to_string()],
    }
}

pub async fn family(db: &Db, currency: Option<&str>) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO families (name, currency, created_at, updated_at) \
         VALUES ('Test family', $1, now(), now()) RETURNING id",
    )
    .bind(currency)
    .fetch_one(db)
    .await
    .unwrap()
}

/// `accountable` is `Depository`, `CreditCard` or `Investment`.
pub async fn account(
    db: &Db,
    family_id: Uuid,
    name: &str,
    currency: &str,
    accountable: &str,
) -> Uuid {
    let table = match accountable {
        "Depository" => "depositories",
        "CreditCard" => "credit_cards",
        "Investment" => "investments",
        other => panic!("no test table for {other}"),
    };
    let accountable_id: Uuid = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "INSERT INTO {table} (created_at, updated_at) VALUES (now(), now()) RETURNING id"
    )))
    .fetch_one(db)
    .await
    .unwrap();
    sqlx::query_scalar(
        "INSERT INTO accounts (family_id, name, accountable_type, accountable_id, currency, \
           balance, cash_balance, status, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, 0, 0, 'active', now(), now()) RETURNING id",
    )
    .bind(family_id)
    .bind(name)
    .bind(accountable)
    .bind(accountable_id)
    .bind(currency)
    .fetch_one(db)
    .await
    .unwrap()
}

pub async fn security(db: &Db, ticker: &str, mic: &str, offline: bool) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO securities (ticker, name, exchange_operating_mic, offline, created_at, updated_at) \
         VALUES ($1, $1, $2, $3, now(), now()) RETURNING id",
    )
    .bind(ticker)
    .bind(mic)
    .bind(offline)
    .fetch_one(db)
    .await
    .unwrap()
}

async fn insert_entry(
    db: &Db,
    account_id: Uuid,
    date: NaiveDate,
    amount: Decimal,
    currency: &str,
    entryable_type: &str,
    entryable_id: Uuid,
) {
    sqlx::query(
        "INSERT INTO entries (account_id, name, date, amount, currency, entryable_type, entryable_id, created_at, updated_at) \
         VALUES ($1, 'Entry', $2, $3, $4, $5, $6, now(), now())",
    )
    .bind(account_id)
    .bind(date)
    .bind(amount)
    .bind(currency)
    .bind(entryable_type)
    .bind(entryable_id)
    .execute(db)
    .await
    .unwrap();
}

/// A buy (`qty > 0`) or sell (`qty < 0`) trade on `date`.
pub async fn trade(
    db: &Db,
    account_id: Uuid,
    security_id: Uuid,
    date: NaiveDate,
    qty: Decimal,
    price: Decimal,
    currency: &str,
) {
    let label = if qty > Decimal::ZERO { "Buy" } else { "Sell" };
    let trade_id: Uuid = sqlx::query_scalar(
        "INSERT INTO trades (security_id, qty, price, currency, investment_activity_label, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, now(), now()) RETURNING id",
    )
    .bind(security_id)
    .bind(qty)
    .bind(price)
    .bind(currency)
    .bind(label)
    .fetch_one(db)
    .await
    .unwrap();
    insert_entry(
        db,
        account_id,
        date,
        qty * price,
        currency,
        "Trade",
        trade_id,
    )
    .await;
}

/// A transaction of `amount` in `currency`, which may differ from the account's currency.
pub async fn transaction(
    db: &Db,
    account_id: Uuid,
    date: NaiveDate,
    amount: Decimal,
    currency: &str,
) {
    let transaction_id: Uuid = sqlx::query_scalar(
        "INSERT INTO transactions (created_at, updated_at) VALUES (now(), now()) RETURNING id",
    )
    .fetch_one(db)
    .await
    .unwrap();
    insert_entry(
        db,
        account_id,
        date,
        amount,
        currency,
        "Transaction",
        transaction_id,
    )
    .await;
}

pub async fn holding(
    db: &Db,
    account_id: Uuid,
    security_id: Uuid,
    date: NaiveDate,
    qty: Decimal,
    price: Decimal,
    currency: &str,
) {
    sqlx::query(
        "INSERT INTO holdings (account_id, security_id, date, qty, price, amount, currency, price_at_parity, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, false, now(), now())",
    )
    .bind(account_id)
    .bind(security_id)
    .bind(date)
    .bind(qty)
    .bind(price)
    .bind(qty * price)
    .bind(currency)
    .execute(db)
    .await
    .unwrap();
}

pub async fn price(db: &Db, security_id: Uuid, date: NaiveDate, price: Decimal, currency: &str) {
    sqlx::query(
        "INSERT INTO security_prices (security_id, date, price, currency, provisional, carried_forward, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, false, false, now(), now())",
    )
    .bind(security_id)
    .bind(date)
    .bind(price)
    .bind(currency)
    .execute(db)
    .await
    .unwrap();
}

pub async fn rate(db: &Db, from: &str, to: &str, date: NaiveDate, rate: Decimal) {
    sqlx::query(
        "INSERT INTO exchange_rates (from_currency, to_currency, date, rate, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, now(), now())",
    )
    .bind(from)
    .bind(to)
    .bind(date)
    .bind(rate)
    .execute(db)
    .await
    .unwrap();
}

pub async fn count(db: &Db, sql: &str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql.to_string()))
        .fetch_one(db)
        .await
        .unwrap()
}

/// Rates stored for a pair, by date.
pub async fn stored_rates(db: &Db, from: &str, to: &str) -> Vec<(NaiveDate, Decimal)> {
    sqlx::query_as(
        "SELECT date, rate FROM exchange_rates WHERE from_currency = $1 AND to_currency = $2 ORDER BY date",
    )
    .bind(from)
    .bind(to)
    .fetch_all(db)
    .await
    .unwrap()
}
