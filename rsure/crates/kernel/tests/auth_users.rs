//! Creating users, checking passwords and opening sessions: `User.authenticate_by_email`,
//! `with_active_lock!` and the registration flow of Sure, minus the pages.

use chrono::{NaiveDate, NaiveDateTime};
use kernel::auth::password::{self, PasswordError};
use kernel::auth::users::{self, CreateUserError, NewUser};
use kernel::models::{Family, Role, User};
use kernel::test_support::{self, TestDb, USER_PASSWORD, identify};

fn now() -> NaiveDateTime {
    NaiveDate::from_ymd_opt(2026, 12, 7)
        .unwrap()
        .and_hms_opt(10, 0, 0)
        .unwrap()
}

/// Every test runs with encryption on, as a self-hosted Sure does. The fixtures stay plaintext,
/// which is what rows not yet backfilled look like.
fn install_encryption() {
    kernel::encryption::install(Some(kernel::encryption::Encryption::from_secret_key_base(
        "auth-users-test",
    )));
}

async fn fixture_db() -> TestDb {
    install_encryption();
    let db = test_support::test_db().await;
    test_support::fixtures_at(&db, now()).await.unwrap();
    db
}

fn new_user<'a>(email: &'a str) -> NewUser<'a> {
    NewUser {
        cost: 4,
        ..NewUser::new(email, "A good passw0rd!")
    }
}

#[tokio::test]
async fn the_first_user_of_an_installation_is_a_super_admin_in_a_new_family() {
    install_encryption();
    let db = test_support::test_db().await;

    let user = users::create_user(&db, &new_user("First@Example.com"), now())
        .await
        .unwrap();

    assert_eq!(user.role, Role::SuperAdmin);
    assert_eq!(user.email.as_deref(), Some("first@example.com"));
    assert!(Family::find(&db, user.family_id).await.unwrap().is_some());
    assert!(password::verify(
        "A good passw0rd!",
        user.password_digest.as_deref().unwrap()
    ));
}

#[tokio::test]
async fn later_users_are_admins_of_their_own_family() {
    let db = fixture_db().await;

    let user = users::create_user(&db, &new_user("second@example.com"), now())
        .await
        .unwrap();

    assert_eq!(user.role, Role::Admin);
    assert_ne!(user.family_id, identify("dylan_family"));
}

#[tokio::test]
async fn an_email_already_taken_is_refused_whatever_its_case() {
    let db = fixture_db().await;

    let error = users::create_user(&db, &new_user("BOB@bobdylan.com"), now())
        .await
        .unwrap_err();

    assert!(matches!(error, CreateUserError::EmailTaken));
}

#[tokio::test]
async fn a_weak_password_or_a_blank_email_is_refused() {
    let db = fixture_db().await;

    let short = NewUser {
        cost: 4,
        ..NewUser::new("x@example.com", "short")
    };
    assert!(matches!(
        users::create_user(&db, &short, now()).await.unwrap_err(),
        CreateUserError::Password(PasswordError::TooShort)
    ));
    assert!(matches!(
        users::create_user(&db, &new_user("  "), now())
            .await
            .unwrap_err(),
        CreateUserError::BlankEmail
    ));
}

#[tokio::test]
async fn authenticate_by_email_returns_the_user_for_the_right_password() {
    let db = fixture_db().await;

    let user = users::authenticate_by_email(&db, " Bob@BobDylan.com ", USER_PASSWORD)
        .await
        .unwrap()
        .unwrap();

    assert_eq!(user.id, identify("family_admin"));
}

#[tokio::test]
async fn authenticate_by_email_rejects_wrong_passwords_unknown_emails_and_empty_passwords() {
    let db = fixture_db().await;

    for (email, password) in [
        ("bob@bobdylan.com", "wrong password"),
        ("nobody@example.com", USER_PASSWORD),
        ("bob@bobdylan.com", ""),
    ] {
        assert!(
            users::authenticate_by_email(&db, email, password)
                .await
                .unwrap()
                .is_none(),
            "{email} / {password}"
        );
    }
}

#[tokio::test]
async fn a_user_without_a_local_password_cannot_sign_in_with_one() {
    let db = fixture_db().await;

    assert!(
        users::authenticate_by_email(&db, "sso-user@example.com", USER_PASSWORD)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn authenticate_by_email_finds_users_whether_the_email_is_encrypted_or_still_plaintext() {
    let db = fixture_db().await;
    users::create_user(&db, &new_user("encrypted@example.com"), now())
        .await
        .unwrap();

    let legacy = users::authenticate_by_email(&db, "Bob@bobdylan.com", USER_PASSWORD).await;
    let encrypted =
        users::authenticate_by_email(&db, "encrypted@example.com", "A good passw0rd!").await;

    assert_eq!(legacy.unwrap().unwrap().id, identify("family_admin"));
    assert!(encrypted.unwrap().is_some());
}

#[tokio::test]
async fn sign_in_opens_a_session_for_an_active_user() {
    let db = fixture_db().await;
    let user = User::find(&db, identify("dylan_family"), identify("family_admin"))
        .await
        .unwrap()
        .unwrap();

    let session = users::sign_in(&db, &user, Some("Agent"), Some("10.0.0.1"), now())
        .await
        .unwrap()
        .unwrap();

    assert_eq!(session.user_id, user.id);
}

#[tokio::test]
async fn sign_in_refuses_a_deactivated_user() {
    let db = fixture_db().await;
    sqlx::query("UPDATE users SET active = false WHERE id = $1")
        .bind(identify("family_admin"))
        .execute(&*db)
        .await
        .unwrap();
    let user = User::find(&db, identify("dylan_family"), identify("family_admin"))
        .await
        .unwrap()
        .unwrap();

    assert!(
        users::sign_in(&db, &user, None, None, now())
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn reset_password_replaces_the_digest() {
    let db = fixture_db().await;

    users::reset_password(&db, "bob@bobdylan.com", "A brand new passw0rd!", 4)
        .await
        .unwrap();

    assert!(
        users::authenticate_by_email(&db, "bob@bobdylan.com", USER_PASSWORD)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        users::authenticate_by_email(&db, "bob@bobdylan.com", "A brand new passw0rd!")
            .await
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn reset_password_for_an_unknown_email_says_so() {
    let db = fixture_db().await;

    let error = users::reset_password(&db, "nobody@example.com", "A brand new passw0rd!", 4)
        .await
        .unwrap_err();

    assert!(matches!(error, CreateUserError::NotFound));
}
