//! The account activity's search, Filter menu, badges and clearing, and the page size it remembers
//! (Sure's `AccountsController#show` search, `#activity_filters` and `#clear_filter`, with the
//! `accounts_controller_test.rb` cases that exercise them).

mod common;

use axum::http::{Method, StatusCode};
use chrono::NaiveDate;
use common::{SignedIn, body, family_id, location};
use feat_entries::service::{
    Nature, NewTransaction, NewValuation, create_transaction, create_valuation,
};
use kernel::hooks::AccountContext;
use kernel::models::{AccountableType, TransactionKind};
use kernel::test_support::identify;
use rust_decimal::Decimal;
use std::str::FromStr;
use uuid::Uuid;

fn depository() -> Uuid {
    identify("depository")
}

fn connected() -> Uuid {
    identify("connected")
}

/// The session the harness signed in with: the only one the family admin has.
async fn session_of(app: &SignedIn) -> Uuid {
    let (id,): (Uuid,) = sqlx::query_as(
        "SELECT id FROM sessions WHERE user_id = $1 ORDER BY created_at DESC LIMIT 1",
    )
    .bind(identify("family_admin"))
    .fetch_one(&*app.db)
    .await
    .unwrap();
    id
}

/// The account page's activity tab, rendered the way the account page renders it.
async fn activity_tab(
    app: &SignedIn,
    account: Uuid,
    query: &[(&str, &str)],
    session: Option<Uuid>,
) -> String {
    let tab = app
        .state
        .hooks
        .account_tabs(AccountableType::Depository)
        .into_iter()
        .find(|tab| tab.key == "activity")
        .expect("the activity tab is registered for depositories");
    tab.render(
        app.state.clone(),
        AccountContext {
            family_id: family_id(),
            account_id: account,
            query: query
                .iter()
                .map(|(key, value)| (key.to_string(), value.to_string()))
                .collect(),
            user_id: Some(identify("family_admin")),
            session_id: session,
        },
    )
    .await
    .unwrap()
}

async fn transaction(
    app: &SignedIn,
    account: Uuid,
    name: &str,
    amount: &str,
    category: Option<Uuid>,
) -> Uuid {
    create_transaction(
        &app.state,
        family_id(),
        NewTransaction {
            account_id: account,
            name: name.to_string(),
            date: NaiveDate::from_ymd_opt(2026, 3, 10).unwrap(),
            amount: Decimal::from_str(amount).unwrap(),
            nature: Nature::Outflow,
            currency: "USD".to_string(),
            kind: TransactionKind::Standard,
            category_id: category,
            merchant_id: None,
            notes: None,
            excluded: false,
        },
    )
    .await
    .unwrap()
}

async fn valuation(app: &SignedIn, account: Uuid, date: NaiveDate, amount: &str) -> Uuid {
    create_valuation(
        &app.state,
        family_id(),
        NewValuation {
            account_id: account,
            date,
            amount: Decimal::from_str(amount).unwrap(),
            currency: "USD".to_string(),
        },
    )
    .await
    .unwrap()
}

async fn food_and_drink(_app: &SignedIn) -> Uuid {
    identify("food_and_drink")
}

fn entry_dom_id(id: Uuid) -> String {
    format!("entry_{id}")
}

/// The Filter menu as the lazy frame loads it.
async fn filter_menu(app: &SignedIn, account: Uuid, query: &[(&str, &str)]) -> String {
    let mut path = format!("/accounts/{account}/activity_filters");
    if !query.is_empty() {
        let pairs: Vec<String> = query
            .iter()
            .map(|(key, value)| {
                format!(
                    "{}={}",
                    key.replace('[', "%5B").replace(']', "%5D"),
                    value.replace(' ', "+").replace('&', "%26")
                )
            })
            .collect();
        path = format!("{path}?{}", pairs.join("&"));
    }
    let response = app.get(&path).await;
    assert_eq!(response.status(), StatusCode::OK);
    body(response).await
}

