//! Ported from `test/models/ibkr_account/processor_test.rb` and the processor tests of
//! `test/models/ibkr_account_processor_test.rb` (the import with the balance, and the default
//! opening anchor repair).
//!
//! The failure-injection tests arm a PostgreSQL trigger on the test's own database after the first
//! sync has run, so only the write under test fails. The real code path runs, and its failure is a
//! database error, which the processor captures and rolls back as it would any other.

#[path = "processor/fixture_export.rs"]
mod fixture_export;

#[path = "common/activities_helpers.rs"]
mod activities_helpers;
mod common;
#[path = "common/holdings_helpers.rs"]
mod holdings_helpers;

use chrono::{Duration, Months, NaiveDate};
use common::{fixture_db, now};
use feat_accounts::{BalanceAccount, set_opening_balance};
use feat_ibkr::models::IbkrAccount;
use feat_ibkr::models::account::find;
use feat_ibkr::processor::process;
use holdings_helpers::{
    Statement, holdings_by_ticker, ibkr_item_id, investment_account, link, merged, stock_position,
    write_statement,
};
use kernel::db::Db;
use kernel::models::{Account, AccountableType};
use kernel::test_support::identify;
use provider_core::encrypted::EncryptedJson;
use rust_decimal::Decimal;
use serde_json::json;
use uuid::Uuid;

use activities_helpers::find as find_entry;

const SOURCE_FILTER: &str = "IbkrAccount::Processor";

/// An investment account and a linked IBKR statement on the `empty` family, as the Ruby setup has.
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

/// The statement with a stock position and the trades and cash rows of the Ruby setup, all dated
/// today, linked to a CHF investment account of the `dylan_family`.
async fn activity_setup(db: &Db) -> (IbkrAccount, Account) {
    let family = identify("dylan_family");
    let account = investment_account(db, family, "CHF").await;
    let item = ibkr_item_id(db, family).await;
    let aapl = merged(
        &stock_position(),
        json!({
            "position": "10",
            "mark_price": "150.00",
            "currency": "USD",
            "fx_rate_to_base": "0.90",
            "cost_basis_price": "125.50",
            "report_date": today().to_string(),
        }),
    );
    let ibkr = write_statement(
        db,
        item,
        Statement {
            ibkr_account_id: "U1234567",
            currency: "CHF",
            report_date: Some(today()),
            current_balance: Some("3351.00"),
            cash_balance: Some("1000.50"),
            positions: json!([aapl]),
        },
    )
    .await;
    link(db, &ibkr, &account).await;

    let day = today().to_string();
    let activities = json!({
        "trades": [
            {
                "asset_category": "STK", "trade_id": "1001", "transaction_id": "1001a",
                "conid": "265598", "symbol": "AAPL", "quantity": "2", "trade_price": "140.00",
                "currency": "USD", "fx_rate_to_base": "0.90", "buy_sell": "BUY",
                "trade_date": day, "ib_commission": "-1.25", "ib_commission_currency": "USD"
            },
            {
                "asset_category": "STK", "trade_id": "1002", "transaction_id": "1002a",
                "conid": "265598", "symbol": "AAPL", "quantity": "-1", "trade_price": "155.00",
                "currency": "USD", "fx_rate_to_base": "0.92", "buy_sell": "SELL",
                "trade_date": day, "ib_commission": "-1.10", "ib_commission_currency": "USD"
            }
        ],
        "cash_transactions": [
            {
                "transaction_id": "4001", "type": "Deposits/Withdrawals", "amount": "500.00",
                "currency": "CHF", "fx_rate_to_base": "1", "report_date": day
            },
            {
                "transaction_id": "4002", "type": "Dividends", "amount": "2.50",
                "currency": "USD", "fx_rate_to_base": "0.91", "report_date": day,
                "conid": "265598"
            }
        ]
    });
    sqlx::query("UPDATE ibkr_accounts SET raw_activities_payload = $2 WHERE id = $1")
        .bind(ibkr.id)
        .bind(EncryptedJson::to_column(&activities))
        .execute(db)
        .await
        .expect("activities stored");
    let ibkr = reload(db, family, ibkr.id).await;
    (ibkr, account)
}

