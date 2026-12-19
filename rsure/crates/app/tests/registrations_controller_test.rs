//! Port of the invitation and invite code paths of Sure's
//! `test/controllers/registrations_controller_test.rb`, plus the accept page leading into them.
//!
//! "create when hosted requires an invite code" runs with `onboarding_state` set to `invite_only`,
//! which is how a self-hosted Sure asks for codes (and RSure is always self-hosted).
//!
//! Skipped, because they belong to account sharing (WS-43 slice B) or to settings RSure does not
//! have: "creating account from invitation shares existing family accounts when family shares by
//! default", "creating account from invitation shares nothing when family sharing is private" and
//! "creating account in invite-only default family shares existing family accounts"
//! (`invite_only_default_family_id` is not ported).

mod settings_support;

use app::app;
use axum::Router;
use axum::http::{StatusCode, header};
use kernel::models::Settings;
use kernel::test_support::{self, TestDb, identify};
use settings_support::{body, cookie, csrf, request};

async fn setup() -> (TestDb, Router) {
    let db = test_support::test_db().await;
    test_support::fixtures(&db).await.unwrap();
    let mut state = test_support::app_state(&db);
    state.hooks = std::sync::Arc::new(app::registries().1);
    let router = app(state);
    (db, router)
}

fn fields(token: &str, email: &str, password: &str, extra: &str) -> String {
    format!(
        "authenticity_token={token}&user[email]={}&user[password]={}&user[password_confirmation]={}{extra}",
        email.replace('@', "%40"),
        password.replace('!', "%21"),
        password.replace('!', "%21"),
    )
}

/// Opens the registration form, as the browser does before posting it.
async fn form(app: &Router, query: &str) -> (String, String) {
    let page = request(app, "GET", &format!("/registration/new{query}"), "", "").await;
    let anonymous = cookie(&page, "csrf_token");
    (anonymous, csrf(page).await)
}

async fn count(db: &TestDb, sql: &str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql.to_string()))
        .fetch_one(&**db)
        .await
        .unwrap()
}

#[tokio::test]
async fn new() {
    let (_db, app) = setup().await;

    let page = request(&app, "GET", "/registration/new", "", "").await;

    assert_eq!(page.status(), StatusCode::OK);
}

#[tokio::test]
async fn subsequent_users_become_admin_not_super_admin() {
    let (db, app) = setup().await;
    let (anonymous, token) = form(&app, "").await;

    let response = request(
        &app,
        "POST",
        "/registration",
        &anonymous,
        &fields(&token, "seconduser@example.com", "Password1!", ""),
    )
    .await;

    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let role: String =
        sqlx::query_scalar("SELECT role FROM users WHERE email = 'seconduser@example.com'")
            .fetch_one(&*db)
            .await
            .unwrap();
    assert_eq!(role, "admin");
}

#[tokio::test]
async fn first_user_of_instance_becomes_super_admin() {
    let db = test_support::test_db().await;
    let app = app(test_support::app_state(&db));
    let (anonymous, token) = form(&app, "").await;

    request(
        &app,
        "POST",
        "/registration",
        &anonymous,
        &fields(&token, "firstuser@example.com", "Password1!", ""),
    )
    .await;

    let role: String =
        sqlx::query_scalar("SELECT role FROM users WHERE email = 'firstuser@example.com'")
            .fetch_one(&*db)
            .await
            .unwrap();
    assert_eq!(role, "super_admin");
}

#[tokio::test]
async fn create_when_hosted_requires_an_invite_code() {
    let (db, app) = setup().await;
    Settings::set_onboarding_state(&db, "invite_only")
        .await
        .unwrap();
    let users = count(&db, "SELECT count(*) FROM users").await;
    let (anonymous, token) = form(&app, "").await;

    let missing = request(
        &app,
        "POST",
        "/registration",
        &anonymous,
        &fields(&token, "john@example.com", "Password1!", ""),
    )
    .await;
    assert_eq!(missing.headers()[header::LOCATION], "/registration/new");
    let wrong = request(
        &app,
        "POST",
        "/registration",
        &anonymous,
        &fields(
            &token,
            "john@example.com",
            "Password1!",
            "&user[invite_code]=foo",
        ),
    )
    .await;
    assert_eq!(wrong.headers()[header::LOCATION], "/registration/new");
    assert_eq!(count(&db, "SELECT count(*) FROM users").await, users);

    let code = kernel::models::InviteCode::generate(&db, chrono::Utc::now().naive_utc())
        .await
        .unwrap();
    let accepted = request(
        &app,
        "POST",
        "/registration",
        &anonymous,
        &fields(
            &token,
            "john@example.com",
            "Password1!",
            &format!("&user[invite_code]={code}"),
        ),
    )
    .await;
    assert_eq!(accepted.headers()[header::LOCATION], "/onboarding");
    assert_eq!(count(&db, "SELECT count(*) FROM users").await, users + 1);
    assert_eq!(count(&db, "SELECT count(*) FROM invite_codes").await, 0);
}

