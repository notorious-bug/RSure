//! `Provider::Frankfurter`: keyless exchange rates from <https://api.frankfurter.dev/v2>.
//!
//! This is Frankfurter's v2 API, not v1: v1 is frozen and covers only ECB currencies, while v2
//! covers far more and carries weekends and holidays forward server-side. A date lookup on a
//! non-trading day therefore returns the last known rate, so no lookback window is needed here.

use std::str::FromStr;
use std::time::Duration;

use async_trait::async_trait;
use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde_json::{Number, Value};

use crate::http::{HttpClient, HttpSettings, min_interval_from_env};
use crate::provider::{ErrorKind, ExchangeRateProvider, ProviderError, ProviderResult, Rate};

const PROVIDER: &str = "frankfurter";
const DEFAULT_BASE_URL: &str = "https://api.frankfurter.dev/v2";
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(20);
const DEFAULT_MAX_RETRIES: u32 = 3;
/// No published rate limit, but a light throttle is cheap insurance.
const DEFAULT_MIN_INTERVAL: Duration = Duration::from_millis(150);

pub struct Frankfurter {
    client: HttpClient,
    base_url: String,
}

fn configured_base_url() -> String {
    std::env::var("FRANKFURTER_URL")
        .ok()
        .filter(|url| !url.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_BASE_URL.to_string())
}

impl Frankfurter {
    /// `Provider::Frankfurter#initialize` with the defaults of a background sync: 20 s per
    /// attempt and 3 retries. The base URL is `FRANKFURTER_URL` when set and not blank.
    pub fn new() -> Self {
        Self::with_options(&configured_base_url(), DEFAULT_TIMEOUT, DEFAULT_MAX_RETRIES)
    }

    /// The request-thread lookup's provider: `Provider::Frankfurter.new(timeout: 3, max_retries: 0)`.
    pub fn fail_fast() -> Self {
        Self::with_options(&configured_base_url(), Duration::from_secs(3), 0)
    }

    /// `Provider::Frankfurter.new(timeout:, max_retries:)` against `base_url`, the URL that the
    /// request paths (`/rate/USD/EUR`) are appended to. Sure's request-thread lookup uses 3 s and no
    /// retries; tests point this at a `MockServer`.
    pub fn with_options(base_url: &str, timeout: Duration, max_retries: u32) -> Self {
        let settings = HttpSettings {
            timeout,
            connect_timeout: Duration::from_secs(5).min(timeout),
            max_retries,
            min_interval: min_interval_from_env("FRANKFURTER", DEFAULT_MIN_INTERVAL),
            ..HttpSettings::default()
        };
        Self {
            client: HttpClient::new(PROVIDER, settings),
            base_url: base_url.to_string(),
        }
    }

    /// The same provider with a different pause between requests. Tests use zero.
    pub fn with_min_interval(self, min_interval: Duration) -> Self {
        let mut settings = self.client.settings().clone();
        settings.min_interval = min_interval;
        Self {
            client: HttpClient::new(PROVIDER, settings),
            ..self
        }
    }

    /// `Provider::Frankfurter#get_json`: one GET of `base_url + path` with query parameters.
    async fn get_json(&self, path: &str, query: &[(&str, String)]) -> ProviderResult<Value> {
        self.client
            .get_json(&format!("{}{path}", self.base_url), query)
            .await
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
        PROVIDER
    }

    /// `Provider::Frankfurter#fetch_exchange_rate`: `GET /rate/{from}/{to}?date=`. The rate is
    /// dated by the response, which may be an earlier trading day than `date`.
    async fn fetch_exchange_rate(
        &self,
        from: &str,
        to: &str,
        date: NaiveDate,
    ) -> ProviderResult<Rate> {
        let from = sanitize_currency(from);
        let to = sanitize_currency(to);
        if from == to {
            return Ok(same_currency_rate(date, &from, &to));
        }

        let body = self
            .get_json(&format!("/rate/{from}/{to}"), &[("date", date.to_string())])
            .await?;
        let rate = match body.get("rate") {
            Some(Value::Number(number)) if body.is_object() => decimal_from_json(number)?,
            _ => return Err(unexpected_shape()),
        };
        Ok(Rate {
            date: response_date(body.get("date"))?,
            from,
            to,
            rate,
        })
    }

