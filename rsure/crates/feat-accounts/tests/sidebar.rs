//! The sidebar account list, through the hook the layout calls.

use std::sync::Arc;

use feat_accounts::register_hooks;
use kernel::hooks::{Hooks, LayoutContext};
use kernel::test_support::{self, identify};

async fn rendered(mobile: bool) -> String {
    let db = test_support::test_db().await;
    test_support::fixtures(&db).await.unwrap();
    let mut hooks = Hooks::default();
    register_hooks(&mut hooks);
    let state = kernel::AppState {
        hooks: Arc::new(hooks),
        ..test_support::app_state(&db)
    };
    let context = LayoutContext {
        family_id: identify("dylan_family"),
        user_id: identify("family_admin"),
        mobile,
    };
    state
        .hooks
        .render_sidebar_accounts(state.clone(), context)
        .await
        .expect("the accounts provider is registered")
        .expect("the accounts provider renders")
}

#[tokio::test]
async fn the_sidebar_renders_the_tabs_under_account_sidebar_tabs() {
    let html = rendered(false).await;

    assert!(
        html.contains(r#"<div id="account-sidebar-tabs">"#),
        "{html}"
    );
}

#[tokio::test]
async fn the_sidebar_lists_the_family_accounts_by_name() {
    let html = rendered(false).await;

    assert!(html.contains("Checking Account"), "{html}");
    assert!(html.contains("Credit Card"), "{html}");
    assert!(html.contains("IOU (personal debt to friend)"), "{html}");
}

#[tokio::test]
async fn the_mobile_sidebar_uses_its_own_element_ids() {
    let html = rendered(true).await;

    assert!(
        html.contains(r#"<div id="account-sidebar-tabs-mobile">"#),
        "{html}"
    );
    assert!(
        !html.contains(r#"<div id="account-sidebar-tabs">"#),
        "{html}"
    );
}

#[tokio::test]
async fn the_sidebar_links_each_account_to_its_page() {
    let html = rendered(false).await;

    let checking = identify("depository");
    assert!(
        html.contains(&format!(r#"href="/accounts/{checking}""#)),
        "{html}"
    );
}
