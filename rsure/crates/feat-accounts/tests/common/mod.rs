//! Setup shared by the route tests: a fixture database, a signed-in session of the fixture
//! family's admin, and requests sent the way a browser sends them (cookie and authenticity token).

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
use kernel::hooks::{Hooks, LayoutContext};
use kernel::models::Session;
use kernel::test_support::{self, TestDb, identify};
use tower::ServiceExt;
use uuid::Uuid;

/// The fixture family that owns the accounts the tests read.
pub fn family_id() -> Uuid {
    identify("dylan_family")
}

pub struct SignedIn {
    pub db: TestDb,
    pub state: AppState,
    router: Router,
    cookie: String,
    token: String,
}

impl SignedIn {
    pub async fn new() -> Self {
        Self::with_hooks(|_| {}).await
    }

    /// A signed-in app whose hooks are filled by `register` (for example `feat_accounts::register_hooks`).
    pub async fn with_hooks(register: impl FnOnce(&mut Hooks)) -> Self {
        let db = test_support::test_db().await;
        test_support::fixtures(&db).await.unwrap();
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
        .unwrap();
        let jar = SignedCookieJar::new(cookie_key(&state.config.secret_key_base))
            .add(session_cookie(session.id));
        let set_cookie = jar.into_response();
        let set_cookie = set_cookie.headers()[header::SET_COOKIE].to_str().unwrap();
        let cookie = set_cookie.split(';').next().unwrap().to_string();
        let token = csrf::token(&state.config.secret_key_base, session.id);
        SignedIn {
            router: feat_accounts::routes().with_state(state.clone()),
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

    /// Sends `method` to `path` with the authenticity token and `extra` form fields (already
    /// URL-encoded, such as `account[name]=Savings`).
    pub async fn send(&self, method: Method, path: &str, extra: &str) -> Response {
        let body = if extra.is_empty() {
            format!("authenticity_token={}", self.token)
        } else {
            format!("authenticity_token={}&{extra}", self.token)
        };
        self.router
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(path)
                    .header(header::COOKIE, &self.cookie)
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap()
    }

    /// Sends `method` with the form fields and no session cookie, as a signed-out browser would.
    pub async fn send_anonymously(&self, method: Method, path: &str, extra: &str) -> Response {
        self.router
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(path)
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(extra.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap()
    }

    /// Sends `method` with no authenticity token, as a forged cross-site form would.
    pub async fn send_without_token(&self, method: Method, path: &str) -> Response {
        self.router
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(path)
                    .header(header::COOKIE, &self.cookie)
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(""))
                    .unwrap(),
            )
            .await
            .unwrap()
    }

    /// The sidebar's account list, as the layout renders it for the fixture family.
    pub async fn sidebar(&self) -> String {
        self.state
            .hooks
            .render_sidebar_accounts(
                self.state.clone(),
                LayoutContext {
                    family_id: family_id(),
                    user_id: identify("family_admin"),
                    mobile: false,
                },
            )
            .await
            .expect("the accounts provider is registered")
            .expect("the accounts provider renders")
    }
}

pub async fn body(response: Response) -> String {
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

pub fn location(response: &Response) -> String {
    response.headers()[header::LOCATION]
        .to_str()
        .unwrap()
        .to_string()
}
