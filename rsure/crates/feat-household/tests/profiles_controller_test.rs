//! Port of the household parts of Sure's `test/controllers/settings/profiles_controller_test.rb`:
//! the members section of the profile page and `DELETE /settings/profile`.
//!
//! The profile page itself is `feat-settings`'; these tests render the section the page embeds.
//! Skipped: "managed admins do not receive pending invitation tokens" (RSure is always
//! self-hosted), and the settings navigation assertions of "intro user sees profile without
//! settings navigation" (not this section's).

mod common;

use common::*;
use kernel::hooks::ProfileContext;
use kernel::test_support::identify;
use scraper::{Html, Selector};
use uuid::Uuid;

const PROFILE: &str = "/settings/profile";

async fn section(app: &SignedIn, label: &str) -> String {
    let family: Uuid = sqlx::query_scalar("SELECT family_id FROM users WHERE id = $1")
        .bind(identify(label))
        .fetch_one(&*app.db)
        .await
        .unwrap();
    let context = ProfileContext {
        family_id: family,
        user_id: identify(label),
        base_url: "http://www.example.com".into(),
    };
    app.state
        .hooks
        .render_profile_sections(&app.state, &context)
        .await
        .into_iter()
        .map(Result::unwrap)
        .collect()
}

async fn token_of(app: &SignedIn, fixture: &str) -> String {
    let (email, token): (String, String) =
        sqlx::query_as("SELECT email, token FROM invitations WHERE token = $1")
            .bind(fixture)
            .fetch_one(&*app.db)
            .await
            .unwrap();
    let _ = email;
    token
}

async fn user_count(app: &SignedIn) -> i64 {
    app.count("SELECT count(*) FROM users").await
}

#[tokio::test]
async fn should_get_show() {
    let app = SignedIn::as_user("family_admin").await;

    let page = section(&app, "family_admin").await;

    assert!(page.contains(&ui::i18n::t("settings.profiles.show.household_title")));
    assert!(page.contains("Bob Dylan"));
    assert!(page.contains("Jakob Dylan"));
    assert!(page.contains("The Dylan Family &middot; 2"));
    assert!(page.contains("href=\"/invitations/new\""));
    assert!(page.contains("href=\"/invitations/bulk\""));
}

#[tokio::test]
async fn self_hosted_members_see_pending_invitations_without_their_tokens() {
    let app = SignedIn::as_user("family_member").await;

    let page = section(&app, "family_member").await;

    for (email, token) in [
        ("test@example.com", "valid-token-123"),
        ("another@example.com", "valid-token-456"),
    ] {
        assert!(page.contains(email), "{email}");
        assert!(!page.contains(token), "{token}");
    }
    assert!(!page.contains("href=\"/invitations/new\""));
}

#[tokio::test]
async fn self_hosted_admins_can_copy_pending_invitation_links_for_their_family() {
    let app = SignedIn::as_user("family_admin").await;

    let page = section(&app, "family_admin").await;

    let document = Html::parse_fragment(&page);
    let link = format!(
        "http://www.example.com/invitations/{}/accept",
        token_of(&app, "valid-token-456").await
    );
    assert!(
        document
            .select(&Selector::parse("input[readonly]").unwrap())
            .any(|input| input.value().attr("value") == Some(link.as_str())),
        "{page}"
    );
    assert!(!page.contains("valid-token-789"));
}

#[tokio::test]
async fn intro_user_sees_profile_without_settings_navigation() {
    let app = SignedIn::as_user("intro_user").await;

    let page = section(&app, "intro_user").await;

    assert!(!page.contains(&ui::i18n::t("settings.profiles.show.household_title")));
}

#[tokio::test]
async fn invitation_delete_dialog_shows_the_email_as_stored() {
    let app = SignedIn::as_user("family_admin").await;
    let id: Uuid = sqlx::query_scalar("SELECT id FROM invitations WHERE token = 'valid-token-123'")
        .fetch_one(&*app.db)
        .await
        .unwrap();

    let page = section(&app, "family_admin").await;

    let document = Html::parse_fragment(&page);
    let selector = Selector::parse(&format!(
        "form[action=\"/invitations/{id}\"] button[data-turbo-confirm]"
    ))
    .unwrap();
    let button = document
        .select(&selector)
        .next()
        .expect("the delete button");
    let confirm: serde_json::Value =
        serde_json::from_str(button.value().attr("data-turbo-confirm").unwrap()).unwrap();
    assert_eq!(confirm["title"], "Delete test@example.com?");
    assert_eq!(confirm["confirmText"], "Delete test@example.com");
}

#[tokio::test]
async fn admin_can_remove_a_family_member() {
    let app = SignedIn::new().await;
    let member = identify("family_member");

    let response = app.delete(&format!("{PROFILE}?user_id={member}")).await;

    assert_eq!(user_count(&app).await, 9);
    assert_redirect_to(&response, PROFILE);
    assert_eq!(
        flash(&response).0.as_deref(),
        Some(ui::i18n::t("settings.profiles.destroy.member_removed").as_str())
    );
    let found: i64 = sqlx::query_scalar("SELECT count(*) FROM users WHERE id = $1")
        .bind(member)
        .fetch_one(&*app.db)
        .await
        .unwrap();
    assert_eq!(found, 0);
}

