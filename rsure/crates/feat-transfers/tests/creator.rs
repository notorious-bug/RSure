//! Port of Sure's `test/models/transfer/creator_test.rb`.
//!
//! Sure's `Transfer::Creator.new` raises for an unknown account. Here `new` is synchronous and
//! the lookup runs in `create`, so those three tests assert the error from `create`.
//!
//! Not ported: the six goal-pledge tests (GoalPledge is out of scope, BACKLOG).

// `TestDb` derefs to `Db`; sqlx's generic executors need the `Db` itself.
#![allow(clippy::explicit_auto_deref)]

mod common;

use chrono::Duration;
use common::*;
use feat_transfers::creator::{Creator, CreatorError};
use feat_transfers::model::TransferView;
use kernel::db::Db;
use rust_decimal::Decimal;
use uuid::Uuid;

fn decimal(text: &str) -> Decimal {
    text.parse().expect("a decimal")
}

async fn investment_category(db: &Db) -> Uuid {
    let mut tx = db.begin().await.unwrap();
    let category =
        feat_transfers::model::investment_contributions_category(&mut tx, dylan_family())
            .await
            .unwrap();
    tx.commit().await.unwrap();
    category.id
}

/// The name, amount and currency of a transaction's entry.
async fn entry_fields(db: &Db, transaction_id: Uuid) -> (String, Decimal, String) {
    sqlx::query_as("SELECT name, amount, currency FROM entries WHERE entryable_id = $1")
        .bind(transaction_id)
        .fetch_one(db)
        .await
        .expect("entry found")
}

/// The name of an account (`account.name`).
async fn account_name(db: &Db, account_id: Uuid) -> String {
    sqlx::query_scalar("SELECT name FROM accounts WHERE id = $1")
        .bind(account_id)
        .fetch_one(db)
        .await
        .expect("account found")
}

async fn kind_and_category(db: &Db, transaction_id: Uuid) -> (String, Option<Uuid>) {
    (
        kind_of(db, transaction_id).await,
        category_of(db, transaction_id).await,
    )
}

fn request(family: Uuid, source: Uuid, destination: Uuid, amount: i64) -> Creator {
    Creator::new(family, source, destination, today(), Decimal::from(amount))
}

async fn create_ok(db: &Db, creator: &Creator) -> TransferView {
    creator.create(db).await.expect("transfer created")
}

#[tokio::test]
async fn creates_investment_contribution_when_transferring_from_depository_to_investment() {
    let db = fixture_db().await;
    let investment_category = investment_category(&*db).await;
    let source = label("depository");
    let destination = label("investment");

    let transfer = create_ok(&*db, &request(dylan_family(), source, destination, 100)).await;

    assert_eq!(transfer.transfer.status.to_string(), "confirmed");
    let outflow = transfer.outflow.as_ref().unwrap().transaction.id;
    assert_eq!(kind_of(&*db, outflow).await, "investment_contribution");
    assert!(transfer.investment_contribution());
    let (name, amount, currency) = entry_fields(&*db, outflow).await;
    assert_eq!(amount, Decimal::from(100));
    assert_eq!(currency, "USD");
    assert_eq!(
        name,
        format!("Transfer to {}", account_name(&*db, destination).await)
    );
    assert_eq!(category_of(&*db, outflow).await, Some(investment_category));

    let inflow = transfer.inflow.as_ref().unwrap().transaction.id;
    assert_eq!(kind_of(&*db, inflow).await, "funds_movement");
    let (name, amount, _) = entry_fields(&*db, inflow).await;
    assert_eq!(amount, Decimal::from(-100));
    assert_eq!(
        name,
        format!("Transfer from {}", account_name(&*db, source).await)
    );
}

#[tokio::test]
async fn creates_basic_transfer_between_depository_accounts() {
    let db = fixture_db().await;
    let savings = new_account(&*db, dylan_family(), "Savings", "Depository").await;

    let transfer = create_ok(
        &*db,
        &request(dylan_family(), label("depository"), savings, 100),
    )
    .await;

    assert_eq!(transfer.transfer.status.to_string(), "confirmed");
    assert!(transfer.regular_transfer());
    assert_eq!(transfer.transfer_type(), "transfer");
    let outflow = transfer.outflow.as_ref().unwrap().transaction.id;
    assert_eq!(
        kind_and_category(&*db, outflow).await,
        ("funds_movement".to_string(), None)
    );
    let inflow = transfer.inflow.as_ref().unwrap().transaction.id;
    assert_eq!(kind_of(&*db, inflow).await, "funds_movement");
}

