//! Sure: test/models/provider/ibkr_flex_test.rb. Sure stubs HTTP with WebMock; here a local axum
//! server plays the Flex Web Service, answers each operation from a script and records the query
//! parameters. The waits are zero (or milliseconds where a test measures spacing).

use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::header;
use axum::response::Response;
use axum::routing::get;
use chrono::NaiveDate;
use feat_ibkr::flex::{
    FlexClient, FlexError, FlexTiming, MAX_THROTTLE_RETRIES, StatementRange, StatementSource,
};
use tokio::net::TcpListener;

const SUCCESS: &str = "<FlexStatementResponse><Status>Success</Status><ReferenceCode>REF1</ReferenceCode></FlexStatementResponse>";
const THROTTLED: &str = "<FlexStatementResponse><Status>Fail</Status><ErrorCode>1018</ErrorCode>\
    <ErrorMessage>Too many requests have been made from this token. Please try again shortly.</ErrorMessage></FlexStatementResponse>";
const STATEMENT: &str = "<FlexQueryResponse><FlexStatements count=\"0\" /></FlexQueryResponse>";
const PENDING: &str = "<FlexStatementResponse><Status>Warn</Status><ErrorCode>1019</ErrorCode>\
    <ErrorMessage>Statement generation in progress.</ErrorMessage></FlexStatementResponse>";

