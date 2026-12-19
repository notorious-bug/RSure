//! `Provider::YahooFinance`'s chart-based exchange rates and security prices: `fetch_exchange_rate(s)`,
//! `fetch_security_price(s)`, the currency pair fallback, the date checks and the result cache.

use std::time::Duration;

use chrono::{DateTime, Days, Months, NaiveDate, NaiveTime};
use kernel::debug_log::{DebugLog, Level};
use kernel::fx::usd_cross::Rate;
use kernel::money;
use kernel::period::today_in;
use rust_decimal::Decimal;
use serde_json::{Value, json};

use super::client::exception_class;
use super::symbols::{
    default_currency_for_exchange, normalize_currency_and_price, normalize_symbol,
};
use super::{PROVIDER, SOURCE, YahooFinance};
use crate::provider::{ErrorKind, Price, ProviderError, ProviderResult};

/// `Provider::YahooFinance::CACHE_DURATION`.
pub const CACHE_DURATION: Duration = Duration::from_secs(5 * 60);
/// `Provider::YahooFinance::MAX_LOOKBACK_WINDOW` (10 years), in calendar months.
pub const MAX_LOOKBACK_MONTHS: u32 = 10 * 12;
/// `(MAX_LOOKBACK_WINDOW / 1.day).to_i`: ActiveSupport counts a year as 365.2425 days.
pub const MAX_HISTORY_DAYS: i64 = 3652;

/// Yahoo's chart: the closing value of each bar that falls in the requested dates.
type Closes = Vec<(NaiveDate, Decimal)>;

impl YahooFinance {
    /// `Provider::YahooFinance#fetch_exchange_rate`: the rate on `date`, or the nearest earlier one
    /// in the ten days before it. A rate limit or authentication failure keeps its kind.
    pub(crate) async fn exchange_rate(
        &self,
        from: &str,
        to: &str,
        date: NaiveDate,
    ) -> ProviderResult<Rate> {
        if from == to {
            return Ok(Rate {
                date,
                from: from.to_string(),
                to: to.to_string(),
                rate: Decimal::ONE,
            });
        }
        let key = format!("exchange_rate_{from}_{to}_{date}");
        if let Some(rate) = self.cached(&key).and_then(|value| decode_rate(&value)) {
            return Ok(rate);
        }

        let start = date - Days::new(10);
        let rates = self
            .exchange_rates(from, to, start, date)
            .await
            .map_err(|error| wrap_fetch_error(error, "Failed to fetch exchange rates: "))?;
        if rates.len() == 1 {
            return Ok(rates[0].clone());
        }
        let target = rates
            .iter()
            .find(|rate| rate.date == date)
            .or_else(|| {
                rates
                    .iter()
                    .filter(|rate| rate.date <= date)
                    .max_by_key(|rate| rate.date)
            })
            .cloned()
            .ok_or_else(|| {
                not_found(format!(
                    "No exchange rate found for {from}/{to} on or before {date}"
                ))
            })?;
        self.cache_result(&key, encode_rate(&target));
        Ok(target)
    }

    /// `Provider::YahooFinance#fetch_exchange_rates`: one rate per bar of the pair's chart, from the
    /// direct symbol or, failing that, the inverse one. Same-currency pairs are 1.0 on every day.
    pub(crate) async fn exchange_rates(
        &self,
        from: &str,
        to: &str,
        start_date: NaiveDate,
        end_date: NaiveDate,
    ) -> ProviderResult<Vec<Rate>> {
        validate_date_range(start_date, end_date)?;
        if from == to {
            return Ok(same_currency_rates(from, start_date, end_date));
        }
        let key = format!("exchange_rates_{from}_{to}_{start_date}_{end_date}");
        if let Some(rates) = self.cached(&key).and_then(|value| decode_rates(&value)) {
            return Ok(rates);
        }

        // An empty direct chart is an answer, so the inverse is tried only when the direct one failed.
        let direct = self
            .fetch_currency_pair_data(from, to, start_date, end_date)
            .await?;
        let rates = match direct {
            Some(rates) => Some(rates),
            None => {
                self.fetch_inverse_currency_pair_data(from, to, start_date, end_date)
                    .await?
            }
        };
        let rates = rates.filter(|rates| !rates.is_empty()).ok_or_else(|| {
            not_found(format!("No chart data found for currency pair {from}/{to}"))
        })?;
        self.cache_result(&key, encode_rates(&rates));
        Ok(rates)
    }

