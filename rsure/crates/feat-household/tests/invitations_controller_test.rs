//! Port of Sure's `test/controllers/invitations_controller_test.rb`.
//!
//! Skipped: "raced unique-index violation on save is handled as a failure, not a 500" stubs
//! `save` to raise, which has no counterpart here; the test of the same name submits the same
//! address twice at once instead, which reaches the unique index for real. The two "managed
//! mode" variants of the create tests are the self-hosted ones: RSure is always self-hosted.

mod common;

use axum::http::StatusCode;
use common::*;
use kernel::test_support::identify;
use scraper::{Html, Selector};

const PROFILE: &str = "/settings/profile";
const TOKEN_ONE: &str = "valid-token-123";

async fn invitation_count(app: &SignedIn) -> i64 {
    app.count("SELECT count(*) FROM invitations").await
}

async fn mail_jobs(app: &SignedIn) -> i64 {
    app.count("SELECT count(*) FROM rsure_jobs WHERE name = 'send_mail'")
        .await
}

fn select_all(html: &str, selector: &str) -> usize {
    Html::parse_document(html)
        .select(&Selector::parse(selector).unwrap())
        .count()
}

async fn email_of(app: &SignedIn, label: &str) -> String {
    sqlx::query_scalar("SELECT email FROM users WHERE id = $1")
        .bind(identify(label))
        .fetch_one(&*app.db)
        .await
        .unwrap()
}

async fn invitation_of(app: &SignedIn, email: &str) -> (String, uuid::Uuid, uuid::Uuid) {
    sqlx::query_as("SELECT role, family_id, inviter_id FROM invitations WHERE email = $1")
        .bind(email)
        .fetch_one(&*app.db)
        .await
        .unwrap()
}

fn invite<'a>(email: &'a str, role: &'a str) -> [(&'a str, &'a str); 2] {
    [("invitation[email]", email), ("invitation[role]", role)]
}

fn bulk<'a>(emails: &'a str, role: &'a str) -> [(&'a str, &'a str); 2] {
    [
        ("bulk_invitation[emails]", emails),
        ("bulk_invitation[role]", role),
    ]
}

#[tokio::test]
async fn should_get_new() {
    let app = SignedIn::new().await;

    let response = app.get("/invitations/new").await;

    assert_eq!(response.status(), StatusCode::OK);
    let page = body(response).await;
    assert_eq!(select_all(&page, "option[value=member]"), 1);
    assert_eq!(select_all(&page, "option[value=admin]"), 1);
}

#[tokio::test]
async fn should_create_invitation_for_member() {
    let _mail = mail(true).await;
    let app = SignedIn::new().await;

    let response = app
        .post("/invitations", &invite("new@example.com", "member"))
        .await;

    assert_eq!(invitation_count(&app).await, 4);
    assert_eq!(mail_jobs(&app).await, 1);
    let (role, family, inviter) = invitation_of(&app, "new@example.com").await;
    assert_eq!(role, "member");
    assert_eq!(family, family_id());
    assert_eq!(inviter, identify("family_admin"));
    assert_redirect_to(&response, PROFILE);
    assert_eq!(
        flash(&response).0.as_deref(),
        Some(ui::i18n::t("invitations.create.success").as_str())
    );
}

#[tokio::test]
async fn self_hosted_with_smtp_configured_emails_the_invitation() {
    let _mail = mail(true).await;
    let app = SignedIn::new().await;

    let response = app
        .post("/invitations", &invite("new@example.com", "member"))
        .await;

    assert_eq!(invitation_count(&app).await, 4);
    assert_eq!(mail_jobs(&app).await, 1);
    assert_redirect_to(&response, PROFILE);
}

#[tokio::test]
async fn self_hosted_without_smtp_configured_creates_the_invitation_but_emails_nothing() {
    let _mail = mail(false).await;
    let app = SignedIn::new().await;

    let response = app
        .post("/invitations", &invite("new@example.com", "member"))
        .await;

    assert_eq!(invitation_count(&app).await, 4);
    assert_eq!(mail_jobs(&app).await, 0);
    assert_redirect_to(&response, PROFILE);
}