/// One scripted answer. The last answer of a queue repeats, as Sure's `to_return` does.
#[derive(Clone)]
enum Reply {
    /// HTTP status and body.
    Body(u16, &'static str),
    /// Holds the connection open for this long before answering, so the client times out.
    Hang(Duration, &'static str),
    /// Declares more bytes than it sends, so the client sees the transfer cut off.
    Cut(&'static str),
}

/// One request the server received.
#[derive(Debug, Clone)]
struct Recorded {
    operation: String,
    query: HashMap<String, String>,
}

#[derive(Default)]
struct Script {
    replies: Mutex<HashMap<String, VecDeque<Reply>>>,
    requests: Mutex<Vec<Recorded>>,
}

struct MockFlex {
    base_url: String,
    script: Arc<Script>,
}

impl MockFlex {
    /// Starts the server with a script per operation. Unscripted operations answer HTTP 500.
    async fn start(script: &[(&str, Vec<Reply>)]) -> Self {
        let state = Arc::new(Script::default());
        {
            let mut replies = state.replies.lock().unwrap();
            for (operation, queue) in script {
                replies.insert(operation.to_string(), queue.iter().cloned().collect());
            }
        }
        let app = Router::new()
            .route("/FlexWebService/{operation}", get(handle))
            .with_state(state.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address: SocketAddr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        Self {
            base_url: format!("http://{address}/FlexWebService"),
            script: state,
        }
    }

    fn requests(&self) -> Vec<Recorded> {
        self.script.requests.lock().unwrap().clone()
    }

    fn requests_to(&self, operation: &str) -> Vec<Recorded> {
        self.requests()
            .into_iter()
            .filter(|request| request.operation == operation)
            .collect()
    }
}

async fn handle(
    State(script): State<Arc<Script>>,
    Path(operation): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    script.requests.lock().unwrap().push(Recorded {
        operation: operation.clone(),
        query,
    });
    let reply = {
        let mut replies = script.replies.lock().unwrap();
        match replies.get_mut(&operation) {
            Some(queue) if queue.len() > 1 => queue.pop_front(),
            Some(queue) => queue.front().cloned(),
            None => None,
        }
    }
    .unwrap_or(Reply::Body(500, ""));
    match reply {
        Reply::Body(status, body) => respond(status, body),
        Reply::Hang(delay, body) => {
            tokio::time::sleep(delay).await;
            respond(200, body)
        }
        Reply::Cut(partial) => Response::builder()
            .header(header::CONTENT_LENGTH, "1000")
            .body(Body::from(partial))
            .unwrap(),
    }
}

fn respond(status: u16, body: &'static str) -> Response {
    Response::builder()
        .status(status)
        .body(Body::from(body))
        .unwrap()
}

/// Sure's `setup`: the statement is answered for the reference code `REF1` by default.
fn defaults() -> Vec<(&'static str, Vec<Reply>)> {
    vec![
        ("SendRequest", vec![Reply::Body(200, SUCCESS)]),
        ("GetStatement", vec![Reply::Body(200, STATEMENT)]),
    ]
}

fn instant_timing() -> FlexTiming {
    FlexTiming {
        timeout: Duration::from_secs(10),
        retry_interval: Duration::ZERO,
        request_interval: Duration::ZERO,
        throttle_retry_delay: Duration::ZERO,
    }
}

fn client(mock: &MockFlex) -> FlexClient {
    FlexClient::new("QUERY123", "TOKEN123")
        .unwrap()
        .with_base_url(mock.base_url.clone())
        .with_timing(instant_timing())
}

fn expected(pairs: &[(&str, &str)]) -> HashMap<String, String> {
    pairs
        .iter()
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect()
}

fn api_error_code(error: FlexError) -> Option<String> {
    match error {
        FlexError::Api { error_code, .. } => error_code,
        other => panic!("expected an Api error, got {other:?}"),
    }
}

#[tokio::test]
async fn uses_the_querys_saved_period_when_no_dates_are_given() {
    let mock = MockFlex::start(&defaults()).await;

    let statement = client(&mock).download_statement(None).await.unwrap();

    assert_eq!(STATEMENT, statement);
    let send = mock.requests_to("SendRequest");
    assert_eq!(1, send.len());
    assert_eq!(
        expected(&[("t", "TOKEN123"), ("q", "QUERY123"), ("v", "3")]),
        send[0].query
    );
}

#[tokio::test]
async fn requests_a_date_range_as_fd_and_td_in_yyyymmdd() {
    let mock = MockFlex::start(&defaults()).await;
    let range = StatementRange {
        from: NaiveDate::from_ymd_opt(2024, 5, 8).unwrap(),
        to: NaiveDate::from_ymd_opt(2025, 5, 7).unwrap(),
    };

    client(&mock).download_statement(Some(range)).await.unwrap();

    let send = mock.requests_to("SendRequest");
    assert_eq!(1, send.len());
    assert_eq!(
        expected(&[
            ("t", "TOKEN123"),
            ("q", "QUERY123"),
            ("v", "3"),
            ("fd", "20240508"),
            ("td", "20250507"),
        ]),
        send[0].query
    );
}

#[tokio::test]
async fn waits_and_retries_when_ibkr_says_the_token_made_too_many_requests() {
    let mock = MockFlex::start(&[
        (
            "SendRequest",
            vec![Reply::Body(200, THROTTLED), Reply::Body(200, SUCCESS)],
        ),
        ("GetStatement", vec![Reply::Body(200, STATEMENT)]),
    ])
    .await;
    let client = client(&mock).with_timing(FlexTiming {
        throttle_retry_delay: Duration::from_millis(50),
        ..instant_timing()
    });

    let started = Instant::now();
    let statement = client.download_statement(None).await.unwrap();

    assert_eq!(STATEMENT, statement);
    assert_eq!(2, mock.requests_to("SendRequest").len());
    assert!(started.elapsed() >= Duration::from_millis(50));
}

#[tokio::test]
async fn a_throttled_get_statement_is_retried_too() {
    let mock = MockFlex::start(&[
        ("SendRequest", vec![Reply::Body(200, SUCCESS)]),
        (
            "GetStatement",
            vec![Reply::Body(200, THROTTLED), Reply::Body(200, STATEMENT)],
        ),
    ])
    .await;

    let statement = client(&mock).download_statement(None).await.unwrap();

    assert_eq!(STATEMENT, statement);
    assert_eq!(2, mock.requests_to("GetStatement").len());
}

/// Sure: "calls are spaced to IBKR's per-token limit". Sure's 10-a-minute pacing is scaled to
/// 20 ms so the test runs quickly.
#[tokio::test]
async fn calls_are_spaced_to_ibkrs_per_token_limit() {
    let mock = MockFlex::start(&defaults()).await;
    let client = client(&mock).with_timing(FlexTiming {
        request_interval: Duration::from_millis(20),
        ..instant_timing()
    });

    let started = Instant::now();
    for i in 0..6 {
        let range = StatementRange {
            from: NaiveDate::from_ymd_opt(2024 - i, 1, 1).unwrap(),
            to: NaiveDate::from_ymd_opt(2024 - i, 12, 31).unwrap(),
        };
        client.download_statement(Some(range)).await.unwrap();
    }

    assert_eq!(12, mock.requests().len());
    // Twelve calls leave eleven gaps of at least one interval.
    assert!(started.elapsed() >= Duration::from_millis(11 * 20));
}

/// Sure: "a network retry is spaced to IBKR's per-token limit too". The first attempt times out,
/// which `HttpClient` retries; the retry waits its turn like any call.
#[tokio::test]
async fn a_network_retry_is_spaced_to_ibkrs_per_token_limit_too() {
    let mock = MockFlex::start(&[
        (
            "SendRequest",
            vec![
                Reply::Hang(Duration::from_secs(2), SUCCESS),
                Reply::Body(200, SUCCESS),
            ],
        ),
        ("GetStatement", vec![Reply::Body(200, STATEMENT)]),
    ])
    .await;
    let interval = Duration::from_millis(20);
    let client = client(&mock).with_timing(FlexTiming {
        timeout: Duration::from_millis(200),
        request_interval: interval,
        ..instant_timing()
    });

    let started = Instant::now();
    let statement = client.download_statement(None).await.unwrap();

    assert_eq!(STATEMENT, statement);
    assert_eq!(3, mock.requests().len());
    assert!(started.elapsed() >= 2 * interval);
}

#[tokio::test]
async fn gives_up_on_throttling_after_a_bounded_number_of_retries() {
    let mock = MockFlex::start(&[
        ("SendRequest", vec![Reply::Body(200, THROTTLED)]),
        ("GetStatement", vec![Reply::Body(200, STATEMENT)]),
    ])
    .await;

    let error = client(&mock).download_statement(None).await.unwrap_err();

    assert_eq!(Some("1018".to_string()), api_error_code(error));
    assert_eq!(
        MAX_THROTTLE_RETRIES as usize + 1,
        mock.requests_to("SendRequest").len()
    );
}

/// Sure: "an HTML page or a cut-off GetStatement raises an ApiError without an error code". A
/// maintenance page carries no IBKR code, and a cut-off transfer is not an IBKR answer either, so
/// history import retries it.
#[tokio::test]
async fn an_html_page_or_a_cut_off_get_statement_raises_an_api_error_without_an_error_code() {
    let mock = MockFlex::start(&[
        ("SendRequest", vec![Reply::Body(200, SUCCESS)]),
        (
            "GetStatement",
            vec![
                Reply::Body(200, "<!DOCTYPE html><html><body>Maintenance</body></html>"),
                Reply::Cut("<FlexQueryResponse><Flex"),
            ],
        ),
    ])
    .await;
    let client = client(&mock);

    for _ in 0..2 {
        let error = client.download_statement(None).await.unwrap_err();
        assert_eq!(None, api_error_code(error));
    }
}

/// No Sure test: a pending statement is polled again until IBKR has generated it.
#[tokio::test]
async fn a_pending_statement_is_polled_until_it_is_ready() {
    let mock = MockFlex::start(&[
        ("SendRequest", vec![Reply::Body(200, SUCCESS)]),
        (
            "GetStatement",
            vec![Reply::Body(200, PENDING), Reply::Body(200, STATEMENT)],
        ),
    ])
    .await;

    let statement = client(&mock).download_statement(None).await.unwrap();

    assert_eq!(STATEMENT, statement);
    assert_eq!(2, mock.requests_to("GetStatement").len());
}

/// No Sure test: blank query id or token is a configuration error, and both are stripped.
#[test]
fn blank_query_id_or_token_is_a_configuration_error() {
    assert_eq!(
        Err(FlexError::Configuration("query_id is required".into())),
        FlexClient::new("  ", "TOKEN123").map(|_| ())
    );
    assert_eq!(
        Err(FlexError::Configuration("token is required".into())),
        FlexClient::new("QUERY123", "").map(|_| ())
    );
}

/// No Sure test: the token never reaches a log line through `Debug`.
#[test]
fn debug_hides_the_token() {
    let client = FlexClient::new(" QUERY123 ", " TOKEN123 ").unwrap();

    let debug = format!("{client:?}");

    assert!(debug.contains("[FILTERED]"));
    assert!(!debug.contains("TOKEN123"));
}
