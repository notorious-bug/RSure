#![allow(clippy::too_many_arguments)]
//! Port of Sure's `test/models/balance_sheet_test.rb`.

mod support;

use chrono::NaiveDateTime;
use engine_balances::balance_sheet::{
    BalanceSheet, Viewer, balance_sheet, historical_account_ids, net_worth_series,
};
use kernel::period::Period;
use rust_decimal::Decimal;
use serde_json::{Map, json};
use support::*;
use uuid::Uuid;

fn now() -> NaiveDateTime {
    today().and_hms_opt(12, 0, 0).unwrap()
}

async fn account(w: &World, name: &str, accountable: &str, currency: &str, balance: i64) -> Uuid {
    let id = w.bare_account(accountable, currency).await;
    sqlx::query("UPDATE accounts SET name = $2 WHERE id = $1")
        .bind(id)
        .bind(name)
        .execute(&*w.db)
        .await
        .unwrap();
    w.set_cached_balance(id, balance, balance).await;
    id
}

async fn owned(w: &World, owner: Uuid, name: &str, accountable: &str, balance: i64) -> Uuid {
    let id = account(w, name, accountable, "USD", balance).await;
    sqlx::query("UPDATE accounts SET owner_id = $2 WHERE id = $1")
        .bind(id)
        .bind(owner)
        .execute(&*w.db)
        .await
        .unwrap();
    id
}

async fn user(w: &World, order: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO users (family_id, default_account_order, created_at, updated_at) \
         VALUES ($1, $2, now(), now()) RETURNING id",
    )
    .bind(w.family_id)
    .bind(order)
    .fetch_one(&*w.db)
    .await
    .unwrap()
}

fn viewer(user_id: Uuid, order: &str) -> Viewer {
    Viewer {
        user_id,
        account_order: order.to_string(),
        manual_account_order: Map::new(),
    }
}

async fn share(w: &World, account: Uuid, user: Uuid, include_in_finances: bool) {
    sqlx::query(
        "INSERT INTO account_shares (account_id, user_id, include_in_finances, created_at, updated_at) \
         VALUES ($1, $2, $3, now(), now())",
    )
    .bind(account)
    .bind(user)
    .bind(include_in_finances)
    .execute(&*w.db)
    .await
    .unwrap();
}

async fn set_status(w: &World, account: Uuid, status: &str) {
    sqlx::query("UPDATE accounts SET status = $2, disabled_at = CASE WHEN $2 = 'disabled' THEN $3 END WHERE id = $1")
        .bind(account)
        .bind(status)
        .bind(now())
        .execute(&*w.db)
        .await
        .unwrap();
}

async fn sheet(w: &World, viewer: Option<&Viewer>) -> BalanceSheet {
    balance_sheet(&w.db, w.family_id, viewer, now())
        .await
        .unwrap()
}

fn names(sheet: &BalanceSheet) -> Vec<String> {
    sheet.assets.account_groups()[0]
        .accounts
        .iter()
        .map(|a| a.name.clone())
        .collect()
}

#[tokio::test]
async fn calculates_total_assets() {
    let w = world().await;
    assert_eq!(sheet(&w, None).await.assets.total(), d(0));
    account(&w, "a", "Depository", "USD", 1000).await;
    account(&w, "b", "OtherAsset", "USD", 5000).await;
    account(&w, "c", "CreditCard", "USD", 10000).await;

    assert_eq!(sheet(&w, None).await.assets.total(), d(6000));
}

#[tokio::test]
async fn calculates_total_liabilities() {
    let w = world().await;
    account(&w, "a", "CreditCard", "USD", 1000).await;
    account(&w, "b", "OtherLiability", "USD", 5000).await;
    account(&w, "c", "Depository", "USD", 10000).await;

    assert_eq!(sheet(&w, None).await.liabilities.total(), d(6000));
}

#[tokio::test]
async fn calculates_net_worth() {
    let w = world().await;
    assert_eq!(sheet(&w, None).await.net_worth(), d(0));
    account(&w, "a", "CreditCard", "USD", 1000).await;
    account(&w, "b", "Depository", "USD", 50000).await;

    assert_eq!(sheet(&w, None).await.net_worth(), d(49000));
}

#[tokio::test]
async fn an_account_in_a_currency_with_no_rate_is_left_out_of_totals() {
    let w = world().await;
    account(&w, "a", "Depository", "USD", 50000).await;
    account(&w, "b", "Depository", "JPY", 1_000_000).await;

    let sheet = sheet(&w, None).await;

    assert_eq!(sheet.net_worth(), d(50000));
    assert_eq!(sheet.assets.total(), d(50000));
}