#[tokio::test]
async fn inviting_an_email_that_already_belongs_to_an_account_answers_like_any_invitation_and_moves_no_one()
 {
    let app = SignedIn::new().await;
    let existing = email_of(&app, "empty").await;

    let response = app.post("/invitations", &invite(&existing, "member")).await;

    assert_eq!(invitation_count(&app).await, 4);
    let (family, role): (uuid::Uuid, String) =
        sqlx::query_as("SELECT family_id, role FROM users WHERE id = $1")
            .bind(identify("empty"))
            .fetch_one(&*app.db)
            .await
            .unwrap();
    assert_eq!(family, other_family_id());
    assert_eq!(role, "admin");
    assert_redirect_to(&response, PROFILE);
    assert_eq!(
        flash(&response).0.as_deref(),
        Some(ui::i18n::t("invitations.create.success").as_str())
    );
}

#[tokio::test]
async fn admin_cannot_invite_their_own_email_and_keeps_the_admin_role() {
    let app = SignedIn::new().await;
    let own = format!(" {} ", email_of(&app, "family_admin").await.to_uppercase());

    let response = app.post("/invitations", &invite(&own, "member")).await;

    assert_eq!(invitation_count(&app).await, 3);
    let role: String = sqlx::query_scalar("SELECT role FROM users WHERE id = $1")
        .bind(identify("family_admin"))
        .fetch_one(&*app.db)
        .await
        .unwrap();
    assert_eq!(role, "admin");
    assert_eq!(
        flash(&response).1.as_deref(),
        Some(ui::i18n::t("invitations.create.own_email").as_str())
    );
}

#[tokio::test]
async fn inviting_a_current_household_member_does_not_change_their_role() {
    let app = SignedIn::new().await;
    let member = email_of(&app, "family_member").await;

    let response = app.post("/invitations", &invite(&member, "admin")).await;

    let role: String = sqlx::query_scalar("SELECT role FROM users WHERE id = $1")
        .bind(identify("family_member"))
        .fetch_one(&*app.db)
        .await
        .unwrap();
    assert_eq!(role, "member");
    assert_eq!(
        flash(&response).0.as_deref(),
        Some(ui::i18n::t("invitations.create.success").as_str())
    );
}

#[tokio::test]
async fn super_admin_cannot_invite_their_own_email_and_keeps_the_super_admin_role() {
    let app = SignedIn::as_user("sure_support_staff").await;
    let own = email_of(&app, "sure_support_staff").await;

    let response = app.post("/invitations", &invite(&own, "member")).await;

    assert_eq!(invitation_count(&app).await, 3);
    assert_redirect_to(&response, PROFILE);
    let role: String = sqlx::query_scalar("SELECT role FROM users WHERE id = $1")
        .bind(identify("sure_support_staff"))
        .fetch_one(&*app.db)
        .await
        .unwrap();
    assert_eq!(role, "super_admin");
    assert_eq!(
        flash(&response).1.as_deref(),
        Some(ui::i18n::t("invitations.create.own_email").as_str())
    );
}

#[tokio::test]
async fn non_admin_cannot_create_invitations() {
    let app = SignedIn::as_user("family_member").await;

    let response = app
        .post("/invitations", &invite("new@example.com", "admin"))
        .await;

    assert_eq!(invitation_count(&app).await, 3);
    assert_redirect_to(&response, PROFILE);
    assert_eq!(
        flash(&response).1.as_deref(),
        Some(ui::i18n::t("invitations.create.failure").as_str())
    );
}

#[tokio::test]
async fn admin_can_create_admin_invitation() {
    let app = SignedIn::new().await;

    app.post("/invitations", &invite("new@example.com", "admin"))
        .await;

    assert_eq!(invitation_count(&app).await, 4);
    let (role, family, inviter) = invitation_of(&app, "new@example.com").await;
    assert_eq!(role, "admin");
    assert_eq!(family, family_id());
    assert_eq!(inviter, identify("family_admin"));
}

#[tokio::test]
async fn admin_can_create_guest_invitation() {
    let app = SignedIn::new().await;

    app.post("/invitations", &invite("intro-invite@example.com", "guest"))
        .await;

    assert_eq!(invitation_count(&app).await, 4);
    let (role, family, inviter) = invitation_of(&app, "intro-invite@example.com").await;
    assert_eq!(role, "guest");
    assert_eq!(family, family_id());
    assert_eq!(inviter, identify("family_admin"));
}

