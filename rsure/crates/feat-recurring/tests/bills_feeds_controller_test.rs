//! Port of Sure's `test/controllers/bills_feeds_controller_test.rb` (WS-23b, task P2c).
//!
//! The feed token is not Rails' `message_verifier`: it is an HMAC over `[member, stamp]` under a key
//! derived from the app secret (see `bills_feed`). The observable behaviour is the same: a member's
//! token serves the feed without a session, and every token that is not a live member's gets a 404.

#[path = "common/p2c.rs"]
mod p2c;
#[path = "common/p3.rs"]
mod p3;

use axum::http::StatusCode;
use feat_recurring::web::bills_feed;
use p2c::{anonymous_get, set_preview};
use p3::*;
use uuid::Uuid;

/// Sure's `setup`: the admin member has the preview flag, and the family starts with one bill.
struct Ctx {
    app: App,
    family: Uuid,
    user: Uuid,
    family_token: String,
}

async fn setup() -> Ctx {
    let app = App::new().await;
    enable_preview(&app.db, "family_admin").await;
    let family = family_of(&app.db, "family_admin").await;
    let user = label("family_admin");
    // `@family.recurring_transactions.destroy_all`
    sqlx::query("DELETE FROM recurring_transactions WHERE family_id = $1")
        .bind(family)
        .execute(&*app.db)
        .await
        .expect("series removed");
    bill(
        &app.db,
        family,
        "Rent",
        Some(label("depository")),
        d("2150"),
        |_| {},
    )
    .await;
    let family_token = bills_feed::ensure_token(&app.db, family)
        .await
        .expect("token ensured");
    Ctx {
        app,
        family,
        user,
        family_token,
    }
}

impl Ctx {
    /// `@family.bills_feed_token_for(user)`, minted from the family's current stored token.
    fn token_for(&self, user: Uuid) -> String {
        bills_feed::token_for(
            &self.app.state.config.secret_key_base,
            user,
            &self.family_token,
        )
    }
}

#[tokio::test]
async fn a_member_token_serves_the_feed_without_a_session() {
    let ctx = setup().await;

    let response = anonymous_get(
        &ctx.app.state,
        &format!("/bills_feed/{}", ctx.token_for(ctx.user)),
    )
    .await;

    assert_eq!(StatusCode::OK, status(&response));
    let text = body(response).await;
    assert!(text.contains("BEGIN:VCALENDAR"), "{text}");
    assert!(text.contains("Rent"), "{text}");
}

#[tokio::test]
async fn an_unknown_token_is_not_found() {
    let ctx = setup().await;

    let response = anonymous_get(&ctx.app.state, "/bills_feed/nonsense").await;

    assert_eq!(StatusCode::NOT_FOUND, status(&response));
}

// The old URLs carried a deterministic signed family id with no expiry and no revocation. A token
// signed under the old purpose and carrying the family id is not a feed token any more.
#[tokio::test]
async fn an_old_style_signed_token_no_longer_works() {
    let ctx = setup().await;
    let old_payload = base64_url(&format!("\"{}\"", ctx.family));
    let old_style = format!("{old_payload}--{}", "0".repeat(64));

    let response = anonymous_get(&ctx.app.state, &format!("/bills_feed/{old_style}")).await;

    assert_eq!(StatusCode::NOT_FOUND, status(&response));
}

fn base64_url(text: &str) -> String {
    use base64::Engine;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(text)
}

// The stored family secret is the revocation root, not a credential.
#[tokio::test]
async fn the_raw_family_secret_is_not_itself_a_feed_token() {
    let ctx = setup().await;

    let response =
        anonymous_get(&ctx.app.state, &format!("/bills_feed/{}", ctx.family_token)).await;

    assert_eq!(StatusCode::NOT_FOUND, status(&response));
}

// Sharing is per account in Sure, so a member's feed carries only the bills they can reach. The
// single-user port drops `accessible_by`, so every member of the family sees the same bills.
#[tokio::test]
#[ignore = "sharing: the single-user port drops accessible_by, so a member's feed is the family's"]
async fn a_members_feed_carries_only_the_bills_that_member_can_reach() {}

#[tokio::test]
async fn resetting_the_token_revokes_every_member_url_and_freshly_minted_ones_work() {
    let mut ctx = setup().await;
    let old_token = ctx.token_for(ctx.user);
    ctx.family_token = bills_feed::reset_token(&ctx.app.db, ctx.family)
        .await
        .expect("token reset");

    let response = anonymous_get(&ctx.app.state, &format!("/bills_feed/{old_token}")).await;
    assert_eq!(StatusCode::NOT_FOUND, status(&response));

    let response = anonymous_get(
        &ctx.app.state,
        &format!("/bills_feed/{}", ctx.token_for(ctx.user)),
    )
    .await;
    assert_eq!(StatusCode::OK, status(&response));
    assert!(body(response).await.contains("BEGIN:VCALENDAR"));
}

