//! Password reset and email confirmation by mail (WS-40), through the whole app.

mod settings_support;

use app::app;
use axum::Router;
use axum::http::{StatusCode, header};
use kernel::mail::{self, MailSettings};
use kernel::test_support::{self, TestDb};
use serde_json::Value;
use settings_support::{body, cookie, csrf, request};
use tokio::sync::Mutex;

/// Mail settings are process-wide, so tests that set them run one at a time.
static MAIL: Mutex<()> = Mutex::const_new(());

fn mail_on() {
    mail::install(MailSettings::from_env(&|name| match name {
        "SMTP_ADDRESS" => Some("smtp.example.test".into()),
        "APP_DOMAIN" => Some("sure.example.test".into()),
        _ => None,
    }));
}

async fn registered_app() -> (TestDb, Router, String) {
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
    (db, app, session)
}

async fn queued_mail(db: &TestDb) -> Vec<Value> {
    sqlx::query_scalar("SELECT args FROM rsure_jobs WHERE name = 'send_mail' ORDER BY created_at")
        .fetch_all(&**db)
        .await
        .unwrap()
}

/// The `token=` value of the link in a queued message.
fn token_in(message: &Value) -> String {
    let text = message["text"].as_str().unwrap();
    let (_, tail) = text.split_once("token=").expect("a link with a token");
    tail.split_whitespace().next().unwrap().to_owned()
}

async fn request_reset(app: &Router, email: &str) -> axum::response::Response {
    let form = request(app, "GET", "/password_reset/new", "", "").await;
    let anonymous = cookie(&form, "csrf_token");
    let token = csrf(form).await;
    request(
        app,
        "POST",
        "/password_reset",
        &anonymous,
        &format!("authenticity_token={token}&email={email}"),
    )
    .await
}

#[tokio::test]
async fn without_mail_the_reset_pages_are_off_and_the_login_page_has_no_link() {
    let _guard = MAIL.lock().await;
    mail::install(None);
    let (_db, app, _) = registered_app().await;

    let page = request(&app, "GET", "/password_reset/new", "", "").await;
    assert_eq!(page.status(), StatusCode::SEE_OTHER);
    assert_eq!(page.headers()[header::LOCATION], "/sessions/new");
    let login = request(&app, "GET", "/sessions/new", "", "").await;
    assert!(!body(login).await.contains("/password_reset/new"));
}

#[tokio::test]
async fn a_reset_link_is_mailed_once_per_known_address_and_sets_a_new_password() {
    let _guard = MAIL.lock().await;
    mail_on();
    let (db, app, session) = registered_app().await;
    let login = request(&app, "GET", "/sessions/new", "", "").await;
    assert!(body(login).await.contains("href=\"/password_reset/new\""));

    let unknown = request_reset(&app, "nobody%40example.test").await;
    assert_eq!(
        unknown.headers()[header::LOCATION],
        "/password_reset/new?step=pending"
    );
    assert!(queued_mail(&db).await.is_empty());

    let known = request_reset(&app, "Owner%40Example.test").await;
    assert_eq!(
        known.headers()[header::LOCATION],
        "/password_reset/new?step=pending"
    );
    let queued = queued_mail(&db).await;
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0]["to"], "owner@example.test");
    assert!(
        queued[0]["text"]
            .as_str()
            .unwrap()
            .contains("https://sure.example.test/password_reset/edit?token=")
    );
    let token = token_in(&queued[0]);

    let edit = request(
        &app,
        "GET",
        &format!("/password_reset/edit?token={token}"),
        "",
        "",
    )
    .await;
    assert_eq!(edit.status(), StatusCode::OK);
    let anonymous = cookie(&edit, "csrf_token");
    let csrf_token = csrf(edit).await;
    let update = |password: &'static str| {
        let (app, anonymous, csrf_token, token) = (
            app.clone(),
            anonymous.clone(),
            csrf_token.clone(),
            token.clone(),
        );
        async move {
            request(
                &app,
                "PATCH",
                &format!("/password_reset?token={token}"),
                &anonymous,
                &format!(
                    "authenticity_token={csrf_token}&user[password]={password}&user[password_confirmation]={password}"
                ),
            )
            .await
        }
    };

    assert_eq!(
        update("weakpassword").await.status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let done = update("Brand-new1!").await;
    assert_eq!(done.status(), StatusCode::SEE_OTHER);
    assert_eq!(done.headers()[header::LOCATION], "/sessions/new");

    assert!(
        kernel::auth::users::authenticate_by_email(&db, "owner@example.test", "Brand-new1!")
            .await
            .unwrap()
            .is_some()
    );
    let sessions: i64 = sqlx::query_scalar("SELECT count(*) FROM sessions")
        .fetch_one(&*db)
        .await
        .unwrap();
    assert_eq!(sessions, 0, "every session is signed out");
    let audited: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM security_audit_logs WHERE event_type = 'password_changed'",
    )
    .fetch_one(&*db)
    .await
    .unwrap();
    assert_eq!(audited, 1);
    assert_ne!(session, "");

    let reused = request(
        &app,
        "GET",
        &format!("/password_reset/edit?token={token}"),
        "",
        "",
    )
    .await;
    assert_eq!(reused.status(), StatusCode::SEE_OTHER);
    assert_eq!(reused.headers()[header::LOCATION], "/password_reset/new");
}

