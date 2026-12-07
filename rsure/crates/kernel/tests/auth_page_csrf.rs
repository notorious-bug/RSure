//! `PageCsrf`: the token a login or registration page puts in its form before any session exists.

use axum::Router;
use axum::body::Body;
use axum::http::{Request, Response, StatusCode, header};
use axum::middleware::from_fn_with_state;
use axum::routing::{get, post};
use http_body_util::BodyExt;
use kernel::auth::csrf::{PageCsrf, verify_csrf};
use kernel::test_support::{self, TestDb};
use tower::ServiceExt;

async fn form(page: PageCsrf) -> impl axum::response::IntoResponse {
    let (jar, token) = page.into_parts();
    (jar, token)
}

async fn router() -> (Router, TestDb) {
    let db = test_support::test_db().await;
    let state = test_support::app_state(&db);
    let router = Router::new()
        .route("/sessions/new", get(form))
        .route("/sessions", post(|| async { "signed in" }))
        .route_layer(from_fn_with_state(state.clone(), verify_csrf))
        .with_state(state);
    (router, db)
}

async fn text(response: Response<Body>) -> String {
    String::from_utf8(
        response
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap()
}

fn cookie_of(response: &Response<Body>) -> String {
    response.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string()
}

#[tokio::test]
async fn the_login_form_token_is_accepted_when_posted_back_with_the_cookie() {
    let (router, _db) = router().await;
    let page = router
        .clone()
        .oneshot(Request::get("/sessions/new").body(Body::empty()).unwrap())
        .await
        .unwrap();
    let cookie = cookie_of(&page);
    let token = text(page).await;

    let posted = router
        .oneshot(
            Request::post("/sessions")
                .header(header::COOKIE, cookie)
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(format!("authenticity_token={token}&email=a")))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(posted.status(), StatusCode::OK);
}

#[tokio::test]
async fn the_same_browser_keeps_its_token_and_gets_no_new_cookie() {
    let (router, _db) = router().await;
    let first = router
        .clone()
        .oneshot(Request::get("/sessions/new").body(Body::empty()).unwrap())
        .await
        .unwrap();
    let cookie = cookie_of(&first);
    let token = text(first).await;

    let second = router
        .oneshot(
            Request::get("/sessions/new")
                .header(header::COOKIE, cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert!(second.headers().get(header::SET_COOKIE).is_none());
    assert_eq!(text(second).await, token);
}

#[tokio::test]
async fn a_post_without_the_pre_session_token_is_refused() {
    let (router, _db) = router().await;

    let posted = router
        .oneshot(
            Request::post("/sessions")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from("authenticity_token=forged&email=a"))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(posted.status(), StatusCode::UNPROCESSABLE_ENTITY);
}
