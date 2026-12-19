//! The signed-in test client and SQL helpers for the trade, investment and security page tests.
#![allow(dead_code)]

#[path = "../web_support/keyed.rs"]
pub mod keyed;

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum_extra::extract::cookie::SignedCookieJar;
use chrono::Utc;
use kernel::AppState;
use kernel::auth::{cookie_key, csrf, session_cookie};
use kernel::db::Db;
use kernel::models::Session;
use kernel::test_support::{self, TestDb, identify};
use tower::ServiceExt;
use uuid::Uuid;

/// `families(:dylan_family)`'s id, by fixture label.
pub fn label(name: &str) -> Uuid {
    identify(name)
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

pub fn status(response: &Response) -> StatusCode {
    response.status()
}

/// Form-encodes `pairs` as a browser submits them (`model[qty]=10`). Brackets and spaces are
/// percent-encoded; the rest is left alone.
pub fn form(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .map(|(key, value)| format!("{}={}", encode(key), encode(value)))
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

/// A fresh database with Sure's fixtures.
pub async fn fixture_db() -> TestDb {
    kernel::i18n::ensure_loaded();
    let db = test_support::test_db().await;
    test_support::fixtures(&db).await.expect("fixtures load");
    db
}

/// A signed-in client for one user of the fixtures, against the investments routes.
pub struct SignedIn {
    pub db: TestDb,
    pub state: AppState,
    router: Router,
    cookie: String,
    token: String,
}

impl SignedIn {
    /// Signed in as `family_admin`, the user of Sure's `TradesControllerTest`.
    pub async fn admin() -> Self {
        let db = fixture_db().await;
        // Handlers build their providers from the settings; none may reach a real provider. A binary's
        // own fake, installed before the app is built, is kept.
        market_data::provider::override_providers_if_unset(
            market_data::provider::Providers::default(),
        );
        let state = test_support::app_state(&db);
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
        SignedIn {
            router: kernel::auth::protect(
                ui::context::layer(
                    feat_investments::routes().merge(feat_accounts::routes()),
                    &state,
                ),
                &state,
            )
            .layer(axum::middleware::from_fn_with_state(
                state.clone(),
                kernel::localize::localize,
            ))
            .with_state(state.clone()),
            db,
            state,
            cookie,
            token,
        }
    }

    pub fn db(&self) -> &Db {
        &self.db
    }

    /// Signs the same client in as another user of the fixtures (Sure's `sign_in users(:empty)`),
    /// keeping the database.
    pub async fn sign_in_as(&mut self, user: &str) {
        let session = Session::create(&self.db, identify(user), None, None, Utc::now().naive_utc())
            .await
            .expect("session created");
        let jar = SignedCookieJar::new(cookie_key(&self.state.config.secret_key_base))
            .add(session_cookie(session.id));
        let set_cookie = jar.into_response();
        let set_cookie = set_cookie.headers()[header::SET_COOKIE]
            .to_str()
            .expect("cookie header");
        self.cookie = set_cookie.split(';').next().unwrap_or_default().to_string();
        self.token = csrf::token(&self.state.config.secret_key_base, session.id);
    }

    async fn run(&self, request: Request<Body>) -> Response {
        self.router
            .clone()
            .oneshot(request)
            .await
            .expect("the router answers")
    }

    pub async fn get(&self, path: &str) -> Response {
        let request = Request::get(path)
            .header(header::COOKIE, &self.cookie)
            .body(Body::empty())
            .expect("request built");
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

    /// Sends a JSON body, as the quick-edit badge does. The token travels in the header.
    pub async fn send_json(&self, method: Method, path: &str, json: &str) -> Response {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::COOKIE, &self.cookie)
            .header(header::CONTENT_TYPE, "application/json")
            .header("X-CSRF-Token", &self.token)
            .body(Body::from(json.to_string()))
            .expect("request built");
        self.run(request).await
    }

    /// A JSON body sent with the Turbo Stream accept header, as the quick-edit badge sends it.
    pub async fn send_json_turbo_stream(&self, method: Method, path: &str, json: &str) -> Response {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::COOKIE, &self.cookie)
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ACCEPT, "text/vnd.turbo-stream.html")
            .header("X-CSRF-Token", &self.token)
            .body(Body::from(json.to_string()))
            .expect("request built");
        self.run(request).await
    }

    pub async fn post(&self, path: &str, form: &str) -> Response {
        self.send(Method::POST, path, form).await
    }

    pub async fn patch(&self, path: &str, form: &str) -> Response {
        self.send(Method::PATCH, path, form).await
    }

    pub async fn delete(&self, path: &str) -> Response {
        self.send(Method::DELETE, path, "").await
    }
}

/// `syncs` rows that request a sync of this account (`assert_enqueued_with job: SyncJob`).
pub async fn sync_requests(db: &Db, account_id: Uuid) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM syncs WHERE syncable_id = $1")
        .bind(account_id)
        .fetch_one(db)
        .await
        .expect("syncs counted")
}

/// The notice of the flash a response sets, as the next page would show it.
///
/// The flash is a signed cookie: its value is the 44-character base64 HMAC, then the JSON. The
/// signature is the server's concern; a test only reads the payload.
pub fn flash_notice(response: &Response) -> Option<String> {
    flash_message(response, "notice")
}

/// The alert of the flash a response sets (`flash[:alert]`).
pub fn flash_alert(response: &Response) -> Option<String> {
    flash_message(response, "alert")
}

fn flash_message(response: &Response, key: &str) -> Option<String> {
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
    flash.get(key)?.as_str().map(str::to_string)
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