#[tokio::test]
async fn admin_cannot_remove_themselves() {
    let app = SignedIn::new().await;
    let admin = identify("family_admin");

    let response = app.delete(&format!("{PROFILE}?user_id={admin}")).await;

    assert_eq!(user_count(&app).await, 10);
    assert_redirect_to(&response, PROFILE);
    assert_eq!(
        flash(&response).1.as_deref(),
        Some(ui::i18n::t("settings.profiles.destroy.cannot_remove_self").as_str())
    );
}

#[tokio::test]
async fn non_admin_cannot_remove_members() {
    let app = SignedIn::as_user("family_member").await;
    let admin = identify("family_admin");

    let response = app.delete(&format!("{PROFILE}?user_id={admin}")).await;

    assert_eq!(user_count(&app).await, 10);
    assert_redirect_to(&response, PROFILE);
    assert_eq!(
        flash(&response).1.as_deref(),
        Some(ui::i18n::t("settings.profiles.destroy.not_authorized").as_str())
    );
}

#[tokio::test]
async fn admin_cannot_destroy_a_member_who_owns_accounts_in_another_family() {
    let app = SignedIn::new().await;
    let member = identify("family_member");
    sqlx::query(
        "UPDATE accounts SET family_id = $1, owner_id = $2 WHERE id = (SELECT id FROM accounts LIMIT 1)",
    )
    .bind(other_family_id())
    .bind(member)
    .execute(&*app.db)
    .await
    .unwrap();

    let response = app.delete(&format!("{PROFILE}?user_id={member}")).await;

    assert_eq!(user_count(&app).await, 10);
    assert_redirect_to(&response, PROFILE);
    assert_eq!(
        flash(&response).1.as_deref(),
        Some(ui::i18n::t("settings.profiles.destroy.member_owns_other_family_data").as_str())
    );
}

#[tokio::test]
async fn admin_removing_a_family_member_also_destroys_their_invitation() {
    let app = SignedIn::new().await;
    let member = identify("family_member");
    // The member joined through this invitation before their account existed.
    sqlx::query(
        "UPDATE invitations SET email = $1, accepted_at = $2 WHERE token = 'valid-token-123'",
    )
    .bind(
        sqlx::query_scalar::<_, String>("SELECT email FROM users WHERE id = $1")
            .bind(member)
            .fetch_one(&*app.db)
            .await
            .unwrap(),
    )
    .bind(now())
    .execute(&*app.db)
    .await
    .unwrap();

    let response = app.delete(&format!("{PROFILE}?user_id={member}")).await;

    assert_eq!(user_count(&app).await, 9);
    assert_eq!(app.count("SELECT count(*) FROM invitations").await, 2);
    assert_eq!(
        flash(&response).0.as_deref(),
        Some(ui::i18n::t("settings.profiles.destroy.member_removed").as_str())
    );
}

#[tokio::test]
async fn removing_a_member_ends_their_sessions_and_leaves_the_rest_of_the_family() {
    let app = SignedIn::new().await;
    let member = identify("family_member");
    sqlx::query("INSERT INTO sessions (user_id, created_at, updated_at) VALUES ($1, now(), now())")
        .bind(member)
        .execute(&*app.db)
        .await
        .unwrap();

    app.delete(&format!("{PROFILE}?user_id={member}")).await;

    let sessions: i64 = sqlx::query_scalar("SELECT count(*) FROM sessions WHERE user_id = $1")
        .bind(member)
        .fetch_one(&*app.db)
        .await
        .unwrap();
    assert_eq!(sessions, 0);
    let admin_left: i64 = sqlx::query_scalar("SELECT count(*) FROM users WHERE id = $1")
        .bind(identify("family_admin"))
        .fetch_one(&*app.db)
        .await
        .unwrap();
    assert_eq!(admin_left, 1);
}

#[tokio::test]
async fn an_admin_cannot_remove_a_member_of_another_family() {
    let app = SignedIn::new().await;
    let other = identify("empty");

    let response = app.delete(&format!("{PROFILE}?user_id={other}")).await;

    assert_eq!(response.status(), axum::http::StatusCode::NOT_FOUND);
    assert_eq!(user_count(&app).await, 10);
}

#[tokio::test]
async fn the_last_active_super_admin_cannot_be_removed() {
    // `sure_support_staff` is the only super admin; the admin of their family tries to remove them.
    let app = SignedIn::as_user("empty").await;
    let staff = identify("sure_support_staff");

    let response = app.delete(&format!("{PROFILE}?user_id={staff}")).await;

    assert_eq!(user_count(&app).await, 10);
    assert_redirect_to(&response, PROFILE);
    assert_eq!(
        flash(&response).1.as_deref(),
        Some(ui::i18n::t("settings.profiles.destroy.member_removal_failed").as_str())
    );
}

#[tokio::test]
async fn a_super_admin_can_be_removed_while_another_active_one_remains() {
    let app = SignedIn::as_user("empty").await;
    let staff = identify("sure_support_staff");
    sqlx::query("UPDATE users SET role = 'super_admin' WHERE id = $1")
        .bind(identify("empty"))
        .execute(&*app.db)
        .await
        .unwrap();

    let response = app.delete(&format!("{PROFILE}?user_id={staff}")).await;

    assert_eq!(user_count(&app).await, 9);
    assert_eq!(
        flash(&response).0.as_deref(),
        Some(ui::i18n::t("settings.profiles.destroy.member_removed").as_str())
    );
}
