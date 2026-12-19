//! Ported from `test/models/ibkr_account/processor_test.rb`.
//!
//! Every test here reads or writes the linked `current_anchor` valuation, which the processor does
//! not write yet (see `feat_ibkr::processor`), so all of them are ignored until that port lands.

mod common;
#[path = "common/holdings_helpers.rs"]
mod holdings_helpers;

use chrono::{Duration, NaiveDate};
use common::{fixture_db, now};
use feat_ibkr::models::IbkrAccount;
use feat_ibkr::processor::process;
use holdings_helpers::{Statement, ibkr_item_id, investment_account, link, write_statement};
use kernel::db::Db;
use kernel::models::Account;
use kernel::test_support::identify;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use serde_json::json;
use uuid::Uuid;

async fn setup(db: &Db) -> (IbkrAccount, Account) {
    let family = identify("empty");
    let account = investment_account(db, family, "CHF").await;
    let item = ibkr_item_id(db, family).await;
    let ibkr = write_statement(
        db,
        item,
        Statement {
            ibkr_account_id: "U1234567",
            currency: "CHF",
            report_date: Some(today() - Duration::days(1)),
            current_balance: Some("3351"),
            cash_balance: Some("1000.5"),
            positions: json!([]),
        },
    )
    .await;
    link(db, &ibkr, &account).await;
    (ibkr, account)
}

fn today() -> NaiveDate {
    now().date()
}

/// The current_anchor valuation of the account: its date and amount.
async fn current_anchor(db: &Db, account_id: Uuid) -> Option<(NaiveDate, Decimal)> {
    sqlx::query_as(
        "SELECT e.date, e.amount FROM valuations v \
           JOIN entries e ON e.entryable_id = v.id AND e.entryable_type = 'Valuation' \
          WHERE e.account_id = $1 AND v.kind = 'current_anchor' LIMIT 1",
    )
    .bind(account_id)
    .fetch_optional(db)
    .await
    .expect("anchor read")
}

async fn valuation_count(db: &Db, account_id: Uuid) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM entries WHERE account_id = $1 AND entryable_type = 'Valuation'",
    )
    .bind(account_id)
    .fetch_one(db)
    .await
    .expect("valuation count")
}

async fn account_row(db: &Db, id: Uuid) -> Account {
    sqlx::query_as("SELECT * FROM accounts WHERE id = $1")
        .bind(id)
        .fetch_one(db)
        .await
        .expect("account read")
}

// The NAV is as of IBKR's report date, and the holdings imported beside it carry that same date.
// Anchored to today instead, one day's NAV is weighed against the next day's prices and the cash
// plug absorbs the difference.
#[ignore = "needs the linked current_anchor manager (Account::CurrentBalanceManager)"]
#[tokio::test]
async fn anchors_the_balance_on_the_statements_report_date() {
    let db = fixture_db().await;
    let (ibkr, account) = setup(&db).await;

    process(&db, &ibkr, &account, now())
        .await
        .expect("processed");

    let (date, amount) = current_anchor(&db, account.id).await.expect("anchor");
    assert_eq!(today() - Duration::days(1), date);
    assert_eq!(dec!(3351), amount);
}

// A statement that has not moved on is the same statement: it updates the anchor where it stands
// rather than leaving a reconciliation behind it.
#[ignore = "needs the linked current_anchor manager (Account::CurrentBalanceManager)"]
#[tokio::test]
async fn a_repeated_report_date_does_not_accumulate_valuations() {
    let db = fixture_db().await;
    let (ibkr, account) = setup(&db).await;
    process(&db, &ibkr, &account, now())
        .await
        .expect("processed");
    let before = valuation_count(&db, account.id).await;

    let later = now() + Duration::days(1);
    process(&db, &ibkr, &account, later)
        .await
        .expect("processed");

    assert_eq!(before, valuation_count(&db, account.id).await);
    assert_eq!(
        today() - Duration::days(1),
        current_anchor(&db, account.id).await.expect("anchor").0
    );
}