#[tokio::test]
async fn creates_investment_contribution_when_transferring_from_depository_to_crypto() {
    let db = fixture_db().await;
    let investment_category = investment_category(&*db).await;

    let transfer = create_ok(
        &*db,
        &request(dylan_family(), label("depository"), label("crypto"), 100),
    )
    .await;

    let outflow = transfer.outflow.as_ref().unwrap().transaction.id;
    assert_eq!(kind_of(&*db, outflow).await, "investment_contribution");
    let (name, _, _) = entry_fields(&*db, outflow).await;
    assert_eq!(
        name,
        format!("Transfer to {}", account_name(&*db, label("crypto")).await)
    );
    assert_eq!(category_of(&*db, outflow).await, Some(investment_category));

    let inflow = transfer.inflow.as_ref().unwrap().transaction.id;
    assert_eq!(kind_of(&*db, inflow).await, "funds_movement");
    let (name, _, currency) = entry_fields(&*db, inflow).await;
    assert_eq!(
        name,
        format!(
            "Transfer from {}",
            account_name(&*db, label("depository")).await
        )
    );
    assert_eq!(currency, "USD");
}

#[tokio::test]
async fn creates_funds_movement_for_investment_to_investment_transfer_rollover() {
    let db = fixture_db().await;
    let ira = new_account(&*db, dylan_family(), "IRA", "Investment").await;

    let transfer = create_ok(
        &*db,
        &request(dylan_family(), label("investment"), ira, 100),
    )
    .await;

    let outflow = transfer.outflow.as_ref().unwrap().transaction.id;
    assert_eq!(
        kind_and_category(&*db, outflow).await,
        ("funds_movement".to_string(), None)
    );
    let inflow = transfer.inflow.as_ref().unwrap().transaction.id;
    assert_eq!(kind_of(&*db, inflow).await, "funds_movement");
}

#[tokio::test]
async fn creates_loan_payment() {
    let db = fixture_db().await;

    let transfer = create_ok(
        &*db,
        &request(dylan_family(), label("depository"), label("loan"), 100),
    )
    .await;

    assert!(transfer.loan_payment());
    assert_eq!(transfer.transfer_type(), "loan_payment");
    let outflow = transfer.outflow.as_ref().unwrap().transaction.id;
    assert_eq!(kind_of(&*db, outflow).await, "loan_payment");
    let (name, _, _) = entry_fields(&*db, outflow).await;
    assert_eq!(
        name,
        format!("Payment to {}", account_name(&*db, label("loan")).await)
    );
    let inflow = transfer.inflow.as_ref().unwrap().transaction.id;
    assert_eq!(kind_of(&*db, inflow).await, "funds_movement");
    let (name, _, _) = entry_fields(&*db, inflow).await;
    assert_eq!(
        name,
        format!(
            "Payment from {}",
            account_name(&*db, label("depository")).await
        )
    );
}

#[tokio::test]
async fn creates_credit_card_payment() {
    let db = fixture_db().await;

    let transfer = create_ok(
        &*db,
        &request(
            dylan_family(),
            label("depository"),
            label("credit_card"),
            100,
        ),
    )
    .await;

    assert!(transfer.liability_payment());
    assert_eq!(transfer.transfer_type(), "liability_payment");
    let outflow = transfer.outflow.as_ref().unwrap().transaction.id;
    assert_eq!(kind_of(&*db, outflow).await, "cc_payment");
    let (name, _, _) = entry_fields(&*db, outflow).await;
    assert_eq!(
        name,
        format!(
            "Payment to {}",
            account_name(&*db, label("credit_card")).await
        )
    );
    let inflow = transfer.inflow.as_ref().unwrap().transaction.id;
    assert_eq!(kind_of(&*db, inflow).await, "funds_movement");
    let (name, _, _) = entry_fields(&*db, inflow).await;
    assert_eq!(
        name,
        format!(
            "Payment from {}",
            account_name(&*db, label("depository")).await
        )
    );
}

#[tokio::test]
async fn raises_error_when_source_account_id_is_invalid() {
    let db = fixture_db().await;

    let error = request(dylan_family(), Uuid::new_v4(), label("investment"), 100)
        .create(&*db)
        .await
        .unwrap_err();

    assert!(matches!(error, CreatorError::AccountNotFound), "{error:?}");
}

#[tokio::test]
async fn raises_error_when_destination_account_id_is_invalid() {
    let db = fixture_db().await;

    let error = request(dylan_family(), label("depository"), Uuid::new_v4(), 100)
        .create(&*db)
        .await
        .unwrap_err();

    assert!(matches!(error, CreatorError::AccountNotFound), "{error:?}");
}

#[tokio::test]
async fn raises_error_when_source_account_belongs_to_different_family() {
    let db = fixture_db().await;

    let error = request(
        empty_family(),
        label("depository"),
        label("investment"),
        100,
    )
    .create(&*db)
    .await
    .unwrap_err();

    assert!(matches!(error, CreatorError::AccountNotFound), "{error:?}");
}

#[tokio::test]
async fn creates_transfer_with_custom_exchange_rate_when_provided() {
    let db = fixture_db().await;
    let usd = new_account(&*db, dylan_family(), "USD Account", "Depository").await;
    let eur = new_account_in(&*db, dylan_family(), "EUR Account", "Depository", "EUR").await;

    let transfer = Creator {
        exchange_rate: Some(decimal("0.92")),
        ..request(dylan_family(), usd, eur, 100)
    }
    .create(&*db)
    .await
    .unwrap();

    let outflow = transfer.outflow.as_ref().unwrap().transaction.id;
    let (_, amount, currency) = entry_fields(&*db, outflow).await;
    assert_eq!(amount, Decimal::from(100));
    assert_eq!(currency, "USD");
    let inflow = transfer.inflow.as_ref().unwrap().transaction.id;
    let (_, amount, currency) = entry_fields(&*db, inflow).await;
    assert_eq!(amount, decimal("-92.00"));
    assert_eq!(currency, "EUR");
}

