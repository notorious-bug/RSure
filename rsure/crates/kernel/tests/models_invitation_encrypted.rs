//! Invitations and invite codes with ActiveRecord encryption on, as a self-hosted Sure runs: the
//! columns hold envelopes, and lookups still find them.

use chrono::{NaiveDate, NaiveDateTime};
use kernel::encryption::{Encryption, install};
use kernel::models::{Invitation, InviteCode, NewInvitation};
use kernel::test_support::{self, identify};

fn now() -> NaiveDateTime {
    NaiveDate::from_ymd_opt(2026, 12, 7)
        .unwrap()
        .and_hms_opt(10, 0, 0)
        .unwrap()
}

#[tokio::test]
async fn encrypted_invitations_and_codes_are_stored_as_envelopes_and_found_again() {
    install(Some(Encryption::from_secret_key_base("invitation-test")));
    let db = test_support::test_db().await;
    test_support::fixtures_at(&db, now()).await.unwrap();

    let invitation = Invitation::create(
        &db,
        &NewInvitation {
            family_id: identify("dylan_family"),
            inviter_id: identify("family_admin"),
            email: "Someone@Example.com",
            role: "member",
        },
        now(),
    )
    .await
    .unwrap();
    let code = InviteCode::generate(&db, now()).await.unwrap();

    let stored: (String, String) =
        sqlx::query_as("SELECT email, token FROM invitations WHERE id = $1")
            .bind(invitation.id)
            .fetch_one(&*db)
            .await
            .unwrap();
    assert!(Encryption::is_encrypted(&stored.0) && Encryption::is_encrypted(&stored.1));
    let found = Invitation::find_by_token(&db, invitation.token())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(found.email(), "someone@example.com");
    let stored_code: String = sqlx::query_scalar("SELECT token FROM invite_codes")
        .fetch_one(&*db)
        .await
        .unwrap();
    assert!(Encryption::is_encrypted(&stored_code));
    let mut conn = db.acquire().await.unwrap();
    assert!(InviteCode::claim(&mut conn, &code).await.unwrap());
}
