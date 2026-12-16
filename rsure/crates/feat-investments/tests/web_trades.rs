//! Port of `test/controllers/trades_controller_test.rb` (WS-24). Each test names the Sure test it
//! follows. Sure tests that need features RSure does not serve yet are left out; the report lists
//! them with the reason.

mod trade_web_support;

use axum::http::StatusCode;
use kernel::test_support::identify;
use trade_web_support::{
    SignedIn, body, count, flash_notice, form, has_text, location, status, sync_requests, texts,
};

/// Row counts the trade tests compare before and after a request (`assert_difference`).
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
struct Counts {
    entries: i64,
    trades: i64,
    securities: i64,
    transactions: i64,
}

async fn counts(app: &SignedIn) -> Counts {
    Counts {
        entries: count_rows(app, "entries").await,
        trades: count_rows(app, "trades").await,
        securities: count_rows(app, "securities").await,
        transactions: count_rows(app, "transactions").await,
    }
}

async fn count_rows(app: &SignedIn, table: &'static str) -> i64 {
    let sql = match table {
        "entries" => "SELECT count(*) FROM entries",
        "trades" => "SELECT count(*) FROM trades",
        "securities" => "SELECT count(*) FROM securities",
        _ => "SELECT count(*) FROM transactions",
    };
    sqlx::query_scalar(sql)
        .fetch_one(&*app.db)
        .await
        .expect("rows counted")
}

fn today() -> String {
    kernel::period::today_in("UTC").to_string()
}

/// The newest entry of an account, with its trade, as (amount, trade fee, trade quantity, name).
async fn newest_trade(
    app: &SignedIn,
    account: uuid::Uuid,
) -> (
    rust_decimal::Decimal,
    rust_decimal::Decimal,
    rust_decimal::Decimal,
    String,
) {
    sqlx::query_as(
        "SELECT e.amount, t.fee, t.qty, e.name FROM entries e JOIN trades t ON t.id = e.entryable_id \
         WHERE e.account_id = $1 ORDER BY e.created_at DESC LIMIT 1",
    )
    .bind(account)
    .fetch_one(&*app.db)
    .await
    .expect("created trade")
}

/// Sure: test/controllers/trades_controller_test.rb: "the header calls a labelled trade what it is, not a buy or a sell"
#[tokio::test]
async fn the_header_calls_a_labelled_trade_what_it_is_not_a_buy_or_a_sell() {
    let app = SignedIn::admin().await;
    sqlx::query("UPDATE trades SET investment_activity_label = 'Transfer' WHERE id = $1")
        .bind(identify("one"))
        .execute(&*app.db)
        .await
        .expect("label set");

    let response = app.get(&format!("/trades/{}", identify("trade"))).await;
    let html = body(response).await;

    assert!(has_text(&html, "span.text-secondary.text-sm", "Transfer"));
    assert!(
        !texts(&html, "span.text-secondary.text-sm")
            .iter()
            .any(|text| text == "Buy")
    );
}

/// Sure: test/controllers/trades_controller_test.rb: "an unlabelled trade still reads from the amount"
#[tokio::test]
async fn an_unlabelled_trade_still_reads_from_the_amount() {
    let app = SignedIn::admin().await;
    sqlx::query("UPDATE trades SET investment_activity_label = NULL WHERE id = $1")
        .bind(identify("one"))
        .execute(&*app.db)
        .await
        .expect("label cleared");

    let response = app.get(&format!("/trades/{}", identify("trade"))).await;

    assert_eq!(status(&response), StatusCode::OK);
    let html = body(response).await;
    // The fixture entry's amount is positive, so the header reads "Buy".
    assert!(has_text(&html, "span.text-secondary.text-sm", "Buy"));
}