async fn reload(db: &Db, family: Uuid, id: Uuid) -> IbkrAccount {
    let mut conn = db.acquire().await.expect("connection");
    find(&mut conn, family, id)
        .await
        .expect("query")
        .expect("ibkr account")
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

/// The `IbkrAccount::Processor` provider-sync errors whose message starts with `prefix`.
async fn processor_errors(db: &Db, prefix: &str) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM debug_log_entries \
          WHERE source = $1 AND category = 'provider_sync_error' AND provider_key = 'ibkr' \
            AND message LIKE $2",
    )
    .bind(SOURCE_FILTER)
    .bind(format!("{prefix}%"))
    .fetch_one(db)
    .await
    .expect("debug log count")
}

/// Makes every write of the account's rows, or of its entries, raise (`PostgreSQL` trigger).
async fn arm_entry_failure(db: &Db, account_id: Uuid, on: &str) {
    let sql = format!(
        "CREATE FUNCTION rsure_test_fail_entries() RETURNS trigger LANGUAGE plpgsql AS $$ \
         BEGIN RAISE EXCEPTION 'injected failure'; END $$; \
         CREATE TRIGGER rsure_test_fail_entries BEFORE {on} ON entries FOR EACH ROW \
           WHEN (NEW.account_id = '{account_id}') EXECUTE FUNCTION rsure_test_fail_entries();"
    );
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
        .execute(db)
        .await
        .expect("trigger armed");
}

async fn arm_account_failure(db: &Db, account_id: Uuid) {
    let sql = format!(
        "CREATE FUNCTION rsure_test_fail_accounts() RETURNS trigger LANGUAGE plpgsql AS $$ \
         BEGIN RAISE EXCEPTION 'injected failure'; END $$; \
         CREATE TRIGGER rsure_test_fail_accounts BEFORE UPDATE ON accounts FOR EACH ROW \
           WHEN (NEW.id = '{account_id}') EXECUTE FUNCTION rsure_test_fail_accounts();"
    );
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
        .execute(db)
        .await
        .expect("trigger armed");
}

#[tokio::test]
async fn anchors_the_balance_on_the_statements_report_date() {
    let db = fixture_db().await;
    let (ibkr, account) = setup(&db).await;

    process(&db, &ibkr, &account, now())
        .await
        .expect("processed");

    let (date, amount) = current_anchor(&db, account.id).await.expect("anchor");
    assert_eq!(today() - Duration::days(1), date);
    assert_eq!(Decimal::from(3351), amount);
}

// A statement that has not moved on is the same statement: it updates the anchor where it stands
// rather than leaving a reconciliation behind it.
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
#[tokio::test]
async fn an_older_statement_leaves_the_accounts_own_balance_alone() {
    let db = fixture_db().await;
    let (ibkr, account) = setup(&db).await;
    process(&db, &ibkr, &account, now())
        .await
        .expect("processed");
    assert_eq!(
        Some(Decimal::from(3351)),
        account_row(&db, account.id).await.balance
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
        Some(Decimal::from(3351)),
        reloaded.balance,
        "the cached balance must not follow an older statement"
    );
    assert_eq!(
        Some("1000.5".parse::<Decimal>().unwrap()),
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
        Some(Decimal::from(2000)),
        kept,
        "the older statement is kept where it belongs"
    );
}