#[tokio::test]
async fn re_inviting_an_email_whose_prior_invitation_expired_succeeds_instead_of_500ing() {
    let app = SignedIn::new().await;
    let email = "expired-reinvite-ctrl@example.com";
    app.post("/invitations", &invite(email, "member")).await;
    let expired: uuid::Uuid =
        sqlx::query_scalar("UPDATE invitations SET expires_at = $2 WHERE email = $1 RETURNING id")
            .bind(email)
            .bind(days_ago(1))
            .fetch_one(&*app.db)
            .await
            .unwrap();

    let response = app.post("/invitations", &invite(email, "member")).await;

    assert_redirect_to(&response, PROFILE);
    assert_eq!(
        flash(&response).0.as_deref(),
        Some(ui::i18n::t("invitations.create.success").as_str())
    );
    let replaced: i64 = sqlx::query_scalar("SELECT count(*) FROM invitations WHERE id = $1")
        .bind(expired)
        .fetch_one(&*app.db)
        .await
        .unwrap();
    assert_eq!(replaced, 0, "stale expired invitation should be replaced");
    let pending: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM invitations WHERE email = $1 AND accepted_at IS NULL AND expires_at > $2",
    )
    .bind(email)
    .bind(now())
    .fetch_one(&*app.db)
    .await
    .unwrap();
    assert_eq!(pending, 1);
}

#[tokio::test]
async fn raced_unique_index_violation_on_save_is_handled_as_a_failure_not_a_500() {
    let app = SignedIn::new().await;
    let fields = invite("raced@example.com", "member");

    let (first, second) = tokio::join!(
        app.post("/invitations", &fields),
        app.post("/invitations", &fields)
    );

    assert_redirect_to(&first, PROFILE);
    assert_redirect_to(&second, PROFILE);
    assert_eq!(invitation_count(&app).await, 4);
    let outcomes = [flash(&first), flash(&second)];
    assert_eq!(
        outcomes
            .iter()
            .filter(|(notice, _)| notice.is_some())
            .count(),
        1
    );
    assert_eq!(
        outcomes
            .iter()
            .filter(|(_, alert)| alert.as_deref()
                == Some(ui::i18n::t("invitations.create.failure").as_str()))
            .count(),
        1
    );
}

#[tokio::test]
async fn should_handle_invalid_invitation_creation() {
    let app = SignedIn::new().await;

    let response = app.post("/invitations", &invite("", "member")).await;

    assert_eq!(invitation_count(&app).await, 3);
    assert_redirect_to(&response, PROFILE);
    assert_eq!(
        flash(&response).1.as_deref(),
        Some(ui::i18n::t("invitations.create.failure").as_str())
    );
}

#[tokio::test]
async fn should_get_bulk_new() {
    let app = SignedIn::new().await;

    let response = app.get("/invitations/bulk").await;

    assert_eq!(response.status(), StatusCode::OK);
    let page = body(response).await;
    assert_eq!(select_all(&page, "option[value=member]"), 1);
    assert_eq!(select_all(&page, "option[value=admin]"), 0);
}

#[tokio::test]
async fn bulk_create_rejects_the_admin_role() {
    let app = SignedIn::new().await;

    let response = app
        .post("/invitations/bulk", &bulk("escalate@example.com", "admin"))
        .await;

    assert_eq!(invitation_count(&app).await, 3);
    assert_redirect_to(&response, PROFILE);
    assert_eq!(
        flash(&response).1.as_deref(),
        Some(ui::i18n::t("invitations.bulk_create.invalid_role").as_str())
    );
}

#[tokio::test]
async fn bulk_create_handles_a_non_hash_bulk_invitation_param_without_500ing() {
    let app = SignedIn::new().await;

    let response = app
        .post("/invitations/bulk", &[("bulk_invitation", "member")])
        .await;

    assert_eq!(invitation_count(&app).await, 3);
    assert_redirect_to(&response, PROFILE);
    assert_eq!(
        flash(&response).1.as_deref(),
        Some(ui::i18n::t("invitations.bulk_create.invalid_role").as_str())
    );
}

#[tokio::test]
async fn non_admin_cannot_get_bulk_new() {
    let app = SignedIn::as_user("family_member").await;

    let response = app.get("/invitations/bulk").await;

    assert_redirect_to(&response, PROFILE);
    assert_eq!(
        flash(&response).1.as_deref(),
        Some(ui::i18n::t("invitations.create.failure").as_str())
    );
}