/// Sure: test/controllers/trades_controller_test.rb: "an unknown label falls back rather than rendering nothing"
#[tokio::test]
async fn an_unknown_label_falls_back_rather_than_rendering_nothing() {
    let app = SignedIn::admin().await;
    sqlx::query("UPDATE trades SET investment_activity_label = 'Sweep In' WHERE id = $1")
        .bind(identify("one"))
        .execute(&*app.db)
        .await
        .expect("label set");
    // Sure: I18n.backend.store_translations(:en, trades: { header: { sweep_in: nil } })
    kernel::i18n::store_translations("en:\n  trades:\n    header:\n      sweep_in: ~\n")
        .expect("translation stored");

    let response = app.get(&format!("/trades/{}", identify("trade"))).await;

    assert_eq!(status(&response), StatusCode::OK);
    let html = body(response).await;
    assert!(has_text(&html, "span.text-secondary.text-sm", "Buy"));
}

/// Sure: test/controllers/trades_controller_test.rb: "updates trade entry"
#[tokio::test]
async fn updates_trade_entry() {
    let app = SignedIn::admin().await;
    let entry = identify("trade");
    let account = identify("investment");
    let before = counts(&app).await;

    let response = app
        .patch(
            &format!("/trades/{entry}"),
            &form(&[
                ("entry[currency]", "USD"),
                (
                    "entry[entryable_attributes][id]",
                    &identify("one").to_string(),
                ),
                ("entry[entryable_attributes][qty]", "20"),
                ("entry[entryable_attributes][price]", "20"),
            ]),
        )
        .await;

    assert_eq!(counts(&app).await, before);
    assert!(sync_requests(&app.db, account).await > 0);
    let (qty, price): (rust_decimal::Decimal, rust_decimal::Decimal) =
        sqlx::query_as("SELECT qty, price FROM trades WHERE id = $1")
            .bind(identify("one"))
            .fetch_one(&*app.db)
            .await
            .expect("trade row");
    assert_eq!(qty, rust_decimal::Decimal::from(20));
    assert_eq!(price, rust_decimal::Decimal::from(20));
    let currency: String = sqlx::query_scalar("SELECT currency FROM entries WHERE id = $1")
        .bind(entry)
        .fetch_one(&*app.db)
        .await
        .expect("entry row");
    assert_eq!(currency, "USD");
    assert_eq!(location(&response), format!("/accounts/{account}"));
}

/// Sure: test/controllers/trades_controller_test.rb: "creates trade buy entry with fee"
#[tokio::test]
async fn creates_trade_buy_entry_with_fee() {
    let app = SignedIn::admin().await;
    let account = identify("investment");
    let before = counts(&app).await;

    let response = app
        .post(
            &format!("/trades?account_id={account}"),
            &form(&[
                ("model[type]", "buy"),
                ("model[date]", &today()),
                ("model[ticker]", "NVDA (NASDAQ)"),
                ("model[qty]", "10"),
                ("model[price]", "20"),
                ("model[fee]", "9.95"),
                ("model[currency]", "USD"),
            ]),
        )
        .await;

    let after = counts(&app).await;
    assert_eq!(after.entries, before.entries + 1);
    assert_eq!(after.trades, before.trades + 1);
    let (amount, fee, _, _) = newest_trade(&app, account).await;
    assert_eq!(amount, "209.95".parse().expect("decimal"));
    assert_eq!(fee, "9.95".parse().expect("decimal"));
    assert_eq!(location(&response), format!("/accounts/{account}"));
}

/// Sure: test/controllers/trades_controller_test.rb: "creates trade sell entry with fee"
#[tokio::test]
async fn creates_trade_sell_entry_with_fee() {
    let app = SignedIn::admin().await;
    let account = identify("investment");
    let before = counts(&app).await;

    let response = app
        .post(
            &format!("/trades?account_id={account}"),
            &form(&[
                ("model[type]", "sell"),
                ("model[date]", &today()),
                ("model[ticker]", "AAPL (NYSE)"),
                ("model[qty]", "10"),
                ("model[price]", "20"),
                ("model[fee]", "9.95"),
                ("model[currency]", "USD"),
            ]),
        )
        .await;

    let after = counts(&app).await;
    assert_eq!(after.entries, before.entries + 1);
    assert_eq!(after.trades, before.trades + 1);
    // sell: signed_amount = -10 * 20 + 9.95 = -190.05
    let (amount, fee, _, _) = newest_trade(&app, account).await;
    assert_eq!(amount, "-190.05".parse().expect("decimal"));
    assert_eq!(fee, "9.95".parse().expect("decimal"));
    assert_eq!(location(&response), format!("/accounts/{account}"));
}

