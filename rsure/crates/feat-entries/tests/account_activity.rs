//! The account page's activity tab, rendered through the account-tab hook the way feat-accounts
//! renders it. It lists the account's transactions and balance updates, and nothing from another
//! family.

mod common;

use chrono::NaiveDate;
use common::{SignedIn, family_id, other_family_id};
use feat_entries::service::{
    Nature, NewTransaction, NewValuation, create_transaction, create_valuation,
};
use kernel::hooks::AccountContext;
use kernel::models::{AccountableType, TransactionKind};
use kernel::test_support::identify;
use rust_decimal::Decimal;
use std::str::FromStr;

async fn activity_html(app: &SignedIn, family: uuid::Uuid) -> String {
    let tabs = app.state.hooks.account_tabs(AccountableType::Depository);
    let tab = tabs
        .into_iter()
        .find(|tab| tab.key == "activity")
        .expect("the activity tab is registered for depositories");
    tab.render(
        app.state.clone(),
        AccountContext {
            family_id: family,
            account_id: identify("depository"),
        },
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn the_activity_tab_lists_the_accounts_transactions_and_balance_updates() {
    let app = SignedIn::with_hooks(feat_entries::register_hooks).await;
    create_transaction(
        &app.state,
        family_id(),
        NewTransaction {
            account_id: identify("depository"),
            name: "Coffee shop".to_string(),
            date: NaiveDate::from_ymd_opt(2026, 3, 10).unwrap(),
            amount: Decimal::from_str("4.50").unwrap(),
            nature: Nature::Outflow,
            currency: "USD".to_string(),
            kind: TransactionKind::Standard,
            category_id: None,
            merchant_id: None,
            notes: None,
            excluded: false,
        },
    )
    .await
    .unwrap();
    create_valuation(
        &app.state,
        family_id(),
        NewValuation {
            account_id: identify("depository"),
            date: NaiveDate::from_ymd_opt(2026, 4, 4).unwrap(),
            amount: Decimal::from_str("900").unwrap(),
            currency: "USD".to_string(),
        },
    )
    .await
    .unwrap();

    let html = activity_html(&app, family_id()).await;

    assert!(html.contains("Coffee shop"), "{html}");
    assert!(html.contains("-$4.50"), "{html}");
    // Days are headed by the long date (Sure's `I18n.l(date, format: :long)`), with the
    // count of entries that day.
    assert!(html.contains("April 04, 2026"), "{html}");
    assert!(html.contains("March 10, 2026"), "{html}");
    assert!(html.contains("/transactions/"), "{html}");
}

#[tokio::test]
async fn the_activity_tab_shows_nothing_of_another_family() {
    let app = SignedIn::with_hooks(feat_entries::register_hooks).await;
    create_transaction(
        &app.state,
        family_id(),
        NewTransaction {
            account_id: identify("depository"),
            name: "Coffee shop".to_string(),
            date: NaiveDate::from_ymd_opt(2026, 3, 10).unwrap(),
            amount: Decimal::from_str("4.50").unwrap(),
            nature: Nature::Outflow,
            currency: "USD".to_string(),
            kind: TransactionKind::Standard,
            category_id: None,
            merchant_id: None,
            notes: None,
            excluded: false,
        },
    )
    .await
    .unwrap();

    let html = activity_html(&app, other_family_id()).await;

    assert!(!html.contains("Coffee shop"), "{html}");
}
