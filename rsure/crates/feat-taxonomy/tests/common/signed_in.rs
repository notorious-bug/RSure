//! Route tests' setup: a fixture database, a signed-in session of one fixture user, and requests
//! sent the way a browser sends them (session cookie, authenticity token, flash cookie). The
//! router is wrapped the way the app wraps it: `kernel::auth::protect` and the request scope.

#![allow(dead_code)]

use std::sync::Mutex;

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum_extra::extract::cookie::SignedCookieJar;
use chrono::Utc;
use kernel::AppState;
use kernel::auth::{cookie_key, csrf, session_cookie};
use kernel::models::Session;
use kernel::test_support::{self, TestDb, identify};
use tower::ServiceExt;
use uuid::Uuid;

/// The flash cookie's name, as `kernel::auth::flash` writes it.
const FLASH_COOKIE: &str = "_rsure_flash=";

pub struct SignedIn {
    pub db: TestDb,
    pub state: AppState,
    router: Router,
    cookie: String,
    token: String,
    /// The `name=value` flash cookie the last response left, sent with the next request.
    flash: Mutex<Option<String>>,
}

impl SignedIn {
    /// Signed in as `families(:dylan_family)`'s admin.
    pub async fn new() -> Self {
        Self::for_user("family_admin").await
    }

    /// Signed in as the fixture user `label`, on a fresh fixture database.
    pub async fn for_user(label: &str) -> Self {
        kernel::i18n::ensure_loaded();
        let db = test_support::test_db().await;
        test_support::fixtures_at(&db, super::now())
            .await
            .expect("fixtures load");
        Self::sign_in(db, identify(label)).await
    }

    async fn sign_in(db: TestDb, user: Uuid) -> Self {
        let state = test_support::app_state(&db);
        let session = Session::create(&db, user, None, None, Utc::now().naive_utc())
            .await
            .expect("session created");
        let jar = SignedCookieJar::new(cookie_key(&state.config.secret_key_base))
            .add(session_cookie(session.id));
        let set_cookie = jar.into_response();
        let set_cookie = set_cookie.headers()[header::SET_COOKIE]
            .to_str()
            .expect("cookie is text");
        let cookie = set_cookie
            .split(';')
            .next()
            .unwrap_or_default()
            .to_string();
        let token = csrf::token(&state.config.secret_key_base, session.id);
        SignedIn {
            router: kernel::auth::protect(
                ui::context::layer(feat_taxonomy::routes(), &state),
                &state,
            )
            .with_state(state.clone()),
            db,
            state,
            cookie,
            token,
            flash: Mutex::new(None),
        }
    }

    /// The Cookie header: the session cookie, plus the flash cookie the last response left.
    fn cookie_header(&self) -> String {
        match self.flash.lock().expect("flash lock").as_deref() {
            Some(flash) => format!("{}; {flash}", self.cookie),
            None => self.cookie.clone(),
        }
    }

    /// Keeps the flash cookie a response sets, or drops it when the response clears it.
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

    async fn call(&self, request: Request<Body>) -> Response {
        let response = self
            .router
            .clone()
            .oneshot(request)
            .await
            .expect("router responds");
        self.remember_flash(&response);
        response
    }

    pub async fn get(&self, path: &str) -> Response {
        let request = Request::get(path)
            .header(header::COOKIE, self.cookie_header())
            .body(Body::empty())
            .expect("request built");
        self.call(request).await
    }

    /// Sends `method` to `path` with the authenticity token and `extra` form fields (already
    /// URL-encoded, see [`form`]).
    pub async fn send(&self, method: Method, path: &str, extra: &str) -> Response {
        self.send_with(method, path, extra, &[]).await
    }

    /// Like [`send`](Self::send), with extra request headers such as `Accept`.
    pub async fn send_with(
        &self,
        method: Method,
        path: &str,
        extra: &str,
        headers: &[(header::HeaderName, &str)],
    ) -> Response {
        let body = if extra.is_empty() {
            format!("authenticity_token={}", self.token)
        } else {
            format!("authenticity_token={}&{extra}", self.token)
        };
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::COOKIE, self.cookie_header())
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
        for (name, value) in headers {
            request = request.header(name.clone(), *value);
        }
        self.call(request.body(Body::from(body)).expect("request built"))
            .await
    }
}

/// Form-encodes `pairs` as a browser submits them (`tag[name]=Test+Tag`).
pub fn form(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .map(|(key, value)| format!("{}={}", encode(key), encode(value)))
        .collect::<Vec<_>>()
        .join("&")
}

/// Percent-encodes everything but unreserved characters, as CGI.escape does (spaces as `+`).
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

pub async fn body(response: Response) -> String {
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("body read");
    String::from_utf8(bytes.to_vec()).expect("utf-8 body")
}

pub fn location(response: &Response) -> String {
    response.headers()[header::LOCATION]
        .to_str()
        .expect("location is text")
        .to_string()
}

pub fn status(response: &Response) -> StatusCode {
    response.status()
}
