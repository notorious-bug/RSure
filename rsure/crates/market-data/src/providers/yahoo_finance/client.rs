//! The HTTP side of `Provider::YahooFinance`: the chart client, the authenticated client, the
//! cookie-and-crumb client, retries, the process-wide request pacing, and the crumb cache.
//!
//! Requests go through reqwest directly rather than [`crate::http::HttpClient`]. Sure paces every
//! attempt, retries included, and its cookie client keeps the answer of a 404 that still sets the
//! cookie; `HttpClient` offers neither a per-attempt hook nor non-raising statuses.

use std::sync::OnceLock;
use std::time::Duration;

use reqwest::header::{self, HeaderMap};
use serde_json::{Value, json};
use tokio::sync::Mutex;
use tokio::time::Instant;

use super::{PROVIDER, YahooFinance};
use crate::http::min_interval_from_env;
use crate::provider::{ErrorKind, ProviderError, ProviderResult};

/// `Provider::YahooFinance::MIN_REQUEST_INTERVAL` (seconds).
pub const MIN_REQUEST_INTERVAL: Duration = Duration::from_millis(500);
/// `Provider::YahooFinance::MAX_REQUEST_WAIT` (seconds): the longest an attempt queues for a slot.
pub const MAX_REQUEST_WAIT: Duration = Duration::from_secs(30);
/// `Provider::YahooFinance::MAX_CRUMB_CACHE_DURATION`: a cookie's own lifetime is capped at this.
pub const MAX_CRUMB_CACHE_DURATION: Duration = Duration::from_secs(60 * 60);
/// Statuses retried like a timeout (`retry_statuses` of Sure's `:retry` middleware).
pub const RETRY_STATUSES: [u16; 5] = [429, 500, 502, 503, 504];
/// Crumb bodies Yahoo sends when it refuses the request: a crumb of this text is a rate limit.
pub const INVALID_CRUMBS: [&str; 1] = ["too many requests"];
/// Modern browser user agents, rotated per request (yfinance PR #2277, as Sure lists them).
pub const USER_AGENTS: [&str; 5] = [
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/145.0.0.0 Safari/537.36",
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/145.0.0.0 Safari/537.36",
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 15_7_4) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15",
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/145.0.0.0 Safari/537.36 Edg/145.0.0.0",
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:148.0) Gecko/20100101 Firefox/148.0",
];

/// Messages of transport failures. [`exception_class`] recognises them, so keep them in step.
const TIMEOUT_MESSAGE: &str = "Yahoo Finance request timed out";
const CONNECTION_MESSAGE: &str = "Yahoo Finance connection failed";
const TRANSPORT_MESSAGE: &str = "Yahoo Finance request failed";

/// The default `YAHOO_FINANCE_MAX_RETRIES`.
pub const DEFAULT_MAX_RETRIES: u32 = 5;
/// The default `YAHOO_FINANCE_RETRY_INTERVAL` (seconds).
pub const DEFAULT_RETRY_INTERVAL: Duration = Duration::from_secs(1);

/// The body and status of a response that is not parsed as JSON (the cookie and crumb endpoints).
#[derive(Debug, Clone)]
pub struct RawResponse {
    pub status: u16,
    pub headers: HeaderMap,
    pub body: String,
}

/// The Yahoo HTTP client shared by one provider instance: timeouts, retry policy and pacing.
#[derive(Debug, Clone)]
pub struct Client {
    http: reqwest::Client,
    /// Retries after the first attempt of a retried request.
    pub max_retries: u32,
    /// Wait before the first retry; each later wait doubles.
    pub retry_interval: Duration,
    /// Least time between two attempts of any Yahoo client in this process. Zero turns pacing off.
    pub min_interval: Duration,
    /// Longest an attempt queues for its slot; beyond that it waits this long and goes.
    pub max_wait: Duration,
}

/// The process-wide pacing clock: when the last attempt claimed its slot. Every instance shares
/// it, so one request budget covers the whole process, as Sure's shared request slots do.
static CLOCK: OnceLock<Mutex<Option<Instant>>> = OnceLock::new();

