//! The page-test harness for the holdings pages: the signed-in test client over the feature's
//! routes, and the `assert_select` checks as CSS queries over the response body.
#![allow(dead_code)]

#[path = "keyed.rs"]
pub mod keyed;

use std::sync::Mutex;

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum_extra::extract::cookie::SignedCookieJar;
use chrono::{NaiveDate, NaiveDateTime, Utc};
use kernel::AppState;
use kernel::auth::flash::{self, Flash};
use kernel::auth::{cookie_key, csrf, session_cookie};
use kernel::db::Db;
use kernel::models::Session;
use kernel::test_support::{self, TestDb, identify};
use tower::ServiceExt;
use uuid::Uuid;

/// The flash cookie's name, as `kernel::auth::flash` writes it.
const FLASH_COOKIE: &str = "_rsure_flash=";

/// The real clock: fixtures and tests are today-relative, as Sure's are.
pub fn now() -> NaiveDateTime {
    Utc::now().naive_utc()
}

/// `Date.current` in the tests.
pub fn today() -> NaiveDate {
    now().date()
}

/// The id of a fixture label (`accounts(:investment)` is `label("investment")`).
pub fn label(name: &str) -> Uuid {
    identify(name)
}

/// The application with the feature's routes, as a test server over a fixture database.
pub struct App {
    pub db: TestDb,
    pub state: AppState,
    router: Router,
}

impl App {
    /// A fresh database with Sure's fixtures.
    pub async fn new() -> Self {
        let db = crate::common::fixture_db().await;
        Self::over(db, None)
    }

    /// Like [`App::new`], with the application's pool limited to `max_connections`: the test
    /// database's pool is kept for the test's own reads.
    pub async fn with_max_connections(max_connections: u32) -> Self {
        let db = crate::common::fixture_db().await;
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(max_connections)
            .connect_with((*db.connect_options()).clone())
            .await
            .expect("a limited pool over the test database");
        Self::over(db, Some(pool))
    }

    fn over(db: TestDb, pool: Option<Db>) -> Self {
        kernel::i18n::ensure_loaded();
        // Handlers build their providers from the settings; none may reach a real provider. A binary's
        // own fake, installed before the app is built, is kept.
        market_data::provider::override_providers_if_unset(
            market_data::provider::Providers::default(),
        );
        let state = test_support::app_state(pool.as_ref().unwrap_or(&db));
        let router = ui::context::layer(feat_investments::routes(), &state).layer(
            axum::middleware::from_fn_with_state(state.clone(), kernel::localize::localize),
        );
        let router = kernel::auth::protect(router, &state).with_state(state.clone());
        App { db, state, router }
    }

    /// The database handle the tests read and write rows through.
    pub fn db(&self) -> &Db {
        &self.db
    }

    /// Signed in as a fixture user (`sign_in users(:name)`), with a new session.
    pub async fn sign_in(&self, user: &str) -> Client {
        let session = Session::create(&self.db, identify(user), None, None, now())
            .await
            .expect("session created");
        let jar = SignedCookieJar::new(cookie_key(&self.state.config.secret_key_base))
            .add(session_cookie(session.id));
        let set_cookie = jar.into_response();
        let set_cookie = set_cookie.headers()[header::SET_COOKIE]
            .to_str()
            .expect("cookie header");
        let cookie = set_cookie.split(';').next().unwrap_or_default().to_string();
        let token = csrf::token(&self.state.config.secret_key_base, session.id);
        Client {
            router: self.router.clone(),
            secret: self.state.config.secret_key_base.clone(),
            cookie,
            token,
            flash: Mutex::new(None),
        }
    }
}

/// A signed-in browser: the session cookie, the CSRF token, and the flash the last response left.
pub struct Client {
    router: Router,
    secret: String,
    cookie: String,
    token: String,
    /// The `_rsure_flash` cookie pair of the last response that set one.
    flash: Mutex<Option<String>>,
}