#[tokio::test]
async fn an_account_converts_at_the_latest_stored_rate_however_old() {
    let w = world().await;
    w.exchange_rate(&rate(days_ago(60), "JPY", "USD", "0.007"))
        .await;
    account(&w, "a", "Depository", "USD", 50000).await;
    account(&w, "b", "Depository", "JPY", 1_000_000).await;

    assert_eq!(sheet(&w, None).await.net_worth(), d(57000));
}

#[tokio::test]
async fn disabled_accounts_do_not_affect_totals() {
    let w = world().await;
    account(&w, "a", "CreditCard", "USD", 1000).await;
    account(&w, "b", "Depository", "USD", 10000).await;
    let disabled_asset = account(&w, "c", "Depository", "USD", 5000).await;
    let disabled_liability = account(&w, "d", "CreditCard", "USD", 2000).await;
    set_status(&w, disabled_asset, "disabled").await;
    set_status(&w, disabled_liability, "disabled").await;

    let sheet = sheet(&w, None).await;

    assert_eq!(sheet.assets.total(), d(10000));
    assert_eq!(sheet.liabilities.total(), d(1000));
    assert_eq!(sheet.net_worth(), d(9000));
}

#[tokio::test]
async fn excluded_accounts_do_not_affect_totals_but_keep_their_own_balance() {
    let w = world().await;
    account(&w, "a", "Depository", "USD", 10000).await;
    let excluded = account(&w, "b", "Depository", "USD", 5000).await;
    sqlx::query("UPDATE accounts SET exclude_from_reports = true WHERE id = $1")
        .bind(excluded)
        .execute(&*w.db)
        .await
        .unwrap();

    let sheet = sheet(&w, None).await;

    assert_eq!(sheet.assets.total(), d(10000));
    let group = &sheet.assets.account_groups()[0];
    assert_eq!(group.total(), d(10000));
    assert!(
        group
            .accounts
            .iter()
            .any(|a| a.id == excluded && a.balance == d(5000))
    );
}

#[tokio::test]
async fn calculates_group_totals_and_weights() {
    let w = world().await;
    account(&w, "a", "Depository", "USD", 1000).await;
    account(&w, "b", "Depository", "USD", 2000).await;
    account(&w, "c", "OtherAsset", "USD", 1000).await;

    let groups = sheet(&w, None).await.assets.account_groups();

    assert_eq!(groups.len(), 2);
    assert_eq!(groups[0].accountable_type, "Depository");
    assert_eq!(groups[0].total(), d(3000));
    assert_eq!(groups[0].weight(), d(75));
    assert_eq!(groups[1].key(), "other_asset");
    assert_eq!(groups[1].weight(), d(25));
    assert_eq!(groups[1].dom_id(None, false), "asset_other_asset");
    assert_eq!(
        groups[1].dom_id(Some("all"), true),
        "mobile_all_other_asset"
    );
}

#[tokio::test]
async fn sorts_accounts_alphabetically_ignoring_case() {
    let w = world().await;
    let user = user(&w, "name_asc").await;
    for name in ["banana", "Cherry", "apple"] {
        owned(&w, user, name, "Depository", 0).await;
    }

    let asc = sheet(&w, Some(&viewer(user, "name_asc"))).await;
    let desc = sheet(&w, Some(&viewer(user, "name_desc"))).await;

    assert_eq!(names(&asc), ["apple", "banana", "Cherry"]);
    assert_eq!(names(&desc), ["Cherry", "banana", "apple"]);
}

#[tokio::test]
async fn sorts_by_balance_across_family_currency_and_converted_accounts() {
    let w = world().await;
    let user = user(&w, "balance_asc").await;
    w.exchange_rate(&rate(today(), "EUR", "USD", "1.55")).await;
    owned(&w, user, "Low", "Depository", 150).await;
    let euros = owned(&w, user, "Euros", "Depository", 100).await;
    sqlx::query("UPDATE accounts SET currency = 'EUR' WHERE id = $1")
        .bind(euros)
        .execute(&*w.db)
        .await
        .unwrap();
    owned(&w, user, "High", "Depository", 160).await;

    let asc = sheet(&w, Some(&viewer(user, "balance_asc"))).await;
    let desc = sheet(&w, Some(&viewer(user, "balance_desc"))).await;

    assert_eq!(names(&asc), ["Low", "Euros", "High"]);
    assert_eq!(names(&desc), ["High", "Euros", "Low"]);
}

#[tokio::test]
async fn breaks_balance_and_name_ties_by_id() {
    let w = world().await;
    let user = user(&w, "name_asc").await;
    let mut ids = Vec::new();
    for _ in 0..3 {
        ids.push(owned(&w, user, "Same", "Depository", 100).await);
    }
    ids.sort();
    let reversed: Vec<Uuid> = ids.iter().rev().copied().collect();

    for order in ["name_asc", "balance_asc"] {
        let sheet = sheet(&w, Some(&viewer(user, order))).await;
        let got: Vec<Uuid> = sheet.assets.account_groups()[0]
            .accounts
            .iter()
            .map(|a| a.id)
            .collect();
        assert_eq!(got, ids, "{order}");
    }
    for order in ["name_desc", "balance_desc"] {
        let sheet = sheet(&w, Some(&viewer(user, order))).await;
        let got: Vec<Uuid> = sheet.assets.account_groups()[0]
            .accounts
            .iter()
            .map(|a| a.id)
            .collect();
        assert_eq!(got, reversed, "{order}");
    }
}