impl Client {
    /// # Panics
    /// If the TLS backend cannot be initialised, which only happens on a broken build.
    pub fn new(
        max_retries: u32,
        retry_interval: Duration,
        min_interval: Duration,
        max_wait: Duration,
    ) -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .connect_timeout(Duration::from_secs(5))
            .build()
            .expect("the HTTP client builds");
        Self {
            http,
            max_retries,
            retry_interval,
            min_interval,
            max_wait,
        }
    }

    /// The settings from the `YAHOO_FINANCE_*` environment variables. A value that does not parse
    /// falls back to its default with a warning, so a typo cannot stop every price import.
    pub fn from_env() -> Self {
        let max_retries = match std::env::var("YAHOO_FINANCE_MAX_RETRIES") {
            Ok(value) => value.trim().parse().unwrap_or_else(|_| {
                tracing::warn!("YAHOO_FINANCE_MAX_RETRIES must be a whole number, got {value:?}; using the default");
                DEFAULT_MAX_RETRIES
            }),
            Err(_) => DEFAULT_MAX_RETRIES,
        };
        let retry_interval = match std::env::var("YAHOO_FINANCE_RETRY_INTERVAL") {
            Ok(value) => match value.trim().parse::<f64>() {
                Ok(seconds) if seconds.is_finite() && seconds >= 0.0 => {
                    Duration::from_secs_f64(seconds)
                }
                _ => {
                    tracing::warn!(
                        "YAHOO_FINANCE_RETRY_INTERVAL must be a number of seconds, got {value:?}; using the default"
                    );
                    DEFAULT_RETRY_INTERVAL
                }
            },
            Err(_) => DEFAULT_RETRY_INTERVAL,
        };
        let max_wait = match std::env::var("YAHOO_FINANCE_MAX_REQUEST_WAIT") {
            Ok(value) => match value.trim().parse::<f64>() {
                Ok(seconds) if seconds.is_finite() && seconds > 0.0 => {
                    Duration::from_secs_f64(seconds)
                }
                _ => {
                    tracing::warn!(
                        "YAHOO_FINANCE_MAX_REQUEST_WAIT must be a positive number of seconds, got {value:?}; using the default"
                    );
                    MAX_REQUEST_WAIT
                }
            },
            Err(_) => MAX_REQUEST_WAIT,
        };
        let min_interval = min_interval_from_env("YAHOO_FINANCE", MIN_REQUEST_INTERVAL);
        Self::new(max_retries, retry_interval, min_interval, max_wait)
    }

    /// The chart and authenticated requests: `Accept: application/json`, the browser headers, and
    /// `Cookie` when given. Retries the statuses of [`RETRY_STATUSES`] and timeouts, and turns a
    /// non-2xx answer into an error (`raise_error`): 429 is a rate limit, 401 an authentication
    /// failure.
    pub async fn get_json(
        &self,
        url: &str,
        query: &[(String, String)],
        cookie: Option<&str>,
    ) -> ProviderResult<Value> {
        let mut attempt = 0;
        loop {
            self.pace().await;
            let mut request = self
                .http
                .get(url)
                .query(query)
                .header(header::USER_AGENT, random_user_agent())
                .header(header::ACCEPT, "application/json")
                .header(header::ACCEPT_LANGUAGE, "en-US,en;q=0.9")
                .header(header::CACHE_CONTROL, "no-cache")
                .header(header::PRAGMA, "no-cache");
            if let Some(cookie) = cookie {
                request = request.header(header::COOKIE, cookie);
            }
            let retriable = attempt < self.max_retries;
            match request.send().await {
                Ok(response) => {
                    let status = response.status().as_u16();
                    let body = response
                        .text()
                        .await
                        .map_err(|error| transport_error(&error))?;
                    if (200..300).contains(&status) {
                        return parse_json(&body);
                    }
                    if RETRY_STATUSES.contains(&status) && retriable {
                        self.wait_before_retry(attempt).await;
                        attempt += 1;
                        continue;
                    }
                    return Err(status_error(status, body));
                }
                Err(error) if retriable && is_retriable(&error) => {
                    self.wait_before_retry(attempt).await;
                    attempt += 1;
                }
                Err(error) => return Err(transport_error(&error)),
            }
        }
    }

    /// The cookie and crumb client: no retries and no error statuses. `fc.yahoo.com` answers 404
    /// yet sets the cookie, so the status is for the caller to read.
    pub async fn get_raw(
        &self,
        url: &str,
        headers: &[(&str, String)],
    ) -> ProviderResult<RawResponse> {
        self.pace().await;
        let mut request = self
            .http
            .get(url)
            .header(header::USER_AGENT, random_user_agent())
            .header(header::ACCEPT, "*/*")
            .header(header::ACCEPT_LANGUAGE, "en-US,en;q=0.9");
        for (name, value) in headers {
            request = request.header(*name, value.as_str());
        }
        let response = request
            .send()
            .await
            .map_err(|error| transport_error(&error))?;
        let status = response.status().as_u16();
        let headers = response.headers().clone();
        let body = response
            .text()
            .await
            .map_err(|error| transport_error(&error))?;
        Ok(RawResponse {
            status,
            headers,
            body,
        })
    }

    /// `Provider::YahooFinance#wait_for_request_slot`: waits for this attempt's slot in the
    /// process-wide clock. Pacing is off when `min_interval` is zero.
    pub async fn pace(&self) {
        if self.min_interval.is_zero() {
            return;
        }
        let clock = CLOCK.get_or_init(|| Mutex::new(None));
        let slot = {
            let mut last = clock.lock().await;
            claim_slot(&mut last, Instant::now(), self.min_interval, self.max_wait)
        };
        tokio::time::sleep_until(slot).await;
    }

    async fn wait_before_retry(&self, attempt: u32) {
        tokio::time::sleep(self.retry_wait(attempt)).await;
    }

    /// Faraday's backoff: the interval doubles per retry, with up to half of it added at random.
    fn retry_wait(&self, attempt: u32) -> Duration {
        let base = self.retry_interval.as_secs_f64()
            * 2f64.powi(i32::try_from(attempt).unwrap_or(i32::MAX));
        let jitter = rand::random::<f64>() * 0.5 * base;
        Duration::from_secs_f64(base + jitter)
    }
}

