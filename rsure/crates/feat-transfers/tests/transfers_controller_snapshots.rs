//! Snapshots of the transfers pages' markup: the new-transfer dialog and the transfer drawer.
//! Random ids, dates and CSRF tokens are redacted so the snapshots only move when markup does.

mod common_c;

use common_c::*;

fn redacted() -> insta::Settings {
    let mut settings = insta::Settings::clone_current();
    settings.add_filter(
        r"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}",
        "[uuid]",
    );
    settings.add_filter(r"tailwind-[0-9a-f]+\.css", "tailwind-[hash].css");
    settings.add_filter(r"\d{4}-\d{2}-\d{2}", "[date]");
    settings.add_filter(r#"value="[A-Za-z0-9+/=_-]{40,}""#, r#"value="[token]""#);
    settings.add_filter(
        r#"content="[A-Za-z0-9+/=_.-]{20,}""#,
        r#"content="[token]""#,
    );
    settings.add_filter(r"dialog-title-[0-9a-f]+", "dialog-title-[id]");
    settings.add_filter(r"popover-[0-9a-f]+", "popover-[id]");
    settings.add_filter(r"tabs-\d+", "tabs-[id]");
    // A picker's menu id ends in a process-wide counter, so it depends on which test renders first.
    settings.add_filter(r"(tag_select_\w+?)__\d+", "${1}__[id]");
    settings
}

#[tokio::test]
async fn new_transfer_dialog_markup() {
    let app = SignedIn::admin().await;

    let html = body(app.get("/transfers/new").await).await;

    redacted().bind(|| insta::assert_snapshot!("new_transfer_dialog", html));
}

#[tokio::test]
async fn transfer_drawer_markup() {
    let app = SignedIn::admin().await;
    let legs = fixture_legs();

    let html = body(app.get(&format!("/transfers/{}", legs.transfer)).await).await;

    redacted().bind(|| insta::assert_snapshot!("transfer_drawer", html));
}