// The feed is sessionless, so the preview gate has to travel with the token.
#[tokio::test]
async fn a_retained_url_stops_working_when_the_member_opts_out_of_preview() {
    let ctx = setup().await;
    let token = ctx.token_for(ctx.user);

    set_preview(&ctx.app.db, ctx.user, false).await;
    let response = anonymous_get(&ctx.app.state, &format!("/bills_feed/{token}")).await;
    assert_eq!(StatusCode::NOT_FOUND, status(&response));

    set_preview(&ctx.app.db, ctx.user, true).await;
    let response = anonymous_get(&ctx.app.state, &format!("/bills_feed/{token}")).await;
    assert_eq!(StatusCode::OK, status(&response));
}

#[tokio::test]
async fn the_feed_honors_the_family_recurring_switch() {
    let ctx = setup().await;
    let token = ctx.token_for(ctx.user);
    set_recurring_disabled(&ctx.app.db, ctx.family, true).await;

    let response = anonymous_get(&ctx.app.state, &format!("/bills_feed/{token}")).await;

    assert_eq!(StatusCode::NOT_FOUND, status(&response));
}

#[tokio::test]
async fn the_family_secret_generates_lazily_exactly_once() {
    let app = App::new().await;
    let family = family_of(&app.db, "family_admin").await;
    let before: Option<String> =
        sqlx::query_scalar("SELECT bills_feed_token FROM families WHERE id = $1")
            .bind(family)
            .fetch_one(&*app.db)
            .await
            .expect("family found");
    assert_eq!(None, before);

    let first = bills_feed::ensure_token(&app.db, family)
        .await
        .expect("token ensured");
    let second = bills_feed::ensure_token(&app.db, family)
        .await
        .expect("token ensured");

    assert!(!first.is_empty());
    assert_eq!(first, second);
}

// The feed is public, so the token is the only credential: a token with a flipped signature digit,
// a truncated one, an empty one and a missing one are all refused with Sure's 404.
#[tokio::test]
async fn a_tampered_truncated_or_missing_token_is_not_found() {
    let ctx = setup().await;
    let good = ctx.token_for(ctx.user);
    let (payload, signature) = good.rsplit_once("--").expect("a signed token");
    let flipped = if signature.starts_with('0') { "1" } else { "0" };
    let tampered = format!("{payload}--{flipped}{}", &signature[1..]);
    let truncated = format!("{payload}--{}", &signature[..signature.len() - 2]);

    for path in [
        format!("/bills_feed/{tampered}"),
        format!("/bills_feed/{truncated}"),
        format!("/bills_feed/{payload}"),
        format!("/bills_feed/{payload}--zz"),
        "/bills_feed/".to_string(),
        "/bills_feed".to_string(),
    ] {
        let response = anonymous_get(&ctx.app.state, &path).await;
        assert_eq!(StatusCode::NOT_FOUND, status(&response), "{path}");
    }
}

// A member's token names that member's family only: the other family's token carries its own
// (here empty) calendar and never the first family's bills.
#[tokio::test]
async fn a_token_serves_only_its_owners_family() {
    let ctx = setup().await;
    enable_preview(&ctx.app.db, "empty").await;
    let other_family = family_of(&ctx.app.db, "empty").await;
    let other_token = bills_feed::ensure_token(&ctx.app.db, other_family)
        .await
        .expect("token ensured");
    let minted = bills_feed::token_for(
        &ctx.app.state.config.secret_key_base,
        label("empty"),
        &other_token,
    );

    let response = anonymous_get(&ctx.app.state, &format!("/bills_feed/{minted}")).await;

    assert_eq!(StatusCode::OK, status(&response));
    let text = body(response).await;
    assert!(text.contains("BEGIN:VCALENDAR"), "{text}");
    assert!(!text.contains("Rent"), "{text}");
    // The first family's own token still serves its bill.
    let own = anonymous_get(
        &ctx.app.state,
        &format!("/bills_feed/{}", ctx.token_for(ctx.user)),
    )
    .await;
    assert!(body(own).await.contains("Rent"));
}

// One family's stamp does not open another family's member: the signature binds member and stamp.
#[tokio::test]
async fn a_members_id_with_another_familys_stamp_is_not_found() {
    let ctx = setup().await;
    enable_preview(&ctx.app.db, "empty").await;
    let other_family = family_of(&ctx.app.db, "empty").await;
    let other_token = bills_feed::ensure_token(&ctx.app.db, other_family)
        .await
        .expect("token ensured");
    let minted = bills_feed::token_for(
        &ctx.app.state.config.secret_key_base,
        ctx.user,
        &other_token,
    );

    let response = anonymous_get(&ctx.app.state, &format!("/bills_feed/{minted}")).await;

    assert_eq!(StatusCode::NOT_FOUND, status(&response));
}
