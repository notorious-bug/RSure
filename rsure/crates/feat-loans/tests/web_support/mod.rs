//! The signed-in test client and the `assert_select` helpers for the loan pages: the feature's routes
//! over a fixture database, a browser-shaped form body, and CSS queries over the response body.
#![allow(dead_code)]

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, header};
use axum::response::{IntoResponse, Response};
use axum_extra::extract::cookie::SignedCookieJar;
use chrono::Utc;
use kernel::AppState;
use kernel::auth::{cookie_key, csrf, session_cookie};
use kernel::db::Db;
use kernel::hooks::Hooks;
use kernel::models::Session;
use kernel::test_support::{self, TestDb, identify};
use tower::ServiceExt;
use uuid::Uuid;

/// `accounts(:loan)`.
pub fn loan_account() -> Uuid {
    identify("loan")
}

/// `users(:family_admin)`'s family, `families(:dylan_family)`.
pub fn family() -> Uuid {
    identify("dylan_family")
}

/// A signed-in client for `family_admin` against the loan routes.
pub struct SignedIn {
    pub db: TestDb,
    pub state: AppState,
    router: Router,
    cookie: String,
    token: String,
}

impl SignedIn {
    /// Signed in as `family_admin` over a fresh database with Sure's fixtures, the loan routes only.
    pub async fn admin() -> Self {
        Self::with(feat_loans::routes(), |_| {}).await
    }

    /// Signed in as `family_admin` with the account page (`accounts#show`) and the hooks of the
    /// accounts and loans crates: the account page's tabs and balance chart card.
    pub async fn account_page() -> Self {
        Self::with(
            feat_accounts::routes().merge(feat_loans::routes()),
            |hooks| {
                feat_accounts::register_hooks(hooks);
                feat_loans::register_hooks(hooks);
            },
        )
        .await
    }

    /// `account_page` with the chart card reading its payload from `source`.
    pub async fn account_page_with_payloads(
        source: Arc<dyn feat_loans::web::chart::PayloadSource>,
    ) -> Self {
        Self::with(
            feat_accounts::routes().merge(feat_loans::routes()),
            |hooks| {
                feat_accounts::register_hooks(hooks);
                feat_loans::web::register_hooks_with(hooks, source);
            },
        )
        .await
    }

    async fn with(routes: Router<AppState>, register: impl FnOnce(&mut Hooks)) -> Self {
        kernel::i18n::ensure_loaded();
        let db = crate::common::fixture_db().await;
        let mut hooks = Hooks::default();
        register(&mut hooks);
        let state = AppState {
            hooks: Arc::new(hooks),
            ..test_support::app_state(&db)
        };
        let session = Session::create(
            &db,
            identify("family_admin"),
            None,
            None,
            Utc::now().naive_utc(),
        )
        .await
        .expect("session created");
        let jar = SignedCookieJar::new(cookie_key(&state.config.secret_key_base))
            .add(session_cookie(session.id));
        let set_cookie = jar.into_response();
        let set_cookie = set_cookie.headers()[header::SET_COOKIE]
            .to_str()
            .expect("cookie header");
        let cookie = set_cookie.split(';').next().unwrap_or_default().to_string();
        let token = csrf::token(&state.config.secret_key_base, session.id);
        let router = kernel::auth::protect(ui::context::layer(routes, &state), &state)
            .layer(axum::middleware::from_fn_with_state(
                state.clone(),
                kernel::localize::localize,
            ))
            .with_state(state.clone());
        SignedIn {
            db,
            state,
            router,
            cookie,
            token,
        }
    }

    async fn run(&self, request: Request<Body>) -> Response {
        self.router
            .clone()
            .oneshot(request)
            .await
            .expect("the router answers")
    }

    /// `get path`.
    pub async fn get(&self, path: &str) -> Response {
        self.get_with(path, &[]).await
    }

    /// `get path` with extra request headers, such as a Turbo frame's `Turbo-Frame`.
    pub async fn get_with(&self, path: &str, headers: &[(&str, &str)]) -> Response {
        let mut builder = Request::get(path).header(header::COOKIE, &self.cookie);
        for (name, value) in headers {
            builder = builder.header(*name, *value);
        }
        let request = builder.body(Body::empty()).expect("request built");
        self.run(request).await
    }