// An older statement describes a day gone by. The account's own balance, and the cash split beside
// it, are what it is worth now, so neither follows it.
#[ignore = "needs the linked current_anchor manager (Account::CurrentBalanceManager)"]
#[tokio::test]
async fn an_older_statement_leaves_the_accounts_own_balance_alone() {
    let db = fixture_db().await;
    let (ibkr, account) = setup(&db).await;
    process(&db, &ibkr, &account, now())
        .await
        .expect("processed");
    assert_eq!(
        dec!(3351),
        account_row(&db, account.id)
            .await
            .balance
            .unwrap_or_default()
    );

    let older = write_statement(
        &db,
        ibkr.ibkr_item_id,
        Statement {
            ibkr_account_id: "U1234567",
            currency: "CHF",
            report_date: Some(today() - Duration::days(3)),
            current_balance: Some("2000"),
            cash_balance: Some("40"),
            positions: json!([]),
        },
    )
    .await;
    process(&db, &older, &account, now())
        .await
        .expect("processed");

    let reloaded = account_row(&db, account.id).await;
    assert_eq!(
        Some(dec!(3351)),
        reloaded.balance,
        "the cached balance must not follow an older statement"
    );
    assert_eq!(
        Some(dec!(1000.5)),
        reloaded.cash_balance,
        "nor its cash split"
    );
    assert_eq!(
        today() - Duration::days(1),
        current_anchor(&db, account.id).await.expect("anchor").0
    );
    let kept: Option<Decimal> = sqlx::query_scalar(
        "SELECT amount FROM entries WHERE account_id = $1 AND entryable_type = 'Valuation' AND date = $2",
    )
    .bind(account.id)
    .bind(today() - Duration::days(3))
    .fetch_optional(&*db)
    .await
    .expect("older read");
    assert_eq!(
        Some(dec!(2000)),
        kept,
        "the older statement is kept where it belongs"
    );
}

#[ignore = "needs failure injection: the Rust port has no equivalent of mocha's any_instance stub"]
#[tokio::test]
async fn a_failed_balance_write_leaves_the_cash_split_alone() {
    panic!("needs failure injection; see the ignore reason");
}

#[ignore = "needs failure injection: the Rust port has no equivalent of mocha's any_instance stub"]
#[tokio::test]
async fn an_older_statement_or_a_failed_write_does_not_change_the_currency() {
    panic!("needs failure injection; see the ignore reason");
}

#[ignore = "needs failure injection: the Rust port has no equivalent of mocha's any_instance stub"]
#[tokio::test]
async fn a_write_that_fails_part_way_leaves_the_previous_anchor_as_it_was() {
    panic!("needs failure injection; see the ignore reason");
}

// Nothing to date it by, or a statement dated ahead of today: fall back to today rather than
// anchoring the account in the future.
#[ignore = "needs the linked current_anchor manager (Account::CurrentBalanceManager)"]
#[tokio::test]
async fn falls_back_to_today_when_the_report_date_is_missing_or_ahead() {
    let db = fixture_db().await;
    let (ibkr, account) = setup(&db).await;
    let undated = write_statement(
        &db,
        ibkr.ibkr_item_id,
        Statement {
            ibkr_account_id: "U1234567",
            currency: "CHF",
            report_date: None,
            current_balance: Some("3351"),
            cash_balance: Some("1000.5"),
            positions: json!([]),
        },
    )
    .await;
    process(&db, &undated, &account, now())
        .await
        .expect("processed");
    assert_eq!(
        today(),
        current_anchor(&db, account.id).await.expect("anchor").0
    );

    let ahead = write_statement(
        &db,
        ibkr.ibkr_item_id,
        Statement {
            ibkr_account_id: "U1234567",
            currency: "CHF",
            report_date: Some(today() + Duration::days(3)),
            current_balance: Some("3351"),
            cash_balance: Some("1000.5"),
            positions: json!([]),
        },
    )
    .await;
    process(&db, &ahead, &account, now())
        .await
        .expect("processed");
    assert_eq!(
        today(),
        current_anchor(&db, account.id).await.expect("anchor").0
    );
}

#[ignore = "needs failure injection: the Rust port has no equivalent of mocha's any_instance stub"]
#[tokio::test]
async fn a_failed_move_of_the_opening_anchor_is_reported_and_the_sync_still_completes() {
    panic!("needs failure injection; see the ignore reason");
}
