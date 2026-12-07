//! `verify_csrf`: Rails' authenticity token check on signed-in requests.

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use axum::middleware::from_fn_with_state;
use axum::routing::{get, post};
use axum_extra::extract::cookie::SignedCookieJar;
use chrono::Utc;
use kernel::AppState;
use kernel::auth::csrf::{self, verify_csrf};
use kernel::auth::{CurrentUser, cookie_key, require_login, session_cookie};
use kernel::config::Config;
use kernel::events::Events;
use kernel::hooks::Hooks;
use kernel::models::Session;
use kernel::test_support::{self, TestDb, identify};
use tower::ServiceExt;

const SECRET: &str = "csrf-test-secret";

struct Setup {
    app: Router,
    cookie: String,
    token: String,
    _db: TestDb,
}

async fn setup() -> Setup {
    let db = test_support::test_db().await;
    test_support::fixtures(&db).await.unwrap();
    let state = AppState {
        db: (*db).clone(),
        config: Arc::new(Config {
            bind: "127.0.0.1:3000".parse().unwrap(),
            database_url: String::new(),
            data_dir: ".".into(),
            secret_key_base: SECRET.to_string(),
            dev_autologin: false,
            encryption_primary_key: None,
            encryption_deterministic_key: None,
            encryption_key_derivation_salt: None,
        }),
        hooks: Arc::new(Hooks::default()),
        events: Events::default(),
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
    let jar = SignedCookieJar::new(cookie_key(SECRET)).add(session_cookie(session.id));
    let response = axum::response::IntoResponse::into_response(jar);
    let cookie = response.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();

    async fn page(
        current: CurrentUser,
        axum::extract::State(state): axum::extract::State<AppState>,
    ) -> String {
        current.csrf_token(&state.config.secret_key_base)
    }
    async fn change() -> &'static str {
        "changed"
    }
    let app = Router::new()
        .route("/page", get(page))
        .route("/change", post(change))
        .route_layer(from_fn_with_state(state.clone(), verify_csrf))
        .route_layer(from_fn_with_state(state.clone(), require_login))
        .with_state(state);
    Setup {
        app,
        cookie,
        token: csrf::token(SECRET, session.id),
        _db: db,
    }
}

fn post_request(
    cookie: &str,
    content_type: &str,
    body: String,
    token_header: Option<&str>,
) -> Request<Body> {
    let mut request = Request::builder()
        .method("POST")
        .uri("/change")
        .header(header::COOKIE, cookie)
        .header(header::CONTENT_TYPE, content_type);
    if let Some(token) = token_header {
        request = request.header("X-CSRF-Token", token);
    }
    request.body(Body::from(body)).unwrap()
}

#[tokio::test]
async fn a_form_with_the_session_token_goes_through() {
    let s = setup().await;
    let body = format!("name=x&authenticity_token={}", s.token);

    let response = s
        .app
        .oneshot(post_request(
            &s.cookie,
            "application/x-www-form-urlencoded",
            body,
            None,
        ))
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn the_header_token_goes_through_for_any_content_type() {
    let s = setup().await;

    let response = s
        .app
        .oneshot(post_request(
            &s.cookie,
            "application/json",
            "{}".into(),
            Some(&s.token),
        ))
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn a_missing_or_wrong_token_is_refused_with_422() {
    let s = setup().await;
    let no_token = post_request(
        &s.cookie,
        "application/x-www-form-urlencoded",
        "name=x".into(),
        None,
    );
    let wrong_form = post_request(
        &s.cookie,
        "application/x-www-form-urlencoded",
        "authenticity_token=00ff".into(),
        None,
    );
    let wrong_header = post_request(&s.cookie, "application/json", "{}".into(), Some("not hex"));

    for request in [no_token, wrong_form, wrong_header] {
        let response = s.app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    }
}

#[tokio::test]
async fn a_token_of_another_session_is_refused() {
    let s = setup().await;
    let other = csrf::token(SECRET, uuid::Uuid::new_v4());

    let response = s
        .app
        .oneshot(post_request(
            &s.cookie,
            "application/json",
            "{}".into(),
            Some(&other),
        ))
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn reading_pages_needs_no_token_and_hands_out_the_session_token() {
    let s = setup().await;
    let request = Request::builder()
        .uri("/page")
        .header(header::COOKIE, &s.cookie)
        .body(Body::empty())
        .unwrap();

    let response = s.app.oneshot(request).await.unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let body = http_body_util::BodyExt::collect(response.into_body())
        .await
        .unwrap()
        .to_bytes();
    assert_eq!(String::from_utf8(body.to_vec()).unwrap(), s.token);
}
