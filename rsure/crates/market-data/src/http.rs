//! The outbound HTTP client every provider uses: Sure's Faraday stack (timeouts, the `retry`
//! middleware, `raise_error`), `Provider::RateLimitable#throttle_request` and
//! `Provider::HttpTransport`.
//!
//! - Every attempt, retries included, first waits until `min_interval` has passed since the
//!   previous attempt of the same client (Sure registers its throttle after `:retry` for this).
//! - Timeouts and failed connections are retried up to `max_retries` times with exponential
//!   backoff and jitter (Faraday's `interval`, `backoff_factor`, `interval_randomness`). HTTP error
//!   statuses are retried only when listed in `retry_statuses` (empty by default, as in Faraday).
//! - A 429 becomes [`ErrorKind::RateLimit`], another 4xx or 5xx [`ErrorKind::Http`], and a request
//!   with no response [`ErrorKind::Unreachable`]. The message carries only the error class, never
//!   the URL, because these are logged.
//!
//! WS-31 (Interactive Brokers) reuses this client for the Flex service.

use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use tokio::sync::Mutex;
use tokio::time::Instant;

use crate::provider::{ErrorKind, ProviderError, ProviderResult};

/// How a client retries and paces its requests.
#[derive(Debug, Clone)]
pub struct HttpSettings {
    /// Total time for one attempt (`faraday.options.timeout`).
    pub timeout: Duration,
    /// Time to open the connection (`faraday.options.open_timeout`).
    pub connect_timeout: Duration,
    /// Retries after the first attempt.
    pub max_retries: u32,
    /// Wait before the first retry (`interval`).
    pub retry_interval: Duration,
    /// Each later wait is multiplied by this (`backoff_factor`).
    pub backoff_factor: f64,
    /// Up to this fraction of the wait is added at random (`interval_randomness`).
    pub interval_randomness: f64,
    /// Least time between two attempts (`MIN_REQUEST_INTERVAL`). Zero turns pacing off.
    pub min_interval: Duration,
    /// Sent as `User-Agent` when set.
    pub user_agent: Option<String>,
    /// Keep cookies between requests (Yahoo's consent cookie).
    pub cookies: bool,
    /// HTTP statuses retried like a timeout (Faraday's `retry_statuses`).
    pub retry_statuses: Vec<u16>,
}

impl Default for HttpSettings {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(20),
            connect_timeout: Duration::from_secs(5),
            max_retries: 3,
            retry_interval: Duration::from_millis(500),
            backoff_factor: 2.0,
            interval_randomness: 0.5,
            min_interval: Duration::ZERO,
            user_agent: None,
            cookies: false,
            retry_statuses: Vec::new(),
        }
    }
}

/// A response with a 2xx status.
#[derive(Debug, Clone)]
pub struct HttpResponse {
    pub status: u16,
    pub headers: reqwest::header::HeaderMap,
    pub body: String,
}

impl HttpResponse {
    /// The body as JSON; an unreadable body is [`ErrorKind::InvalidResponse`].
    pub fn json(&self, provider: &'static str) -> ProviderResult<Value> {
        serde_json::from_str(&self.body).map_err(|error| {
            ProviderError::new(
                provider,
                ErrorKind::InvalidResponse,
                format!("Invalid {} response: {error}", display_name(provider)),
            )
        })
    }
}

/// One provider's client. Cheap to clone; clones share the pacing clock and cookies.
#[derive(Clone)]
pub struct HttpClient {
    provider: &'static str,
    inner: reqwest::Client,
    settings: Arc<HttpSettings>,
    last_attempt: Arc<Mutex<Option<Instant>>>,
}

impl HttpClient {
    /// # Panics
    /// If the TLS backend cannot be initialised, which only happens on a broken build.
    pub fn new(provider: &'static str, settings: HttpSettings) -> Self {
        let mut builder = reqwest::Client::builder()
            .timeout(settings.timeout)
            .connect_timeout(settings.connect_timeout.min(settings.timeout))
            .cookie_store(settings.cookies);
        if let Some(agent) = &settings.user_agent {
            builder = builder.user_agent(agent.clone());
        }
        let inner = builder.build().expect("the HTTP client builds");
        Self {
            provider,
            inner,
            settings: Arc::new(settings),
            last_attempt: Arc::new(Mutex::new(None)),
        }
    }

    pub fn settings(&self) -> &HttpSettings {
        &self.settings
    }