    /// `Provider::YahooFinance#fetch_currency_pair_data`: the `FROMTO=X` chart, quoted in `to`.
    pub(crate) async fn fetch_currency_pair_data(
        &self,
        from: &str,
        to: &str,
        start_date: NaiveDate,
        end_date: NaiveDate,
    ) -> ProviderResult<Option<Vec<Rate>>> {
        let symbol = format!("{from}{to}=X");
        let closes = self
            .fetch_chart_data(&symbol, start_date, end_date, to)
            .await?;
        Ok(closes.map(|closes| {
            closes
                .into_iter()
                .map(|(date, rate)| Rate {
                    date,
                    from: from.to_string(),
                    to: to.to_string(),
                    rate,
                })
                .collect()
        }))
    }

    /// `Provider::YahooFinance#fetch_inverse_currency_pair_data`: the `TOFROM=X` chart, quoted in
    /// `from`, inverted to `from` → `to` and rounded to 12 places.
    pub(crate) async fn fetch_inverse_currency_pair_data(
        &self,
        from: &str,
        to: &str,
        start_date: NaiveDate,
        end_date: NaiveDate,
    ) -> ProviderResult<Option<Vec<Rate>>> {
        let symbol = format!("{to}{from}=X");
        let closes = self
            .fetch_chart_data(&symbol, start_date, end_date, from)
            .await?;
        Ok(closes.map(|closes| {
            closes
                .into_iter()
                .filter_map(|(date, close)| {
                    let inverse = Decimal::ONE.checked_div(close)?;
                    Some(Rate {
                        date,
                        from: from.to_string(),
                        to: to.to_string(),
                        rate: money::round(inverse, 12),
                    })
                })
                .collect()
        }))
    }

    /// `Provider::YahooFinance#fetch_chart_data`. `None` when the chart has no usable answer, which
    /// the caller reads as "not this symbol". The failure is logged, and a rate limit is still
    /// returned as an error. A quote in another currency is ignored and logged.
    pub async fn fetch_chart_data(
        &self,
        symbol: &str,
        start_date: NaiveDate,
        end_date: NaiveDate,
        currency: &str,
    ) -> ProviderResult<Option<Closes>> {
        let params = chart_params(start_date, end_date);
        let data = match self.fetch_authenticated_chart(symbol, &params).await {
            Ok(data) => data,
            Err(error) => {
                return match error.kind {
                    // Credentials that failed are not a chart answer, and nothing about the chart is logged.
                    ErrorKind::Authentication => Err(error),
                    ErrorKind::RateLimit => {
                        self.log_chart_failure(symbol, &error).await;
                        Err(error)
                    }
                    _ => {
                        self.log_chart_failure(symbol, &error).await;
                        Ok(None)
                    }
                };
            }
        };

        if data
            .get("chart")
            .and_then(|chart| chart.get("error"))
            .is_some_and(|error| !error.is_null())
        {
            return Ok(None);
        }
        let Some(chart) = data
            .pointer("/chart/result/0")
            .filter(|chart| !chart.is_null())
        else {
            return Ok(None);
        };

        let quote_currency = chart.pointer("/meta/currency").and_then(Value::as_str);
        if !quote_currency.is_some_and(|quote| quote.eq_ignore_ascii_case(currency)) {
            let shown = quote_currency
                .filter(|quote| !quote.trim().is_empty())
                .unwrap_or("no currency");
            self.capture(
                DebugLog::new(
                    "exchange_rates",
                    Level::Warn,
                    format!(
                        "Yahoo Finance quote for {symbol} is in {shown}, not {currency}; ignored"
                    ),
                    SOURCE,
                )
                .with_provider_key(PROVIDER)
                .with_metadata(json!({
                    "symbol": symbol,
                    "expected_currency": currency,
                    "quote_currency": quote_currency,
                })),
            )
            .await;
            return Ok(None);
        }

        let zone = exchange_zone(chart);
        let mut closes: Closes = bars(chart)
            .filter_map(|(timestamp, close)| {
                let close = decimal_of(close?)?;
                // A bar of zero or less is no rate.
                if close <= Decimal::ZERO {
                    return None;
                }
                let date = bar_date(zone, timestamp)?;
                (start_date..=end_date)
                    .contains(&date)
                    .then_some((date, close))
            })
            .collect();
        closes.sort_by_key(|(date, _)| *date);
        Ok(Some(closes))
    }