#[tokio::test]
async fn a_forged_or_confirmation_token_does_not_open_the_reset_form() {
    let _guard = MAIL.lock().await;
    mail_on();
    let (_db, app, _) = registered_app().await;
    for token in ["", "junk", "a.b"] {
        let page = request(
            &app,
            "GET",
            &format!("/password_reset/edit?token={token}"),
            "",
            "",
        )
        .await;
        assert_eq!(page.headers()[header::LOCATION], "/password_reset/new");
    }
}

#[tokio::test]
async fn a_changed_email_stays_pending_until_the_mailed_link_is_opened() {
    let _guard = MAIL.lock().await;
    mail_on();
    let (db, app, session) = registered_app().await;
    let user_id: uuid::Uuid = sqlx::query_scalar("SELECT id FROM users")
        .fetch_one(&*db)
        .await
        .unwrap();
    let csrf_token = csrf(request(&app, "GET", "/settings/profile", &session, "").await).await;

    let changed = request(
        &app,
        "PATCH",
        &format!("/users/{user_id}"),
        &session,
        &format!("authenticity_token={csrf_token}&user[email]=New%40Example.test"),
    )
    .await;
    assert_eq!(changed.headers()[header::LOCATION], "/settings/profile");
    let queued = queued_mail(&db).await;
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0]["to"], "new@example.test");
    let current = kernel::models::User::find_by_email(&db, "owner@example.test")
        .await
        .unwrap()
        .expect("the old address still signs in");
    assert_eq!(
        current.unconfirmed_email.as_deref(),
        Some("new@example.test")
    );
    let profile = body(request(&app, "GET", "/settings/profile", &session, "").await).await;
    assert!(profile.contains("new@example.test"));
    assert!(profile.contains(&format!("/users/{user_id}/resend_confirmation_email")));

    let resent = request(
        &app,
        "GET",
        &format!("/users/{user_id}/resend_confirmation_email"),
        &session,
        "",
    )
    .await;
    assert_eq!(resent.headers()[header::LOCATION], "/settings/profile");
    assert_eq!(queued_mail(&db).await.len(), 2);

    let token = token_in(&queued[0]);
    let confirmed = request(
        &app,
        "GET",
        &format!("/email_confirmation/new?token={token}"),
        "",
        "",
    )
    .await;
    assert_eq!(confirmed.headers()[header::LOCATION], "/sessions/new");
    let user = kernel::models::User::find_by_email(&db, "new@example.test")
        .await
        .unwrap()
        .expect("the new address is the email now");
    assert!(user.unconfirmed_email.is_none());

    let again = request(
        &app,
        "GET",
        &format!("/email_confirmation/new?token={token}"),
        "",
        "",
    )
    .await;
    assert_eq!(
        again.headers()[header::LOCATION],
        "/",
        "a used link is refused"
    );
}

#[tokio::test]
async fn an_address_taken_by_someone_else_or_malformed_is_refused() {
    let _guard = MAIL.lock().await;
    mail_on();
    let (db, app, session) = registered_app().await;
    let user_id: uuid::Uuid = sqlx::query_scalar("SELECT id FROM users")
        .fetch_one(&*db)
        .await
        .unwrap();
    kernel::auth::users::create_user(
        &db,
        &kernel::auth::users::NewUser {
            cost: 4,
            ..kernel::auth::users::NewUser::new("other@example.test", "Example123!")
        },
        chrono::Utc::now().naive_utc(),
    )
    .await
    .unwrap();
    let csrf_token = csrf(request(&app, "GET", "/settings/profile", &session, "").await).await;
    for email in ["other%40example.test", "not-an-email"] {
        request(
            &app,
            "PATCH",
            &format!("/users/{user_id}"),
            &session,
            &format!("authenticity_token={csrf_token}&user[email]={email}"),
        )
        .await;
    }
    assert!(queued_mail(&db).await.is_empty());
    let user = kernel::models::User::find_by_email(&db, "owner@example.test")
        .await
        .unwrap()
        .unwrap();
    assert!(user.unconfirmed_email.is_none());
}

#[tokio::test]
async fn without_mail_a_changed_email_takes_effect_at_once() {
    let _guard = MAIL.lock().await;
    mail::install(None);
    let (db, app, session) = registered_app().await;
    let user_id: uuid::Uuid = sqlx::query_scalar("SELECT id FROM users")
        .fetch_one(&*db)
        .await
        .unwrap();
    let csrf_token = csrf(request(&app, "GET", "/settings/profile", &session, "").await).await;
    request(
        &app,
        "PATCH",
        &format!("/users/{user_id}"),
        &session,
        &format!("authenticity_token={csrf_token}&user[email]=moved%40example.test"),
    )
    .await;
    assert!(
        kernel::models::User::find_by_email(&db, "moved@example.test")
            .await
            .unwrap()
            .is_some()
    );
}
