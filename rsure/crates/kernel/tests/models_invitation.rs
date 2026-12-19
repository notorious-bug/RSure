//! Port of `test/models/invitation_test.rb`. "Now" is passed in rather than read from the clock.
//!
//! Skipped: "emailable? is true when managed without checking SMTP", because RSure only runs
//! self-hosted. The two self-hosted `emailable?` tests are in `models_invitation_emailable.rs`,
//! which changes the process-wide mail settings.

use chrono::{Duration, NaiveDate, NaiveDateTime};
use kernel::models::{Invitation, InvitationError, NewInvitation};
use kernel::test_support::{self, TestDb, identify};
use uuid::Uuid;

fn now() -> NaiveDateTime {
    NaiveDate::from_ymd_opt(2026, 12, 7)
        .unwrap()
        .and_hms_opt(10, 0, 0)
        .unwrap()
}

async fn fixture_db() -> TestDb {
    let db = test_support::test_db().await;
    test_support::fixtures_at(&db, now()).await.unwrap();
    db
}

/// `invitations(:one)`'s family and inviter.
fn family() -> Uuid {
    identify("dylan_family")
}

fn inviter() -> Uuid {
    identify("family_admin")
}

/// `users(:empty)` made an admin of `families(:empty)`, as the cross-family tests do.
async fn other_inviter(db: &TestDb) -> (Uuid, Uuid) {
    sqlx::query("UPDATE users SET family_id = $1, role = 'admin' WHERE id = $2")
        .bind(identify("empty"))
        .bind(identify("empty"))
        .execute(&**db)
        .await
        .unwrap();
    (identify("empty"), identify("empty"))
}

fn new<'a>(family_id: Uuid, inviter_id: Uuid, email: &'a str, role: &'a str) -> NewInvitation<'a> {
    NewInvitation {
        family_id,
        inviter_id,
        email,
        role,
    }
}

async fn count_for(db: &TestDb, email: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM invitations WHERE family_id = $1 AND email = $2")
        .bind(family())
        .bind(email)
        .fetch_one(&**db)
        .await
        .unwrap()
}

#[tokio::test]
async fn cannot_invite_the_inviters_own_email() {
    let db = fixture_db().await;
    let own_email: String = sqlx::query_scalar("SELECT email FROM users WHERE id = $1")
        .bind(inviter())
        .fetch_one(&*db)
        .await
        .unwrap();

    let result = Invitation::create(
        &db,
        &new(family(), inviter(), &own_email.to_uppercase(), "member"),
        now(),
    )
    .await;

    assert!(matches!(result, Err(InvitationError::OwnEmail)));
}

#[tokio::test]
async fn cannot_create_invitation_when_email_has_pending_invitation_from_another_family() {
    let db = fixture_db().await;
    let (other_family, other_inviter) = other_inviter(&db).await;
    let email = "cross-family-test@example.com";
    Invitation::create(&db, &new(family(), inviter(), email, "member"), now())
        .await
        .unwrap();

    let result = Invitation::create(
        &db,
        &new(other_family, other_inviter, email, "member"),
        now(),
    )
    .await;

    let error = result.unwrap_err();
    assert!(matches!(error, InvitationError::PendingInOtherFamily));
    assert_eq!(
        error.to_string(),
        "Email already has a pending invitation from another family"
    );
}

#[tokio::test]
async fn can_create_invitation_when_existing_invitation_from_another_family_is_accepted() {
    let db = fixture_db().await;
    let (other_family, other_inviter) = other_inviter(&db).await;
    let email = "cross-family-accepted@example.com";
    let accepted = Invitation::create(&db, &new(family(), inviter(), email, "member"), now())
        .await
        .unwrap();
    let mut conn = db.acquire().await.unwrap();
    Invitation::mark_accepted(&mut conn, accepted.id, now())
        .await
        .unwrap();

    let result = Invitation::create(
        &db,
        &new(other_family, other_inviter, email, "member"),
        now(),
    )
    .await;

    assert!(result.is_ok());
}