/// Sure: test/controllers/trades_controller_test.rb: "creates trade buy entry without fee defaults to zero"
#[tokio::test]
async fn creates_trade_buy_entry_without_fee_defaults_to_zero() {
    let app = SignedIn::admin().await;
    let account = identify("investment");

    app.post(
        &format!("/trades?account_id={account}"),
        &form(&[
            ("model[type]", "buy"),
            ("model[date]", &today()),
            ("model[ticker]", "NVDA (NASDAQ)"),
            ("model[qty]", "10"),
            ("model[price]", "20"),
            ("model[currency]", "USD"),
        ]),
    )
    .await;

    let (amount, fee, _, _) = newest_trade(&app, account).await;
    assert_eq!(amount, rust_decimal::Decimal::from(200));
    assert_eq!(fee, rust_decimal::Decimal::ZERO);
}

/// Sure: test/controllers/trades_controller_test.rb: "update includes fee in amount"
#[tokio::test]
async fn update_includes_fee_in_amount() {
    let app = SignedIn::admin().await;
    let entry = identify("trade");

    app.patch(
        &format!("/trades/{entry}"),
        &form(&[
            ("entry[currency]", "USD"),
            ("entry[nature]", "outflow"),
            (
                "entry[entryable_attributes][id]",
                &identify("one").to_string(),
            ),
            ("entry[entryable_attributes][qty]", "10"),
            ("entry[entryable_attributes][price]", "20"),
            ("entry[entryable_attributes][fee]", "9.95"),
        ]),
    )
    .await;

    let (amount, fee): (rust_decimal::Decimal, rust_decimal::Decimal) = sqlx::query_as(
        "SELECT e.amount, t.fee FROM entries e JOIN trades t ON t.id = e.entryable_id WHERE e.id = $1",
    )
    .bind(entry)
    .fetch_one(&*app.db)
    .await
    .expect("trade row");
    assert_eq!(amount, "209.95".parse().expect("decimal"));
    assert_eq!(fee, "9.95".parse().expect("decimal"));
}

/// Sure: test/controllers/trades_controller_test.rb: "creates trade buy entry"
#[tokio::test]
async fn creates_trade_buy_entry() {
    let app = SignedIn::admin().await;
    let account = identify("investment");
    let before = counts(&app).await;

    let response = app
        .post(
            &format!("/trades?account_id={account}"),
            &form(&[
                ("model[type]", "buy"),
                ("model[date]", &today()),
                ("model[ticker]", "NVDA (NASDAQ)"),
                ("model[qty]", "10"),
                ("model[price]", "10"),
                ("model[currency]", "USD"),
            ]),
        )
        .await;

    let after = counts(&app).await;
    assert_eq!(after.entries, before.entries + 1);
    assert_eq!(after.trades, before.trades + 1);
    assert_eq!(after.securities, before.securities + 1);
    let (amount, _, qty, _) = newest_trade(&app, account).await;
    assert!(amount.is_sign_positive());
    assert!(qty.is_sign_positive());
    assert_eq!(flash_notice(&response).as_deref(), Some("Entry created"));
    assert!(sync_requests(&app.db, account).await > 0);
    assert_eq!(location(&response), format!("/accounts/{account}"));
}

/// Sure: test/controllers/trades_controller_test.rb: "creates trade sell entry"
#[tokio::test]
async fn creates_trade_sell_entry() {
    let app = SignedIn::admin().await;
    let account = identify("investment");
    let before = counts(&app).await;

    let response = app
        .post(
            &format!("/trades?account_id={account}"),
            &form(&[
                ("model[type]", "sell"),
                ("model[ticker]", "AAPL (NYSE)"),
                ("model[date]", &today()),
                ("model[currency]", "USD"),
                ("model[qty]", "10"),
                ("model[price]", "10"),
            ]),
        )
        .await;

    let after = counts(&app).await;
    assert_eq!(after.entries, before.entries + 1);
    assert_eq!(after.trades, before.trades + 1);
    let (amount, _, qty, _) = newest_trade(&app, account).await;
    assert!(amount.is_sign_negative());
    assert!(qty.is_sign_negative());
    assert_eq!(flash_notice(&response).as_deref(), Some("Entry created"));
    assert!(sync_requests(&app.db, account).await > 0);
    assert_eq!(location(&response), format!("/accounts/{account}"));
}

