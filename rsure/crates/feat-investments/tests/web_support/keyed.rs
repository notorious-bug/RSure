//! The securities provider of a test binary. The web layer builds its providers from the settings,
//! so [`install`] makes `Providers::from_settings` return this fake for the rest of the binary, and
//! every test of the binary is answered by it. Answers are keyed by symbol (or by the search query),
//! so each test uses symbols of its own.
//!
//! The trait's methods are written out by hand, as `async_trait` expands them: this crate has no
//! `async-trait` dev-dependency.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, OnceLock};

use chrono::NaiveDate;
use market_data::provider::{
    ErrorKind, Price, ProviderError, ProviderResult, Providers, SecurityInfo, SecurityMatch,
    SecurityProvider,
};
use rust_decimal::Decimal;

#[derive(Default)]
pub struct KeyedSecurities {
    prices: Mutex<HashMap<String, Vec<(NaiveDate, Decimal)>>>,
    names: Mutex<HashMap<String, String>>,
    matches: Mutex<HashMap<String, Vec<SecurityMatch>>>,
}

impl KeyedSecurities {
    /// Closing USD prices for a symbol, answered for the dates in the requested range.
    pub fn answer_prices(&self, symbol: &str, prices: &[(NaiveDate, Decimal)]) {
        self.prices
            .lock()
            .unwrap()
            .insert(symbol.to_string(), prices.to_vec());
    }

    /// The name `fetch_security_info` gives a symbol.
    pub fn answer_name(&self, symbol: &str, name: &str) {
        self.names
            .lock()
            .unwrap()
            .insert(symbol.to_string(), name.to_string());
    }

    /// The matches a search for `query` returns.
    pub fn answer_search(&self, query: &str, matches: Vec<SecurityMatch>) {
        self.matches
            .lock()
            .unwrap()
            .insert(query.to_string(), matches);
    }
}

/// The fake every test of the binary shares.
pub fn shared() -> Arc<KeyedSecurities> {
    static PROVIDER: OnceLock<Arc<KeyedSecurities>> = OnceLock::new();
    PROVIDER
        .get_or_init(|| Arc::new(KeyedSecurities::default()))
        .clone()
}

/// Makes `Providers::from_settings` return the shared fake for the rest of the binary. Call it before
/// the app is built in a test that needs the fake; the support module's default does not replace it.
pub fn install() {
    market_data::provider::override_providers(Providers {
        exchange_rates: None,
        fail_fast_exchange_rates: None,
        configured_exchange_rate_provider: "frankfurter".to_string(),
        securities: vec![shared() as Arc<dyn SecurityProvider>],
        enabled_security_providers: vec!["yahoo_finance".to_string()],
    });
}

type Answer<'a, T> = Pin<Box<dyn Future<Output = ProviderResult<T>> + Send + 'a>>;

impl SecurityProvider for KeyedSecurities {
    fn name(&self) -> &'static str {
        "yahoo_finance"
    }

    fn search_securities<'life0, 'life1, 'life2, 'life3, 'async_trait>(
        &'life0 self,
        symbol: &'life1 str,
        _country_code: Option<&'life2 str>,
        _exchange_operating_mic: Option<&'life3 str>,
    ) -> Answer<'async_trait, Vec<SecurityMatch>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        'life2: 'async_trait,
        'life3: 'async_trait,
        Self: 'async_trait,
    {
        let matches = self
            .matches
            .lock()
            .unwrap()
            .get(symbol)
            .cloned()
            .unwrap_or_default();
        Box::pin(async move { Ok(matches) })
    }

    fn fetch_security_info<'life0, 'life1, 'life2, 'async_trait>(
        &'life0 self,
        symbol: &'life1 str,
        exchange_operating_mic: Option<&'life2 str>,
    ) -> Answer<'async_trait, SecurityInfo>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        'life2: 'async_trait,
        Self: 'async_trait,
    {
        let name = self.names.lock().unwrap().get(symbol).cloned();
        let mic = exchange_operating_mic.map(str::to_string);
        let symbol = symbol.to_string();
        Box::pin(async move {
            match name {
                Some(name) => Ok(SecurityInfo {
                    symbol,
                    name: Some(name),
                    exchange_operating_mic: mic,
                    ..Default::default()
                }),
                None => Err(ProviderError::new(
                    "yahoo_finance",
                    ErrorKind::NotFound,
                    format!("no info for {symbol}"),
                )),
            }
        })
    }

    fn fetch_security_price<'life0, 'life1, 'life2, 'async_trait>(
        &'life0 self,
        symbol: &'life1 str,
        exchange_operating_mic: Option<&'life2 str>,
        date: NaiveDate,
    ) -> Answer<'async_trait, Price>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        'life2: 'async_trait,
        Self: 'async_trait,
    {
        let prices = self.fetch_security_prices(symbol, exchange_operating_mic, date, date);
        Box::pin(async move {
            prices
                .await?
                .into_iter()
                .next()
                .ok_or_else(|| ProviderError::new("yahoo_finance", ErrorKind::NotFound, "no price"))
        })
    }

    fn fetch_security_prices<'life0, 'life1, 'life2, 'async_trait>(
        &'life0 self,
        symbol: &'life1 str,
        _exchange_operating_mic: Option<&'life2 str>,
        start_date: NaiveDate,
        end_date: NaiveDate,
    ) -> Answer<'async_trait, Vec<Price>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        'life2: 'async_trait,
        Self: 'async_trait,
    {
        // A symbol with no answer has no prices in the range, and the provider does not fail.
        let answers = self
            .prices
            .lock()
            .unwrap()
            .get(symbol)
            .cloned()
            .unwrap_or_default();
        let symbol = symbol.to_string();
        Box::pin(async move {
            Ok(answers
                .into_iter()
                .filter(|(date, _)| *date >= start_date && *date <= end_date)
                .map(|(date, price)| Price {
                    symbol: symbol.clone(),
                    date,
                    price,
                    currency: "USD".to_string(),
                    exchange_operating_mic: None,
                })
                .collect())
        })
    }
}