#[tokio::test]
async fn bulk_create_sends_invitations_to_multiple_new_emails() {
    let _mail = mail(true).await;
    let app = SignedIn::new().await;

    let response = app
        .post(
            "/invitations/bulk",
            &bulk("one@example.com, two@example.com", "member"),
        )
        .await;

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(invitation_count(&app).await, 5);
    assert_eq!(mail_jobs(&app).await, 2);
    for email in ["one@example.com", "two@example.com"] {
        let pending: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM invitations WHERE family_id = $1 AND email = $2 \
             AND accepted_at IS NULL AND expires_at > $3",
        )
        .bind(family_id())
        .bind(email)
        .bind(now())
        .fetch_one(&*app.db)
        .await
        .unwrap();
        assert_eq!(pending, 1, "{email}");
    }
}

#[tokio::test]
async fn bulk_create_de_duplicates_emails_within_the_batch() {
    let app = SignedIn::new().await;

    let response = app
        .post(
            "/invitations/bulk",
            &bulk(
                "dup@example.com\ndup@example.com\n DUP@example.com ",
                "member",
            ),
        )
        .await;

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(invitation_count(&app).await, 4);
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM invitations WHERE email = 'dup@example.com'")
            .fetch_one(&*app.db)
            .await
            .unwrap();
    assert_eq!(count, 1);
}

#[tokio::test]
async fn bulk_create_invites_an_existing_users_email_without_moving_them_and_skips_blanks() {
    let app = SignedIn::new().await;
    let existing = email_of(&app, "empty").await;

    let response = app
        .post(
            "/invitations/bulk",
            &bulk(&format!("{existing}, , new-person@example.com"), "member"),
        )
        .await;

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(invitation_count(&app).await, 5);
    let family: uuid::Uuid = sqlx::query_scalar("SELECT family_id FROM users WHERE id = $1")
        .bind(identify("empty"))
        .fetch_one(&*app.db)
        .await
        .unwrap();
    assert_eq!(family, other_family_id());
    for email in [existing.as_str(), "new-person@example.com"] {
        let pending: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM invitations WHERE family_id = $1 AND email = $2 \
             AND accepted_at IS NULL",
        )
        .bind(family_id())
        .bind(email)
        .fetch_one(&*app.db)
        .await
        .unwrap();
        assert_eq!(pending, 1, "{email}");
    }
}

#[tokio::test]
async fn bulk_create_processes_a_batch_of_exactly_the_cap() {
    let app = SignedIn::new().await;
    let emails = (0..feat_household::service::MAX_BULK_INVITES)
        .map(|i| format!("exact{i}@example.com"))
        .collect::<Vec<_>>()
        .join("\n");

    let response = app
        .post("/invitations/bulk", &bulk(&emails, "member"))
        .await;

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        invitation_count(&app).await,
        3 + feat_household::service::MAX_BULK_INVITES as i64
    );
}

#[tokio::test]
async fn bulk_create_rejects_an_empty_batch() {
    let app = SignedIn::new().await;

    let response = app
        .post("/invitations/bulk", &bulk("   \n  ", "member"))
        .await;

    assert_eq!(invitation_count(&app).await, 3);
    assert_redirect_to(&response, PROFILE);
    assert_eq!(
        flash(&response).1.as_deref(),
        Some(ui::i18n::t("invitations.bulk_create.no_emails").as_str())
    );
}

#[tokio::test]
async fn bulk_create_rejects_batches_over_the_cap_before_creating_any_invitations() {
    let app = SignedIn::new().await;
    let emails = (0..=feat_household::service::MAX_BULK_INVITES)
        .map(|i| format!("cap{i}@example.com"))
        .collect::<Vec<_>>()
        .join("\n");

    let response = app
        .post("/invitations/bulk", &bulk(&emails, "member"))
        .await;

    assert_eq!(invitation_count(&app).await, 3);
    assert_redirect_to(&response, PROFILE);
    assert_eq!(
        flash(&response).1,
        Some(ui::i18n::t_with(
            "invitations.bulk_create.too_many",
            &[("max", &feat_household::service::MAX_BULK_INVITES)]
        ))
    );
}

#[tokio::test]
async fn non_admin_cannot_bulk_create_invitations() {
    let app = SignedIn::as_user("family_member").await;

    let response = app
        .post("/invitations/bulk", &bulk("new@example.com", "admin"))
        .await;

    assert_eq!(invitation_count(&app).await, 3);
    assert_redirect_to(&response, PROFILE);
    assert_eq!(
        flash(&response).1.as_deref(),
        Some(ui::i18n::t("invitations.create.failure").as_str())
    );
}

