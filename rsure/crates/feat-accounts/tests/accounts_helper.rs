//! Sure's `accounts_helper_test` for the sidebar's account list: what the list shows changes with
//! the account order, the way Sure's cache key changes with it. RSure keeps no sidebar cache, so
//! the tests read the list itself.

mod common;

use chrono::Utc;
use common::SignedIn;
use feat_accounts::render_sidebar_at;
use kernel::hooks::LayoutContext;
use kernel::test_support::identify;
use serde_json::json;

/// The sidebar of the fixture family as it reads now.
async fn sidebar(app: &SignedIn) -> String {
    let context = LayoutContext {
        family_id: common::family_id(),
        user_id: identify("family_admin"),
        mobile: false,
    };
    render_sidebar_at(app.state.clone(), context, Utc::now())
        .await
        .expect("the sidebar renders")
}

/// Sets the viewer's default account order, and their manual positions for one group.
async fn set_order(app: &SignedIn, order: &str, manual: Option<(&str, Vec<String>)>) {
    let preferences = match manual {
        Some((group, ids)) => json!({ "manual_account_order": { group: ids } }),
        None => json!({}),
    };
    sqlx::query("UPDATE users SET default_account_order = $2, preferences = $3 WHERE id = $1")
        .bind(identify("family_admin"))
        .bind(order)
        .bind(preferences)
        .execute(&*app.db)
        .await
        .unwrap();
}

/// The position of the account link `href` in `html`.
fn position_of(html: &str, id: uuid::Uuid) -> usize {
    html.find(&format!(r#"href="/accounts/{id}""#))
        .unwrap_or_else(|| panic!("no link to account {id} in the sidebar"))
}

#[tokio::test]
async fn sidebar_cache_key_changes_with_the_account_order() {
    let app = SignedIn::new().await;
    set_order(&app, "name_asc", None).await;
    let by_name = sidebar(&app).await;

    set_order(&app, "name_desc", None).await;
    let by_name_desc = sidebar(&app).await;

    assert_ne!(by_name, by_name_desc);
    let checking = identify("depository");
    let connected = identify("connected");
    let ascending = position_of(&by_name, checking) < position_of(&by_name, connected);
    let descending = position_of(&by_name_desc, checking) < position_of(&by_name_desc, connected);
    assert_ne!(ascending, descending);
}

#[tokio::test]
async fn sidebar_cache_key_changes_when_the_manual_order_changes() {
    let app = SignedIn::new().await;
    let checking = identify("depository");
    let connected = identify("connected");
    set_order(
        &app,
        "manual",
        Some((
            "depository",
            vec![connected.to_string(), checking.to_string()],
        )),
    )
    .await;
    let before = sidebar(&app).await;
    assert!(position_of(&before, connected) < position_of(&before, checking));

    set_order(
        &app,
        "manual",
        Some((
            "depository",
            vec![checking.to_string(), connected.to_string()],
        )),
    )
    .await;
    let after = sidebar(&app).await;

    assert_ne!(before, after);
    assert!(position_of(&after, checking) < position_of(&after, connected));
}