/// Sure: test/controllers/trades_controller_test.rb: "creating dividend without security returns error"
#[tokio::test]
async fn creating_dividend_without_security_returns_error() {
    let app = SignedIn::admin().await;
    let account = identify("investment");
    let before = counts(&app).await;

    let response = app
        .post(
            &format!("/trades?account_id={account}"),
            &form(&[
                ("model[type]", "dividend"),
                ("model[date]", &today()),
                ("model[amount]", "25"),
                ("model[currency]", "USD"),
            ]),
        )
        .await;

    assert_eq!(counts(&app).await, before);
    assert_eq!(status(&response), StatusCode::UNPROCESSABLE_ENTITY);
}

/// Sure: test/controllers/trades_controller_test.rb: "creates dividend entry as trade with required security"
#[tokio::test]
async fn creates_dividend_entry_as_trade_with_required_security() {
    let app = SignedIn::admin().await;
    let account = identify("investment");
    let before = counts(&app).await;

    let response = app
        .post(
            &format!("/trades?account_id={account}"),
            &form(&[
                ("model[type]", "dividend"),
                ("model[date]", &today()),
                ("model[amount]", "25"),
                ("model[currency]", "USD"),
                ("model[ticker]", "AAPL|XNAS"),
            ]),
        )
        .await;

    let after = counts(&app).await;
    assert_eq!(after.entries, before.entries + 1);
    assert_eq!(after.trades, before.trades + 1);
    let (amount, _, qty, name) = newest_trade(&app, account).await;
    assert!(amount.is_sign_negative());
    assert_eq!(qty, rust_decimal::Decimal::ZERO);
    assert_eq!(name, "Dividend: AAPL");
    assert_eq!(location(&response), format!("/accounts/{account}"));
    let label: Option<String> = sqlx::query_scalar(
        "SELECT t.investment_activity_label FROM trades t JOIN entries e ON e.entryable_id = t.id \
         WHERE e.account_id = $1 ORDER BY e.created_at DESC LIMIT 1",
    )
    .bind(account)
    .fetch_one(&*app.db)
    .await
    .expect("created dividend");
    assert_eq!(label.as_deref(), Some("Dividend"));
}

/// Sure: test/controllers/trades_controller_test.rb: "creates interest entry as trade with synthetic cash security when no ticker given"
#[tokio::test]
async fn creates_interest_entry_as_trade_with_synthetic_cash_security_when_no_ticker_given() {
    let app = SignedIn::admin().await;
    let account = identify("investment");
    let before = counts(&app).await;

    let response = app
        .post(
            &format!("/trades?account_id={account}"),
            &form(&[
                ("model[type]", "interest"),
                ("model[date]", &today()),
                ("model[amount]", "10"),
                ("model[currency]", "USD"),
            ]),
        )
        .await;

    let after = counts(&app).await;
    assert_eq!(after.entries, before.entries + 1);
    assert_eq!(after.trades, before.trades + 1);
    let (amount, _, _, name) = newest_trade(&app, account).await;
    assert!(amount.is_sign_negative());
    assert_eq!(name, "Interest");
    let kind: String = sqlx::query_scalar(
        "SELECT s.kind FROM securities s JOIN trades t ON t.security_id = s.id \
         JOIN entries e ON e.entryable_id = t.id WHERE e.account_id = $1 ORDER BY e.created_at DESC LIMIT 1",
    )
    .bind(account)
    .fetch_one(&*app.db)
    .await
    .expect("security");
    assert_eq!(kind, "cash");
    assert_eq!(location(&response), format!("/accounts/{account}"));
}

