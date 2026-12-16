//! Port of `test/controllers/transactions_trade_conversion_test.rb` (WS-24). Each test names the Sure
//! test it follows. RSure has no crypto accounts, so Sure's crypto account is an investment account
//! where a test needs a trade-capable one, and its crypto wallet subtype is dropped. Sure tests that
//! need features RSure does not serve yet are left out; the report lists them with the reason.

mod trade_web_support;

use axum::http::StatusCode;
use chrono::NaiveDate;
use kernel::i18n::t;
use kernel::test_support::identify;
use rust_decimal::Decimal;
use trade_web_support::{SignedIn, flash_alert, form, location, status};
use uuid::Uuid;

/// The number of trades, as `Trade.count` reads it.
async fn trade_count(app: &SignedIn) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM trades")
        .fetch_one(&*app.db)
        .await
        .expect("trades counted")
}

/// Sure's `create_transaction(account:, amount:)`: a USD transaction entry of `amount` dated today.
/// Returns the entry id and the transaction id.
async fn create_transaction(app: &SignedIn, account: Uuid, amount: i64) -> (Uuid, Uuid) {
    let transaction = Uuid::new_v4();
    let entry = Uuid::new_v4();
    let today = kernel::period::today_in("UTC");
    sqlx::query("INSERT INTO transactions (id, created_at, updated_at) VALUES ($1, now(), now())")
        .bind(transaction)
        .execute(&*app.db)
        .await
        .expect("transaction created");
    sqlx::query(
        "INSERT INTO entries (id, account_id, amount, currency, date, name, entryable_type, \
         entryable_id, created_at, updated_at) \
         VALUES ($1, $2, $3, 'USD', $4, 'Coffee', 'Transaction', $5, now(), now())",
    )
    .bind(entry)
    .bind(account)
    .bind(Decimal::from(amount))
    .bind(today)
    .bind(transaction)
    .execute(&*app.db)
    .await
    .expect("entry created");
    (entry, transaction)
}

/// The newest trade entry of an account: amount, trade quantity, trade price, activity label, date,
/// currency and whether the user modified it.
async fn newest_trade(
    app: &SignedIn,
    account: Uuid,
) -> (
    Option<Decimal>,
    Option<Decimal>,
    Option<Decimal>,
    Option<String>,
    Option<NaiveDate>,
    Option<String>,
    Option<bool>,
) {
    sqlx::query_as(
        "SELECT e.amount, t.qty, t.price, t.investment_activity_label, e.date, e.currency, \
         e.user_modified FROM entries e JOIN trades t ON t.id = e.entryable_id \
         WHERE e.account_id = $1 AND e.entryable_type = 'Trade' ORDER BY e.created_at DESC LIMIT 1",
    )
    .bind(account)
    .fetch_one(&*app.db)
    .await
    .expect("created trade")
}

/// Whether the transaction entry is excluded, and its external id.
async fn source(app: &SignedIn, entry: Uuid) -> (Option<bool>, Option<String>) {
    sqlx::query_as("SELECT excluded, external_id FROM entries WHERE id = $1")
        .bind(entry)
        .fetch_one(&*app.db)
        .await
        .expect("source entry read")
}

fn convert_path(transaction: Uuid) -> String {
    format!("/transactions/{transaction}/convert_to_trade")
}

fn create_path(transaction: Uuid) -> String {
    format!("/transactions/{transaction}/create_trade_from_transaction")
}

/// The conversion's posted fields, as the convert dialog submits them.
fn convert_form(security: Uuid, qty: &str, price: &str, label: &str) -> String {
    let security = security.to_string();
    form(&[
        ("security_id", &security),
        ("qty", qty),
        ("price", price),
        ("investment_activity_label", label),
    ])
}

/// Sure: test/controllers/transactions_trade_conversion_test.rb: "trade-capable accounts return the conversion modal"
///
/// Sure runs this on the crypto account and on the investment account. RSure only has the investment
/// account as trade-capable, so only that one is checked.
#[tokio::test]
async fn trade_capable_accounts_return_the_conversion_modal() {
    let app = SignedIn::admin().await;
    let (_entry, transaction) = create_transaction(&app, identify("investment"), 100).await;

    let response = app
        .get(&format!("{}?activity_label=Buy", convert_path(transaction)))
        .await;

    assert_eq!(status(&response), StatusCode::OK);
    let html = trade_web_support::body(response).await;
    assert_eq!(
        trade_web_support::count(
            &html,
            &format!("form[action=\"{}\"]", create_path(transaction))
        ),
        1
    );
}

/// Sure: test/controllers/transactions_trade_conversion_test.rb: "converts a synced crypto exchange transaction to a buy"
///
/// Sure runs this on a crypto exchange account; RSure's trade-capable account is the investment one.
#[tokio::test]
async fn converts_a_synced_crypto_exchange_transaction_to_a_buy() {
    converts_a_synced_transaction("Buy", 100).await;
}

/// Sure: test/controllers/transactions_trade_conversion_test.rb: "converts a synced crypto exchange transaction to a sell"
///
/// Sure runs this on a crypto exchange account; RSure's trade-capable account is the investment one.
#[tokio::test]
async fn converts_a_synced_crypto_exchange_transaction_to_a_sell() {
    converts_a_synced_transaction("Sell", -100).await;
}