// The NAV is as of IBKR's report date. A write that fails leaves the cash split where it was.
#[tokio::test]
async fn a_failed_balance_write_leaves_the_cash_split_alone() {
    let db = fixture_db().await;
    let (ibkr, account) = setup(&db).await;
    process(&db, &ibkr, &account, now())
        .await
        .expect("processed");
    assert_eq!(
        Some("1000.5".parse::<Decimal>().unwrap()),
        account_row(&db, account.id).await.cash_balance
    );

    arm_account_failure(&db, account.id).await;
    let changed = write_statement(
        &db,
        ibkr.ibkr_item_id,
        Statement {
            ibkr_account_id: "U1234567",
            currency: "CHF",
            report_date: Some(today() - Duration::days(1)),
            current_balance: Some("3351"),
            cash_balance: Some("42"),
            positions: json!([]),
        },
    )
    .await;

    let before = processor_errors(&db, "Failed to set the current balance").await;
    process(&db, &changed, &account, now())
        .await
        .expect("processed");
    assert_eq!(
        before + 1,
        processor_errors(&db, "Failed to set the current balance").await
    );

    assert_eq!(
        Some("1000.5".parse::<Decimal>().unwrap()),
        account_row(&db, account.id).await.cash_balance
    );
}

// The currency changes only with a balance that was actually written, so the cached figures keep
// the denomination they were written in.
#[tokio::test]
async fn an_older_statement_or_a_failed_write_does_not_change_the_currency() {
    let db = fixture_db().await;
    let (ibkr, account) = setup(&db).await;
    process(&db, &ibkr, &account, now())
        .await
        .expect("processed");

    let older = write_statement(
        &db,
        ibkr.ibkr_item_id,
        Statement {
            ibkr_account_id: "U1234567",
            currency: "USD",
            report_date: Some(today() - Duration::days(3)),
            current_balance: Some("3351"),
            cash_balance: Some("1000.5"),
            positions: json!([]),
        },
    )
    .await;
    process(&db, &older, &account, now())
        .await
        .expect("processed");
    assert_eq!(
        "CHF",
        account_row(&db, account.id)
            .await
            .currency
            .expect("currency"),
        "an older statement leaves the currency alone"
    );

    // A current statement in USD, whose write fails on the anchor's rotation: the currency write
    // made earlier in the same transaction must be rolled back with it.
    arm_entry_failure(&db, account.id, "UPDATE").await;
    let current = write_statement(
        &db,
        ibkr.ibkr_item_id,
        Statement {
            ibkr_account_id: "U1234567",
            currency: "USD",
            report_date: Some(today()),
            current_balance: Some("3351"),
            cash_balance: Some("1000.5"),
            positions: json!([]),
        },
    )
    .await;
    let before = processor_errors(&db, "Failed to set the current balance").await;
    process(&db, &current, &account, now())
        .await
        .expect("processed");
    assert_eq!(
        before + 1,
        processor_errors(&db, "Failed to set the current balance").await
    );
    assert_eq!(
        "CHF",
        account_row(&db, account.id)
            .await
            .currency
            .expect("currency"),
        "a failed write puts the currency back"
    );
}

