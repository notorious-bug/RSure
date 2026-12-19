//! `User#initiate_email_change`, the confirmation step and a completed password reset, minus the
//! pages.

use chrono::{NaiveDate, NaiveDateTime};
use kernel::auth::users::{
    self, EmailChange, EmailChangeError, NewUser, complete_password_reset, confirm_email_change,
    initiate_email_change,
};
use kernel::mail::{self, Email};
use kernel::models::User;
use kernel::test_support::{self, TestDb};

fn now() -> NaiveDateTime {
    NaiveDate::from_ymd_opt(2026, 12, 19)
        .unwrap()
        .and_hms_opt(9, 0, 0)
        .unwrap()
}

async fn db_with(emails: &[&str]) -> (TestDb, Vec<User>) {
    kernel::encryption::install(Some(kernel::encryption::Encryption::from_secret_key_base(
        "auth-email-change-test",
    )));
    let db = test_support::test_db().await;
    let mut created = Vec::new();
    for email in emails {
        let new = NewUser {
            cost: 4,
            ..NewUser::new(email, "A good passw0rd!")
        };
        created.push(users::create_user(&db, &new, now()).await.unwrap());
    }
    (db, created)
}

#[tokio::test]
async fn the_same_address_is_no_change() {
    let (db, users) = db_with(&["a@example.test"]).await;
    let outcome = initiate_email_change(&db, &users[0], " A@Example.test ", true)
        .await
        .unwrap();
    assert_eq!(outcome, EmailChange::Unchanged);
}

#[tokio::test]
async fn an_address_is_replaced_at_once_or_held_pending() {
    let (db, users) = db_with(&["a@example.test"]).await;
    let held = initiate_email_change(&db, &users[0], "b@example.test", true)
        .await
        .unwrap();
    assert_eq!(held, EmailChange::PendingConfirmation);
    let user = User::find_by_email(&db, "a@example.test")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(user.unconfirmed_email.as_deref(), Some("b@example.test"));

    assert!(confirm_email_change(&db, &user).await.unwrap());
    assert!(
        User::find_by_email(&db, "a@example.test")
            .await
            .unwrap()
            .is_none()
    );
    let moved = User::find_by_email(&db, "b@example.test")
        .await
        .unwrap()
        .unwrap();
    assert!(moved.unconfirmed_email.is_none());
    assert!(
        !confirm_email_change(&db, &moved).await.unwrap(),
        "nothing left to confirm"
    );

    let direct = initiate_email_change(&db, &moved, "c@example.test", false)
        .await
        .unwrap();
    assert_eq!(direct, EmailChange::Replaced);
    assert!(
        User::find_by_email(&db, "c@example.test")
            .await
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn a_taken_or_malformed_address_is_refused() {
    let (db, users) = db_with(&["a@example.test", "b@example.test"]).await;
    assert!(matches!(
        initiate_email_change(&db, &users[0], "B@example.test", true).await,
        Err(EmailChangeError::Taken)
    ));
    for bad in ["", "plain", "a@b", "a b@c.d", "@c.d", "a@"] {
        assert!(
            matches!(
                initiate_email_change(&db, &users[0], bad, true).await,
                Err(EmailChangeError::Invalid)
            ),
            "{bad:?}"
        );
    }
}

#[tokio::test]
async fn a_pending_address_taken_meanwhile_cannot_be_confirmed() {
    let (db, users) = db_with(&["a@example.test", "b@example.test"]).await;
    initiate_email_change(&db, &users[0], "c@example.test", true)
        .await
        .unwrap();
    initiate_email_change(&db, &users[1], "c@example.test", false)
        .await
        .unwrap();
    let pending = User::find_by_email(&db, "a@example.test")
        .await
        .unwrap()
        .unwrap();
    assert!(!confirm_email_change(&db, &pending).await.unwrap());
}

#[tokio::test]
async fn a_completed_reset_changes_the_password_and_signs_everyone_out() {
    let (db, users) = db_with(&["a@example.test"]).await;
    users::sign_in(&db, &users[0], None, None, now())
        .await
        .unwrap();

    complete_password_reset(&db, &users[0], "Brand-new1!", 4)
        .await
        .unwrap();

    let sessions: i64 = sqlx::query_scalar("SELECT count(*) FROM sessions")
        .fetch_one(&*db)
        .await
        .unwrap();
    assert_eq!(sessions, 0);
    assert!(
        users::authenticate_by_email(&db, "a@example.test", "Brand-new1!")
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        users::authenticate_by_email(&db, "a@example.test", "A good passw0rd!")
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        complete_password_reset(&db, &users[0], "weak", 4)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn a_queued_message_is_a_send_mail_job() {
    let db = test_support::test_db().await;
    let email = Email {
        to: "you@example.test".into(),
        subject: "Hello".into(),
        text: "plain".into(),
        html: "<p>html</p>".into(),
    };
    mail::enqueue(&db, &email).await.unwrap();
    let args: serde_json::Value = sqlx::query_scalar("SELECT args FROM rsure_jobs WHERE name = $1")
        .bind(mail::SEND_MAIL_JOB)
        .fetch_one(&*db)
        .await
        .unwrap();
    assert_eq!(serde_json::from_value::<Email>(args).unwrap(), email);
}