/// Claims the next slot for an attempt: `interval` after the previous claim and no earlier than
/// `now`. When that slot is more than `max_wait` away, the attempt waits `max_wait` without
/// claiming one, so requests beyond the horizon go together rather than queueing forever.
pub fn claim_slot(
    last: &mut Option<Instant>,
    now: Instant,
    interval: Duration,
    max_wait: Duration,
) -> Instant {
    let earliest = last.map_or(now, |previous| (previous + interval).max(now));
    if earliest.duration_since(now) > max_wait {
        return now + max_wait;
    }
    *last = Some(earliest);
    earliest
}

/// `Provider::YahooFinance#random_user_agent`.
pub fn random_user_agent() -> &'static str {
    USER_AGENTS[rand::random_range(0..USER_AGENTS.len())]
}

fn is_retriable(error: &reqwest::Error) -> bool {
    error.is_timeout() || error.is_connect()
}

fn transport_error(error: &reqwest::Error) -> ProviderError {
    let message = if error.is_timeout() {
        TIMEOUT_MESSAGE
    } else if error.is_connect() {
        CONNECTION_MESSAGE
    } else {
        TRANSPORT_MESSAGE
    };
    ProviderError::new(PROVIDER, ErrorKind::Unreachable, message)
}

fn status_error(status: u16, body: String) -> ProviderError {
    let error = match status {
        429 => ProviderError::new(
            PROVIDER,
            ErrorKind::RateLimit,
            "Yahoo Finance rate limit exceeded",
        ),
        401 => ProviderError::new(
            PROVIDER,
            ErrorKind::Authentication,
            "Yahoo Finance authentication failed (invalid crumb)",
        ),
        _ => ProviderError::new(
            PROVIDER,
            ErrorKind::Http(status),
            format!("the server responded with status {status}"),
        ),
    };
    error.with_details(body)
}

