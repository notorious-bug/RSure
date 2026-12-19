//! `ExchangeRate::UsdCross`: derives a pair the provider does not quote from its two USD legs
//! (X→Y = X→USD × USD→Y), with the miss cache and the debug log. The arithmetic is
//! `kernel::fx::usd_cross::rates`.
//!
//! Providers quote nearly every currency against USD but far fewer crosses between two others;
//! Yahoo Finance has KZT/USD and USD/RUB with full history, yet no KZT/RUB at all.

use std::sync::Arc;
use std::time::Duration;

use chrono::NaiveDate;
use kernel::db::Db;
use kernel::debug_log::{DebugLog, Level, capture};
use kernel::models::ExchangeRatePair;
use serde_json::{Value, json};

use crate::cache;
use crate::provider::{ExchangeRateProvider, ProviderError, Rate, provider_class_name};

/// How long a pair that could not be derived is remembered, so a sync of many entries or holdings
/// does not repeat the same failing USD-leg requests (`MISS_TTL`).
pub const MISS_TTL: Duration = Duration::from_secs(60 * 60);

/// Asks a provider for the USD legs of a pair it does not quote.
pub struct UsdCross {
    provider: Arc<dyn ExchangeRateProvider>,
    db: Db,
}

impl UsdCross {
    pub fn new(provider: Arc<dyn ExchangeRateProvider>, db: Db) -> Self {
        Self { provider, db }
    }

    /// The rates of `from`→`to` for the dates both USD legs were observed, in date order. `error`
    /// is why the direct pair failed.
    ///
    /// Empty when either side is USD, when the provider itself is failing (the legs would fail the
    /// same way), when the provider cannot derive pairs, when the pair was remembered as a miss, or
    /// when the provider has quoted this pair before (a later failure is then an outage, and a
    /// derived rate would be stored in place of the real one). A database error reading the pair
    /// is logged and also gives no rates, so the caller keeps its direct result.
    ///
    /// Callers pass `error` from the direct request; a miss is remembered for [`MISS_TTL`] unless
    /// a leg failed because the provider itself is failing.
    pub async fn rates(
        &self,
        from: &str,
        to: &str,
        start_date: NaiveDate,
        end_date: NaiveDate,
        error: Option<&ProviderError>,
    ) -> Vec<Rate> {
        if from == to || from == "USD" || to == "USD" {
            return Vec::new();
        }
        if error.is_some_and(ProviderError::is_provider_failure) {
            return Vec::new();
        }
        if !self.provider.usd_cross() {
            return Vec::new();
        }
        let miss_key = self.miss_key(from, to, start_date, end_date);
        if cache::read(&miss_key).is_some() {
            return Vec::new();
        }
        match ExchangeRatePair::for_pair(&self.db, from, to, self.provider.name()).await {
            Ok(pair) if pair.quoted_directly => return Vec::new(),
            Ok(_) => {}
            Err(db_error) => {
                tracing::error!(
                    "ExchangeRate::UsdCross could not read the {from}/{to} pair: {db_error}"
                );
                return Vec::new();
            }
        }

        let mut provider_failing = false;
        let to_usd = self
            .leg(from, "USD", start_date, end_date, &mut provider_failing)
            .await;
        if to_usd.is_empty() {
            return self.miss(&miss_key, provider_failing);
        }
        let from_usd = self
            .leg("USD", to, start_date, end_date, &mut provider_failing)
            .await;
        if from_usd.is_empty() {
            return self.miss(&miss_key, provider_failing);
        }

        let crossed = kernel::fx::usd_cross::rates(from, to, &to_usd, &from_usd);
        if crossed.is_empty() {
            return self.miss(&miss_key, provider_failing);
        }

        cache::delete(&miss_key);
        let direct_error = error.map(|error| error.message.clone());
        let direct_summary = direct_error
            .clone()
            .unwrap_or_else(|| "no rates".to_string());
        self.report(
            Level::Info,
            format!(
                "Derived {} {from}/{to} rates from {} USD rates between {start_date} and {end_date}; direct pair: {direct_summary}",
                crossed.len(),
                provider_class_name(self.provider.name()),
            ),
            json!({
                "from": from,
                "to": to,
                "start_date": start_date.to_string(),
                "end_date": end_date.to_string(),
                "direct_error": direct_error,
            }),
        )
        .await;
        crossed
    }

    /// One USD leg, sorted by date. A failed leg is logged and sets `provider_failing` when the
    /// provider itself is failing.
    async fn leg(
        &self,
        from: &str,
        to: &str,
        start_date: NaiveDate,
        end_date: NaiveDate,
        provider_failing: &mut bool,
    ) -> Vec<Rate> {
        match self
            .provider
            .fetch_exchange_rates(from, to, start_date, end_date)
            .await
        {
            Ok(mut rates) => {
                rates.sort_by_key(|rate| rate.date);
                rates
            }
            Err(error) => {
                *provider_failing |= error.is_provider_failure();
                let message = format!(
                    "{} could not fetch the {from}/{to} leg between {start_date} and {end_date}: {}",
                    provider_class_name(self.provider.name()),
                    error.message,
                );
                self.report(
                    Level::Warn,
                    message,
                    json!({
                        "from": from,
                        "to": to,
                        "start_date": start_date.to_string(),
                        "end_date": end_date.to_string(),
                        "error": error.message,
                    }),
                )
                .await;
                Vec::new()
            }
        }
    }

    fn miss_key(&self, from: &str, to: &str, start_date: NaiveDate, end_date: NaiveDate) -> String {
        format!(
            "usd_cross_miss:{}:{from}:{to}:{start_date}:{end_date}",
            provider_class_name(self.provider.name()),
        )
    }

    /// Remembers a derivation that found nothing. A failure of the provider says nothing about the
    /// pair, so it is not remembered.
    fn miss(&self, miss_key: &str, provider_failing: bool) -> Vec<Rate> {
        if !provider_failing {
            cache::write(miss_key, Value::Bool(true), MISS_TTL);
        }
        Vec::new()
    }

    /// Logs the message and writes it to the debug log. Derived rates are stored like direct ones,
    /// so this entry is the only record of which dates came from the USD legs.
    async fn report(&self, level: Level, message: String, metadata: Value) {
        match level {
            Level::Warn => tracing::warn!("{message}"),
            _ => tracing::info!("{message}"),
        }
        capture(
            &self.db,
            DebugLog::new("exchange_rates", level, message, "ExchangeRate::UsdCross")
                .with_provider_key(self.provider.name())
                .with_metadata(metadata),
        )
        .await;
    }
}