async fn converts_a_synced_transaction(label: &str, amount: i64) {
    let app = SignedIn::admin().await;
    let account = identify("investment");
    let (entry, transaction) = create_transaction(&app, account, amount).await;
    sqlx::query("UPDATE entries SET external_id = 'provider-transaction' WHERE id = $1")
        .bind(entry)
        .execute(&*app.db)
        .await
        .expect("external id set");
    let before = trade_count(&app).await;

    let response = app
        .post(
            &create_path(transaction),
            &convert_form(identify("aapl"), "2", "50", label),
        )
        .await;

    assert_eq!(trade_count(&app).await, before + 1);
    assert_eq!(location(&response), format!("/accounts/{account}"));
    assert_eq!(flash_alert(&response), None);
    let (trade_amount, qty, _price, activity, date, currency, user_modified) =
        newest_trade(&app, account).await;
    let sign = if label == "Buy" { 1 } else { -1 };
    assert_eq!(activity.as_deref(), Some(label));
    assert_eq!(qty, Some(Decimal::from(2 * sign)));
    assert_eq!(trade_amount, Some(Decimal::from(amount)));
    assert_eq!(date, Some(kernel::period::today_in("UTC")));
    assert_eq!(currency.as_deref(), Some("USD"));
    assert_eq!(user_modified, Some(true));
    let (excluded, external_id) = source(&app, entry).await;
    assert_eq!(excluded, Some(true));
    assert_eq!(external_id.as_deref(), Some("provider-transaction"));
}

/// Sure: test/controllers/transactions_trade_conversion_test.rb: "wallets and bank accounts cannot open or submit the conversion"
///
/// Sure's crypto wallet subtype has no RSure counterpart, so only the bank account half is checked.
#[tokio::test]
async fn wallets_and_bank_accounts_cannot_open_or_submit_the_conversion() {
    let app = SignedIn::admin().await;
    let (entry, transaction) = create_transaction(&app, identify("depository"), 100).await;

    let response = app
        .get(&format!("{}?activity_label=Buy", convert_path(transaction)))
        .await;
    assert_eq!(location(&response), "/transactions");
    assert_eq!(
        flash_alert(&response),
        Some(t(
            "transactions.convert_to_trade.errors.not_investment_account"
        ))
    );

    let before = trade_count(&app).await;
    let response = app
        .post(
            &create_path(transaction),
            &convert_form(identify("aapl"), "2", "50", "Buy"),
        )
        .await;
    assert_eq!(trade_count(&app).await, before);
    assert_eq!(location(&response), "/transactions");
    assert_ne!(source(&app, entry).await.0, Some(true));
}

/// Sure: test/controllers/transactions_trade_conversion_test.rb: "an excluded transaction cannot produce another trade"
#[tokio::test]
async fn an_excluded_transaction_cannot_produce_another_trade() {
    let app = SignedIn::admin().await;
    let account = identify("investment");
    let (entry, transaction) = create_transaction(&app, account, 100).await;
    sqlx::query("UPDATE entries SET excluded = TRUE WHERE id = $1")
        .bind(entry)
        .execute(&*app.db)
        .await
        .expect("excluded");
    let before = trade_count(&app).await;

    let response = app
        .post(
            &create_path(transaction),
            &convert_form(identify("aapl"), "2", "50", "Buy"),
        )
        .await;

    assert_eq!(trade_count(&app).await, before);
    assert_eq!(location(&response), "/transactions");
    assert_eq!(source(&app, entry).await.0, Some(true));
}

/// Sure: test/controllers/transactions_trade_conversion_test.rb: "invalid trade quantities leave the original transaction unchanged"
#[tokio::test]
async fn invalid_trade_quantities_leave_the_original_transaction_unchanged() {
    let app = SignedIn::admin().await;
    let (entry, transaction) = create_transaction(&app, identify("investment"), 100).await;
    let before = trade_count(&app).await;

    let response = app
        .post(
            &create_path(transaction),
            &convert_form(identify("aapl"), "0", "50", "Buy"),
        )
        .await;

    assert_eq!(trade_count(&app).await, before);
    assert_eq!(location(&response), "/transactions");
    assert_ne!(source(&app, entry).await.0, Some(true));
}

/// Sure: test/controllers/transactions_trade_conversion_test.rb: "another family cannot convert the transaction"
#[tokio::test]
async fn another_family_cannot_convert_the_transaction() {
    let mut app = SignedIn::admin().await;
    let (entry, transaction) = create_transaction(&app, identify("investment"), 100).await;
    app.sign_in_as("empty").await;

    let response = app.get(&convert_path(transaction)).await;
    assert_eq!(status(&response), StatusCode::NOT_FOUND);

    let before = trade_count(&app).await;
    app.post(
        &create_path(transaction),
        &convert_form(identify("aapl"), "2", "50", "Buy"),
    )
    .await;
    assert_eq!(trade_count(&app).await, before);
    assert_ne!(source(&app, entry).await.0, Some(true));
}

/// RSure only (no Sure test): the price is inferred from the source amount when only the quantity is
/// given, at four decimal places, and the trade books the amount's sign.
#[tokio::test]
async fn the_price_is_inferred_from_the_amount_when_only_the_quantity_is_given() {
    let app = SignedIn::admin().await;
    let account = identify("investment");
    let (_entry, transaction) = create_transaction(&app, account, 100).await;

    let response = app
        .post(
            &create_path(transaction),
            &convert_form(identify("aapl"), "3", "", "Buy"),
        )
        .await;

    assert_eq!(location(&response), format!("/accounts/{account}"));
    let (trade_amount, qty, price, _, _, _, _) = newest_trade(&app, account).await;
    // The trade amount is the quantity times the rounded price (3 x 33.3333), as Sure books it.
    assert_eq!(trade_amount, Some(Decimal::new(999_999, 4)));
    assert_eq!(qty, Some(Decimal::from(3)));
    assert_eq!(price, Some(Decimal::new(333_333, 4)));
}
