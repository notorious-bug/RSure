//! The session cookie, `CurrentUser` and `require_login`: Sure's `Authentication` concern.

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, Response, StatusCode, header};
use axum::middleware::from_fn_with_state;
use axum::routing::get;
use axum_extra::extract::cookie::SignedCookieJar;
use chrono::{Duration, Utc};
use http_body_util::BodyExt;
use kernel::AppState;
use kernel::auth::{CurrentUser, cookie_key, require_login, session_cookie};
use kernel::config::Config;
use kernel::events::Events;
use kernel::hooks::Hooks;
use kernel::models::{INACTIVITY_TIMEOUT, Session};
use kernel::test_support::{self, TestDb, identify};
use tower::ServiceExt;
use uuid::Uuid;

const SECRET: &str = "current-user-test-secret";

fn state(db: &TestDb, dev_autologin: bool) -> AppState {
    AppState {
        db: (**db).clone(),
        config: Arc::new(Config {
            bind: "127.0.0.1:3000".parse().unwrap(),
            database_url: String::new(),
            data_dir: ".".into(),
            backup_keep_days: 14,
            secret_key_base: SECRET.to_string(),
            dev_autologin,
            encryption_primary_key: None,
            encryption_deterministic_key: None,
            encryption_key_derivation_salt: None,
        }),
        hooks: Arc::new(Hooks::default()),
        events: Events::default(),
    }
}

fn app(state: &AppState) -> Router {
    async fn whoami(current: CurrentUser) -> String {
        format!("{}|{}", current.user.id, current.family.id)
    }
    Router::new()
        .route("/me", get(whoami))
        .route_layer(from_fn_with_state(state.clone(), require_login))
        .with_state(state.clone())
}

async fn fixture_db() -> TestDb {
    let db = test_support::test_db().await;
    test_support::fixtures(&db).await.unwrap();
    db
}

/// The `Cookie` header a browser would send back after `session_cookie` was signed.
fn signed_cookie_header(session_id: Uuid) -> String {
    let jar = SignedCookieJar::new(cookie_key(SECRET)).add(session_cookie(session_id));
    let response = axum::response::IntoResponse::into_response(jar);
    let set_cookie = response.headers()[header::SET_COOKIE].to_str().unwrap();
    set_cookie.split(';').next().unwrap().to_string()
}

async fn get_me(app: Router, cookie: Option<String>) -> Response<Body> {
    let mut request = Request::builder().uri("/me");
    if let Some(cookie) = cookie {
        request = request.header(header::COOKIE, cookie);
    }
    app.oneshot(request.body(Body::empty()).unwrap())
        .await
        .unwrap()
}

fn location(response: &Response<Body>) -> &str {
    response.headers()[header::LOCATION].to_str().unwrap()
}

async fn open_session(db: &TestDb, user: &str) -> Session {
    Session::create(db, identify(user), None, None, Utc::now().naive_utc())
        .await
        .unwrap()
}

#[tokio::test]
async fn a_valid_signed_session_cookie_gives_the_user_and_family() {
    let db = fixture_db().await;
    let session = open_session(&db, "family_admin").await;

    let response = get_me(
        app(&state(&db, false)),
        Some(signed_cookie_header(session.id)),
    )
    .await;

    assert_eq!(response.status(), StatusCode::OK);
    let body = response.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(
        String::from_utf8(body.to_vec()).unwrap(),
        format!("{}|{}", identify("family_admin"), identify("dylan_family"))
    );
}

#[tokio::test]
async fn without_a_cookie_the_browser_is_sent_to_sign_in() {
    let db = fixture_db().await;

    let response = get_me(app(&state(&db, false)), None).await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), "/sessions/new");
}

#[tokio::test]
async fn without_any_user_the_browser_is_sent_to_register() {
    let db = test_support::test_db().await;

    let response = get_me(app(&state(&db, false)), None).await;

    assert_eq!(location(&response), "/registration/new");
}

#[tokio::test]
async fn an_unsigned_or_forged_cookie_is_ignored() {
    let db = fixture_db().await;
    let session = open_session(&db, "family_admin").await;

    let unsigned = get_me(
        app(&state(&db, false)),
        Some(format!("session_token={}", session.id)),
    )
    .await;
    let forged_key =
        SignedCookieJar::new(cookie_key("another secret")).add(session_cookie(session.id));
    let forged_header = axum::response::IntoResponse::into_response(forged_key);
    let forged = get_me(
        app(&state(&db, false)),
        Some(
            forged_header.headers()[header::SET_COOKIE]
                .to_str()
                .unwrap()
                .split(';')
                .next()
                .unwrap()
                .to_string(),
        ),
    )
    .await;

    assert_eq!(location(&unsigned), "/sessions/new");
    assert_eq!(location(&forged), "/sessions/new");
}

#[tokio::test]
async fn a_session_idle_for_longer_than_the_timeout_is_ended() {
    let db = fixture_db().await;
    let session = open_session(&db, "family_admin").await;
    sqlx::query("UPDATE sessions SET updated_at = $1 WHERE id = $2")
        .bind(Utc::now().naive_utc() - INACTIVITY_TIMEOUT - Duration::days(1))
        .bind(session.id)
        .execute(&*db)
        .await
        .unwrap();

    let response = get_me(
        app(&state(&db, false)),
        Some(signed_cookie_header(session.id)),
    )
    .await;

    assert_eq!(location(&response), "/sessions/new");
    assert!(Session::find(&db, session.id).await.unwrap().is_none());
}

#[tokio::test]
async fn a_deactivated_user_is_signed_out() {
    let db = fixture_db().await;
    let session = open_session(&db, "family_admin").await;
    sqlx::query("UPDATE users SET active = false WHERE id = $1")
        .bind(identify("family_admin"))
        .execute(&*db)
        .await
        .unwrap();

    let response = get_me(
        app(&state(&db, false)),
        Some(signed_cookie_header(session.id)),
    )
    .await;

    assert_eq!(location(&response), "/sessions/new");
}

#[tokio::test]
async fn dev_autologin_acts_as_the_first_user() {
    let db = fixture_db().await;
    let first: Uuid = sqlx::query_scalar("SELECT id FROM users ORDER BY created_at, id LIMIT 1")
        .fetch_one(&*db)
        .await
        .unwrap();

    let response = get_me(app(&state(&db, true)), None).await;

    assert_eq!(response.status(), StatusCode::OK);
    let body = response.into_body().collect().await.unwrap().to_bytes();
    assert!(
        String::from_utf8(body.to_vec())
            .unwrap()
            .starts_with(&first.to_string())
    );
}

#[tokio::test]
async fn sign_out_ends_the_session_and_clears_the_cookie() {
    let db = fixture_db().await;
    let session = open_session(&db, "family_admin").await;
    let jar = SignedCookieJar::new(cookie_key(SECRET));

    let jar = kernel::auth::sign_in_cookie(jar, &session);
    assert!(jar.get("session_token").is_some());
    let jar = kernel::auth::sign_out(&db, jar, session.id).await.unwrap();

    assert!(jar.get("session_token").is_none());
    assert!(Session::find(&db, session.id).await.unwrap().is_none());
}

#[test]
fn the_session_cookie_is_http_only_lax_and_long_lived() {
    let cookie = session_cookie(Uuid::nil());

    assert_eq!(cookie.name(), "session_token");
    assert_eq!(cookie.http_only(), Some(true));
    assert_eq!(
        cookie.same_site(),
        Some(axum_extra::extract::cookie::SameSite::Lax)
    );
    assert_eq!(cookie.path(), Some("/"));
    assert!(cookie.expires().is_some());
}