/// Sure: test/controllers/trades_controller_test.rb: "creates interest entry as trade with security when ticker given"
#[tokio::test]
async fn creates_interest_entry_as_trade_with_security_when_ticker_given() {
    let app = SignedIn::admin().await;
    let account = identify("investment");
    let before = counts(&app).await;

    let response = app
        .post(
            &format!("/trades?account_id={account}"),
            &form(&[
                ("model[type]", "interest"),
                ("model[date]", &today()),
                ("model[amount]", "10"),
                ("model[currency]", "USD"),
                ("model[ticker]", "AAPL|XNAS"),
            ]),
        )
        .await;

    let after = counts(&app).await;
    assert_eq!(after.entries, before.entries + 1);
    assert_eq!(after.trades, before.trades + 1);
    let (amount, _, _, name) = newest_trade(&app, account).await;
    assert!(amount.is_sign_negative());
    assert_eq!(name, "Interest: AAPL");
    let ticker: String = sqlx::query_scalar(
        "SELECT s.ticker FROM securities s JOIN trades t ON t.security_id = s.id \
         JOIN entries e ON e.entryable_id = t.id WHERE e.account_id = $1 ORDER BY e.created_at DESC LIMIT 1",
    )
    .bind(account)
    .fetch_one(&*app.db)
    .await
    .expect("security");
    assert_eq!(ticker, "AAPL");
    assert_eq!(location(&response), format!("/accounts/{account}"));
}

/// Sure: test/controllers/trades_controller_test.rb: "deposit and withdrawal has optional transfer account"
#[tokio::test]
async fn deposit_and_withdrawal_has_optional_transfer_account() {
    let app = SignedIn::admin().await;
    let account = identify("investment");
    let before = counts(&app).await;

    let response = app
        .post(
            &format!("/trades?account_id={account}"),
            &form(&[
                ("model[type]", "withdrawal"),
                ("model[date]", &today()),
                ("model[amount]", "10"),
                ("model[currency]", "USD"),
            ]),
        )
        .await;

    let after = counts(&app).await;
    assert_eq!(after.entries, before.entries + 1);
    assert_eq!(after.transactions, before.transactions + 1);
    assert_eq!(after.trades, before.trades);
    let amount: rust_decimal::Decimal = sqlx::query_scalar(
        "SELECT amount FROM entries WHERE account_id = $1 ORDER BY created_at DESC LIMIT 1",
    )
    .bind(account)
    .fetch_one(&*app.db)
    .await
    .expect("created withdrawal");
    assert!(amount.is_sign_positive());
    assert_eq!(location(&response), format!("/accounts/{account}"));
}

/// Sure: test/controllers/trades_controller_test.rb: "unlock clears protection flags on user-modified entry"
#[tokio::test]
async fn unlock_clears_protection_flags_on_user_modified_entry() {
    let app = SignedIn::admin().await;
    let entry = identify("trade");
    let trade = identify("one");
    sqlx::query("UPDATE entries SET user_modified = TRUE, locked_attributes = '{\"name\": \"2024-01-01T00:00:00\"}' WHERE id = $1")
        .bind(entry)
        .execute(&*app.db)
        .await
        .expect("entry locked");
    sqlx::query(
        "UPDATE trades SET locked_attributes = '{\"qty\": \"2024-01-01T00:00:00\"}' WHERE id = $1",
    )
    .bind(trade)
    .execute(&*app.db)
    .await
    .expect("trade locked");

    let response = app.post(&format!("/trades/{trade}/unlock"), "").await;

    assert_eq!(
        location(&response),
        format!("/accounts/{}", identify("investment"))
    );
    assert_eq!(
        flash_notice(&response).as_deref(),
        Some("Entry unlocked. It may be updated on next sync.")
    );
    let (user_modified, locks): (bool, serde_json::Value) =
        sqlx::query_as("SELECT user_modified, locked_attributes FROM entries WHERE id = $1")
            .bind(entry)
            .fetch_one(&*app.db)
            .await
            .expect("entry row");
    assert!(!user_modified);
    assert_eq!(locks, serde_json::json!({}));
    let trade_locks: serde_json::Value =
        sqlx::query_scalar("SELECT locked_attributes FROM trades WHERE id = $1")
            .bind(trade)
            .fetch_one(&*app.db)
            .await
            .expect("trade row");
    assert_eq!(trade_locks, serde_json::json!({}));
}

