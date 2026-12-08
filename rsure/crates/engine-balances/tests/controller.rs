#![allow(clippy::too_many_arguments)]
//! Port of Sure's `test/controllers/syncs_controller_test.rb`: cancelling a sync.

mod support;

use axum::body::Body;
use axum::http::{Request, Response, StatusCode, header};
use axum::response::IntoResponse;
use axum_extra::extract::cookie::SignedCookieJar;
use chrono::Utc;
use kernel::AppState;
use kernel::auth::{cookie_key, session_cookie};
use kernel::models::{NewSync, Session, SyncRecord, SyncStatus};
use kernel::test_support::app_state;
use support::*;
use tower::ServiceExt;
use uuid::Uuid;

async fn user(w: &World, family: Uuid) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO users (family_id, created_at, updated_at) VALUES ($1, now(), now()) RETURNING id",
    )
    .bind(family)
    .fetch_one(&*w.db)
    .await
    .unwrap()
}

async fn cookie(w: &World, state: &AppState, user: Uuid) -> String {
    let session = Session::create(&w.db, user, None, None, Utc::now().naive_utc())
        .await
        .unwrap();
    let jar = SignedCookieJar::new(cookie_key(&state.config.secret_key_base))
        .add(session_cookie(session.id));
    let response = jar.into_response();
    response.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string()
}

async fn sync_of(w: &World, kind: &str, id: Uuid, status: SyncStatus) -> Uuid {
    let mut new = NewSync::new(kind, id, Utc::now().naive_utc());
    new.status = status;
    SyncRecord::insert(&w.db, new).await.unwrap().id
}

async fn post_cancel(
    state: &AppState,
    cookie: &str,
    sync: Uuid,
    referer: Option<&str>,
) -> Response<Body> {
    let mut request = Request::builder()
        .method("POST")
        .uri(format!("/syncs/{sync}/cancel"))
        .header(header::COOKIE, cookie)
        .header(header::HOST, "example.test");
    if let Some(referer) = referer {
        request = request.header(header::REFERER, referer);
    }
    engine_balances::routes()
        .with_state(state.clone())
        .oneshot(request.body(Body::empty()).unwrap())
        .await
        .unwrap()
}

fn location(response: &Response<Body>) -> &str {
    response.headers()[header::LOCATION].to_str().unwrap()
}

fn flash_cookie(response: &Response<Body>) -> String {
    response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .map(|v| v.to_str().unwrap().to_string())
        .find(|v| v.starts_with("_rsure_flash"))
        .unwrap_or_default()
}

#[tokio::test]
async fn cancelling_a_pending_account_sync_resolves_it_and_redirects_with_a_notice() {
    let w = world().await;
    let state = app_state(&w.db);
    let user = user(&w, w.family_id).await;
    let account = w.bare_account("Depository", "USD").await;
    sqlx::query("UPDATE accounts SET owner_id = $2 WHERE id = $1")
        .bind(account)
        .bind(user)
        .execute(&*w.db)
        .await
        .unwrap();
    let sync = sync_of(&w, "Account", account, SyncStatus::Pending).await;
    let cookie = cookie(&w, &state, user).await;

    let response = post_cancel(
        &state,
        &cookie,
        sync,
        Some("http://example.test/accounts?x=1"),
    )
    .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), "/accounts?x=1");
    assert!(!flash_cookie(&response).is_empty());
    let record = SyncRecord::find(&w.db, sync).await.unwrap().unwrap();
    assert_eq!(record.status, Some(SyncStatus::Stale));
}

#[tokio::test]
async fn a_finished_sync_redirects_with_an_alert_and_is_left_alone() {
    let w = world().await;
    let state = app_state(&w.db);
    let user = user(&w, w.family_id).await;
    let sync = sync_of(&w, "Family", w.family_id, SyncStatus::Completed).await;
    let cookie = cookie(&w, &state, user).await;

    let response = post_cancel(&state, &cookie, sync, Some("http://elsewhere.test/x")).await;

    // A referer on another host is not followed.
    assert_eq!(location(&response), "/accounts");
    assert!(flash_cookie(&response).contains("_rsure_flash"));
    let record = SyncRecord::find(&w.db, sync).await.unwrap().unwrap();
    assert_eq!(record.status, Some(SyncStatus::Completed));
}

#[tokio::test]
async fn another_familys_sync_is_not_found() {
    let w = world().await;
    let state = app_state(&w.db);
    let user = user(&w, w.family_id).await;
    let other_family: Uuid = sqlx::query_scalar(
        "INSERT INTO families (name, currency, created_at, updated_at) \
         VALUES ('Other', 'USD', now(), now()) RETURNING id",
    )
    .fetch_one(&*w.db)
    .await
    .unwrap();
    let sync = sync_of(&w, "Family", other_family, SyncStatus::Pending).await;
    let cookie = cookie(&w, &state, user).await;

    let response = post_cancel(&state, &cookie, sync, None).await;

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let record = SyncRecord::find(&w.db, sync).await.unwrap().unwrap();
    assert_eq!(record.status, Some(SyncStatus::Pending));
}

#[tokio::test]
async fn an_account_the_member_cannot_access_is_not_found() {
    let w = world().await;
    let state = app_state(&w.db);
    let owner = user(&w, w.family_id).await;
    let member = user(&w, w.family_id).await;
    let account = w.bare_account("Depository", "USD").await;
    sqlx::query("UPDATE accounts SET owner_id = $2 WHERE id = $1")
        .bind(account)
        .bind(owner)
        .execute(&*w.db)
        .await
        .unwrap();
    let sync = sync_of(&w, "Account", account, SyncStatus::Pending).await;
    let cookie = cookie(&w, &state, member).await;

    let response = post_cancel(&state, &cookie, sync, None).await;

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn cancelling_requires_a_signed_in_user() {
    let w = world().await;
    let state = app_state(&w.db);
    let sync = sync_of(&w, "Family", w.family_id, SyncStatus::Pending).await;
    // No user exists in this family yet, so there is no session to present.
    let response = post_cancel(&state, "session_token=nope", sync, None).await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_ne!(location(&response), "/accounts");
}

#[test]
fn the_cancel_messages_come_from_the_copied_sure_locale_files() {
    kernel::i18n::ensure_loaded();
    for locale in ["en", "de", "fr", "pt-BR", "zh-CN"] {
        for key in ["syncs.cancel.cancelled", "syncs.cancel.not_cancellable"] {
            assert!(kernel::i18n::has_key(locale, key), "{locale} lacks {key}");
        }
    }
    assert_eq!(
        kernel::i18n::t_in("en", "syncs.cancel.not_cancellable"),
        "This sync has already finished."
    );
}
