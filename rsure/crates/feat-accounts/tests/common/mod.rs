//! Setup shared by the route tests: a fixture database, a signed-in session of the fixture
//! family's admin, and requests sent the way a browser sends them (cookie and authenticity token).
//! The flash cookie travels between requests as a browser's cookie jar would carry it.

#![allow(dead_code)]

use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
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
    pub async fn new() -> Self {
        Self::with_hooks(|_| {}).await
    }

    /// A signed-in app whose hooks are filled by `register` (for example `feat_accounts::register_hooks`).
    pub async fn with_hooks(register: impl FnOnce(&mut Hooks)) -> Self {
        let db = test_support::test_db().await;
        test_support::fixtures(&db).await.unwrap();
        Self::for_user(db, identify("family_admin"), register).await
    }

    /// A signed-in app for a family with no accounts: a new family whose only member is signed in.
    pub async fn with_empty_family() -> Self {
        let db = test_support::test_db().await;
        test_support::fixtures(&db).await.unwrap();
        let (family, user) = (Uuid::new_v4(), Uuid::new_v4());
        sqlx::query("INSERT INTO families (id, created_at, updated_at) VALUES ($1, now(), now())")
            .bind(family)
            .execute(&*db)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO users (id, family_id, created_at, updated_at) VALUES ($1, $2, now(), now())",
        )
        .bind(user)
        .bind(family)
        .execute(&*db)
        .await
        .unwrap();
        Self::for_user(db, user, |_| {}).await
    }

    /// The app with `user` signed in, its hooks filled by `register`.
    async fn for_user(db: TestDb, user: Uuid, register: impl FnOnce(&mut Hooks)) -> Self {
        // The app loads the translations at start; the locale middleware needs them to choose.
        kernel::i18n::ensure_loaded();
        let mut hooks = Hooks::default();
        register(&mut hooks);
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
            // As the app stacks them: the request runs in its locale around the protected pages.
            router: kernel::auth::protect(
                ui::context::layer(feat_accounts::routes(), &state),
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
            flash: Mutex::new(None),
        }
    }

    /// The Cookie header: the session cookie, plus the flash cookie the last response left.
    fn cookie_header(&self) -> String {
        match self.flash.lock().unwrap().as_deref() {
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
            *self.flash.lock().unwrap() = (!cleared).then(|| pair.to_string());
        }
    }

    pub async fn get(&self, path: &str) -> Response {
        self.get_with(path, &[]).await
    }

    /// Like [`get`](Self::get), with extra request headers such as `If-None-Match`.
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
        self.remember_flash(&response);
        response
    }

    /// Sends `method` to `path` with the authenticity token and `extra` form fields (already
    /// URL-encoded, such as `account[name]=Savings`).
    pub async fn send(&self, method: Method, path: &str, extra: &str) -> Response {
        let body = if extra.is_empty() {
            format!("authenticity_token={}", self.token)
        } else {
            format!("authenticity_token={}&{extra}", self.token)
        };
        let response = self
            .router
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(path)
                    .header(header::COOKIE, self.cookie_header())
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap();
        self.remember_flash(&response);
        response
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

/// Creates a property through the create route and completes its setup wizard's address step, so
/// it is an active property. `fields` is the create form's body; returns the account id.
pub async fn active_property(app: &SignedIn, fields: &str) -> Uuid {
    let response = app.send(Method::POST, "/properties", fields).await;
    assert_eq!(response.status(), StatusCode::FOUND);
    let id: Uuid = location(&response)
        .strip_prefix("/properties/")
        .and_then(|rest| rest.strip_suffix("/balances"))
        .expect("a new property is a draft that goes to its balances step")
        .parse()
        .unwrap();
    let response = app
        .send(
            Method::PATCH,
            &format!("/properties/{id}/address"),
            "address[line1]=1 Main Street",
        )
        .await;
    assert_eq!(response.status(), StatusCode::FOUND);
    id
}