fn parse_json(body: &str) -> ProviderResult<Value> {
    serde_json::from_str(body).map_err(|error| {
        ProviderError::new(
            PROVIDER,
            ErrorKind::InvalidResponse,
            format!("Invalid response format: {error}"),
        )
    })
}

/// The name of the Faraday exception Sure's debug log records for a failed request.
pub fn exception_class(error: &ProviderError) -> &'static str {
    match error.kind {
        ErrorKind::RateLimit => "Faraday::TooManyRequestsError",
        ErrorKind::Authentication => "Faraday::UnauthorizedError",
        ErrorKind::Http(status) if status >= 500 => "Faraday::ServerError",
        ErrorKind::Http(_) => "Faraday::ClientError",
        ErrorKind::Unreachable if error.message == TIMEOUT_MESSAGE => "Faraday::TimeoutError",
        ErrorKind::Unreachable => "Faraday::ConnectionFailed",
        ErrorKind::InvalidResponse => "JSON::ParserError",
        ErrorKind::NotFound | ErrorKind::InvalidRequest => "Error",
    }
}

/// `Provider::YahooFinance#extract_cookie`: the first `Set-Cookie` pair, up to its first `;`.
pub fn extract_cookie(headers: &HeaderMap) -> Option<String> {
    let value = headers.get(header::SET_COOKIE)?.to_str().ok()?;
    if value.trim().is_empty() {
        return None;
    }
    value.split(';').next().map(str::to_string)
}

/// `Provider::YahooFinance#extract_cookie_max_age`: the `Max-Age` of the first `Set-Cookie`.
pub fn extract_cookie_max_age(headers: &HeaderMap) -> Option<Duration> {
    let value = headers.get(header::SET_COOKIE)?.to_str().ok()?;
    // Lowercasing keeps every byte offset, so the index found below is valid in `value`.
    let lower = value.to_ascii_lowercase();
    let start = lower.find("max-age=")? + "max-age=".len();
    let digits: String = value[start..]
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse::<u64>().ok().map(Duration::from_secs)
}

/// `Provider::YahooFinance#valid_crumb?`.
pub fn valid_crumb(crumb: &str) -> bool {
    let crumb = crumb.trim();
    !crumb.is_empty() && !INVALID_CRUMBS.contains(&crumb.to_lowercase().as_str())
}

impl YahooFinance {
    /// `Provider::YahooFinance#fetch_authenticated_chart`: one chart request on the anonymous
    /// client. When Yahoo answers Unauthorized, the body or a 401, the crumb cache is cleared and
    /// the request is repeated once with a fresh cookie and crumb.
    pub async fn fetch_authenticated_chart(
        &self,
        symbol: &str,
        params: &[(String, String)],
    ) -> ProviderResult<Value> {
        let url = self.chart_url(symbol);
        let anonymous = self.client().get_json(&url, params, None).await;
        let needs_auth = match &anonymous {
            Ok(data) => is_unauthorized_body(data),
            Err(error) if error.kind == ErrorKind::Authentication => true,
            Err(_) => false,
        };
        if !needs_auth {
            return anonymous;
        }

        self.clear_crumb_cache();
        let (cookie, crumb) = self.fetch_cookie_and_crumb().await?;
        let mut query = params.to_vec();
        query.push(("crumb".to_string(), crumb));
        let data = self
            .client()
            .get_json(&url, &query, Some(&cookie))
            .await
            .map_err(|error| {
                if error.kind == ErrorKind::Authentication {
                    auth_after_refresh()
                } else {
                    error
                }
            })?;
        if is_unauthorized_body(&data) {
            return Err(auth_after_refresh());
        }
        Ok(data)
    }

