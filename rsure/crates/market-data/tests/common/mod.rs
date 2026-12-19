//! Shared test helpers. Sure's provider tests stub HTTP with Mocha and VCR; RSure points the
//! provider at a [`MockServer`] on localhost that answers canned bodies and records each request.
#![allow(dead_code)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};

/// One request the server received.
#[derive(Debug, Clone)]
pub struct Recorded {
    pub path: String,
    /// The decoded query parameters.
    pub query: HashMap<String, String>,
    pub headers: HeaderMap,
}

/// A canned answer.
#[derive(Debug, Clone)]
pub struct Canned {
    pub status: u16,
    pub body: String,
    pub headers: Vec<(String, String)>,
    /// Only answer requests whose query has all of these pairs.
    pub query: Vec<(String, String)>,
}

impl Canned {
    pub fn json(body: serde_json::Value) -> Self {
        Self {
            status: 200,
            body: body.to_string(),
            headers: vec![("content-type".into(), "application/json".into())],
            query: Vec::new(),
        }
    }

    pub fn text(status: u16, body: &str) -> Self {
        Self {
            status,
            body: body.to_string(),
            headers: Vec::new(),
            query: Vec::new(),
        }
    }

    pub fn status(status: u16) -> Self {
        Self::text(status, "")
    }

    /// Only for requests carrying this query parameter.
    pub fn when_query(mut self, key: &str, value: &str) -> Self {
        self.query.push((key.to_string(), value.to_string()));
        self
    }

    pub fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_string(), value.to_string()));
        self
    }
}

#[derive(Default)]
struct Inner {
    /// path → answers, tried in order; the first whose query matches wins.
    routes: HashMap<String, Vec<Canned>>,
    requests: Vec<Recorded>,
}

/// An HTTP server on `127.0.0.1` with canned answers per path. Unknown paths answer 404.
#[derive(Clone)]
pub struct MockServer {
    pub base_url: String,
    inner: Arc<Mutex<Inner>>,
}

impl MockServer {
    pub async fn start() -> Self {
        let inner = Arc::new(Mutex::new(Inner::default()));
        let app = Router::new().fallback(handle).with_state(inner.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        Self {
            base_url: format!("http://{addr}"),
            inner,
        }
    }

    /// Adds an answer for `path` (no query string), after any already added for it.
    pub fn on(&self, path: &str, canned: Canned) -> &Self {
        self.inner
            .lock()
            .unwrap()
            .routes
            .entry(path.to_string())
            .or_default()
            .push(canned);
        self
    }

    /// Every request received so far.
    pub fn requests(&self) -> Vec<Recorded> {
        self.inner.lock().unwrap().requests.clone()
    }

    /// Requests received for `path`.
    pub fn requests_to(&self, path: &str) -> Vec<Recorded> {
        self.requests()
            .into_iter()
            .filter(|r| r.path == path)
            .collect()
    }

    /// A URL on this server.
    pub fn url(&self, path: &str) -> String {
        format!("{}{}", self.base_url, path)
    }
}

async fn handle(State(inner): State<Arc<Mutex<Inner>>>, request: Request) -> Response {
    let path = request.uri().path().to_string();
    let query: HashMap<String, String> = request
        .uri()
        .query()
        .map(|q| {
            url::form_urlencoded::parse(q.as_bytes())
                .into_owned()
                .collect()
        })
        .unwrap_or_default();
    let mut inner = inner.lock().unwrap();
    inner.requests.push(Recorded {
        path: path.clone(),
        query: query.clone(),
        headers: request.headers().clone(),
    });
    let canned = inner.routes.get(&path).and_then(|answers| {
        answers
            .iter()
            .find(|c| c.query.iter().all(|(k, v)| query.get(k) == Some(v)))
            .cloned()
    });
    match canned {
        Some(canned) => {
            let mut builder =
                Response::builder().status(StatusCode::from_u16(canned.status).unwrap());
            for (name, value) in &canned.headers {
                builder = builder.header(name, value);
            }
            builder.body(Body::from(canned.body)).unwrap()
        }
        None => StatusCode::NOT_FOUND.into_response(),
    }
}
