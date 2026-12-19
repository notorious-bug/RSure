#![allow(dead_code)]

//! Shared test helpers for `feat-ibkr`: a fresh database with Sure's fixtures, and factories for
//! IBKR items and accounts. Other workers extend this module; keep the helpers general.

use chrono::{NaiveDate, NaiveDateTime, Utc};
use kernel::db::Db;
use kernel::test_support::{self, TestDb, identify};
use provider_core::encrypted::{DeterministicText, RandomText};
use serde_json::Value;
use uuid::Uuid;

/// A fresh database with Sure's fixtures loaded.
pub async fn fixture_db() -> TestDb {
    let db = test_support::test_db().await;
    test_support::fixtures(&db).await.expect("fixtures load");
    db
}

pub fn now() -> NaiveDateTime {
    Utc::now().naive_utc()
}

/// The ids of the `ibkr_items` and `ibkr_accounts` rows of `test/fixtures/ibkr_items.yml` and
/// `ibkr_accounts.yml`. Those fixtures are not in `tests/fixtures/sure`, so the rows are inserted
/// here with the same labels, ids and values.
pub struct IbkrFixtures {
    pub configured_item: Uuid,
    pub empty_item: Uuid,
    pub main_account: Uuid,
    pub secondary_account: Uuid,
}

pub async fn load_ibkr_fixtures(db: &Db) -> IbkrFixtures {
    let now = now();
    let report_date = NaiveDate::from_ymd_opt(2026, 5, 8).expect("valid date");
    let configured_item = identify("configured_item");
    let empty_item = identify("empty_item");

    for (id, family, name, query, token, pending) in [
        (
            configured_item,
            "dylan_family",
            "Interactive Brokers",
            "QUERY123",
            "TOKEN123",
            true,
        ),
        (
            empty_item,
            "empty",
            "Interactive Brokers",
            "QUERYEMPTY",
            "TOKENEMPTY",
            false,
        ),
    ] {
        sqlx::query(
            "INSERT INTO ibkr_items (id, family_id, name, status, query_id, token, \
               pending_account_setup, created_at, updated_at) \
             VALUES ($1, $2, $3, 'good', $4, $5, $6, $7, $7)",
        )
        .bind(id)
        .bind(identify(family))
        .bind(name)
        .bind(DeterministicText::new(query))
        .bind(RandomText::new(token))
        .bind(pending)
        .bind(now)
        .execute(db)
        .await
        .expect("ibkr item inserted");
    }

    for (id, item, account_id, name, currency, balance, cash) in [
        (
            identify("main_account"),
            configured_item,
            "U1234567",
            "Main IBKR",
            "CHF",
            "3351.0",
            "1000.5",
        ),
        (
            identify("secondary_account"),
            configured_item,
            "U7654321",
            "Retirement IBKR",
            "USD",
            "250",
            "250",
        ),
    ] {
        sqlx::query(
            "INSERT INTO ibkr_accounts (id, ibkr_item_id, ibkr_account_id, name, currency, \
               current_balance, cash_balance, institution_metadata, raw_holdings_payload, \
               raw_activities_payload, raw_cash_report_payload, report_date, created_at, updated_at) \
             VALUES ($1, $2, $3, $4, $5, $6::numeric, $7::numeric, $8, '[]', '{}', '[]', $9, $10, $10)",
        )
        .bind(id)
        .bind(item)
        .bind(account_id)
        .bind(name)
        .bind(currency)
        .bind(balance)
        .bind(cash)
        .bind(serde_json::json!({ "provider_name": "Interactive Brokers" }))
        .bind(report_date)
        .bind(now)
        .execute(db)
        .await
        .expect("ibkr account inserted");
    }

    IbkrFixtures {
        configured_item,
        empty_item,
        main_account: identify("main_account"),
        secondary_account: identify("secondary_account"),
    }
}

/// Inserts an `ibkr_accounts` row for `item_id` with an empty statement and returns its id.
pub async fn insert_ibkr_account(
    db: &Db,
    item_id: Uuid,
    ibkr_account_id: Option<&str>,
    name: &str,
    currency: &str,
) -> Uuid {
    let now = now();
    let statement: Value = Value::Array(vec![]);
    sqlx::query_scalar(
        "INSERT INTO ibkr_accounts (ibkr_item_id, ibkr_account_id, name, currency, \
           raw_equity_summary_payload, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $6) RETURNING id",
    )
    .bind(item_id)
    .bind(ibkr_account_id)
    .bind(name)
    .bind(currency)
    .bind(statement)
    .bind(now)
    .fetch_one(db)
    .await
    .expect("ibkr account inserted")
}

/// The `accounts` row count of an account type for a family, used to check creation.
pub async fn account_count(db: &Db, family_id: Uuid) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM accounts WHERE family_id = $1")
        .bind(family_id)
        .fetch_one(db)
        .await
        .expect("count accounts")
}
