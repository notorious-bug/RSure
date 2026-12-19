//! `Provider::YahooFinance`: keyless security prices, search and exchange rates.
//! TASK D (client, chart, prices, rates) and TASK G (search, info) fill this in.

use async_trait::async_trait;
use chrono::NaiveDate;

use crate::provider::{
    ErrorKind, ExchangeRateProvider, Price, ProviderError, ProviderResult, Rate, SecurityInfo,
    SecurityMatch, SecurityProvider,
};

pub struct YahooFinance;

impl YahooFinance {
    pub fn new() -> Self {
        Self
    }
}

impl Default for YahooFinance {
    fn default() -> Self {
        Self::new()
    }
}

fn not_ported<T>() -> ProviderResult<T> {
    Err(ProviderError::new(
        "yahoo_finance",
        ErrorKind::InvalidRequest,
        "not ported yet",
    ))
}

#[async_trait]
impl ExchangeRateProvider for YahooFinance {
    fn name(&self) -> &'static str {
        "yahoo_finance"
    }

    async fn fetch_exchange_rate(
        &self,
        _from: &str,
        _to: &str,
        _date: NaiveDate,
    ) -> ProviderResult<Rate> {
        not_ported()
    }

    async fn fetch_exchange_rates(
        &self,
        _from: &str,
        _to: &str,
        _start_date: NaiveDate,
        _end_date: NaiveDate,
    ) -> ProviderResult<Vec<Rate>> {
        not_ported()
    }
}

#[async_trait]
impl SecurityProvider for YahooFinance {
    fn name(&self) -> &'static str {
        "yahoo_finance"
    }

    async fn search_securities(
        &self,
        _symbol: &str,
        _country_code: Option<&str>,
        _exchange_operating_mic: Option<&str>,
    ) -> ProviderResult<Vec<SecurityMatch>> {
        not_ported()
    }

    async fn fetch_security_info(
        &self,
        _symbol: &str,
        _exchange_operating_mic: Option<&str>,
    ) -> ProviderResult<SecurityInfo> {
        not_ported()
    }

    async fn fetch_security_price(
        &self,
        _symbol: &str,
        _exchange_operating_mic: Option<&str>,
        _date: NaiveDate,
    ) -> ProviderResult<Price> {
        not_ported()
    }

    async fn fetch_security_prices(
        &self,
        _symbol: &str,
        _exchange_operating_mic: Option<&str>,
        _start_date: NaiveDate,
        _end_date: NaiveDate,
    ) -> ProviderResult<Vec<Price>> {
        not_ported()
    }
}
