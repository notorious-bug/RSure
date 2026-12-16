//! Port of test/models/holding/current_for_investment_accounts_test.rb. Each test keeps Sure's
//! setup, values and assertions, in Sure's order. The relation's ids are the query's result.

mod common;

use chrono::NaiveDateTime;
use common::*;
use feat_investments::engine::current_for_investment_accounts::current_holding_ids;
use kernel::db::Db;
use rust_decimal_macros::dec;
use uuid::Uuid;

/// `Time.current` `n.days.ago` as the timestamp `update_columns` writes.
fn days_ago_at(days: i64) -> NaiveDateTime {
    hours_ago(24 * days)
}

/// `Holding.create!` at price 100, so amount = qty * 100 (the `create_holding_for_security` helper).
async fn holding_for(
    db: &Db,
    account: Uuid,
    security: Uuid,
    date: chrono::NaiveDate,
    qty: rust_decimal::Decimal,
    currency: &str,
    provider: Option<Uuid>,
) -> Uuid {
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO holdings (account_id, security_id, date, qty, price, amount, currency, \
           account_provider_id, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, 100, $5, $6, $7, now(), now()) RETURNING id",
    )
    .bind(account)
    .bind(security)
    .bind(date)
    .bind(qty)
    .bind(qty * dec!(100))
    .bind(currency)
    .bind(provider)
    .fetch_one(db)
    .await
    .unwrap();
    id
}

/// `holding.update_columns(created_at:, updated_at:)`.
async fn set_times(
    db: &Db,
    id: Uuid,
    created_at: Option<NaiveDateTime>,
    updated_at: NaiveDateTime,
) {
    if let Some(created_at) = created_at {
        sqlx::query("UPDATE holdings SET created_at = $2 WHERE id = $1")
            .bind(id)
            .bind(created_at)
            .execute(db)
            .await
            .unwrap();
    }
    sqlx::query("UPDATE holdings SET updated_at = $2 WHERE id = $1")
        .bind(id)
        .bind(updated_at)
        .execute(db)
        .await
        .unwrap();
}

/// `create_holding(ticker, date:, account_provider:)` on `account`: a new security, one holding.
async fn holding_of_new_security(
    db: &Db,
    account: Uuid,
    ticker: &str,
    date: chrono::NaiveDate,
    provider: Option<Uuid>,
) -> Uuid {
    let security = create_ticker(db, ticker, ticker).await;
    holding_for(db, account, security, date, dec!(1), "USD", provider).await
}

/// `Holding::CurrentForInvestmentAccounts.new(account_ids).relation.pluck(:id)`.
async fn current_ids(db: &Db, account_ids: &[Uuid]) -> Vec<Uuid> {
    current_holding_ids(db, account_ids).await.unwrap()
}

/// Sure: test/models/holding/current_for_investment_accounts_test.rb: "returns the latest provider import day while preserving per-security price dates"
#[tokio::test]
async fn returns_the_latest_provider_import_day_while_preserving_per_security_price_dates() {
    let db = fixture_db().await;
    let family = empty_family();
    let account = create_account(&db, family, "Investment", "USD", 2100).await;
    let provider = provider_link(&db, family, account).await;

    let current_holding =
        holding_of_new_security(&db, account, "AAPL", today(), Some(provider)).await;
    let stale_holding =
        holding_of_new_security(&db, account, "STALE", days_ago(1), Some(provider)).await;
    let older_price_current_holding =
        holding_of_new_security(&db, account, "MSFT", days_ago(1), Some(provider)).await;
    set_times(&db, stale_holding, Some(days_ago_at(2)), days_ago_at(2)).await;

    let mut expected = vec![current_holding, older_price_current_holding];
    expected.sort();
    let mut actual = current_ids(&db, &[account]).await;
    actual.sort();
    assert_eq!(expected, actual);
}

/// Sure: test/models/holding/current_for_investment_accounts_test.rb: "returns the latest holding per security for a manual account"
#[tokio::test]
async fn returns_the_latest_holding_per_security_for_a_manual_account() {
    let db = fixture_db().await;
    let family = empty_family();
    let account = create_account(&db, family, "Investment", "USD", 2100).await;
    let security = create_ticker(&db, "AAPL", "Apple").await;
    holding_for(&db, account, security, days_ago(2), dec!(1), "USD", None).await;
    let latest = holding_for(&db, account, security, today(), dec!(2), "USD", None).await;

    assert_eq!(vec![latest], current_ids(&db, &[account]).await);
}