    /// GET `url` with `query` parameters and extra `headers`; see the module docs for retries and
    /// errors.
    pub async fn get(
        &self,
        url: &str,
        query: &[(&str, String)],
        headers: &[(&str, String)],
    ) -> ProviderResult<HttpResponse> {
        let mut attempt = 0;
        loop {
            self.throttle().await;
            let mut request = self.inner.get(url).query(query);
            for (name, value) in headers {
                request = request.header(*name, value);
            }
            match request.send().await {
                Ok(response)
                    if attempt < self.settings.max_retries
                        && self
                            .settings
                            .retry_statuses
                            .contains(&response.status().as_u16()) =>
                {
                    tokio::time::sleep(self.retry_wait(attempt)).await;
                    attempt += 1;
                }
                Ok(response) => return self.read(response).await,
                Err(error) if attempt < self.settings.max_retries && retriable(&error) => {
                    tokio::time::sleep(self.retry_wait(attempt)).await;
                    attempt += 1;
                }
                Err(error) => return Err(self.transport_error(&error)),
            }
        }
    }

    /// GET and parse the body as JSON, with `Accept: application/json`.
    pub async fn get_json(&self, url: &str, query: &[(&str, String)]) -> ProviderResult<Value> {
        self.get(url, query, &[("Accept", "application/json".to_string())])
            .await?
            .json(self.provider)
    }

    async fn read(&self, response: reqwest::Response) -> ProviderResult<HttpResponse> {
        let status = response.status().as_u16();
        let headers = response.headers().clone();
        let body = response
            .text()
            .await
            .map_err(|error| self.transport_error(&error))?;
        if (200..300).contains(&status) {
            return Ok(HttpResponse {
                status,
                headers,
                body,
            });
        }
        let name = display_name(self.provider);
        let error = if status == 429 {
            ProviderError::new(
                self.provider,
                ErrorKind::RateLimit,
                format!("{name} rate limit exceeded"),
            )
        } else {
            ProviderError::new(
                self.provider,
                ErrorKind::Http(status),
                format!("the server responded with status {status}"),
            )
        };
        Err(error.with_details(body))
    }

    /// `throttle_request`, run before every attempt.
    async fn throttle(&self) {
        let min = self.settings.min_interval;
        if min.is_zero() {
            return;
        }
        let mut last = self.last_attempt.lock().await;
        if let Some(previous) = *last {
            let next = previous + min;
            let now = Instant::now();
            if next > now {
                tokio::time::sleep_until(next).await;
            }
        }
        *last = Some(Instant::now());
    }

    fn retry_wait(&self, attempt: u32) -> Duration {
        let base = self.settings.retry_interval.as_secs_f64()
            * self
                .settings
                .backoff_factor
                .powi(i32::try_from(attempt).unwrap_or(i32::MAX));
        let jitter = if self.settings.interval_randomness > 0.0 {
            rand::random::<f64>() * self.settings.interval_randomness * base
        } else {
            0.0
        };
        Duration::from_secs_f64(base + jitter)
    }

    /// `Provider::HttpTransport#translate_transport_errors`: only the error class, never the URL.
    fn transport_error(&self, error: &reqwest::Error) -> ProviderError {
        let class = if error.is_timeout() {
            "Timeout"
        } else if error.is_connect() {
            "ConnectionFailed"
        } else if error.is_decode() || error.is_body() {
            "BadResponse"
        } else {
            "TransportError"
        };
        ProviderError::new(
            self.provider,
            ErrorKind::Unreachable,
            format!("{} is unavailable ({class})", display_name(self.provider)),
        )
    }
}

/// Faraday's retry exceptions: timeouts and connections that never opened.
fn retriable(error: &reqwest::Error) -> bool {
    error.is_timeout() || error.is_connect()
}

/// The provider's name as Sure's error messages write it (`Frankfurter`, `YahooFinance`).
pub fn display_name(provider: &str) -> &'static str {
    match provider {
        "frankfurter" => "Frankfurter",
        "yahoo_finance" => "YahooFinance",
        "ibkr_flex" => "IbkrFlex",
        _ => "Provider",
    }
}

/// `<PREFIX>_MIN_REQUEST_INTERVAL` (seconds) from the environment, else `default`. Sure raises on
/// a value that is not a positive number; RSure logs it and keeps the default, so a typo in the
/// environment cannot stop every price import.
pub fn min_interval_from_env(prefix: &str, default: Duration) -> Duration {
    let key = format!("{prefix}_MIN_REQUEST_INTERVAL");
    match std::env::var(&key) {
        Ok(value) => match value.trim().parse::<f64>() {
            Ok(seconds) if seconds.is_finite() && seconds > 0.0 => Duration::from_secs_f64(seconds),
            _ => {
                tracing::warn!(
                    "{key} must be a positive number of seconds, got {value:?}; using the default"
                );
                default
            }
        },
        Err(_) => default,
    }
}