    /// Sends `method` with a form body, the authenticity token added as a browser's form has it.
    pub async fn send(&self, method: Method, path: &str, form: &str) -> Response {
        let body = if form.is_empty() {
            format!("authenticity_token={}", self.token)
        } else {
            format!("authenticity_token={}&{form}", self.token)
        };
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::COOKIE, &self.cookie)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(body))
            .expect("request built");
        self.run(request).await
    }

    /// `post path, params:`.
    pub async fn post(&self, path: &str, form: &str) -> Response {
        self.send(Method::POST, path, form).await
    }

    /// `patch path, params:`.
    pub async fn patch(&self, path: &str, form: &str) -> Response {
        self.send(Method::PATCH, path, form).await
    }
}

/// Form-encodes `pairs` as a browser submits them (`model[qty]=10`). Brackets and spaces are
/// percent-encoded; the rest is left alone.
pub fn form<K: AsRef<str>, V: AsRef<str>>(pairs: &[(K, V)]) -> String {
    pairs
        .iter()
        .map(|(key, value)| format!("{}={}", encode(key.as_ref()), encode(value.as_ref())))
        .collect::<Vec<_>>()
        .join("&")
}

fn encode(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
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

/// How many elements of `html` match the CSS selector (Rails' `assert_select` count).
pub fn count(html: &str, selector: &str) -> usize {
    let document = scraper::Html::parse_document(html);
    let selector = scraper::Selector::parse(selector).expect("valid selector");
    document.select(&selector).count()
}

/// The text of the elements matching the selector, whitespace-squished, one per element.
pub fn texts(html: &str, selector: &str) -> Vec<String> {
    let document = scraper::Html::parse_document(html);
    let selector = scraper::Selector::parse(selector).expect("valid selector");
    document
        .select(&selector)
        .map(|element| {
            element
                .text()
                .collect::<Vec<_>>()
                .join(" ")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect()
}

/// `assert_select(selector, text: expected)`: some matching element has exactly this text.
pub fn has_text(html: &str, selector: &str, expected: &str) -> bool {
    texts(html, selector).iter().any(|text| text == expected)
}

/// The `attr` of the first element matching the selector (`css_select(...).first["value"]`).
pub fn first_attr(html: &str, selector: &str, attr: &str) -> Option<String> {
    let document = scraper::Html::parse_document(html);
    let selector = scraper::Selector::parse(selector).expect("valid selector");
    document
        .select(&selector)
        .next()
        .and_then(|element| element.value().attr(attr))
        .map(str::to_string)
}

/// The `value` of the input named `name` in the first matching element of `row` (a rate-change row).
pub fn row_inputs(html: &str) -> Vec<(String, String)> {
    let document = scraper::Html::parse_document(html);
    let row_selector = scraper::Selector::parse("[data-rate-change-row]").expect("valid selector");
    let input_selector = scraper::Selector::parse("input").expect("valid selector");
    document
        .select(&row_selector)
        .map(|row| {
            let mut date = String::new();
            let mut rate = String::new();
            for input in row.select(&input_selector) {
                let name = input.value().attr("name").unwrap_or_default();
                let value = input.value().attr("value").unwrap_or_default();
                if name.ends_with("[effective_date]") {
                    date = value.to_string();
                } else if name.ends_with("[rate]") {
                    rate = value.to_string();
                }
            }
            (date, rate)
        })
        .collect()
}

/// The notice of the flash a response sets, as the next page would show it.
///
/// The flash is a signed cookie: its value is the 44-character base64 HMAC, then the JSON. The
/// signature is the server's concern; a test only reads the payload.
pub fn flash_notice(response: &Response) -> Option<String> {
    const SIGNATURE_LENGTH: usize = 44;
    let pair = response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .find(|value| value.starts_with(kernel::auth::flash::FLASH_COOKIE))?
        .split(';')
        .next()?;
    let raw = pair.split_once('=')?.1;
    let payload = percent_decode(raw);
    let json = payload.get(SIGNATURE_LENGTH..)?;
    let flash: serde_json::Value = serde_json::from_str(json).ok()?;
    flash.get("notice")?.as_str().map(str::to_string)
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let decoded = (bytes[index] == b'%' && index + 2 < bytes.len())
            .then(|| std::str::from_utf8(&bytes[index + 1..index + 3]).ok())
            .flatten()
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        match decoded {
            Some(byte) => {
                out.push(byte);
                index += 3;
            }
            None => {
                out.push(bytes[index]);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `syncs` rows that request a sync of this account (`assert_enqueued_with job: SyncJob`).
pub async fn sync_requests(db: &Db, account_id: Uuid) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM syncs WHERE syncable_id = $1")
        .bind(account_id)
        .fetch_one(db)
        .await
        .expect("syncs counted")
}

/// The number of rows of `table`, for `assert_difference "Model.count"`.
pub async fn row_count(db: &Db, table: &str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT count(*) FROM {table}")))
        .fetch_one(db)
        .await
        .expect("rows counted")
}