impl Client {
    fn cookie_header(&self) -> String {
        match self.flash.lock().expect("flash lock").as_deref() {
            Some(flash) => format!("{}; {flash}", self.cookie),
            None => self.cookie.clone(),
        }
    }

    fn remember_flash(&self, response: &Response) {
        for value in response.headers().get_all(header::SET_COOKIE) {
            let Ok(value) = value.to_str() else { continue };
            if !value.starts_with(FLASH_COOKIE) {
                continue;
            }
            let pair = value.split(';').next().unwrap_or_default();
            let cleared = pair == FLASH_COOKIE;
            *self.flash.lock().expect("flash lock") = (!cleared).then(|| pair.to_string());
        }
    }

    async fn run(&self, request: Request<Body>) -> Response {
        let response = self
            .router
            .clone()
            .oneshot(request)
            .await
            .expect("the router answers");
        self.remember_flash(&response);
        response
    }

    /// `get path`.
    pub async fn get(&self, path: &str) -> Response {
        self.get_with(path, &[]).await
    }

    /// A GET with extra request headers.
    pub async fn get_with(&self, path: &str, headers: &[(&str, &str)]) -> Response {
        let mut request = Request::get(path).header(header::COOKIE, self.cookie_header());
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        self.run(request.body(Body::empty()).expect("request built"))
            .await
    }

    /// `post path` with no parameters.
    pub async fn post(&self, path: &str) -> Response {
        self.send(Method::POST, path, "", &[]).await
    }

    /// `post path, params:` (form-encoded, with the authenticity token).
    pub async fn post_form(&self, path: &str, form: &str) -> Response {
        self.send(Method::POST, path, form, &[]).await
    }

    /// `patch path, params:`.
    pub async fn patch(&self, path: &str, form: &str) -> Response {
        self.send(Method::PATCH, path, form, &[]).await
    }

    /// `delete path`.
    pub async fn delete(&self, path: &str) -> Response {
        self.send(Method::DELETE, path, "", &[]).await
    }

    /// `patch path, params:, as: :json`: a JSON body, with the CSRF token as a header.
    pub async fn patch_json(&self, path: &str, json: &str) -> Response {
        let request = Request::builder()
            .method(Method::PATCH)
            .uri(path)
            .header(header::COOKIE, self.cookie_header())
            .header(header::CONTENT_TYPE, "application/json")
            .header("X-CSRF-Token", &self.token);
        self.run(
            request
                .body(Body::from(json.to_string()))
                .expect("request built"),
        )
        .await
    }

    /// Sends `method` with `form` (URL-encoded pairs) and the authenticity token, with extra
    /// request headers.
    pub async fn send(
        &self,
        method: Method,
        path: &str,
        form: &str,
        headers: &[(&str, &str)],
    ) -> Response {
        let body = if form.is_empty() {
            format!("authenticity_token={}", self.token)
        } else {
            format!("authenticity_token={}&{form}", self.token)
        };
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::COOKIE, self.cookie_header())
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        self.run(request.body(Body::from(body)).expect("request built"))
            .await
    }

    /// The flash the last response left, as Sure's `flash`.
    pub fn flash(&self) -> Option<Flash> {
        let pair = self.flash.lock().expect("flash lock").clone()?;
        let value = pair.strip_prefix(FLASH_COOKIE)?;
        let mut headers = HeaderMap::new();
        headers.insert(
            header::COOKIE,
            format!("_rsure_flash={value}")
                .parse()
                .expect("cookie header value"),
        );
        let jar = SignedCookieJar::from_headers(&headers, cookie_key(&self.secret));
        let (_, flash) = flash::take(jar);
        Some(flash)
    }

    /// `flash[:alert]`.
    pub fn alert(&self) -> Option<String> {
        self.flash().and_then(|flash| flash.alert)
    }

    /// `flash[:notice]`.
    pub fn notice(&self) -> Option<String> {
        self.flash().and_then(|flash| flash.notice)
    }
}