#[tokio::test]
async fn the_activity_filter_menu_offers_the_same_filters_as_transactions_except_the_account_tab() {
    let app = SignedIn::with_hooks(feat_entries::register_hooks).await;

    let html = filter_menu(&app, depository(), &[]).await;

    assert!(
        html.contains("id=\"account-activity-filter-menu\""),
        "{html}"
    );
    assert!(html.contains("id=\"transaction-filters-menu\""), "{html}");
    // The account search applies no attachment filter and no account filter.
    assert!(!html.contains("data-id=\"attachment_filter\""), "{html}");
    assert!(!html.contains("data-id=\"account_filter\""), "{html}");
    for key in [
        "category_filter",
        "tag_filter",
        "merchant_filter",
        "type_filter",
    ] {
        assert!(
            html.contains(&format!("data-id=\"{key}\"")),
            "{key}: {html}"
        );
    }
}

#[tokio::test]
async fn show_filters_activity_by_category_and_excludes_non_transaction_entries() {
    let app = SignedIn::with_hooks(feat_entries::register_hooks).await;
    let food = food_and_drink(&app).await;
    let categorized = transaction(&app, depository(), "Categorized", "50", Some(food)).await;
    let uncategorized = transaction(&app, depository(), "Uncategorized", "60", None).await;
    let balance = valuation(
        &app,
        depository(),
        NaiveDate::from_ymd_opt(2026, 3, 9).unwrap(),
        "1000",
    )
    .await;

    let html = activity_tab(
        &app,
        depository(),
        &[("q[categories][]", "Food & Drink")],
        None,
    )
    .await;

    assert!(html.contains(&entry_dom_id(categorized)), "{html}");
    assert!(!html.contains(&entry_dom_id(uncategorized)), "{html}");
    assert!(!html.contains(&entry_dom_id(balance)), "{html}");
}

#[tokio::test]
async fn show_filters_account_activity_to_uncategorized_transactions() {
    let app = SignedIn::with_hooks(feat_entries::register_hooks).await;
    let food = food_and_drink(&app).await;
    let uncategorized = transaction(
        &app,
        depository(),
        "Uncategorized Filter Target",
        "10",
        None,
    )
    .await;
    let categorized = transaction(
        &app,
        depository(),
        "Categorized Filter Decoy",
        "20",
        Some(food),
    )
    .await;

    let html = activity_tab(
        &app,
        depository(),
        &[("q[categories][]", "__uncategorized__")],
        None,
    )
    .await;

    assert!(html.contains(&entry_dom_id(uncategorized)), "{html}");
    assert!(!html.contains(&entry_dom_id(categorized)), "{html}");
}

#[tokio::test]
async fn activity_filter_menu_carries_no_account_ids_or_active_accounts_only_field_which_the_account_page_does_not_accept()
 {
    let app = SignedIn::with_hooks(feat_entries::register_hooks).await;
    let params = [
        ("q[account_ids][]", "00000000-0000-0000-0000-000000000001"),
        ("q[active_accounts_only]", "false"),
    ];

    let html = activity_tab(&app, depository(), &params, None).await;
    assert!(!html.contains("name=\"q[account_ids][]\""), "{html}");
    assert!(!html.contains("name=\"q[active_accounts_only]\""), "{html}");

    let menu = filter_menu(&app, depository(), &params).await;
    assert!(menu.contains("id=\"transaction-filters-menu\""), "{menu}");
    assert!(!menu.contains("name=\"q[account_ids][]\""), "{menu}");
    assert!(!menu.contains("name=\"q[active_accounts_only]\""), "{menu}");
}

#[tokio::test]
async fn show_filters_activity_by_reconciliation_status_on_a_manual_account() {
    let app = SignedIn::with_hooks(feat_entries::register_hooks).await;
    let cleared = transaction(&app, depository(), "Cleared", "50", None).await;
    sqlx::query("UPDATE entries SET reconciled_status = 'cleared' WHERE id = $1")
        .bind(cleared)
        .execute(&*app.db)
        .await
        .unwrap();
    let unreconciled = transaction(&app, depository(), "Unreconciled", "60", None).await;

    let html = activity_tab(
        &app,
        depository(),
        &[("q[reconcile_status][]", "cleared")],
        None,
    )
    .await;
    assert!(html.contains(&entry_dom_id(cleared)), "{html}");
    assert!(!html.contains(&entry_dom_id(unreconciled)), "{html}");

    let menu = filter_menu(&app, depository(), &[]).await;
    assert!(
        menu.contains("data-id=\"reconcile_status_filter\""),
        "{menu}"
    );
}

