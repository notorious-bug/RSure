//! Sign-in and the authenticity token for feature routes, enforced once in `app::app` the way
//! Rails' `authenticate_user!` and `protect_from_forgery` are: a signed-out request is sent to sign
//! in, and a signed-in unsafe request without its token gets `422` and changes nothing.

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum_extra::extract::cookie::SignedCookieJar;
use chrono::Utc;
use kernel::AppState;
use kernel::auth::{cookie_key, csrf, session_cookie};
use kernel::models::{NewSync, Session, SyncRecord, SyncStatus};
use kernel::test_support::{self, TestDb, identify};
use tower::ServiceExt;

struct Browser {
    db: TestDb,
    router: Router,
    cookie: Option<String>,
    session_id: uuid::Uuid,
    token: String,
}

impl Browser {
    async fn signed_in() -> Self {
        let db = test_support::test_db().await;
        test_support::fixtures(&db).await.unwrap();
        let state: AppState = test_support::app_state(&db);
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
        Self {
            db,
            router: app::app(state),
            cookie: Some(cookie),
            session_id: session.id,
            token,
        }
    }

    /// The same browser after its session is gone: no cookie, so no token either.
    fn signed_out(self) -> Self {
        Self {
            cookie: None,
            token: String::new(),
            ..self
        }
    }

    async fn send(&self, method: Method, path: &str, form: &str) -> Response {
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
        if let Some(cookie) = &self.cookie {
            request = request.header(header::COOKIE, cookie);
        }
        self.router
            .clone()
            .oneshot(request.body(Body::from(form.to_string())).unwrap())
            .await
            .unwrap()
    }

    /// The form with the session's authenticity token first, as the browser sends it.
    fn with_token(&self, form: &str) -> String {
        if form.is_empty() {
            format!("authenticity_token={}", self.token)
        } else {
            format!("authenticity_token={}&{form}", self.token)
        }
    }

    async fn savings_accounts(&self) -> i64 {
        let (count,): (i64,) =
            sqlx::query_as("SELECT COUNT(*) FROM accounts WHERE name = 'Savings'")
                .fetch_one(&*self.db)
                .await
                .unwrap();
        count
    }
}

const SAVINGS: &str = "account%5Bname%5D=Savings&account%5Bbalance%5D=100";

fn location(response: &Response) -> &str {
    response.headers()[header::LOCATION].to_str().unwrap()
}

#[tokio::test]
async fn a_signed_in_post_without_the_token_is_refused_and_writes_nothing() {
    let browser = Browser::signed_in().await;

    let response = browser.send(Method::POST, "/depositories", SAVINGS).await;

    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(browser.savings_accounts().await, 0);
}

#[tokio::test]
async fn a_signed_in_post_with_the_token_creates_the_account() {
    let browser = Browser::signed_in().await;
    let form = browser.with_token(SAVINGS);

    let response = browser.send(Method::POST, "/depositories", &form).await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(browser.savings_accounts().await, 1);
}

#[tokio::test]
async fn a_signed_in_action_without_the_token_is_refused() {
    let browser = Browser::signed_in().await;
    let path = format!("/accounts/{}/sync", identify("dylan_checking"));

    let response = browser.send(Method::POST, &path, "").await;

    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn a_signed_out_post_is_sent_to_sign_in_and_writes_nothing() {
    let browser = Browser::signed_in().await.signed_out();
    let form = browser.with_token(SAVINGS);

    let response = browser.send(Method::POST, "/depositories", &form).await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), "/sessions/new");
    assert_eq!(browser.savings_accounts().await, 0);
}

#[tokio::test]
async fn a_signed_out_page_is_sent_to_sign_in() {
    let browser = Browser::signed_in().await.signed_out();
    let path = format!("/accounts/{}", identify("dylan_checking"));

    let response = browser.send(Method::GET, &path, "").await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), "/sessions/new");
}

#[tokio::test]
async fn dashboard_routes_require_sign_in() {
    let browser = Browser::signed_in().await.signed_out();
    for (method, path) in [
        (Method::GET, "/"),
        (Method::GET, "/dashboard/cash_flow"),
        (Method::PATCH, "/dashboard/preferences"),
        (Method::PATCH, "/dashboard/sections/net_worth_chart/hidden"),
    ] {
        let response = browser.send(method, path, "").await;
        assert_eq!(response.status(), StatusCode::FOUND, "{path}");
        assert_eq!(location(&response), "/sessions/new", "{path}");
    }
}

#[tokio::test]
async fn dashboard_mutations_require_the_authenticity_token() {
    let browser = Browser::signed_in().await;
    for (path, form) in [
        (
            "/dashboard/preferences",
            "preferences[section_order][]=net_worth_chart",
        ),
        ("/dashboard/sections/net_worth_chart/hidden", "hidden=true"),
    ] {
        let response = browser.send(Method::PATCH, path, form).await;
        assert_eq!(
            response.status(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "{path}"
        );
    }
}

#[tokio::test]
async fn an_inactive_users_dashboard_session_is_revoked() {
    let browser = Browser::signed_in().await;
    let user_id = identify("family_admin");
    sqlx::query("UPDATE users SET active = false WHERE id = $1")
        .bind(user_id)
        .execute(&*browser.db)
        .await
        .unwrap();

    let response = browser.send(Method::GET, "/", "").await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), "/sessions/new");
    let still_exists: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM sessions WHERE id = $1)")
            .bind(browser.session_id)
            .fetch_one(&*browser.db)
            .await
            .unwrap();
    assert!(!still_exists);
}

/// A pending sync of the signed-in user's family, which the cancel route may reach.
async fn pending_family_sync(browser: &Browser) -> uuid::Uuid {
    let family: uuid::Uuid = sqlx::query_scalar("SELECT family_id FROM users WHERE id = $1")
        .bind(identify("family_admin"))
        .fetch_one(&*browser.db)
        .await
        .unwrap();
    SyncRecord::insert(
        &browser.db,
        NewSync::new("Family", family, Utc::now().naive_utc()),
    )
    .await
    .unwrap()
    .id
}

async fn sync_status(browser: &Browser, id: uuid::Uuid) -> SyncStatus {
    SyncRecord::find(&browser.db, id)
        .await
        .unwrap()
        .unwrap()
        .status
        .unwrap()
}

#[tokio::test]
async fn cancelling_a_sync_with_the_token_resolves_it_and_redirects() {
    let browser = Browser::signed_in().await;
    let sync = pending_family_sync(&browser).await;
    let form = browser.with_token("");

    let response = browser
        .send(Method::POST, &format!("/syncs/{sync}/cancel"), &form)
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), "/accounts");
    assert_eq!(sync_status(&browser, sync).await, SyncStatus::Stale);
}

#[tokio::test]
async fn cancelling_a_sync_without_the_token_is_refused_and_changes_nothing() {
    let browser = Browser::signed_in().await;
    let sync = pending_family_sync(&browser).await;

    let response = browser
        .send(Method::POST, &format!("/syncs/{sync}/cancel"), "")
        .await;

    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(sync_status(&browser, sync).await, SyncStatus::Pending);
}
