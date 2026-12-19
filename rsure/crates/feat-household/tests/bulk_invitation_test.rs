//! Port of Sure's `test/models/bulk_invitation_test.rb`. "Link only" and "sent" depend on the
//! process-wide mail settings, which `common::mail` sets for the test that holds the guard.

mod common;

use common::*;
use feat_household::service::{BulkInvitation, BulkStatus, MAX_BULK_INVITES, MAX_RAW_INPUT_LENGTH};
use kernel::models::{Family, User};
use kernel::test_support::identify;

async fn setup() -> (SignedIn, Family, User) {
    let app = SignedIn::new().await;
    let family = Family::find(&app.db, family_id()).await.unwrap().unwrap();
    let admin = User::find(&app.db, family_id(), identify("family_admin"))
        .await
        .unwrap()
        .unwrap();
    (app, family, admin)
}

async fn run(
    app: &SignedIn,
    family: &Family,
    admin: &User,
    emails: &str,
    emailable: bool,
) -> BulkInvitation {
    let mut bulk = BulkInvitation::new("member", emails);
    bulk.process_with(&app.state, family, admin, now(), emailable, |_| async {
        Ok(())
    })
    .await;
    bulk
}

async fn pending_count(app: &SignedIn, email: &str) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM invitations WHERE family_id = $1 AND email = $2 \
         AND accepted_at IS NULL AND expires_at > $3",
    )
    .bind(family_id())
    .bind(email)
    .bind(now())
    .fetch_one(&*app.db)
    .await
    .unwrap()
}

#[tokio::test]
async fn parses_normalizes_and_de_duplicates_emails() {
    let (app, family, admin) = setup().await;

    let bulk = run(
        &app,
        &family,
        &admin,
        "A@Example.com, b@example.com\n a@example.com ; \n",
        false,
    )
    .await;

    let mut emails = bulk.emails().to_vec();
    emails.sort();
    assert_eq!(emails, ["a@example.com", "b@example.com"]);
    assert_eq!(bulk.link_only(), 2);
}

#[tokio::test]
async fn reports_invalid_entries_without_persisting_them() {
    let (app, family, admin) = setup().await;

    let bulk = run(
        &app,
        &family,
        &admin,
        "not-an-email, good@example.com",
        false,
    )
    .await;

    assert_eq!(bulk.invalid(), 1);
    assert_eq!(bulk.link_only(), 1);
    let invalid = bulk
        .results()
        .iter()
        .find(|result| result.status == BulkStatus::Invalid)
        .unwrap();
    assert_eq!(invalid.email, "not-an-email");
    assert_eq!(pending_count(&app, "not-an-email").await, 0);
}

#[tokio::test]
async fn invites_an_existing_users_email_without_moving_their_account() {
    let (app, family, admin) = setup().await;
    let existing: String = sqlx::query_scalar("SELECT email FROM users WHERE id = $1")
        .bind(identify("empty"))
        .fetch_one(&*app.db)
        .await
        .unwrap();

    let bulk = run(&app, &family, &admin, &existing, false).await;

    assert_eq!(bulk.link_only(), 1);
    let family_of: uuid::Uuid = sqlx::query_scalar("SELECT family_id FROM users WHERE id = $1")
        .bind(identify("empty"))
        .fetch_one(&*app.db)
        .await
        .unwrap();
    assert_eq!(family_of, other_family_id());
    assert_eq!(pending_count(&app, &existing).await, 1);
}

#[tokio::test]
async fn a_failed_enqueue_does_not_abort_the_batch_and_processing_continues() {
    let (app, family, admin) = setup().await;
    let mut bulk = BulkInvitation::new("member", "boom@example.com, ok@example.com");

    // The first address's delivery blows up (the job backend is down); the second must still be
    // processed and reported.
    bulk.process_with(
        &app.state,
        &family,
        &admin,
        now(),
        true,
        |invitation| async move {
            if invitation.email() == "boom@example.com" {
                anyhow::bail!("backend down");
            }
            Ok(())
        },
    )
    .await;

    let status = |email: &str| {
        bulk.results()
            .iter()
            .find(|result| result.email == email)
            .unwrap()
            .status
    };
    assert_eq!(status("boom@example.com"), BulkStatus::Invalid);
    assert_eq!(status("ok@example.com"), BulkStatus::Sent);
    assert_eq!(bulk.invalid(), 1);
    assert_eq!(bulk.sent(), 1);
    // Both invitations persist regardless of the outcome, so the admin can remove the failed one
    // and retry.
    assert_eq!(pending_count(&app, "boom@example.com").await, 1);
    assert_eq!(pending_count(&app, "ok@example.com").await, 1);
}

#[tokio::test]
async fn over_limit_flags_batches_above_the_cap() {
    let emails = (0..=MAX_BULK_INVITES)
        .map(|i| format!("person{i}@example.com"))
        .collect::<Vec<_>>()
        .join(",");

    assert!(BulkInvitation::new("member", &emails).over_limit());
}

#[tokio::test]
async fn over_limit_flags_an_oversized_raw_blob_without_parsing_it() {
    let bulk = BulkInvitation::new("member", &"x".repeat(MAX_RAW_INPUT_LENGTH + 1));

    assert!(bulk.over_limit());
    assert!(bulk.emails().is_empty());
}

#[tokio::test]
async fn reports_link_only_and_enqueues_no_mail_when_self_hosted_without_smtp_configured() {
    let _mail = mail(false).await;
    let (app, family, admin) = setup().await;
    let mut bulk = BulkInvitation::new("member", "nobody@example.com");

    bulk.process(&app.state, &family, &admin, now()).await;

    assert_eq!(bulk.link_only(), 1);
    assert_eq!(bulk.sent(), 0);
    assert_eq!(bulk.results()[0].status, BulkStatus::LinkOnly);
    let jobs: i64 = app
        .count("SELECT count(*) FROM rsure_jobs WHERE name = 'send_mail'")
        .await;
    assert_eq!(jobs, 0);
}

#[tokio::test]
async fn reports_sent_and_enqueues_mail_when_self_hosted_with_smtp_configured() {
    let _mail = mail(true).await;
    let (app, family, admin) = setup().await;
    let mut bulk = BulkInvitation::new("member", "nobody@example.com");

    bulk.process(&app.state, &family, &admin, now()).await;

    assert_eq!(bulk.sent(), 1);
    assert_eq!(bulk.link_only(), 0);
    let jobs: i64 = app
        .count("SELECT count(*) FROM rsure_jobs WHERE name = 'send_mail'")
        .await;
    assert_eq!(jobs, 1);
}

#[tokio::test]
async fn the_report_text_lists_a_summary_then_one_line_per_address() {
    let (app, family, admin) = setup().await;
    let bulk = run(&app, &family, &admin, "ok@example.com, bad", false).await;

    let report = bulk.report_text();

    let lines: Vec<&str> = report.lines().collect();
    assert_eq!(lines[0], "0 sent, 1 ready to share, 1 failed.");
    assert_eq!(lines[1], "");
    assert_eq!(lines[2], "ok@example.com - Ready to share");
    assert!(
        lines[3].starts_with("bad - Could not invite (Email is invalid)"),
        "{report}"
    );
}