// The manager's writes join the processor's transaction, so a write that fails part-way -- after
// the old anchor has been rotated -- must be rolled back, or the rotation commits and the account is
// left with no current anchor at all.
#[tokio::test]
async fn a_write_that_fails_part_way_leaves_the_previous_anchor_as_it_was() {
    let db = fixture_db().await;
    let (ibkr, account) = setup(&db).await;
    process(&db, &ibkr, &account, now())
        .await
        .expect("processed");
    let original: Option<(Uuid, NaiveDate)> = sqlx::query_as(
        "SELECT v.id, e.date FROM valuations v \
           JOIN entries e ON e.entryable_id = v.id AND e.entryable_type = 'Valuation' \
          WHERE e.account_id = $1 AND v.kind = 'current_anchor'",
    )
    .bind(account.id)
    .fetch_optional(&*db)
    .await
    .expect("original");
    let (original_id, original_date) = original.expect("anchor");
    assert_eq!(today() - Duration::days(1), original_date);

    let updated = write_statement(
        &db,
        ibkr.ibkr_item_id,
        Statement {
            ibkr_account_id: "U1234567",
            currency: "USD",
            report_date: Some(today()),
            current_balance: Some("4000"),
            cash_balance: Some("1000.5"),
            positions: json!([]),
        },
    )
    .await;
    arm_entry_failure(&db, account.id, "INSERT").await;

    let valuations = valuation_count(&db, account.id).await;
    process(&db, &updated, &account, now())
        .await
        .expect("processed");
    assert_eq!(valuations, valuation_count(&db, account.id).await);

    let kind: String = sqlx::query_scalar("SELECT kind FROM valuations WHERE id = $1")
        .bind(original_id)
        .fetch_one(&*db)
        .await
        .expect("kind");
    assert_eq!(
        "current_anchor", kind,
        "the rotation must have been rolled back"
    );
    let reloaded = account_row(&db, account.id).await;
    assert_eq!(Some(Decimal::from(3351)), reloaded.balance);
    assert_eq!(
        Some("1000.5".parse::<Decimal>().unwrap()),
        reloaded.cash_balance
    );
    assert_eq!(
        "CHF",
        reloaded.currency.expect("currency"),
        "the currency write must have been rolled back too"
    );
}

// Nothing to date it by, or a statement dated ahead of today: fall back to today rather than
// anchoring the account in the future.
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

// A zero opening anchor dated on or after the oldest entry is moved before it. The move's write
// fails here, so the failure is captured and the sync still completes.
#[tokio::test]
async fn a_failed_move_of_the_opening_anchor_is_reported_and_the_sync_still_completes() {
    let db = fixture_db().await;
    let (ibkr, account) = setup(&db).await;
    let mut tx = db.begin().await.expect("transaction");
    let opening = BalanceAccount {
        id: account.id,
        currency: "CHF".to_string(),
        kind: AccountableType::Investment,
    };
    set_opening_balance(
        &mut tx,
        &opening,
        Decimal::ZERO,
        Some(today() - Duration::days(1)),
        today(),
        now(),
    )
    .await
    .expect("opening anchor written");
    tx.commit().await.expect("committed");
    insert_transaction_entry(&db, account.id, today() - Duration::days(2)).await;
    arm_entry_failure(&db, account.id, "UPDATE").await;

    let before = processor_errors(&db, "Failed to move the opening anchor").await;
    process(&db, &ibkr, &account, now())
        .await
        .expect("processed");
    assert_eq!(
        before + 1,
        processor_errors(&db, "Failed to move the opening anchor").await
    );
}

async fn insert_transaction_entry(db: &Db, account_id: Uuid, date: NaiveDate) {
    let transaction_id = Uuid::new_v4();
    sqlx::query("INSERT INTO transactions (id, created_at, updated_at) VALUES ($1, now(), now())")
        .bind(transaction_id)
        .execute(db)
        .await
        .expect("transaction");
    sqlx::query(
        "INSERT INTO entries (id, account_id, amount, currency, date, name, entryable_type, \
             entryable_id, created_at, updated_at) \
         VALUES ($1, $2, 25, 'CHF', $3, 'Coffee', 'Transaction', $4, now(), now())",
    )
    .bind(Uuid::new_v4())
    .bind(account_id)
    .bind(date)
    .bind(transaction_id)
    .execute(db)
    .await
    .expect("entry");
}

