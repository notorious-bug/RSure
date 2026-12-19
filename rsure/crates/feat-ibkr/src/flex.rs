//! `Provider::IbkrFlex`: the Flex Web Service client. The error types and [`StatementSource`] are
//! the contract the importer is written against; the client fills in the rest.

use std::fmt;
use std::future::Future;
use std::time::Duration;

use chrono::NaiveDate;
use market_data::http::{HttpClient, HttpSettings};
use market_data::provider::ErrorKind;
use quick_xml::Reader;
use quick_xml::events::Event;

/// Errors of a Flex request (`Provider::IbkrFlex::Error` and its subclasses).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FlexError {
    /// IBKR refused the token (codes 1012 and 1015): the credentials need attention.
    #[error("{0}")]
    Authentication(String),
    /// The query id or token is missing or the query is misconfigured (code 1014).
    #[error("{0}")]
    Configuration(String),
    /// Any other failure: an IBKR error code, an HTTP error, a network error after retries, or a
    /// statement still being generated after the last poll.
    #[error("{message}")]
    Api {
        message: String,
        status_code: Option<u16>,
        error_code: Option<String>,
    },
}

impl FlexError {
    /// Whether the credentials need the user's attention (`requires_update`).
    pub fn credentials_error(&self) -> bool {
        matches!(self, Self::Authentication(_) | Self::Configuration(_))
    }
}

/// The statement date range a request asks for (`fd`/`td`); IBKR allows at most 365 days.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatementRange {
    pub from: NaiveDate,
    pub to: NaiveDate,
}

/// Where the importer gets a statement's XML: the Flex client in production, a fake in tests.
pub trait StatementSource: Send + Sync {
    /// Downloads one statement. `None` uses the period saved on the Flex query.
    fn download_statement(
        &self,
        range: Option<StatementRange>,
    ) -> impl Future<Output = Result<String, FlexError>> + Send;
}

/// Sure: `Provider::IbkrFlex::BASE_URL`, the Flex Web Service root.
const BASE_URL: &str = "https://ndcdyn.interactivebrokers.com/AccountManagement/FlexWebService";
const USER_AGENT: &str = "Sure Finance IBKR Flex Client";
/// The provider key `market_data::http` names in its error messages (`IbkrFlex is unavailable`).
const PROVIDER: &str = "ibkr_flex";
/// Sure: `MAX_RETRIES`. Network retries for one call; `HttpClient` applies them.
pub const MAX_RETRIES: u32 = 3;
/// Sure: `MAX_POLL_ATTEMPTS`, the `GetStatement` calls before giving up on a pending statement.
pub const MAX_POLL_ATTEMPTS: u32 = 20;
/// Sure: `MAX_THROTTLE_RETRIES`, the retries of one call after a throttling answer.
pub const MAX_THROTTLE_RETRIES: u32 = 3;
/// Sure: `PENDING_ERROR_CODES`: the statement is still being generated.
const PENDING_ERROR_CODES: [&str; 2] = ["1004", "1019"];
/// Sure: `THROTTLED_ERROR_CODES`: the token or the server is busy, try again shortly.
const THROTTLED_ERROR_CODES: [&str; 3] = ["1001", "1009", "1018"];
/// Sure: `Net::OpenTimeout` and `HTTParty` `timeout: 120`, for each attempt.
const TIMEOUT: Duration = Duration::from_secs(120);

/// The waits Sure hardcodes. Tests set them to zero or milliseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FlexTiming {
    /// Time for one attempt (connect and read).
    pub timeout: Duration,
    /// Wait before the first network retry; doubles on each later one (Sure's `INITIAL_RETRY_DELAY`).
    pub retry_interval: Duration,
    /// Least time between two calls, retries and polls included (Sure's `REQUEST_INTERVAL`).
    pub request_interval: Duration,
    /// Wait before retrying a throttled call (Sure's `THROTTLE_RETRY_DELAY`).
    pub throttle_retry_delay: Duration,
}

impl Default for FlexTiming {
    fn default() -> Self {
        Self {
            timeout: TIMEOUT,
            retry_interval: Duration::from_secs(2),
            request_interval: Duration::from_secs(6),
            throttle_retry_delay: Duration::from_secs(10),
        }
    }
}

/// `Provider::IbkrFlex`: requests a Flex statement and polls until IBKR has generated it.
#[derive(Clone)]
pub struct FlexClient {
    query_id: String,
    token: String,
    base_url: String,
    timing: FlexTiming,
    http: HttpClient,
}