    /// `Provider::YahooFinance#fetch_security_price`: the price on `date`, or the nearest earlier one
    /// in the ten days before it.
    pub(crate) async fn security_price(
        &self,
        symbol: &str,
        exchange_operating_mic: Option<&str>,
        date: NaiveDate,
    ) -> ProviderResult<Price> {
        let symbol = normalize_symbol(symbol, exchange_operating_mic);
        let key = format!(
            "security_price_{symbol}_{}_{date}",
            exchange_operating_mic.unwrap_or("")
        );
        if let Some(price) = self.cached(&key).and_then(|value| decode_price(&value)) {
            return Ok(price);
        }

        let start = date - Days::new(10);
        let prices = self
            .security_prices(&symbol, exchange_operating_mic, start, date)
            .await
            .map_err(|error| wrap_fetch_error(error, "Failed to fetch security prices: "))?;
        let target = if prices.len() == 1 {
            prices[0].clone()
        } else {
            prices
                .iter()
                .find(|price| price.date == date)
                .or_else(|| {
                    prices
                        .iter()
                        .filter(|price| price.date <= date)
                        .max_by_key(|price| price.date)
                })
                .cloned()
                .ok_or_else(|| {
                    not_found(format!("No price found for {symbol} on or before {date}"))
                })?
        };
        self.cache_result(&key, encode_price(&target));
        Ok(target)
    }

    /// `Provider::YahooFinance#fetch_security_prices`: one price per bar that has a close, dated on
    /// the exchange's calendar and sorted by date.
    pub(crate) async fn security_prices(
        &self,
        symbol: &str,
        exchange_operating_mic: Option<&str>,
        start_date: NaiveDate,
        end_date: NaiveDate,
    ) -> ProviderResult<Vec<Price>> {
        let symbol = normalize_symbol(symbol, exchange_operating_mic);
        validate_date_params(start_date, end_date)?;

        let params = chart_params(start_date, end_date);
        let data = self.fetch_authenticated_chart(&symbol, &params).await?;
        let chart = data
            .pointer("/chart/result/0")
            .filter(|chart| !chart.is_null())
            .ok_or_else(|| not_found(format!("No chart data found for {symbol}")))?;

        let exchange_name = chart
            .pointer("/meta/exchangeName")
            .and_then(Value::as_str)
            .unwrap_or("");
        let raw_currency = match chart.pointer("/meta/currency").and_then(Value::as_str) {
            Some(currency) => currency.to_string(),
            None => default_currency_for_exchange(exchange_name)
                .unwrap_or("USD")
                .to_string(),
        };

        let zone = exchange_zone(chart);
        let mut prices: Vec<Price> = bars(chart)
            .filter_map(|(timestamp, close)| {
                let price = decimal_of(close?)?;
                let date = bar_date(zone, timestamp)?;
                if !(start_date..=end_date).contains(&date) {
                    return None;
                }
                let (currency, price) = normalize_currency_and_price(&raw_currency, price);
                Some(Price {
                    symbol: symbol.clone(),
                    date,
                    price,
                    currency,
                    exchange_operating_mic: exchange_operating_mic.map(str::to_string),
                })
            })
            .collect();
        prices.sort_by_key(|price| price.date);
        Ok(prices)
    }