/// Sure: test/controllers/trades_controller_test.rb: "unlock clears import_locked flag"
#[tokio::test]
async fn unlock_clears_import_locked_flag() {
    let app = SignedIn::admin().await;
    let entry = identify("trade");
    sqlx::query("UPDATE entries SET import_locked = TRUE WHERE id = $1")
        .bind(entry)
        .execute(&*app.db)
        .await
        .expect("entry locked");

    let response = app
        .post(&format!("/trades/{}/unlock", identify("one")), "")
        .await;

    assert_eq!(
        location(&response),
        format!("/accounts/{}", identify("investment"))
    );
    let import_locked: bool = sqlx::query_scalar("SELECT import_locked FROM entries WHERE id = $1")
        .bind(entry)
        .fetch_one(&*app.db)
        .await
        .expect("entry row");
    assert!(!import_locked);
}

/// Sure: test/controllers/trades_controller_test.rb: "update locks saved attributes"
#[tokio::test]
async fn update_locks_saved_attributes() {
    let app = SignedIn::admin().await;
    let entry = identify("trade");

    app.patch(
        &format!("/trades/{entry}"),
        &form(&[
            ("entry[currency]", "USD"),
            (
                "entry[entryable_attributes][id]",
                &identify("one").to_string(),
            ),
            ("entry[entryable_attributes][qty]", "50"),
            ("entry[entryable_attributes][price]", "25"),
        ]),
    )
    .await;

    let user_modified: bool = sqlx::query_scalar("SELECT user_modified FROM entries WHERE id = $1")
        .bind(entry)
        .fetch_one(&*app.db)
        .await
        .expect("entry row");
    assert!(user_modified);
    let trade_locks: serde_json::Value =
        sqlx::query_scalar("SELECT locked_attributes FROM trades WHERE id = $1")
            .bind(identify("one"))
            .fetch_one(&*app.db)
            .await
            .expect("trade row");
    assert!(trade_locks.get("qty").is_some());
    assert!(trade_locks.get("price").is_some());
}

/// Sure: test/controllers/trades_controller_test.rb: "a buy form submits one currency, the price's, which the fee follows"
#[tokio::test]
async fn a_buy_form_submits_one_currency_the_prices_which_the_fee_follows() {
    let app = SignedIn::admin().await;

    let response = app
        .get(&format!(
            "/trades/new?account_id={}&type=buy",
            identify("investment")
        ))
        .await;

    assert_eq!(status(&response), StatusCode::OK);
    let html = body(response).await;
    assert_eq!(count(&html, "select[name='model[currency]']"), 1);
    assert!(
        count(
            &html,
            "[data-money-field-currency-source-value] input[name='model[fee]']"
        ) >= 1
    );
}

/// Sure: test/controllers/trades_controller_test.rb: "the transfer account picker only offers accounts the member may write to"
///
/// The member half of Sure's test (the accounts a member may write to) is dropped: RSure is
/// single-user, so the picker offers every family account. The account exclusions are kept.
#[tokio::test]
#[ignore = "the new trade form has no transfer account picker yet; it is a hidden input in Sure's withdrawal form"]
async fn the_transfer_account_picker_only_offers_accounts_the_member_may_write_to() {
    let app = SignedIn::admin().await;

    let response = app
        .get(&format!(
            "/trades/new?account_id={}&type=withdrawal",
            identify("investment")
        ))
        .await;

    assert_eq!(status(&response), StatusCode::OK);
    let html = body(response).await;
    assert!(
        count(
            &html,
            "input[type=hidden][name='model[transfer_account_id]']"
        ) >= 1
    );
    assert!(
        count(
            &html,
            &format!("[role=option][data-value='{}']", identify("depository"))
        ) >= 1
    );
    assert_eq!(
        count(
            &html,
            &format!("[role=option][data-value='{}']", identify("credit_card"))
        ),
        0
    );
    assert_eq!(
        count(
            &html,
            &format!("[role=option][data-value='{}']", identify("connected"))
        ),
        0
    );
}