/// Sure: test/models/holding/current_for_investment_accounts_test.rb: "resolves the latest provider import day per account"
#[tokio::test]
async fn resolves_the_latest_provider_import_day_per_account() {
    let db = fixture_db().await;
    let family = empty_family();
    let account = create_account(&db, family, "Investment", "USD", 2100).await;
    let other_account = create_account(&db, family, "Second investment", "USD", 100).await;
    let first_provider = provider_link(&db, family, account).await;
    let second_provider = provider_link(&db, family, other_account).await;

    let current_first =
        holding_of_new_security(&db, account, "AAPL", today(), Some(first_provider)).await;
    let stale_first =
        holding_of_new_security(&db, account, "STALE", days_ago(1), Some(first_provider)).await;
    set_times(&db, stale_first, None, days_ago_at(1)).await;

    // The second account last imported yesterday; that day is still its latest.
    let current_second = holding_of_new_security(
        &db,
        other_account,
        "MSFT",
        days_ago(1),
        Some(second_provider),
    )
    .await;
    set_times(&db, current_second, None, days_ago_at(1)).await;

    let mut expected = vec![current_first, current_second];
    expected.sort();
    let mut actual = current_ids(&db, &[account, other_account]).await;
    actual.sort();
    assert_eq!(expected, actual);
}

/// Sure: test/models/holding/current_for_investment_accounts_test.rb: "selects provider and manual holdings independently when queried together"
#[tokio::test]
async fn selects_provider_and_manual_holdings_independently_when_queried_together() {
    let db = fixture_db().await;
    let family = empty_family();
    let account = create_account(&db, family, "Investment", "USD", 2100).await;
    let provider = provider_link(&db, family, account).await;
    let provider_holding =
        holding_of_new_security(&db, account, "AAPL", today(), Some(provider)).await;

    let manual_account = create_account(&db, family, "Manual investment", "USD", 1000).await;
    let security = create_ticker(&db, "MSFT", "MSFT").await;
    holding_for(
        &db,
        manual_account,
        security,
        days_ago(1),
        dec!(1),
        "USD",
        None,
    )
    .await;
    let manual_latest =
        holding_for(&db, manual_account, security, today(), dec!(1), "USD", None).await;

    let mut expected = vec![provider_holding, manual_latest];
    expected.sort();
    let mut actual = current_ids(&db, &[account, manual_account]).await;
    actual.sort();
    assert_eq!(expected, actual);
}

/// Sure: test/models/holding/current_for_investment_accounts_test.rb: "excludes foreign-currency holdings for a manual account"
#[tokio::test]
async fn excludes_foreign_currency_holdings_for_a_manual_account() {
    let db = fixture_db().await;
    let family = empty_family();
    let account = create_account(&db, family, "Investment", "USD", 2100).await;
    let security = create_ticker(&db, "AAPL", "Apple").await;
    let usd_holding = holding_for(&db, account, security, days_ago(1), dec!(1), "USD", None).await;
    holding_for(&db, account, security, today(), dec!(1), "EUR", None).await;

    assert_eq!(vec![usd_holding], current_ids(&db, &[account]).await);
}

/// Sure: test/models/holding/current_for_investment_accounts_test.rb: "omits a security whose latest holding has zero quantity"
#[tokio::test]
async fn omits_a_security_whose_latest_holding_has_zero_quantity() {
    let db = fixture_db().await;
    let family = empty_family();
    let account = create_account(&db, family, "Investment", "USD", 2100).await;
    let security = create_ticker(&db, "AAPL", "Apple").await;
    holding_for(&db, account, security, days_ago(1), dec!(5), "USD", None).await;
    holding_for(&db, account, security, today(), dec!(0), "USD", None).await;

    assert!(current_ids(&db, &[account]).await.is_empty());
}

/// Sure: test/models/holding/current_for_investment_accounts_test.rb: "a linked account's calculated rows neither move nor join its latest provider day"
#[tokio::test]
async fn a_linked_account_s_calculated_rows_neither_move_nor_join_its_latest_provider_day() {
    let db = fixture_db().await;
    let family = empty_family();
    let account = create_account(&db, family, "Investment", "USD", 2100).await;
    let provider = provider_link(&db, family, account).await;

    let provider_holding =
        holding_of_new_security(&db, account, "AAPL", days_ago(1), Some(provider)).await;
    set_times(&db, provider_holding, None, days_ago_at(1)).await;

    // Reverse-calculated history, rewritten today and on the import day respectively.
    holding_of_new_security(&db, account, "OLD1", days_ago(3), None).await;
    let old2 = holding_of_new_security(&db, account, "OLD2", days_ago(3), None).await;
    set_times(&db, old2, None, days_ago_at(1)).await;

    assert_eq!(vec![provider_holding], current_ids(&db, &[account]).await);
}