    /// `Provider::YahooFinance#fetch_cookie_and_crumb`: the cached pair when its crumb is valid,
    /// else a new one, cached for the cookie's lifetime (at most an hour).
    pub async fn fetch_cookie_and_crumb(&self) -> ProviderResult<(String, String)> {
        let key = self.crumb_cache_key();
        if let Some(cached) = crate::cache::read(&key) {
            if let Some((cookie, crumb)) =
                cached_pair(&cached).filter(|(_, crumb)| valid_crumb(crumb))
            {
                return Ok((cookie, crumb));
            }
            crate::cache::delete(&key);
        }

        let (cookie, crumb, lifetime) = self.request_cookie_and_crumb().await.map_err(|error| {
            if error.kind == ErrorKind::Unreachable {
                ProviderError::new(
                    PROVIDER,
                    ErrorKind::Authentication,
                    format!(
                        "Failed to authenticate with Yahoo Finance: {}",
                        error.message
                    ),
                )
            } else {
                error
            }
        })?;
        crate::cache::write(&key, json!([cookie, crumb]), lifetime);
        Ok((cookie, crumb))
    }

    /// `Provider::YahooFinance#request_cookie_and_crumb`: asks Yahoo for a cookie, then a crumb
    /// with that cookie. Returns the cookie, the crumb and how long to cache them.
    pub async fn request_cookie_and_crumb(&self) -> ProviderResult<(String, String, Duration)> {
        let cookie_response = self.client().get_raw(&self.cookie_url, &[]).await?;
        if cookie_response.status == 429 {
            return Err(rate_limited(cookie_response.status));
        }
        let cookie = extract_cookie(&cookie_response.headers)
            .ok_or_else(|| auth_error("Failed to obtain Yahoo Finance cookie"))?;
        let max_age = extract_cookie_max_age(&cookie_response.headers);

        let crumb_url = format!("{}/v1/test/getcrumb", self.base_url);
        let crumb_response = self
            .client()
            .get_raw(&crumb_url, &[("Cookie", cookie.clone())])
            .await?;
        if crumb_response.status == 429 {
            return Err(rate_limited(crumb_response.status));
        }
        if !(200..300).contains(&crumb_response.status) {
            return Err(auth_error("Failed to obtain Yahoo Finance crumb"));
        }
        let crumb = crumb_response.body.trim().to_string();
        if !valid_crumb(&crumb) {
            return Err(if INVALID_CRUMBS.contains(&crumb.to_lowercase().as_str()) {
                rate_limited(crumb_response.status)
            } else {
                auth_error("Failed to obtain Yahoo Finance crumb")
            });
        }

        let lifetime = max_age
            .unwrap_or(MAX_CRUMB_CACHE_DURATION)
            .min(MAX_CRUMB_CACHE_DURATION);
        Ok((cookie, crumb, lifetime))
    }

    /// `Provider::YahooFinance#clear_crumb_cache`.
    pub fn clear_crumb_cache(&self) {
        crate::cache::delete(&self.crumb_cache_key());
    }

    fn crumb_cache_key(&self) -> String {
        format!("{}_auth_crumb", self.cache_prefix)
    }

    fn chart_url(&self, symbol: &str) -> String {
        format!("{}/v8/finance/chart/{symbol}", self.base_url)
    }
}

fn is_unauthorized_body(data: &Value) -> bool {
    data.pointer("/chart/error/code").and_then(Value::as_str) == Some("Unauthorized")
}

fn cached_pair(cached: &Value) -> Option<(String, String)> {
    let pair = cached.as_array()?;
    Some((
        pair.first()?.as_str()?.to_string(),
        pair.get(1)?.as_str()?.to_string(),
    ))
}

fn auth_error(message: &str) -> ProviderError {
    ProviderError::new(PROVIDER, ErrorKind::Authentication, message)
}

fn auth_after_refresh() -> ProviderError {
    auth_error("Yahoo Finance authentication failed after crumb refresh")
}

fn rate_limited(status: u16) -> ProviderError {
    ProviderError::new(
        PROVIDER,
        ErrorKind::RateLimit,
        "Yahoo Finance rate limit exceeded",
    )
    .with_details(status.to_string())
}