#[tokio::test]
async fn sorts_in_the_users_manual_order_with_new_accounts_last_alphabetically() {
    let w = world().await;
    let user = user(&w, "manual").await;
    let checking = owned(&w, user, "Checking", "Depository", 0).await;
    let savings = owned(&w, user, "Savings", "Depository", 0).await;
    owned(&w, user, "Brokerage", "Depository", 0).await;
    owned(&w, user, "Another", "Depository", 0).await;
    let mut viewer = viewer(user, "manual");
    viewer.manual_account_order.insert(
        "depository".into(),
        json!([savings.to_string(), checking.to_string()]),
    );

    let sheet = sheet(&w, Some(&viewer)).await;

    assert_eq!(
        names(&sheet),
        ["Savings", "Checking", "Another", "Brokerage"]
    );
}

#[tokio::test]
async fn group_totals_skip_shared_accounts_not_included_in_the_members_finances() {
    let w = world().await;
    let owner = user(&w, "name_asc").await;
    let member = user(&w, "name_asc").await;
    let included = owned(&w, owner, "included", "Depository", 1000).await;
    let excluded = owned(&w, owner, "excluded", "Depository", 2000).await;
    share(&w, included, member, true).await;
    share(&w, excluded, member, false).await;

    let sheet = sheet(&w, Some(&viewer(member, "name_asc"))).await;

    let group = &sheet.assets.account_groups()[0];
    assert!(group.accounts.iter().any(|a| a.id == excluded));
    assert_eq!(group.total(), d(1000));
    assert_eq!(sheet.assets.total(), d(1000));
}

#[tokio::test]
async fn a_member_sees_only_accounts_they_own_or_were_shared() {
    let w = world().await;
    let owner = user(&w, "name_asc").await;
    let member = user(&w, "name_asc").await;
    owned(&w, owner, "private", "Depository", 1000).await;

    let sheet = sheet(&w, Some(&viewer(member, "name_asc"))).await;

    assert_eq!(sheet.assets.accounts.len(), 0);
}

#[tokio::test]
async fn the_historical_account_scope_respects_shared_account_finance_settings() {
    let w = world().await;
    let owner = user(&w, "name_asc").await;
    let member = user(&w, "name_asc").await;
    let included = owned(&w, owner, "included", "Depository", 0).await;
    let excluded = owned(&w, owner, "excluded", "Depository", 0).await;
    set_status(&w, included, "disabled").await;
    set_status(&w, excluded, "disabled").await;
    share(&w, included, member, true).await;
    share(&w, excluded, member, false).await;

    let ids = historical_account_ids(&w.db, w.family_id, Some(member))
        .await
        .unwrap();

    assert!(ids.contains(&included));
    assert!(!ids.contains(&excluded));
}

#[tokio::test]
async fn the_net_worth_series_preserves_disabled_history_without_carrying_it_into_totals() {
    let w = world().await;
    let period = Period::custom(days_ago(1), today()).unwrap();
    let active = account(&w, "active", "Depository", "USD", 20_000).await;
    let disabled = account(&w, "disabled", "Depository", "USD", 0).await;
    let pending_deletion = account(&w, "gone", "Depository", "USD", 0).await;
    set_status(&w, disabled, "disabled").await;
    set_status(&w, pending_deletion, "pending_deletion").await;
    balance_row(&w, active, period.start_date(), 10_000).await;
    balance_row(&w, active, period.end_date(), 20_000).await;
    balance_row(&w, disabled, period.start_date(), 20_000).await;
    balance_row(&w, disabled, period.end_date(), 10_000).await;
    balance_row(&w, pending_deletion, period.start_date(), 40_000).await;
    balance_row(&w, pending_deletion, period.end_date(), 80_000).await;

    let series = net_worth_series(&w.db, w.family_id, None, &period, None)
        .await
        .unwrap();

    let by_date: std::collections::HashMap<_, _> = series
        .values()
        .iter()
        .map(|v| (v.date, v.value.amount()))
        .collect();
    // The disabled account counts up to the day before it was disabled (the 9th here).
    assert_eq!(by_date[&period.start_date()], Decimal::from(30_000));
    let net_worth = sheet(&w, None).await.net_worth();
    assert_eq!(net_worth, d(20_000));
    assert_eq!(by_date[&period.end_date()], net_worth);
}