impl fmt::Debug for FlexClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FlexClient")
            .field("query_id", &self.query_id)
            .field("token", &"[FILTERED]")
            .field("base_url", &self.base_url)
            .field("timing", &self.timing)
            .finish()
    }
}

impl FlexClient {
    /// # Errors
    /// [`FlexError::Configuration`] when the query id or the token is blank.
    pub fn new(query_id: &str, token: &str) -> Result<Self, FlexError> {
        let query_id = query_id.trim();
        if query_id.is_empty() {
            return Err(FlexError::Configuration("query_id is required".into()));
        }
        let token = token.trim();
        if token.is_empty() {
            return Err(FlexError::Configuration("token is required".into()));
        }
        let timing = FlexTiming::default();
        Ok(Self {
            query_id: query_id.to_string(),
            token: token.to_string(),
            base_url: BASE_URL.to_string(),
            http: http_client(timing),
            timing,
        })
    }

    /// Points the client at another Flex Web Service root (tests).
    #[must_use]
    pub fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.base_url = base_url.into();
        self
    }

    /// Replaces the waits (tests use zero).
    #[must_use]
    pub fn with_timing(mut self, timing: FlexTiming) -> Self {
        self.timing = timing;
        self.http = http_client(timing);
        self
    }

    /// Calls one operation once, without throttle handling. A non-2xx answer is still an answer:
    /// Sure reads its XML `ErrorCode`. Network failures are already retried by `HttpClient`.
    async fn send_once(
        &self,
        operation: &str,
        query: &[(&str, String)],
    ) -> Result<Answer, FlexError> {
        let url = format!("{}/{operation}", self.base_url);
        match self.http.get(&url, query, &[]).await {
            Ok(response) => Ok(Answer::new(response.status, response.body)),
            Err(error) => match error.kind {
                ErrorKind::Http(status) => {
                    Ok(Answer::new(status, error.details.unwrap_or_default()))
                }
                ErrorKind::RateLimit => Ok(Answer::new(429, error.details.unwrap_or_default())),
                _ => Err(FlexError::Api {
                    message: format!(
                        "Network error after {MAX_RETRIES} retries: {}",
                        error.message
                    ),
                    status_code: None,
                    error_code: None,
                }),
            },
        }
    }

    /// Sure's `flex_get`: retries a throttled answer a bounded number of times.
    async fn flex_get(
        &self,
        operation: &str,
        query: &[(&str, String)],
    ) -> Result<Answer, FlexError> {
        let mut throttled = 0;
        loop {
            let answer = self.send_once(operation, query).await?;
            let is_throttled = answer
                .fields
                .error_code
                .as_deref()
                .is_some_and(|code| THROTTLED_ERROR_CODES.contains(&code));
            if !is_throttled || throttled >= MAX_THROTTLE_RETRIES {
                return Ok(answer);
            }
            throttled += 1;
            tokio::time::sleep(self.timing.throttle_retry_delay).await;
        }
    }

    async fn request_reference_code(&self, query: &[(&str, String)]) -> Result<String, FlexError> {
        let answer = self.flex_get("SendRequest", query).await?;
        if let Some(error) = response_error(&answer) {
            return Err(error);
        }
        answer.fields.reference_code.clone().ok_or(FlexError::Api {
            message: "IBKR Flex did not return a reference code.".into(),
            status_code: Some(answer.status),
            error_code: None,
        })
    }

    async fn poll_statement(&self, reference_code: &str) -> Result<String, FlexError> {
        let mut attempts = 0;
        loop {
            attempts += 1;
            let query = [
                ("t", self.token.clone()),
                ("q", reference_code.to_string()),
                ("v", "3".to_string()),
            ];
            let answer = self.flex_get("GetStatement", &query).await?;
            if answer.fields.has_statement {
                return Ok(answer.body);
            }
            match response_error(&answer) {
                Some(FlexError::Api {
                    error_code: Some(code),
                    ..
                }) if PENDING_ERROR_CODES.contains(&code.as_str()) => {
                    if attempts >= MAX_POLL_ATTEMPTS {
                        return Err(FlexError::Api {
                            message: "IBKR Flex statement is still being generated.".into(),
                            status_code: None,
                            error_code: Some(code),
                        });
                    }
                }
                Some(error) => return Err(error),
                None => {
                    return Err(FlexError::Api {
                        message: "IBKR Flex returned an unexpected response.".into(),
                        status_code: Some(answer.status),
                        error_code: None,
                    });
                }
            }
        }
    }
}

