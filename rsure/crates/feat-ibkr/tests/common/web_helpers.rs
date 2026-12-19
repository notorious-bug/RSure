//! Request harness for the IBKR screens: a fixture database, a signed-in session of the fixture
//! family's admin, and requests sent the way a browser sends them (session cookie and
//! authenticity token). The flash cookie travels between requests as a browser's cookie jar would
//! carry it. Modelled on `feat-accounts/tests/common/mod.rs`.

#![allow(dead_code)]

use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, header};
use axum::response::{IntoResponse, Response};
use axum_extra::extract::cookie::SignedCookieJar;
use chrono::Utc;
use kernel::AppState;
use kernel::auth::{cookie_key, csrf, session_cookie};
use kernel::hooks::Hooks;
use kernel::models::Session;
use kernel::test_support::{self, TestDb, identify};
use tower::ServiceExt;
use uuid::Uuid;

/// The cookies the app sets apart from the session: the flash, which the redirects carry.
const CARRIED_COOKIES: &[&str] = &["_rsure_flash"];

pub struct SignedIn {
    pub db: TestDb,
    pub state: AppState,
    router: Router,
    cookie: String,
    token: String,
    /// The `name=value` pairs of the carried cookies the responses left, sent with the next request.
    carried: Mutex<Vec<String>>,
}

impl SignedIn {
    /// A signed-in app for the fixture family's admin, with Sure's fixtures and the IBKR fixtures.
    pub async fn new() -> Self {
        load_translations();
        let db = test_support::test_db().await;
        test_support::fixtures(&db).await.unwrap();
        crate::common::load_ibkr_fixtures(&db).await;
        Self::for_user(db, identify("family_admin")).await
    }

    /// A signed-in app for a member of the fixture family who is not an admin.
    pub async fn member() -> Self {
        load_translations();
        let db = test_support::test_db().await;
        test_support::fixtures(&db).await.unwrap();
        crate::common::load_ibkr_fixtures(&db).await;
        Self::for_user(db, identify("family_member")).await
    }

    /// The app with `user` signed in.
    async fn for_user(db: TestDb, user: Uuid) -> Self {
        // The app loads the translations at start; the locale middleware needs them to choose.
        kernel::i18n::ensure_loaded();
        let mut hooks = Hooks::default();
        feat_ibkr::register_hooks(&mut hooks);
        let state = AppState {
            hooks: Arc::new(hooks),
            ..test_support::app_state(&db)
        };
        let session = Session::create(&db, user, None, None, Utc::now().naive_utc())
            .await
            .unwrap();
        let jar = SignedCookieJar::new(cookie_key(&state.config.secret_key_base))
            .add(session_cookie(session.id));
        let set_cookie = jar.into_response();
        let set_cookie = set_cookie.headers()[header::SET_COOKIE].to_str().unwrap();
        let cookie = set_cookie.split(';').next().unwrap().to_string();
        let token = csrf::token(&state.config.secret_key_base, session.id);
        SignedIn {
            router: kernel::auth::protect(ui::context::layer(feat_ibkr::routes(), &state), &state)
                .layer(axum::middleware::from_fn_with_state(
                    state.clone(),
                    kernel::localize::localize,
                ))
                .with_state(state.clone()),
            db,
            state,
            cookie,
            token,
            carried: Mutex::new(Vec::new()),
        }
    }

    /// The flash the last redirect or stream left for the next page (`flash[:notice]`, `flash[:alert]`).
    pub fn flash(&self) -> kernel::auth::flash::Flash {
        let mut headers = axum::http::HeaderMap::new();
        headers.insert(header::COOKIE, self.cookie_header().parse().unwrap());
        let jar =
            SignedCookieJar::from_headers(&headers, cookie_key(&self.state.config.secret_key_base));
        kernel::auth::flash::take(jar).1
    }

    /// The Cookie header: the session cookie, plus the carried cookies the last responses left.
    fn cookie_header(&self) -> String {
        let mut pairs = vec![self.cookie.clone()];
        pairs.extend(self.carried.lock().unwrap().iter().cloned());
        pairs.join("; ")
    }

    /// Keeps the carried cookies a response sets, and drops those it clears.
    fn remember_cookies(&self, response: &Response) {
        let mut carried = self.carried.lock().unwrap();
        for value in response.headers().get_all(header::SET_COOKIE) {
            let Ok(value) = value.to_str() else { continue };
            let pair = value.split(';').next().unwrap_or_default();
            let Some((name, content)) = pair.split_once('=') else {
                continue;
            };
            if !CARRIED_COOKIES.contains(&name) {
                continue;
            }
            carried.retain(|kept| kept.split_once('=').is_none_or(|(kept, _)| kept != name));
            if !content.is_empty() {
                carried.push(pair.to_string());
            }
        }
    }

    pub async fn get(&self, path: &str) -> Response {
        self.get_with(path, &[]).await
    }

    /// Like [`get`](Self::get), with extra request headers such as `Turbo-Frame`.
    pub async fn get_with(&self, path: &str, headers: &[(header::HeaderName, &str)]) -> Response {
        let mut request = Request::get(path).header(header::COOKIE, self.cookie_header());
        for (name, value) in headers {
            request = request.header(name.clone(), *value);
        }
        let response = self
            .router
            .clone()
            .oneshot(request.body(Body::empty()).unwrap())
            .await
            .unwrap();
        self.remember_cookies(&response);
        response
    }

    /// Sends `method` to `path` with the authenticity token and `extra` form fields (already
    /// URL-encoded, such as `ibkr_item[name]=Main`).
    pub async fn send(&self, method: Method, path: &str, extra: &str) -> Response {
        self.send_with(method, path, extra, &[]).await
    }

    /// Like [`send`](Self::send), with extra request headers such as `Accept`, `Host` and `Referer`.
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
        let response = self
            .router
            .clone()
            .oneshot(request.body(Body::from(body)).unwrap())
            .await
            .unwrap();
        self.remember_cookies(&response);
        response
    }
}

/// Loads this worktree's `rsure/locales`. `kernel::i18n::ensure_loaded` resolves the directory when
/// kernel is compiled, and cargo can share that build with another checkout, so it can read another
/// tree's locales. Loading first makes that lookup a no-op.
fn load_translations() {
    static LOADED: std::sync::Once = std::sync::Once::new();
    LOADED.call_once(|| {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../locales");
        kernel::i18n::init(&dir).expect("loading rsure/locales");
    });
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