#[tokio::test]
async fn the_registration_form_asks_for_a_code_only_when_invite_only() {
    let (db, app) = setup().await;
    let open = body(request(&app, "GET", "/registration/new", "", "").await).await;
    assert!(!open.contains("user[invite_code]"));

    Settings::set_onboarding_state(&db, "invite_only")
        .await
        .unwrap();
    let gated = body(request(&app, "GET", "/registration/new?invite=abc123", "", "").await).await;

    assert!(gated.contains("name=\"user[invite_code]\""));
    assert!(gated.contains("value=\"abc123\""));
}

#[tokio::test]
async fn invite_code_is_not_consumed_when_signup_fails_validation() {
    let (db, app) = setup().await;
    Settings::set_onboarding_state(&db, "invite_only")
        .await
        .unwrap();
    let code = kernel::models::InviteCode::generate(&db, chrono::Utc::now().naive_utc())
        .await
        .unwrap();
    let users = count(&db, "SELECT count(*) FROM users").await;
    let (anonymous, token) = form(&app, "").await;

    let response = request(
        &app,
        "POST",
        "/registration",
        &anonymous,
        &fields(
            &token,
            "validationfail@example.com",
            "weak",
            &format!("&user[invite_code]={code}"),
        ),
    )
    .await;

    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(count(&db, "SELECT count(*) FROM users").await, users);
    assert_eq!(count(&db, "SELECT count(*) FROM invite_codes").await, 1);
}

#[tokio::test]
async fn a_code_survives_a_sign_up_that_fails_after_the_user_row_is_written() {
    let (db, app) = setup().await;
    Settings::set_onboarding_state(&db, "invite_only")
        .await
        .unwrap();
    let code = kernel::models::InviteCode::generate(&db, chrono::Utc::now().naive_utc())
        .await
        .unwrap();
    let (anonymous, token) = form(&app, "").await;

    // An address that is already taken fails after the family exists but before the claim.
    let response = request(
        &app,
        "POST",
        "/registration",
        &anonymous,
        &fields(
            &token,
            "bob@bobdylan.com",
            "Password1!",
            &format!("&user[invite_code]={code}"),
        ),
    )
    .await;

    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(count(&db, "SELECT count(*) FROM invite_codes").await, 1);
    assert_eq!(count(&db, "SELECT count(*) FROM families").await, 3);
}

#[tokio::test]
async fn invalid_invite_code_does_not_create_a_user() {
    let (db, app) = setup().await;
    Settings::set_onboarding_state(&db, "invite_only")
        .await
        .unwrap();
    let users = count(&db, "SELECT count(*) FROM users").await;
    let (anonymous, token) = form(&app, "").await;

    let response = request(
        &app,
        "POST",
        "/registration",
        &anonymous,
        &fields(
            &token,
            "valid@example.com",
            "Password1!",
            "&user[invite_code]=invalid-token-that-does-not-exist",
        ),
    )
    .await;

    assert_eq!(response.headers()[header::LOCATION], "/registration/new");
    assert_eq!(count(&db, "SELECT count(*) FROM users").await, users);
}

#[tokio::test]
async fn closed_sign_up_sends_visitors_back_to_sign_in() {
    let (db, app) = setup().await;
    // A form opened before the owner closed sign-up.
    let (anonymous, token) = form(&app, "").await;
    Settings::set_onboarding_state(&db, "closed").await.unwrap();
    let users = count(&db, "SELECT count(*) FROM users").await;

    let page = request(&app, "GET", "/registration/new", "", "").await;
    let post = request(
        &app,
        "POST",
        "/registration",
        &anonymous,
        &fields(&token, "late@example.com", "Password1!", ""),
    )
    .await;

    assert_eq!(page.headers()[header::LOCATION], "/sessions/new");
    assert_eq!(post.headers()[header::LOCATION], "/sessions/new");
    assert_eq!(count(&db, "SELECT count(*) FROM users").await, users);
}