// The Ruby test: a statement with a stock, trades with their commissions and cash rows, imported
// with the balance.
#[tokio::test]
async fn processor_imports_holdings_trades_with_their_commissions_and_cash_transactions() {
    let db = fixture_db().await;
    let (ibkr, account) = activity_setup(&db).await;

    process(&db, &ibkr, &account, now())
        .await
        .expect("processed");

    let reloaded = account_row(&db, account.id).await;
    assert_eq!(Some(Decimal::new(335100, 2)), reloaded.balance);
    assert_eq!(Some(Decimal::new(100050, 2)), reloaded.cash_balance);
    assert_eq!("CHF", reloaded.currency.expect("currency"));

    let holdings = holdings_by_ticker(&db, account.id).await;
    let holding = holdings.get("AAPL").expect("AAPL holding");
    assert_eq!(Decimal::from(10), holding.qty);
    assert_eq!(Decimal::new(15000, 2), holding.price);
    assert_eq!(Some(Decimal::new(12550, 2)), holding.cost_basis);
    assert_eq!("USD", holding.currency);

    let buy = find_entry(&db, account.id, "ibkr_trade_1001")
        .await
        .expect("buy");
    let sell = find_entry(&db, account.id, "ibkr_trade_1002")
        .await
        .expect("sell");
    let buy_trade = buy.trade.expect("buy trade");
    let sell_trade = sell.trade.expect("sell trade");
    assert_eq!(Some(Decimal::from(2)), buy_trade.qty);
    assert_eq!(Some(Decimal::from(-1)), sell_trade.qty);
    assert_eq!(Decimal::new(125, 2), buy_trade.fee);
    assert_eq!(Decimal::new(110, 2), sell_trade.fee);
    assert_eq!(Decimal::new(28125, 2), buy.entry.amount);
    assert_eq!(Decimal::new(-15390, 2), sell.entry.amount);
    assert_eq!(Some("USD".to_string()), buy.entry.currency);
    assert_eq!(Some("USD".to_string()), sell.entry.currency);

    let dividend = find_entry(&db, account.id, "ibkr_cash_4002")
        .await
        .expect("dividend");
    assert_eq!(Decimal::new(-250, 2), dividend.entry.amount);
    assert_eq!(
        Some("Dividend"),
        dividend
            .transaction
            .as_ref()
            .and_then(|t| t.investment_activity_label.as_deref())
    );
    assert_eq!(Some("USD".to_string()), dividend.entry.currency);

    let deposit = find_entry(&db, account.id, "ibkr_cash_4001")
        .await
        .expect("deposit");
    assert_eq!(Decimal::from(-500), deposit.entry.amount);
    assert_eq!(Some("CHF".to_string()), deposit.entry.currency);
    assert_eq!(
        Some("Contribution"),
        deposit
            .transaction
            .as_ref()
            .and_then(|t| t.investment_activity_label.as_deref())
    );

    assert!(
        find_entry(&db, account.id, "ibkr_trade_fee_1001")
            .await
            .is_none()
    );
    assert!(
        find_entry(&db, account.id, "ibkr_trade_fee_1002")
            .await
            .is_none()
    );
}

// The default opening anchor the import creates on the default date is zeroed once the imported
// entries are in.
#[tokio::test]
async fn processor_repairs_default_opening_anchor_after_importing_activity_entries() {
    let db = fixture_db().await;
    let (ibkr, account) = activity_setup(&db).await;
    let two_years_ago = today()
        .checked_sub_months(Months::new(24))
        .expect("two years back");
    let mut tx = db.begin().await.expect("transaction");
    let opening = BalanceAccount {
        id: account.id,
        currency: "CHF".to_string(),
        kind: AccountableType::Investment,
    };
    let written = set_opening_balance(
        &mut tx,
        &opening,
        Decimal::new(335100, 2),
        Some(two_years_ago),
        today(),
        now(),
    )
    .await
    .expect("opening anchor written");
    assert!(written.error.is_none());
    tx.commit().await.expect("committed");

    process(&db, &ibkr, &account, now())
        .await
        .expect("processed");

    let amount: Decimal = sqlx::query_scalar(
        "SELECT e.amount FROM valuations v \
           JOIN entries e ON e.entryable_id = v.id AND e.entryable_type = 'Valuation' \
          WHERE e.account_id = $1 AND v.kind = 'opening_anchor'",
    )
    .bind(account.id)
    .fetch_one(&*db)
    .await
    .expect("opening anchor");
    assert_eq!(Decimal::ZERO, amount);
}
