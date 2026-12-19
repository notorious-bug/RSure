//! Setup shared by the household tests: a fixture database, a signed-in session of a fixture
//! user, and requests sent the way a browser sends them. The router is wrapped as `app::app()`
//! wraps feature routes.

#![allow(dead_code)]

use std::sync::Arc;

use tokio::sync::{Mutex, MutexGuard};

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum_extra::extract::cookie::SignedCookieJar;
use chrono::{Duration, NaiveDateTime, Utc};
use kernel::AppState;
use kernel::auth::{cookie_key, csrf, session_cookie};
use kernel::models::Session;
use kernel::test_support::{self, TestDb, identify};
use tower::ServiceExt;
use uuid::Uuid;

static MAIL: Mutex<()> = Mutex::const_new(());

/// Turns outgoing mail on or off for the test that holds the guard: the mail settings are shared
/// by the whole process, so the tests that look at queued mail run one at a time.
pub async fn mail(configured: bool) -> MutexGuard<'static, ()> {
    let guard = MAIL.lock().await;
    kernel::mail::install(configured.then(|| {
        kernel::mail::MailSettings::from_env(&|name| match name {
            "SMTP_ADDRESS" => Some("smtp.example.com".to_string()),
            "APP_DOMAIN" => Some("sure.example.com".to_string()),
            _ => None,
        })
        .unwrap()
    }));
    guard
}

pub fn family_id() -> Uuid {
    identify("dylan_family")
}

pub fn other_family_id() -> Uuid {
    identify("empty")
}

pub struct SignedIn {
    pub db: TestDb,
    pub state: AppState,
    router: Router,
    cookie: String,
    token: String,
}

impl SignedIn {
    /// Signed in as `users(:family_admin)`.
    pub async fn new() -> Self {
        Self::as_user("family_admin").await
    }

    pub async fn as_user(label: &str) -> Self {
        let db = test_support::test_db().await;
        test_support::fixtures(&db).await.unwrap();
        let mut state = test_support::app_state(&db);
        let mut hooks = kernel::hooks::Hooks::default();
        feat_household::register_hooks(&mut hooks);
        state.hooks = Arc::new(hooks);
        let session = Session::create(&db, identify(label), None, None, Utc::now().naive_utc())
            .await
            .unwrap();
        let jar = SignedCookieJar::new(cookie_key(&state.config.secret_key_base))
            .add(session_cookie(session.id));
        let set_cookie = jar.into_response();
        let set_cookie = set_cookie.headers()[header::SET_COOKIE].to_str().unwrap();
        let cookie = set_cookie.split(';').next().unwrap().to_string();
        let token = csrf::token(&state.config.secret_key_base, session.id);
        let protected =
            kernel::auth::protect(ui::context::layer(feat_household::routes(), &state), &state);
        let public = ui::context::layer(feat_household::public_routes(), &state);
        let router = protected
            .merge(public)
            .layer(axum::middleware::from_fn_with_state(
                state.clone(),
                kernel::localize::localize,
            ))
            .with_state(state.clone());
        SignedIn {
            router,
            db,
            state,
            cookie,
            token,
        }
    }

    pub async fn get(&self, path: &str) -> Response {
        self.router
            .clone()
            .oneshot(
                Request::get(path)
                    .header(header::COOKIE, &self.cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap()
    }

    /// A request without a session, as someone opening an invitation link sends it.
    pub async fn get_anonymous(&self, path: &str) -> Response {
        self.router
            .clone()
            .oneshot(Request::get(path).body(Body::empty()).unwrap())
            .await
            .unwrap()
    }

    /// A form submission: `fields` are plain `(name, value)` pairs, encoded here.
    pub async fn form(&self, method: Method, path: &str, fields: &[(&str, &str)]) -> Response {
        let mut pairs = vec![("authenticity_token", self.token.as_str())];
        pairs.extend_from_slice(fields);
        self.router
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(path)
                    .header(header::COOKIE, &self.cookie)
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(encode(&pairs)))
                    .unwrap(),
            )
            .await
            .unwrap()
    }

    pub async fn post(&self, path: &str, fields: &[(&str, &str)]) -> Response {
        self.form(Method::POST, path, fields).await
    }

    pub async fn delete(&self, path: &str) -> Response {
        self.form(Method::DELETE, path, &[]).await
    }

    /// Who an invitation, user or code row count says things are: `SELECT count(*)`.
    pub async fn count(&self, sql: &str) -> i64 {
        sqlx::query_scalar(sqlx::AssertSqlSafe(sql.to_string()))
            .fetch_one(&*self.db)
            .await
            .unwrap()
    }
}

/// The flash a redirect left, as `(notice, alert)`.
pub fn flash(response: &Response) -> (Option<String>, Option<String>) {
    let mut headers = axum::http::HeaderMap::new();
    for value in response.headers().get_all(header::SET_COOKIE) {
        let cookie = value.to_str().unwrap().split(';').next().unwrap();
        headers.append(header::COOKIE, cookie.parse().unwrap());
    }
    let jar = SignedCookieJar::from_headers(&headers, cookie_key("test-secret-key-base"));
    let (_, flash) = kernel::auth::flash::take(jar);
    (flash.notice, flash.alert)
}

pub fn location(response: &Response) -> &str {
    response.headers()[header::LOCATION].to_str().unwrap()
}

pub async fn body(response: Response) -> String {
    String::from_utf8(
        to_bytes(response.into_body(), 4_000_000)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap()
}

pub fn assert_redirect_to(response: &Response, path: &str) {
    assert!(
        response.status().is_redirection(),
        "expected a redirect, got {}",
        response.status()
    );
    assert_eq!(location(response), path);
}

pub fn assert_status(response: &Response, status: StatusCode) {
    assert_eq!(response.status(), status);
}

/// `Time.current` in the tests that need pending invitations: the database rows are stamped with
/// the real clock, so they are judged at it too.
pub fn now() -> NaiveDateTime {
    Utc::now().naive_utc()
}

pub fn days_ago(days: i64) -> NaiveDateTime {
    now() - Duration::days(days)
}

fn encode(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .map(|(name, value)| format!("{}={}", percent(name), percent(value)))
        .collect::<Vec<_>>()
        .join("&")
}

fn percent(text: &str) -> String {
    text.bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (byte as char).to_string()
            }
            _ => format!("%{byte:02X}"),
        })
        .collect()
}
