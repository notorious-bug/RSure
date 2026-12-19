//! `Provider::Frankfurter`: keyless exchange rates from <https://api.frankfurter.dev/v2>.
//! TASK A fills this in.

use async_trait::async_trait;
use chrono::NaiveDate;

use crate::provider::{ErrorKind, ExchangeRateProvider, ProviderError, ProviderResult, Rate};

pub struct Frankfurter;

impl Frankfurter {
    pub fn new() -> Self {
        Self
    }
}

impl Default for Frankfurter {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl ExchangeRateProvider for Frankfurter {
    fn name(&self) -> &'static str {
        "frankfurter"
    }

    async fn fetch_exchange_rate(
        &self,
        _from: &str,
        _to: &str,
        _date: NaiveDate,
    ) -> ProviderResult<Rate> {
        Err(ProviderError::new(
            "frankfurter",
            ErrorKind::InvalidRequest,
            "not ported yet",
        ))
    }

    async fn fetch_exchange_rates(
        &self,
        _from: &str,
        _to: &str,
        _start_date: NaiveDate,
        _end_date: NaiveDate,
    ) -> ProviderResult<Vec<Rate>> {
        Err(ProviderError::new(
            "frankfurter",
            ErrorKind::InvalidRequest,
            "not ported yet",
        ))
    }

    fn usd_cross(&self) -> bool {
        false
    }
}