#[tokio::test]
async fn show_hides_the_reconciliation_filter_on_a_synced_account_and_drops_the_param() {
    let app = SignedIn::with_hooks(feat_entries::register_hooks).await;
    let entry = transaction(&app, connected(), "Synced entry", "50", None).await;

    let html = activity_tab(
        &app,
        connected(),
        &[("q[reconcile_status][]", "unreconciled")],
        None,
    )
    .await;
    assert!(html.contains(&entry_dom_id(entry)), "{html}");

    let menu = filter_menu(
        &app,
        connected(),
        &[("q[reconcile_status][]", "unreconciled")],
    )
    .await;
    assert!(
        !menu.contains("data-id=\"reconcile_status_filter\""),
        "{menu}"
    );
    assert!(menu.contains("data-id=\"category_filter\""), "{menu}");
}

#[tokio::test]
async fn show_hides_balance_updates_on_a_linked_account_by_default() {
    let app = SignedIn::with_hooks(feat_entries::register_hooks).await;
    let transaction_id = transaction(&app, connected(), "Linked Transaction", "10", None).await;
    let balance_update = valuation(
        &app,
        connected(),
        NaiveDate::from_ymd_opt(2026, 3, 8).unwrap(),
        "4000",
    )
    .await;

    let html = activity_tab(&app, connected(), &[], None).await;
    assert!(html.contains(&entry_dom_id(transaction_id)), "{html}");
    assert!(!html.contains(&entry_dom_id(balance_update)), "{html}");

    let menu = filter_menu(&app, connected(), &[]).await;
    assert!(
        menu.contains("data-id=\"balance_updates_filter\""),
        "{menu}"
    );
    assert!(menu.contains("name=\"q[balance_updates]\""), "{menu}");
    assert!(
        !menu.contains("name=\"q[balance_updates]\" value=\"show\" checked"),
        "{menu}"
    );
}

#[tokio::test]
async fn show_lists_balance_updates_on_a_linked_account_when_the_preference_is_on() {
    let app = SignedIn::with_hooks(feat_entries::register_hooks).await;
    let balance_update = valuation(
        &app,
        connected(),
        NaiveDate::from_ymd_opt(2026, 3, 8).unwrap(),
        "4000",
    )
    .await;
    sqlx::query("UPDATE users SET preferences = jsonb_set(preferences, '{show_balance_updates}', 'true') WHERE id = $1")
        .bind(identify("family_admin"))
        .execute(&*app.db)
        .await
        .unwrap();

    let html = activity_tab(&app, connected(), &[], None).await;
    assert!(html.contains(&entry_dom_id(balance_update)), "{html}");
    assert!(html.contains("Synced balance"), "{html}");
    assert!(
        !html.contains("id=\"account-activity-filters\"><li"),
        "{html}"
    );

    // Nothing is left to switch in the filter: it shows as on, and points to Preferences.
    let menu = filter_menu(&app, connected(), &[]).await;
    assert!(
        menu.contains("name=\"q[balance_updates]\" value=\"show\" checked disabled"),
        "{menu}"
    );
}

#[tokio::test]
async fn the_activity_filter_shows_balance_updates_for_one_view_without_saving_the_preference() {
    let app = SignedIn::with_hooks(feat_entries::register_hooks).await;
    let balance_update = valuation(
        &app,
        connected(),
        NaiveDate::from_ymd_opt(2026, 3, 8).unwrap(),
        "4000",
    )
    .await;
    let session = session_of(&app).await;

    let html = activity_tab(
        &app,
        connected(),
        &[
            ("q[balance_updates]", "show"),
            ("q[search]", "Manual balance update"),
        ],
        Some(session),
    )
    .await;

    assert!(html.contains(&entry_dom_id(balance_update)), "{html}");
    assert_eq!(
        html.matches("<li class=\"flex items-center gap-1").count(),
        2,
        "{html}"
    );
    assert!(html.contains("Synced balances"), "{html}");
    let (pref,): (Option<String>,) =
        sqlx::query_as("SELECT preferences->>'show_balance_updates' FROM users WHERE id = $1")
            .bind(identify("family_admin"))
            .fetch_one(&*app.db)
            .await
            .unwrap();
    assert_ne!(pref.as_deref(), Some("true"));
}