    /// `Provider::Frankfurter#fetch_exchange_rates`: `GET /rates?base=&quotes=&from=&to=`.
    async fn fetch_exchange_rates(
        &self,
        from: &str,
        to: &str,
        start_date: NaiveDate,
        end_date: NaiveDate,
    ) -> ProviderResult<Vec<Rate>> {
        let from = sanitize_currency(from);
        let to = sanitize_currency(to);
        if from == to {
            return Ok(same_currency_rates(&from, &to, start_date, end_date));
        }

        let query = [
            ("base", from.clone()),
            ("quotes", to.clone()),
            ("from", start_date.to_string()),
            ("to", end_date.to_string()),
        ];
        let body = self.get_json("/rates", &query).await?;
        let entries = body.as_array().ok_or_else(|| {
            ProviderError::new(
                PROVIDER,
                ErrorKind::InvalidResponse,
                "Unexpected Frankfurter response shape (expected an array)",
            )
        })?;

        let mut rates = Vec::new();
        for entry in entries {
            if entry.get("quote").and_then(Value::as_str) != Some(to.as_str()) {
                continue;
            }
            let rate = match entry.get("rate") {
                None | Some(Value::Null) => continue,
                Some(Value::Number(number)) => decimal_from_json(number)?,
                Some(_) => return Err(unexpected_shape()),
            };
            rates.push(Rate {
                date: response_date(entry.get("date"))?,
                from: from.clone(),
                to: to.clone(),
                rate,
            });
        }
        rates.sort_by_key(|rate| rate.date);
        Ok(rates)
    }

    /// `Provider::Frankfurter#usd_cross?` is false: the API converts any pair between two
    /// currencies it covers, so a pair it lacks has an unsupported currency or no data for the
    /// dates, and a USD leg would not help.
    fn usd_cross(&self) -> bool {
        false
    }
}

/// `Provider::Frankfurter#sanitize_currency`: uppercase, then keep only A-Z. The code goes
/// into the URL path, so anything else is dropped rather than sent.
fn sanitize_currency(code: &str) -> String {
    code.to_uppercase()
        .chars()
        .filter(char::is_ascii_uppercase)
        .collect()
}

fn same_currency_rate(date: NaiveDate, from: &str, to: &str) -> Rate {
    Rate {
        date,
        from: from.to_string(),
        to: to.to_string(),
        rate: Decimal::ONE,
    }
}

/// `Provider::Frankfurter#generate_same_currency_rates`: one 1.0 rate per day, both ends included.
fn same_currency_rates(
    from: &str,
    to: &str,
    start_date: NaiveDate,
    end_date: NaiveDate,
) -> Vec<Rate> {
    start_date
        .iter_days()
        .take_while(|date| *date <= end_date)
        .map(|date| same_currency_rate(date, from, to))
        .collect()
}

/// A JSON number as a `Decimal`, via its text so `83.1` stays `83.1`.
fn decimal_from_json(number: &Number) -> ProviderResult<Decimal> {
    Decimal::from_str(&number.to_string()).map_err(|_| unexpected_shape())
}

/// The `date` of a response record. The API sends ISO dates; anything else is an error.
fn response_date(value: Option<&Value>) -> ProviderResult<NaiveDate> {
    let text = value.and_then(Value::as_str).unwrap_or_default();
    NaiveDate::parse_from_str(text, "%Y-%m-%d").map_err(|error| {
        ProviderError::new(
            PROVIDER,
            ErrorKind::InvalidResponse,
            format!("Invalid date in Frankfurter response: {error}"),
        )
    })
}

fn unexpected_shape() -> ProviderError {
    ProviderError::new(
        PROVIDER,
        ErrorKind::InvalidResponse,
        "Unexpected Frankfurter response shape",
    )
}