#[tokio::test]
async fn can_create_invitation_when_existing_invitation_from_another_family_is_expired() {
    let db = fixture_db().await;
    let (other_family, other_inviter) = other_inviter(&db).await;
    let email = "cross-family-expired@example.com";
    let expired = Invitation::create(&db, &new(family(), inviter(), email, "member"), now())
        .await
        .unwrap();
    sqlx::query("UPDATE invitations SET expires_at = $2 WHERE id = $1")
        .bind(expired.id)
        .bind(now() - Duration::days(1))
        .execute(&*db)
        .await
        .unwrap();

    let result = Invitation::create(
        &db,
        &new(other_family, other_inviter, email, "member"),
        now(),
    )
    .await;

    assert!(result.is_ok());
}

#[tokio::test]
async fn re_inviting_an_email_with_an_expired_unaccepted_invitation_replaces_it_without_raising() {
    let db = fixture_db().await;
    let email = "expired-reinvite@example.com";
    let expired = Invitation::create(&db, &new(family(), inviter(), email, "member"), now())
        .await
        .unwrap();
    sqlx::query("UPDATE invitations SET expires_at = $2 WHERE id = $1")
        .bind(expired.id)
        .bind(now() - Duration::days(1))
        .execute(&*db)
        .await
        .unwrap();

    let invitation = Invitation::create(&db, &new(family(), inviter(), email, "admin"), now())
        .await
        .unwrap();

    assert!(invitation.pending(now()));
    assert!(
        Invitation::find(&db, family(), expired.id)
            .await
            .unwrap()
            .is_none(),
        "stale expired invitation should be removed"
    );
    assert_eq!(count_for(&db, email).await, 1);
}

#[tokio::test]
async fn re_invite_does_not_remove_a_still_pending_duplicate_validation_blocks_first() {
    let db = fixture_db().await;
    let email = "still-pending@example.com";
    let pending = Invitation::create(&db, &new(family(), inviter(), email, "member"), now())
        .await
        .unwrap();

    let duplicate = Invitation::create(&db, &new(family(), inviter(), email, "admin"), now()).await;

    assert!(duplicate.is_err());
    assert!(
        Invitation::find(&db, family(), pending.id)
            .await
            .unwrap()
            .is_some(),
        "an unexpired pending invitation must be preserved"
    );
}

#[tokio::test]
async fn can_create_invitation_in_same_family_uniqueness_scoped_to_family() {
    let db = fixture_db().await;
    let email = "same-family-test@example.com";
    Invitation::create(&db, &new(family(), inviter(), email, "member"), now())
        .await
        .unwrap();

    let error = Invitation::create(&db, &new(family(), inviter(), email, "admin"), now())
        .await
        .unwrap_err();

    assert!(matches!(error, InvitationError::AlreadyInvitedToFamily));
    assert_eq!(
        error.to_string(),
        "Email has already been invited to this family"
    );
}

#[tokio::test]
async fn an_email_that_already_belongs_to_an_account_can_be_invited_like_any_other() {
    let db = fixture_db().await;
    let existing: String = sqlx::query_scalar("SELECT email FROM users WHERE id = $1")
        .bind(identify("empty"))
        .fetch_one(&*db)
        .await
        .unwrap();

    let result =
        Invitation::create(&db, &new(family(), inviter(), &existing, "member"), now()).await;

    assert!(result.is_ok());
}

#[tokio::test]
async fn a_new_invitation_has_a_64_character_hex_token_and_expires_in_three_days() {
    let db = fixture_db().await;

    let invitation = Invitation::create(
        &db,
        &new(family(), inviter(), "Fresh@Example.com ", "guest"),
        now(),
    )
    .await
    .unwrap();

    assert_eq!(invitation.email(), "fresh@example.com");
    assert_eq!(invitation.token().len(), 64);
    assert!(invitation.token().bytes().all(|b| b.is_ascii_hexdigit()));
    assert_eq!(invitation.expires_at, Some(now() + Duration::days(3)));
    assert!(
        Invitation::find_pending_by_token(&db, invitation.token(), now())
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        Invitation::find_pending_by_token(&db, invitation.token(), now() + Duration::days(4))
            .await
            .unwrap()
            .is_none()
    );
}