#[tokio::test]
async fn clearing_the_balance_updates_badge_hides_them_again_and_keeps_the_other_filters() {
    let app = SignedIn::with_hooks(feat_entries::register_hooks).await;

    let response = app
        .send(
            Method::DELETE,
            &format!("/accounts/{}/clear_filter", connected()),
            "q%5Bbalance_updates%5D=show&q%5Bsearch%5D=Valuation&param_key=balance_updates&param_value=show",
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(
        location(&response),
        format!(
            "/accounts/{}?q%5Bsearch%5D=Valuation&tab=activity",
            connected()
        )
    );
}

#[tokio::test]
async fn show_lists_balance_updates_on_a_manual_account_without_offering_the_filter() {
    let app = SignedIn::with_hooks(feat_entries::register_hooks).await;
    let balance_update = valuation(
        &app,
        depository(),
        NaiveDate::from_ymd_opt(2026, 3, 8).unwrap(),
        "4000",
    )
    .await;

    let html = activity_tab(&app, depository(), &[], None).await;
    assert!(html.contains(&entry_dom_id(balance_update)), "{html}");

    let menu = filter_menu(&app, depository(), &[]).await;
    assert!(menu.contains("id=\"transaction-filters-menu\""), "{menu}");
    assert!(
        !menu.contains("data-id=\"balance_updates_filter\""),
        "{menu}"
    );
}

#[tokio::test]
async fn show_omits_the_balance_updates_filter_on_a_linked_account_without_any() {
    let app = SignedIn::with_hooks(feat_entries::register_hooks).await;

    let menu = filter_menu(&app, connected(), &[]).await;

    assert!(menu.contains("id=\"transaction-filters-menu\""), "{menu}");
    assert!(
        !menu.contains("data-id=\"balance_updates_filter\""),
        "{menu}"
    );
}

#[tokio::test]
async fn show_defers_the_activity_filter_menu_and_keeps_the_active_filters_in_the_search_form() {
    let app = SignedIn::with_hooks(feat_entries::register_hooks).await;

    let html = activity_tab(
        &app,
        depository(),
        &[
            ("q[categories][]", "Food & Drink"),
            ("q[amount]", "12"),
            ("q[amount_operator]", "less"),
            ("q[search]", "grocery"),
        ],
        None,
    )
    .await;

    assert!(!html.contains("id=\"transaction-filters-menu\""), "{html}");
    assert!(
        html.contains("id=\"account-activity-filter-menu\""),
        "{html}"
    );
    assert!(html.contains("loading=\"lazy\""), "{html}");
    assert!(html.contains("/accounts/"), "{html}");
    assert!(html.contains("activity_filters"), "{html}");
    assert!(
        html.contains("name=\"q[categories][]\" value=\"Food &amp; Drink\"")
            || html.contains("name=\"q[categories][]\" value=\"Food & Drink\""),
        "{html}"
    );
    assert!(html.contains("name=\"q[amount]\" value=\"12\""), "{html}");
    assert!(
        html.contains("name=\"q[amount_operator]\" value=\"less\""),
        "{html}"
    );
}

#[tokio::test]
async fn the_activity_filter_menu_checks_the_active_filters() {
    let app = SignedIn::with_hooks(feat_entries::register_hooks).await;

    let menu = filter_menu(&app, depository(), &[("q[categories][]", "Food & Drink")]).await;

    assert!(
        menu.contains("name=\"q[categories][]\"")
            && menu.contains("value=\"Food &amp; Drink\" checked")
            || menu.contains("value=\"Food & Drink\" checked"),
        "{menu}"
    );
}

#[tokio::test]
async fn the_activity_filter_menu_does_not_reach_an_account_in_another_family() {
    let app = SignedIn::with_hooks(feat_entries::register_hooks).await;
    let other = identify("other_family_account");
    sqlx::query(
        "INSERT INTO depositories (id, subtype, created_at, updated_at) VALUES ($1, NULL, now(), now())",
    )
    .bind(other)
    .execute(&*app.db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO accounts (id, family_id, name, balance, currency, accountable_type, accountable_id, status, created_at, updated_at) \
         VALUES ($1, $2, 'Someone else', 0, 'USD', 'Depository', $1, 'active', now(), now())",
    )
    .bind(other)
    .bind(identify("empty"))
    .execute(&*app.db)
    .await
    .unwrap();

    let response = app
        .get(&format!("/accounts/{other}/activity_filters"))
        .await;

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn show_renders_a_badge_for_each_active_filter() {
    let app = SignedIn::with_hooks(feat_entries::register_hooks).await;

    let html = activity_tab(
        &app,
        depository(),
        &[
            ("q[categories][]", "Food & Drink"),
            ("q[search]", "grocery"),
        ],
        None,
    )
    .await;

    assert_eq!(
        html.matches("<li class=\"flex items-center gap-1").count(),
        2,
        "{html}"
    );
    assert!(html.contains("id=\"account-activity-filters\""), "{html}");
}

#[tokio::test]
async fn show_renders_badge_delete_links_that_preserve_the_other_active_filters() {
    let app = SignedIn::with_hooks(feat_entries::register_hooks).await;

    let html = activity_tab(
        &app,
        depository(),
        &[
            ("q[categories][]", "Food & Drink"),
            ("q[search]", "grocery"),
        ],
        None,
    )
    .await;

    let badge = html
        .split("<li class=\"flex items-center gap-1")
        .skip(1)
        .find(|item| item.contains("Food &amp; Drink") || item.contains("Food & Drink"))
        .expect("the category badge renders");
    let action = badge
        .split("action=\"")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .expect("the badge carries a delete form");
    // Regression: clearing one filter must keep the search, or it would clear them all.
    assert!(
        action.contains("q%5Bsearch%5D=grocery") || action.contains("q[search]=grocery"),
        "{action}"
    );
    assert!(
        action.starts_with(&format!("/accounts/{}/clear_filter", depository())),
        "{action}"
    );
}

#[tokio::test]
async fn clear_filter_removes_only_the_targeted_filter_value_and_preserves_the_rest() {
    let app = SignedIn::with_hooks(feat_entries::register_hooks).await;

    let response = app
        .send(
            Method::DELETE,
            &format!("/accounts/{}/clear_filter", depository()),
            "q%5Bcategories%5D%5B%5D=Food+%26+Drink&q%5Bsearch%5D=grocery&param_key=categories&param_value=Food+%26+Drink",
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(
        location(&response),
        format!(
            "/accounts/{}?q%5Bsearch%5D=grocery&tab=activity",
            depository()
        )
    );
}

#[tokio::test]
async fn clear_filter_keeps_the_charts_range_and_view() {
    let app = SignedIn::with_hooks(feat_entries::register_hooks).await;

    let response = app
        .send(
            Method::DELETE,
            &format!("/accounts/{}/clear_filter", depository()),
            "q%5Bstart_date%5D=2026-01-05&q%5Bend_date%5D=2026-02-10&start_date=2026-01-05&end_date=2026-02-10&chart_view=balance&param_key=start_date&param_value=2026-01-05",
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(
        location(&response),
        format!(
            "/accounts/{}?chart_view=balance&end_date=2026-02-10&q%5Bend_date%5D=2026-02-10&start_date=2026-01-05&tab=activity",
            depository()
        )
    );
}

#[tokio::test]
async fn clear_filter_drops_the_amount_operator_once_amount_is_cleared() {
    let app = SignedIn::with_hooks(feat_entries::register_hooks).await;

    let response = app
        .send(
            Method::DELETE,
            &format!("/accounts/{}/clear_filter", depository()),
            "q%5Bamount%5D=50&q%5Bamount_operator%5D=equal&param_key=amount&param_value=50",
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(
        location(&response),
        format!("/accounts/{}?tab=activity", depository())
    );
}

#[tokio::test]
async fn shows_activity_search_keeps_the_charts_range_and_view_for_its_badges_clear_links() {
    let app = SignedIn::with_hooks(feat_entries::register_hooks).await;

    let html = activity_tab(
        &app,
        depository(),
        &[
            ("start_date", "2026-01-05"),
            ("end_date", "2026-02-10"),
            ("chart_view", "holdings_balance"),
            ("q[search]", "grocery"),
        ],
        None,
    )
    .await;

    assert!(
        html.contains("<input type=\"hidden\" name=\"start_date\" value=\"2026-01-05\""),
        "{html}"
    );
    assert!(
        html.contains("<input type=\"hidden\" name=\"end_date\" value=\"2026-02-10\""),
        "{html}"
    );
    assert!(
        html.contains("<input type=\"hidden\" name=\"chart_view\" value=\"holdings_balance\""),
        "{html}"
    );
}

#[tokio::test]
async fn show_renders_without_missing_translations() {
    let app = SignedIn::with_hooks(feat_entries::register_hooks).await;
    transaction(&app, depository(), "Coffee", "4.50", None).await;

    let html = activity_tab(
        &app,
        depository(),
        &[
            ("q[search]", "Coffee"),
            ("q[categories][]", "__uncategorized__"),
        ],
        None,
    )
    .await;
    let menu = filter_menu(&app, connected(), &[("q[balance_updates]", "show")]).await;

    for page in [html, menu] {
        assert!(!page.contains("translation missing"), "{page}");
        assert!(!page.contains("accounts.show.activity."), "{page}");
        assert!(!page.contains("transactions.searches."), "{page}");
    }
}

#[tokio::test]
async fn remembers_selected_per_page_across_account_navigation() {
    let app = SignedIn::with_hooks(feat_entries::register_hooks).await;
    let session = session_of(&app).await;

    let first = activity_tab(&app, depository(), &[("per_page", "50")], Some(session)).await;
    assert!(
        first.contains("<option selected=\"selected\" value=\"50\""),
        "{first}"
    );

    let other = activity_tab(&app, connected(), &[], Some(session)).await;
    assert!(
        other.contains("<option selected=\"selected\" value=\"50\""),
        "{other}"
    );
}

#[tokio::test]
async fn falls_back_to_default_per_page_when_nothing_was_stored_yet() {
    let app = SignedIn::with_hooks(feat_entries::register_hooks).await;
    let session = session_of(&app).await;

    let html = activity_tab(&app, depository(), &[], Some(session)).await;

    assert!(
        html.contains("<option selected=\"selected\" value=\"10\""),
        "{html}"
    );
}

#[tokio::test]
async fn shares_remembered_per_page_with_the_global_transactions_page() {
    let app = SignedIn::with_hooks(feat_entries::register_hooks).await;

    let response = app.get("/transactions?per_page=100").await;
    assert_eq!(response.status(), StatusCode::OK);
    let session = session_of(&app).await;

    let html = activity_tab(&app, depository(), &[], Some(session)).await;
    assert!(
        html.contains("<option selected=\"selected\" value=\"100\""),
        "{html}"
    );
}

#[tokio::test]
async fn shares_account_per_page_preference_with_the_global_transactions_page() {
    let app = SignedIn::with_hooks(feat_entries::register_hooks).await;
    let session = session_of(&app).await;
    activity_tab(&app, depository(), &[("per_page", "50")], Some(session)).await;

    let response = app.get("/transactions").await;
    assert_eq!(response.status(), StatusCode::FOUND);
    let next = location(&response);
    let html = body(app.get(&next).await).await;

    assert!(
        html.contains("<option selected=\"selected\" value=\"50\""),
        "{html}"
    );
}

#[tokio::test]
async fn account_activity_keeps_excluded_entries_visible_so_they_can_be_restored() {
    let app = SignedIn::with_hooks(feat_entries::register_hooks).await;
    let entry = transaction(&app, depository(), "Excluded entry", "12", None).await;
    sqlx::query("UPDATE entries SET excluded = true WHERE id = $1")
        .bind(entry)
        .execute(&*app.db)
        .await
        .unwrap();

    let html = activity_tab(&app, depository(), &[], None).await;

    assert!(html.contains(&entry_dom_id(entry)), "{html}");
}

#[tokio::test]
async fn account_activity_constrains_long_category_labels_before_the_amount_on_wide_screens() {
    let app = SignedIn::with_hooks(feat_entries::register_hooks).await;
    let food = food_and_drink(&app).await;
    let entry = transaction(
        &app,
        depository(),
        "Wide category verification",
        "187.65",
        Some(food),
    )
    .await;
    let entry_transaction: Uuid =
        sqlx::query_scalar("SELECT entryable_id FROM entries WHERE id = $1")
            .bind(entry)
            .fetch_one(&*app.db)
            .await
            .unwrap();
    let cell = format!("category_menu_desktop_transaction_{entry_transaction}");

    let html = activity_tab(&app, depository(), &[], None).await;

    assert!(
        html.contains("<div class=\"hidden md:flex min-w-0\""),
        "{html}"
    );
    assert!(html.contains(&format!("id=\"{cell}\"")), "{html}");
    let start = html.find(&format!("id=\"{cell}\"")).unwrap();
    let block = &html[start..];
    let block = &block[..block.len().min(700)];
    assert!(block.contains("min-w-0"), "{block}");
    assert!(block.contains("overflow-hidden"), "{block}");
    assert!(
        block.contains("<button class=\"block w-full overflow-hidden"),
        "{block}"
    );
    assert!(block.contains("data-testid=\"category-name\""), "{block}");
}