impl StatementSource for FlexClient {
    async fn download_statement(&self, range: Option<StatementRange>) -> Result<String, FlexError> {
        let mut query = vec![
            ("t", self.token.clone()),
            ("q", self.query_id.clone()),
            ("v", "3".to_string()),
        ];
        // Without dates IBKR uses the period saved on the query.
        if let Some(range) = range {
            query.push(("fd", range.from.format("%Y%m%d").to_string()));
            query.push(("td", range.to.format("%Y%m%d").to_string()));
        }
        let reference_code = self.request_reference_code(&query).await?;
        self.poll_statement(&reference_code).await
    }
}

fn http_client(timing: FlexTiming) -> HttpClient {
    HttpClient::new(
        PROVIDER,
        HttpSettings {
            timeout: timing.timeout,
            connect_timeout: timing.timeout,
            max_retries: MAX_RETRIES,
            retry_interval: timing.retry_interval,
            backoff_factor: 2.0,
            // Sure's jitter adds up to a quarter of the wait.
            interval_randomness: 0.25,
            min_interval: timing.request_interval,
            user_agent: Some(USER_AGENT.to_string()),
            ..HttpSettings::default()
        },
    )
}

/// What one call answered: the HTTP status, the body, and the fields read from its XML.
struct Answer {
    status: u16,
    body: String,
    fields: Fields,
}

impl Answer {
    fn new(status: u16, body: String) -> Self {
        let fields = Fields::read(&body);
        Self {
            status,
            body,
            fields,
        }
    }
}

/// The first `ReferenceCode`, `ErrorCode` and `ErrorMessage` text (stripped, blank is absent) and
/// whether a `FlexQueryResponse` element exists.
#[derive(Debug, Default)]
struct Fields {
    reference_code: Option<String>,
    error_code: Option<String>,
    error_message: Option<String>,
    has_statement: bool,
}

impl Fields {
    fn read(body: &str) -> Self {
        let mut fields = Self::default();
        let mut reader = Reader::from_str(body);
        reader.config_mut().trim_text(true);
        // Sure parses leniently (Nokogiri), so a malformed body still yields the codes it has.
        reader.config_mut().check_end_names = false;

        // Only the first element of each name counts, as Sure's `at_xpath` does.
        let mut seen: Vec<&'static str> = Vec::new();
        let mut capture: Option<(&'static str, String)> = None;
        while let Ok(event) = reader.read_event() {
            let empty = matches!(event, Event::Empty(_));
            match event {
                Event::Eof => break,
                Event::Start(start) | Event::Empty(start) => {
                    let name = start.local_name().into_inner();
                    if name == "FlexQueryResponse" {
                        fields.has_statement = true;
                    }
                    if let Some(key) = tracked_element(name)
                        && !seen.contains(&key)
                    {
                        seen.push(key);
                        if empty {
                            fields.store(key, String::new());
                        } else {
                            capture = Some((key, String::new()));
                        }
                    }
                }
                Event::Text(text) => {
                    if let Some((_, buffer)) = capture.as_mut() {
                        buffer.push_str(&text.xml10_content());
                    }
                }
                Event::End(end) => {
                    let closes = capture
                        .as_ref()
                        .is_some_and(|(key, _)| *key == end.local_name().into_inner());
                    if closes && let Some((key, text)) = capture.take() {
                        fields.store(key, text);
                    }
                }
                _ => {}
            }
        }
        fields
    }

    fn store(&mut self, key: &str, text: String) {
        let value = Some(text.trim().to_string()).filter(|text| !text.is_empty());
        match key {
            "ReferenceCode" => self.reference_code = value,
            "ErrorCode" => self.error_code = value,
            _ => self.error_message = value,
        }
    }
}

fn tracked_element(name: &str) -> Option<&'static str> {
    ["ReferenceCode", "ErrorCode", "ErrorMessage"]
        .into_iter()
        .find(|key| *key == name)
}

/// Sure's `response_error`: `None` when the answer is a success.
fn response_error(answer: &Answer) -> Option<FlexError> {
    let code = answer.fields.error_code.as_deref();
    let success = (200..300).contains(&answer.status);
    if code.is_none() && success {
        return None;
    }
    let message = answer
        .fields
        .error_message
        .clone()
        .unwrap_or_else(|| "IBKR Flex request failed".to_string());
    Some(match code {
        Some("1012" | "1015") => FlexError::Authentication(message),
        Some("1014") => FlexError::Configuration(message),
        _ => FlexError::Api {
            message,
            status_code: Some(answer.status),
            error_code: code.map(str::to_string),
        },
    })
}