#[tokio::test]
async fn creating_account_from_guest_invitation_assigns_guest_role_and_intro_layout() {
    let (db, app) = setup().await;
    sqlx::query(
        "UPDATE invitations SET role = 'guest', email = 'guest-signup@example.com' \
         WHERE token = 'valid-token-123'",
    )
    .execute(&*db)
    .await
    .unwrap();
    let users = count(&db, "SELECT count(*) FROM users").await;
    let (anonymous, token) = form(&app, "?invitation=valid-token-123").await;

    let response = request(
        &app,
        "POST",
        "/registration",
        &anonymous,
        &fields(
            &token,
            "guest-signup@example.com",
            "Password1!",
            "&user[invitation]=valid-token-123",
        ),
    )
    .await;

    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(count(&db, "SELECT count(*) FROM users").await, users + 1);
    let (role, layout, sidebar, ai_sidebar, ai_enabled, family): (
        String,
        Option<String>,
        Option<bool>,
        Option<bool>,
        bool,
        uuid::Uuid,
    ) = sqlx::query_as(
        "SELECT role, ui_layout, show_sidebar, show_ai_sidebar, ai_enabled, family_id \
         FROM users WHERE email = 'guest-signup@example.com'",
    )
    .fetch_one(&*db)
    .await
    .unwrap();
    assert_eq!(role, "guest");
    assert_eq!(layout.as_deref(), Some("intro"));
    assert_eq!(sidebar, Some(false));
    assert_eq!(ai_sidebar, Some(false));
    assert!(ai_enabled);
    assert_eq!(family, identify("dylan_family"));
}

#[tokio::test]
async fn an_invitation_joins_its_family_with_the_invited_role_and_is_marked_accepted() {
    let (db, app) = setup().await;
    let families = count(&db, "SELECT count(*) FROM families").await;
    let (anonymous, token) = form(&app, "?invitation=valid-token-456").await;

    // The form's email is ignored: the invitation names the address.
    let response = request(
        &app,
        "POST",
        "/registration",
        &anonymous,
        &fields(
            &token,
            "someone-else@example.com",
            "Password1!",
            "&user[invitation]=valid-token-456",
        ),
    )
    .await;

    assert_eq!(response.headers()[header::LOCATION], "/onboarding");
    let (role, family): (String, uuid::Uuid) =
        sqlx::query_as("SELECT role, family_id FROM users WHERE email = 'another@example.com'")
            .fetch_one(&*db)
            .await
            .unwrap();
    assert_eq!(role, "admin");
    assert_eq!(family, identify("dylan_family"));
    assert_eq!(count(&db, "SELECT count(*) FROM families").await, families);
    assert_eq!(
        count(
            &db,
            "SELECT count(*) FROM invitations WHERE token = 'valid-token-456' AND accepted_at IS NOT NULL"
        )
        .await,
        1
    );
    assert_eq!(
        count(
            &db,
            "SELECT count(*) FROM users WHERE email = 'someone-else@example.com'"
        )
        .await,
        0
    );
}

#[tokio::test]
async fn the_form_for_an_invitation_names_the_inviter_and_locks_the_email() {
    let (_db, app) = setup().await;

    let page = body(
        request(
            &app,
            "GET",
            "/registration/new?invitation=valid-token-123",
            "",
            "",
        )
        .await,
    )
    .await;

    assert!(
        page.contains("Bob Dylan has invited you to join as a member"),
        "{page}"
    );
    assert!(page.contains("value=\"test@example.com\""));
    assert!(page.contains("name=\"user[invitation]\" value=\"valid-token-123\""));
    assert!(page.contains("Join The Dylan Family Family"));
}

#[tokio::test]
async fn an_expired_or_accepted_invitation_creates_a_family_of_the_users_own() {
    let (db, app) = setup().await;
    sqlx::query("UPDATE invitations SET expires_at = now() - interval '1 day' WHERE token = 'valid-token-123'")
        .execute(&*db)
        .await
        .unwrap();
    let (anonymous, token) = form(&app, "").await;

    request(
        &app,
        "POST",
        "/registration",
        &anonymous,
        &fields(
            &token,
            "late@example.com",
            "Password1!",
            "&user[invitation]=valid-token-123",
        ),
    )
    .await;

    let family: uuid::Uuid =
        sqlx::query_scalar("SELECT family_id FROM users WHERE email = 'late@example.com'")
            .fetch_one(&*db)
            .await
            .unwrap();
    assert_ne!(family, identify("dylan_family"));
    assert_eq!(
        count(
            &db,
            "SELECT count(*) FROM invitations WHERE accepted_at IS NOT NULL"
        )
        .await,
        0
    );
}

#[tokio::test]
async fn a_signed_up_invitee_appears_in_the_household_list_and_the_invitation_leaves_it() {
    let (db, app) = setup().await;
    let (anonymous, token) = form(&app, "?invitation=valid-token-123").await;
    let registered = request(
        &app,
        "POST",
        "/registration",
        &anonymous,
        &fields(
            &token,
            "x@example.com",
            "Password1!",
            "&user[invitation]=valid-token-123",
        ),
    )
    .await;
    let session = cookie(&registered, "session_token");

    let profile = body(request(&app, "GET", "/settings/profile", &session, "").await).await;

    assert!(profile.contains("test@example.com"));
    assert!(profile.contains("The Dylan Family &middot; 3"));
    assert!(!profile.contains("valid-token-123"));
    let _ = db;
}