#[tokio::test]
async fn falls_back_to_fetched_exchange_rate_when_custom_rate_not_provided() {
    let db = fixture_db().await;
    let usd = new_account(&*db, dylan_family(), "USD Account", "Depository").await;
    let gbp = new_account_in(&*db, dylan_family(), "GBP Account", "Depository", "GBP").await;
    // The rate the stored lookup finds for the day (Sure fetched it through ExchangeRate).
    sqlx::query(
        "INSERT INTO exchange_rates (date, from_currency, to_currency, rate, created_at, updated_at) \
         VALUES ($1, 'USD', 'GBP', 0.79, now(), now())",
    )
    .bind(today())
    .execute(&*db)
    .await
    .unwrap();

    let transfer = request(dylan_family(), usd, gbp, 100)
        .create(&*db)
        .await
        .unwrap();

    let outflow = transfer.outflow.as_ref().unwrap().transaction.id;
    assert_eq!(entry_fields(&*db, outflow).await.2, "USD");
    let inflow = transfer.inflow.as_ref().unwrap().transaction.id;
    assert_eq!(entry_fields(&*db, inflow).await.2, "GBP");
}

#[tokio::test]
async fn raises_when_no_exchange_rate_available_and_none_provided() {
    let db = fixture_db().await;
    let usd = new_account(&*db, dylan_family(), "USD Account", "Depository").await;
    let jpy = new_account_in(&*db, dylan_family(), "JPY Account", "Depository", "JPY").await;

    let error = request(dylan_family(), usd, jpy, 100)
        .create(&*db)
        .await
        .unwrap_err();

    assert!(
        matches!(error, CreatorError::ExchangeRateUnavailable(_)),
        "{error:?}"
    );
}

#[tokio::test]
async fn custom_exchange_rate_with_very_small_value_is_valid() {
    let db = fixture_db().await;
    let usd = new_account(&*db, dylan_family(), "USD Account", "Depository").await;
    let eur = new_account_in(&*db, dylan_family(), "EUR Account", "Depository", "EUR").await;

    let transfer = Creator {
        exchange_rate: Some(decimal("0.000001")),
        ..request(dylan_family(), usd, eur, 100)
    }
    .create(&*db)
    .await
    .unwrap();

    let inflow = transfer.inflow.as_ref().unwrap().transaction.id;
    assert_eq!(entry_fields(&*db, inflow).await.1, decimal("-0.0001"));
}

#[tokio::test]
async fn schedules_entry_scheduled_sync_jobs_for_future_dated_transfers() {
    let db = fixture_db().await;
    let future = today() + Duration::days(3);
    let creator = Creator::new(
        dylan_family(),
        label("depository"),
        label("investment"),
        future,
        Decimal::from(100),
    );

    let transfer = creator.create(&*db).await.unwrap();

    // Each leg's account gets a sync from the leg's date on, in place of Sure's scheduled job.
    for account in [label("depository"), label("investment")] {
        let syncs: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM syncs WHERE syncable_id = $1 AND window_start_date = $2",
        )
        .bind(account)
        .bind(future)
        .fetch_one(&*db)
        .await
        .unwrap();
        assert!(syncs >= 1, "account {account} has no sync from {future}");
    }
    assert!(transfer.inflow.is_some() && transfer.outflow.is_some());
}

#[tokio::test]
async fn syncs_both_accounts_for_a_same_day_non_scheduled_transfer() {
    let db = fixture_db().await;

    request(
        dylan_family(),
        label("depository"),
        label("investment"),
        100,
    )
    .create(&*db)
    .await
    .unwrap();

    for account in [label("depository"), label("investment")] {
        let syncs: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM syncs WHERE syncable_id = $1")
            .bind(account)
            .fetch_one(&*db)
            .await
            .unwrap();
        assert!(syncs >= 1, "account {account} was not synced");
    }
}

#[tokio::test]
async fn creates_transfer_with_tags_applied_to_both_transactions() {
    let db = fixture_db().await;
    let savings = new_account(&*db, dylan_family(), "Savings", "Depository").await;
    let tag = label("one");

    let transfer = Creator {
        tag_ids: vec![tag],
        ..request(dylan_family(), label("depository"), savings, 100)
    }
    .create(&*db)
    .await
    .unwrap();

    let outflow = transfer.outflow.as_ref().unwrap().transaction.id;
    let inflow = transfer.inflow.as_ref().unwrap().transaction.id;
    assert_eq!(tag_ids_of(&*db, outflow).await, vec![tag]);
    assert_eq!(tag_ids_of(&*db, inflow).await, vec![tag]);
}
