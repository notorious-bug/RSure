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
        .filter_map(|v| v.to_str().ok())
        .map(|v| v.split(';').next().unwrap())
        .find(|v| v.split_once('=').is_some_and(|(key, _)| key == name))
        .unwrap_or_else(|| panic!("missing {name} cookie in {response:?}"))
        .to_owned()
}

async fn body(response: Response) -> String {
    String::from_utf8(
        to_bytes(response.into_body(), 2_000_000)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap()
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

async fn signed_in_app() -> (
    kernel::test_support::TestDb,
    Router,
    String,
    uuid::Uuid,
    uuid::Uuid,
) {
    let db = test_support::test_db().await;
    let app = app(test_support::app_state(&db));
    let form = request(&app, "GET", "/registration/new", "", "").await;
    let anonymous = cookie(&form, "csrf_token");
    let token = csrf(form).await;
    let registered = request(&app, "POST", "/registration", &anonymous, &format!(
        "authenticity_token={token}&user[email]=owner%40example.test&user[password]=Example123%21&user[password_confirmation]=Example123%21"
    )).await;
    assert_eq!(registered.status(), StatusCode::SEE_OTHER);
    let session = cookie(&registered, "session_token");
    let (user_id, family_id): (uuid::Uuid, uuid::Uuid) =
        sqlx::query_as("SELECT id, family_id FROM users")
            .fetch_one(&*db)
            .await
            .unwrap();
    (db, app, session, user_id, family_id)
}

#[tokio::test]
async fn profile_shows_and_saves_the_signed_in_users_name() {
    let (db, app, session, user_id, _) = signed_in_app().await;
    let token = csrf(request(&app, "GET", "/settings/profile", &session, "").await).await;
    let saved = request(
        &app,
        "PATCH",
        &format!("/users/{user_id}"),
        &session,
        &format!("authenticity_token={token}&user[first_name]=Ada&user[last_name]=Lovelace"),
    )
    .await;
    assert_eq!(saved.status(), StatusCode::SEE_OTHER);
    assert_eq!(saved.headers()[header::LOCATION], "/settings/profile");
    let names: (Option<String>, Option<String>) =
        sqlx::query_as("SELECT first_name, last_name FROM users WHERE id = $1")
            .bind(user_id)
            .fetch_one(&*db)
            .await
            .unwrap();
    assert_eq!(names, (Some("Ada".into()), Some("Lovelace".into())));
}

#[tokio::test]
async fn preferences_change_locale_and_timezone_for_following_requests() {
    let (db, app, session, user_id, family_id) = signed_in_app().await;
    let token = csrf(request(&app, "GET", "/settings/preferences", &session, "").await).await;
    let saved = request(&app, "PATCH", "/settings/preferences", &session, &format!(
        "authenticity_token={token}&user[locale]=it&user[family_attributes][currency]=EUR&user[family_attributes][date_format]=%25d%2F%25m%2F%25Y&user[family_attributes][timezone]=Europe%2FRome"
    )).await;
    assert_eq!(saved.status(), StatusCode::SEE_OTHER);
    let settings: (Option<String>, Option<String>, Option<String>, Option<String>) = sqlx::query_as(
        "SELECT users.locale, families.currency, families.date_format, families.timezone FROM users JOIN families ON families.id = users.family_id WHERE users.id = $1 AND families.id = $2")
        .bind(user_id).bind(family_id).fetch_one(&*db).await.unwrap();
    assert_eq!(
        settings,
        (
            Some("it".into()),
            Some("EUR".into()),
            Some("%d/%m/%Y".into()),
            Some("Europe/Rome".into())
        )
    );
    let localized = request(&app, "GET", "/settings/profile", &session, "").await;
    assert!(body(localized).await.contains("Informazioni profilo"));
    let preferences = request(&app, "GET", "/settings/preferences", &session, "").await;
    assert!(body(preferences).await.contains("Europe/Rome"));
}

#[tokio::test]
async fn self_removal_from_profile_is_rejected_without_changing_user_or_family() {
    let (db, app, session, user_id, family_id) = signed_in_app().await;
    let token = csrf(request(&app, "GET", "/settings/profile", &session, "").await).await;
    let response = request(
        &app,
        "DELETE",
        "/settings/profile",
        &session,
        &format!("authenticity_token={token}"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(response.headers()[header::LOCATION], "/settings/profile");
    let active: bool = sqlx::query_scalar("SELECT active FROM users WHERE id = $1")
        .bind(user_id)
        .fetch_one(&*db)
        .await
        .unwrap();
    let family_exists: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM families WHERE id = $1)")
            .bind(family_id)
            .fetch_one(&*db)
            .await
            .unwrap();
    assert!(active);
    assert!(family_exists);
}

#[tokio::test]
async fn preferences_wires_the_family_settings_actions() {
    let (_db, app, session, _, _) = signed_in_app().await;
    let response = request(&app, "GET", "/settings/preferences", &session, "").await;
    assert_eq!(response.status(), StatusCode::OK);
    let html = body(response).await;
    assert!(html.contains("auto_match_transfers_disabled"), "{html:?}");
    assert!(html.contains("recurring_transactions_disabled"));
}

#[tokio::test]
async fn deleting_another_users_id_is_tenant_scoped_and_changes_nothing() {
    let (db, app, session, user_id, family_id) = signed_in_app().await;
    app::cli::create_user(
        &db,
        "other@example.test",
        "OtherPassword123!",
        Some("Other"),
        None,
    )
    .await
    .unwrap();
    let (other_id, other_family_id): (uuid::Uuid, uuid::Uuid) =
        sqlx::query_as("SELECT id, family_id FROM users WHERE family_id <> $1")
            .bind(family_id)
            .fetch_one(&*db)
            .await
            .unwrap();
    let token = csrf(request(&app, "GET", "/settings/profile", &session, "").await).await;
    let response = request(
        &app,
        "DELETE",
        &format!("/users/{other_id}"),
        &session,
        &format!("authenticity_token={token}"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let rows: (bool, bool, bool, bool) = sqlx::query_as(
        "SELECT (SELECT active FROM users WHERE id = $1), \
                (SELECT active FROM users WHERE id = $2), \
                EXISTS(SELECT 1 FROM families WHERE id = $3), \
                EXISTS(SELECT 1 FROM families WHERE id = $4)",
    )
    .bind(user_id)
    .bind(other_id)
    .bind(family_id)
    .bind(other_family_id)
    .fetch_one(&*db)
    .await
    .unwrap();
    assert_eq!(rows, (true, true, true, true));
}

#[tokio::test]
async fn deleting_self_deactivates_and_revokes_all_sessions_but_preserves_the_family() {
    let (db, app, session, user_id, family_id) = signed_in_app().await;
    let extra_session =
        kernel::models::Session::create(&db, user_id, None, None, chrono::Utc::now().naive_utc())
            .await
            .unwrap();
    let token = csrf(request(&app, "GET", "/settings/profile", &session, "").await).await;
    let response = request(
        &app,
        "DELETE",
        &format!("/users/{user_id}"),
        &session,
        &format!("authenticity_token={token}"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(response.headers()[header::LOCATION], "/sessions/new");
    assert!(
        response
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .any(|value| value
                .to_str()
                .is_ok_and(|value| value.starts_with("session_token=;")))
    );

    let user: (bool, Option<String>) =
        sqlx::query_as("SELECT active, email FROM users WHERE id = $1")
            .bind(user_id)
            .fetch_one(&*db)
            .await
            .unwrap();
    assert!(!user.0);
    assert!(user.1.unwrap().contains("-deactivated-"));
    let (sessions, sessions_count): (i64, i32) = sqlx::query_as(
        "SELECT count(*), (SELECT sessions_count FROM users WHERE id = $1) FROM sessions WHERE user_id = $1").bind(user_id)
        .fetch_one(&*db).await.unwrap();
    assert_eq!(sessions, 0);
    assert_eq!(sessions_count, 0);
    assert!(
        kernel::models::Session::find(&db, extra_session.id)
            .await
            .unwrap()
            .is_none()
    );
    let family_exists: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM families WHERE id = $1)")
            .bind(family_id)
            .fetch_one(&*db)
            .await
            .unwrap();
    assert!(
        family_exists,
        "deactivation preserves historical family data"
    );
    assert_eq!(
        request(&app, "GET", "/settings/profile", &session, "")
            .await
            .status(),
        StatusCode::FOUND
    );
}