#[tokio::test]
async fn accepting_an_invitation_offers_account_creation_only() {
    let app = SignedIn::new().await;

    let response = app.get(&format!("/invitations/{TOKEN_ONE}/accept")).await;

    assert_eq!(response.status(), StatusCode::OK);
    let page = body(response).await;
    let document = Html::parse_document(&page);
    let create = document
        .select(
            &Selector::parse(&format!(
                "a[href=\"/registration/new?invitation={TOKEN_ONE}\"]"
            ))
            .unwrap(),
        )
        .next()
        .expect("the create-account link");
    assert!(
        create
            .text()
            .collect::<String>()
            .contains("Create new account")
    );
    assert_eq!(
        select_all(
            &page,
            &format!("a[href=\"/sessions/new?invitation={TOKEN_ONE}\"]")
        ),
        0
    );
    assert!(page.contains(&ui::html::escape(&ui::i18n::t(
        "invitations.accept_choice.existing_account_hint"
    ))));
}

#[tokio::test]
async fn accept_page_looks_the_same_when_the_invited_email_already_has_an_account() {
    let app = SignedIn::new().await;
    // Dialogs and the layout carry random ids on every render.
    let stable = |page: String| {
        let mut out = String::new();
        let mut rest = page.as_str();
        while let Some(at) = rest.find("dialog-title-") {
            out.push_str(&rest[..at]);
            let tail = &rest[at + "dialog-title-".len()..];
            let hex = tail.bytes().take_while(u8::is_ascii_hexdigit).count();
            rest = &tail[hex..];
        }
        out.push_str(rest);
        out
    };
    let new_email_page =
        stable(body(app.get(&format!("/invitations/{TOKEN_ONE}/accept")).await).await);

    sqlx::query("UPDATE invitations SET email = $1 WHERE token = $2")
        .bind(email_of(&app, "family_member").await)
        .bind(TOKEN_ONE)
        .execute(&*app.db)
        .await
        .unwrap();
    let response = app.get(&format!("/invitations/{TOKEN_ONE}/accept")).await;

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(new_email_page, stable(body(response).await));
}

#[tokio::test]
async fn should_not_accept_invalid_invitation_token() {
    let app = SignedIn::new().await;

    let response = app.get("/invitations/invalid-token/accept").await;

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn an_invitation_link_opens_without_a_session() {
    let app = SignedIn::new().await;

    let response = app
        .get_anonymous(&format!("/invitations/{TOKEN_ONE}/accept"))
        .await;

    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn admin_can_remove_pending_invitation() {
    let app = SignedIn::new().await;
    let id: uuid::Uuid = sqlx::query_scalar("SELECT id FROM invitations WHERE token = $1")
        .bind(TOKEN_ONE)
        .fetch_one(&*app.db)
        .await
        .unwrap();

    let response = app.delete(&format!("/invitations/{id}")).await;

    assert_eq!(invitation_count(&app).await, 2);
    assert_redirect_to(&response, PROFILE);
    assert_eq!(
        flash(&response).0.as_deref(),
        Some(ui::i18n::t("invitations.destroy.success").as_str())
    );
}

#[tokio::test]
async fn non_admin_cannot_remove_invitations() {
    let app = SignedIn::as_user("family_member").await;
    let id: uuid::Uuid = sqlx::query_scalar("SELECT id FROM invitations WHERE token = $1")
        .bind(TOKEN_ONE)
        .fetch_one(&*app.db)
        .await
        .unwrap();

    let response = app.delete(&format!("/invitations/{id}")).await;

    assert_eq!(invitation_count(&app).await, 3);
    assert_redirect_to(&response, PROFILE);
    assert_eq!(
        flash(&response).1.as_deref(),
        Some(ui::i18n::t("invitations.destroy.not_authorized").as_str())
    );
}

#[tokio::test]
async fn should_handle_invalid_invitation_removal() {
    let app = SignedIn::new().await;

    let response = app.delete("/invitations/invalid-id").await;

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn an_admin_cannot_remove_another_familys_invitation() {
    let app = SignedIn::new().await;
    let id: uuid::Uuid =
        sqlx::query_scalar("SELECT id FROM invitations WHERE token = 'valid-token-789'")
            .fetch_one(&*app.db)
            .await
            .unwrap();

    let response = app.delete(&format!("/invitations/{id}")).await;

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(invitation_count(&app).await, 3);
}