    /// `Provider::YahooFinance`'s `DebugLogEntry.capture` of a failed chart request.
    async fn log_chart_failure(&self, symbol: &str, error: &ProviderError) {
        let class = exception_class(error);
        tracing::warn!(
            "{}: fetch_chart_data failed for {symbol}: {class}: {}",
            SOURCE,
            error.message
        );
        self.capture(
            DebugLog::new(
                "provider_chart_fetch",
                Level::Warn,
                "Yahoo Finance fetch_chart_data failed",
                SOURCE,
            )
            .with_provider_key(PROVIDER)
            .with_metadata(json!({
                "symbol": symbol,
                "exception_class": class,
                "exception_message": error.message,
            })),
        )
        .await;
    }

    /// The cached value under this provider's prefix, if it has not expired.
    fn cached(&self, key: &str) -> Option<Value> {
        crate::cache::read(&format!("{}_{key}", self.cache_prefix))
    }

    fn cache_result(&self, key: &str, value: Value) {
        crate::cache::write(
            &format!("{}_{key}", self.cache_prefix),
            value,
            CACHE_DURATION,
        );
    }
}

/// `Provider::YahooFinance#validate_date_range!`.
pub fn validate_date_range(start_date: NaiveDate, end_date: NaiveDate) -> ProviderResult<()> {
    if start_date > end_date {
        return Err(invalid_request("Start date cannot be after end date"));
    }
    if start_date
        .checked_add_months(Months::new(60))
        .is_some_and(|limit| end_date > limit)
    {
        return Err(invalid_request("Date range too large (max 5 years)"));
    }
    Ok(())
}

/// `Provider::YahooFinance#validate_date_params!`: the range must be ordered, must not end in the
/// future, and must start within the ten-year lookback. "Today" is UTC, Sure's `Date.current`.
pub fn validate_date_params(start_date: NaiveDate, end_date: NaiveDate) -> ProviderResult<()> {
    if start_date > end_date {
        return Err(invalid_request(format!(
            "Start date ({start_date}) cannot be after end date ({end_date})"
        )));
    }
    let today = today_in("UTC");
    if end_date > today {
        return Err(invalid_request(format!(
            "End date ({end_date}) cannot be in the future"
        )));
    }
    let max_lookback = today
        .checked_sub_months(Months::new(MAX_LOOKBACK_MONTHS))
        .unwrap_or(NaiveDate::MIN);
    if start_date < max_lookback {
        return Err(invalid_request(format!(
            "Start date ({start_date}) exceeds maximum lookback window ({max_lookback})"
        )));
    }
    Ok(())
}

/// `Provider::YahooFinance#chart_period`: Yahoo reads the bounds as instants and picks sessions by
/// their date, so they are UTC, from midnight of the start to the last second of the end.
pub fn chart_period(start_date: NaiveDate, end_date: NaiveDate) -> (i64, i64) {
    let period1 = start_date.and_time(NaiveTime::MIN).and_utc().timestamp();
    let period2 = end_date.and_time(NaiveTime::MIN).and_utc().timestamp() + 86_399;
    (period1, period2)
}

/// The query of a daily chart over the dates.
fn chart_params(start_date: NaiveDate, end_date: NaiveDate) -> Vec<(String, String)> {
    let (period1, period2) = chart_period(start_date, end_date);
    vec![
        ("period1".to_string(), period1.to_string()),
        ("period2".to_string(), period2.to_string()),
        ("interval".to_string(), "1d".to_string()),
        ("includeAdjustedClose".to_string(), "true".to_string()),
    ]
}

/// `Provider::YahooFinance#exchange_zone`: the exchange's time zone, UTC when unknown. Yahoo stamps
/// a bar with its session's opening time, which can fall on the previous day in UTC.
pub fn exchange_zone(chart: &Value) -> chrono_tz::Tz {
    chart
        .pointer("/meta/exchangeTimezoneName")
        .and_then(Value::as_str)
        .and_then(|name| name.parse().ok())
        .unwrap_or(chrono_tz::UTC)
}