/// The response body as text.
pub async fn body(response: Response) -> String {
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("body read");
    String::from_utf8(bytes.to_vec()).expect("utf-8 body")
}

/// The `Location` header of a redirect.
pub fn location(response: &Response) -> String {
    response.headers()[header::LOCATION]
        .to_str()
        .expect("location header")
        .to_string()
}

/// The response status.
pub fn status(response: &Response) -> StatusCode {
    response.status()
}

/// `account_path(account)`.
pub fn account_path(account: Uuid) -> String {
    format!("/accounts/{account}")
}

/// `account_path(account, tab: "holdings")`.
pub fn account_holdings_path(account: Uuid) -> String {
    format!("/accounts/{account}?tab=holdings")
}

/// `dom_id(holding, prefix)`: `"<prefix>_holding_<id>"`, or `"holding_<id>"` with no prefix.
pub fn dom_id(id: Uuid, prefix: Option<&str>) -> String {
    match prefix {
        Some(prefix) => format!("{prefix}_holding_{id}"),
        None => format!("holding_{id}"),
    }
}

/// Form-encodes `pairs` as a browser submits them.
pub fn form(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .map(|(key, value)| format!("{}={}", encode(key), encode(value)))
        .collect::<Vec<_>>()
        .join("&")
}

/// Percent-encodes everything but unreserved characters (spaces as `+`).
pub fn encode(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(byte as char);
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

// --- assert_select ---------------------------------------------------------------------------

/// One element a selector matched: its squished text and its attributes.
struct Found {
    text: String,
    attrs: Vec<(String, String)>,
}

fn squish(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn found(html: &str, selector: &str) -> Vec<Found> {
    let document = scraper::Html::parse_document(html);
    let selector = scraper::Selector::parse(selector).expect("valid selector");
    document
        .select(&selector)
        .map(|element| Found {
            text: squish(&element.text().collect::<Vec<_>>().join(" ")),
            attrs: element
                .value()
                .attrs()
                .map(|(name, value)| (name.to_string(), value.to_string()))
                .collect(),
        })
        .collect()
}

/// How many elements of `html` match the CSS selector (Rails' `assert_select` count).
pub fn count(html: &str, selector: &str) -> usize {
    found(html, selector).len()
}

/// The squished text of the first element matching the selector.
pub fn text_of(html: &str, selector: &str) -> Option<String> {
    found(html, selector).into_iter().next().map(|f| f.text)
}

/// The value of an attribute on the first element matching the selector.
pub fn attr_of(html: &str, selector: &str, name: &str) -> Option<String> {
    found(html, selector).into_iter().next().and_then(|f| {
        f.attrs
            .into_iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value)
    })
}

/// Whether the first element matching the selector carries the attribute.
pub fn has_attr(html: &str, selector: &str, name: &str) -> bool {
    found(html, selector)
        .iter()
        .any(|f| f.attrs.iter().any(|(key, _)| key == name))
}

/// Whether an element matching `selector` has exactly this text (`assert_select sel, text:`).
pub fn has_text(html: &str, selector: &str, text: &str) -> bool {
    let wanted = squish(text);
    found(html, selector).iter().any(|f| f.text == wanted)
}

/// Whether an element matching `selector` contains `text`.
pub fn contains_text(html: &str, selector: &str, text: &str) -> bool {
    let wanted = squish(text);
    found(html, selector)
        .iter()
        .any(|f| f.text.contains(&wanted))
}

/// How many elements matching `inner` sit inside elements matching `outer`.
pub fn nested_count(html: &str, outer: &str, inner: &str) -> usize {
    let document = scraper::Html::parse_document(html);
    let outer = scraper::Selector::parse(outer).expect("valid selector");
    let inner = scraper::Selector::parse(inner).expect("valid selector");
    document
        .select(&outer)
        .map(|element| element.select(&inner).count())
        .sum()
}
