use app::app;
use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use axum::response::Response;
use kernel::test_support;
use tower::ServiceExt;

async fn request(app: &Router, method: &str, path: &str, cookie: &str, fields: &str) -> Response {
    app.clone()
        .oneshot(
            Request::builder()
                .method(method)
                .uri(path)
                .header(header::COOKIE, cookie)
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(fields.to_owned()))
                .unwrap(),
        )
        .await
        .unwrap()
}

fn cookie(response: &Response, name: &str) -> String {
    response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .map(|value| value.to_str().unwrap().split(';').next().unwrap())
        .find(|value| value.split_once('=').is_some_and(|(key, _)| key == name))
        .unwrap_or_else(|| panic!("missing {name} cookie in {response:?}"))
        .to_owned()
}

async fn body(response: Response) -> String {
    let bytes = to_bytes(response.into_body(), 2_000_000).await.unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

async fn csrf(response: Response) -> String {
    assert_eq!(response.status(), StatusCode::OK);
    body(response)
        .await
        .split_once("name=\"csrf-token\" content=\"")
        .and_then(|(_, tail)| tail.split_once('"'))
        .unwrap()
        .0
        .to_owned()
}

#[tokio::test]
async fn first_run_auth_pages_close_registration_after_account_creation() {
    let db = test_support::test_db().await;
    let app = app(test_support::app_state(&db));

    let landing = request(&app, "GET", "/", "", "").await;
    assert_eq!(landing.headers()[header::LOCATION], "/registration/new");
    let page = request(&app, "GET", "/sessions/new", "", "").await;
    assert_eq!(page.status(), StatusCode::OK);
    assert!(body(page).await.contains("href=\"/registration/new\""));

    let form = request(&app, "GET", "/registration/new", "", "").await;
    let anonymous = cookie(&form, "csrf_token");
    let token = csrf(form).await;
    let fields = format!(
        "authenticity_token={token}&user[email]=owner%40example.test&user[password]=Example123%21&user[password_confirmation]=Example123%21"
    );
    let registered = request(&app, "POST", "/registration", &anonymous, &fields).await;
    assert_eq!(registered.status(), StatusCode::SEE_OTHER);
    assert_eq!(registered.headers()[header::LOCATION], "/onboarding");

    let closed = request(&app, "GET", "/registration/new", "", "").await;
    assert_eq!(closed.status(), StatusCode::NOT_FOUND);
    let login = request(&app, "GET", "/sessions/new", "", "").await;
    assert_eq!(login.status(), StatusCode::OK);
    let login_cookie = cookie(&login, "csrf_token");
    let token = csrf(login).await;
    assert_eq!(
        request(
            &app,
            "POST",
            "/sessions",
            &login_cookie,
            &format!("authenticity_token={token}&email=owner%40example.test&password=Wrong123%21"),
        )
        .await
        .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let session_count: i64 = sqlx::query_scalar("SELECT count(*) FROM sessions")
        .fetch_one(&*db)
        .await
        .unwrap();
    assert_eq!(session_count, 1);
    let login = request(&app, "GET", "/sessions/new", "", "").await;
    assert!(!body(login).await.contains("href=\"/registration/new\""));
}

#[tokio::test]
async fn malformed_email_does_not_consume_first_registration() {
    let db = test_support::test_db().await;
    let app = app(test_support::app_state(&db));

    let form = request(&app, "GET", "/registration/new", "", "").await;
    let anonymous = cookie(&form, "csrf_token");
    let token = csrf(form).await;
    let rejected = request(
        &app,
        "POST",
        "/registration",
        &anonymous,
        &format!(
            "authenticity_token={token}&user[email]=not-an-email&user[password]=Example123%21&user[password_confirmation]=Example123%21"
        ),
    )
    .await;
    assert_eq!(rejected.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let users: i64 = sqlx::query_scalar("SELECT count(*) FROM users")
        .fetch_one(&*db)
        .await
        .unwrap();
    assert_eq!(users, 0);
    assert_eq!(
        request(&app, "GET", "/registration/new", "", "")
            .await
            .status(),
        StatusCode::OK
    );
}

#[tokio::test]
async fn password_change_rejects_short_password_without_revoking_session() {
    let db = test_support::test_db().await;
    let app = app(test_support::app_state(&db));

    let form = request(&app, "GET", "/registration/new", "", "").await;
    let anonymous = cookie(&form, "csrf_token");
    let token = csrf(form).await;
    let registration = format!(
        "authenticity_token={token}&user[email]=owner%40example.test&user[password]=Example123%21&user[password_confirmation]=Example123%21"
    );
    let registered = request(&app, "POST", "/registration", &anonymous, &registration).await;
    let session = cookie(&registered, "session_token");
    let (session_id,): (uuid::Uuid,) = sqlx::query_as("SELECT id FROM sessions")
        .fetch_one(&*db)
        .await
        .unwrap();

    let password_form = request(&app, "GET", "/password/edit", &session, "").await;
    let token = csrf(password_form).await;
    let rejected = request(
        &app,
        "PATCH",
        "/password",
        &session,
        &format!(
            "authenticity_token={token}&user[password_challenge]=Example123%21&user[password]=short&user[password_confirmation]=short"
        ),
    )
    .await;
    assert_eq!(rejected.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let sessions: i64 = sqlx::query_scalar("SELECT count(*) FROM sessions WHERE id = $1")
        .bind(session_id)
        .fetch_one(&*db)
        .await
        .unwrap();
    assert_eq!(sessions, 1);
}