/// The date of a bar on the exchange's calendar.
fn bar_date(zone: chrono_tz::Tz, timestamp: i64) -> Option<NaiveDate> {
    DateTime::from_timestamp(timestamp, 0).map(|at| at.with_timezone(&zone).date_naive())
}

/// The `(timestamp, close)` pairs of a chart, in order. A missing close is `None` (a day with no
/// trade).
fn bars(chart: &Value) -> impl Iterator<Item = (i64, Option<&Value>)> {
    let timestamps = chart
        .get("timestamp")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    let closes = chart
        .pointer("/indicators/quote/0/close")
        .and_then(Value::as_array);
    timestamps
        .iter()
        .enumerate()
        .filter_map(move |(index, timestamp)| {
            let timestamp = timestamp.as_i64()?;
            Some((
                timestamp,
                closes
                    .and_then(|closes| closes.get(index))
                    .filter(|value| !value.is_null()),
            ))
        })
}

/// A JSON number or numeric text as a decimal, read without a float (`83.1` stays `83.1`).
fn decimal_of(value: &Value) -> Option<Decimal> {
    match value {
        Value::Number(number) => Decimal::from_str_exact(&number.to_string())
            .or_else(|_| Decimal::from_scientific(&number.to_string()))
            .ok(),
        Value::String(text) => text.trim().parse().ok(),
        _ => None,
    }
}

fn same_currency_rates(currency: &str, start_date: NaiveDate, end_date: NaiveDate) -> Vec<Rate> {
    std::iter::successors(Some(start_date), |date| date.succ_opt())
        .take_while(|date| *date <= end_date)
        .map(|date| Rate {
            date,
            from: currency.to_string(),
            to: currency.to_string(),
            rate: Decimal::ONE,
        })
        .collect()
}

fn invalid_request(message: impl Into<String>) -> ProviderError {
    ProviderError::new(PROVIDER, ErrorKind::InvalidRequest, message)
}

fn not_found(message: impl Into<String>) -> ProviderError {
    ProviderError::new(PROVIDER, ErrorKind::NotFound, message)
}

/// Sure's `raise Error, "#{prefix}#{message}"`. A rate limit or authentication failure is passed
/// on unchanged, so callers can tell a failing provider from a missing pair.
fn wrap_fetch_error(error: ProviderError, prefix: &str) -> ProviderError {
    if matches!(error.kind, ErrorKind::RateLimit | ErrorKind::Authentication) {
        return error;
    }
    ProviderError {
        message: format!("{prefix}{}", error.message),
        ..error
    }
}

fn encode_rate(rate: &Rate) -> Value {
    json!({
        "date": rate.date.to_string(),
        "from": rate.from,
        "to": rate.to,
        "rate": rate.rate.to_string(),
    })
}

fn decode_rate(value: &Value) -> Option<Rate> {
    Some(Rate {
        date: value.get("date")?.as_str()?.parse().ok()?,
        from: value.get("from")?.as_str()?.to_string(),
        to: value.get("to")?.as_str()?.to_string(),
        rate: value.get("rate")?.as_str()?.parse().ok()?,
    })
}

fn encode_rates(rates: &[Rate]) -> Value {
    Value::Array(rates.iter().map(encode_rate).collect())
}

fn decode_rates(value: &Value) -> Option<Vec<Rate>> {
    value.as_array()?.iter().map(decode_rate).collect()
}

fn encode_price(price: &Price) -> Value {
    json!({
        "symbol": price.symbol,
        "date": price.date.to_string(),
        "price": price.price.to_string(),
        "currency": price.currency,
        "exchange_operating_mic": price.exchange_operating_mic,
    })
}

fn decode_price(value: &Value) -> Option<Price> {
    Some(Price {
        symbol: value.get("symbol")?.as_str()?.to_string(),
        date: value.get("date")?.as_str()?.parse().ok()?,
        price: value.get("price")?.as_str()?.parse().ok()?,
        currency: value.get("currency")?.as_str()?.to_string(),
        exchange_operating_mic: value
            .get("exchange_operating_mic")?
            .as_str()
            .map(str::to_string),
    })
}
