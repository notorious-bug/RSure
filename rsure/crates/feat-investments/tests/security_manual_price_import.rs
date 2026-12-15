//! Port of Sure's test/models/security/manual_price_import_test.rb.
//!
//! Not ported (see the worker report): the two tests that run `Security::Price::Importer` (a
//! provider), the two that stub the security's `with_lock` in Ruby, and the same-named provider
//! import test.

mod common;

use chrono::{Duration, NaiveDate, Utc};
use common::{TradeSpec, cache, create_account, create_holding, fixture_db, insert_trade, price};
use feat_investments::security::manual_price_import::{ImportRow, MAX_ROWS, import};
use feat_investments::security::price::{NewPrice, create as create_price};
use feat_investments::security::{self as sec, NewSecurity};
use kernel::db::Db;
use kernel::test_support::identify;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use uuid::Uuid;

fn today() -> NaiveDate {
    Utc::now().date_naive()
}

fn days_ago(n: i64) -> NaiveDate {
    today() - Duration::days(n)
}

struct Fixture {
    account: Uuid,
    security: Uuid,
    accounts: Vec<Uuid>,
}

fn row(date: NaiveDate, price: &str, currency: &str) -> ImportRow {
    ImportRow::Object {
        date: date.format("%Y-%m-%d").to_string(),
        price: price.to_string(),
        currency: currency.to_string(),
    }
}

async fn setup(db: &Db) -> Fixture {
    let account = identify("investment");
    let security = sec::create(
        db,
        NewSecurity {
            ticker: "MYFUND".into(),
            name: Some("My Fund".into()),
            offline: true,
            ..Default::default()
        },
    )
    .await
    .unwrap()
    .id;
    create_holding(
        db,
        account,
        security,
        days_ago(3),
        Decimal::from(10),
        dec!(20),
        dec!(200),
        "AUD",
        None,
    )
    .await;
    Fixture {
        account,
        security,
        accounts: vec![account],
    }
}

async fn run(
    db: &Db,
    f: &Fixture,
    rows: &[ImportRow],
) -> Result<
    feat_investments::security::manual_price_import::ImportResult,
    feat_investments::security::manual_price_import::ImportError,
> {
    import(db, f.security, rows, &f.accounts, today()).await
}

async fn prices(db: &Db, security: Uuid) -> Vec<(NaiveDate, Decimal, String, bool, bool)> {
    sqlx::query_as(
        "SELECT date, price, currency, provisional, carried_forward FROM security_prices \
         WHERE security_id = $1 ORDER BY date",
    )
    .bind(security)
    .fetch_all(db)
    .await
    .unwrap()
}

async fn price_count(db: &Db, security: Uuid) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM security_prices WHERE security_id = $1")
        .bind(security)
        .fetch_one(db)
        .await
        .unwrap()
}

async fn add_trade(db: &Db, f: &Fixture, date: NaiveDate, qty: i64, currency: &str) -> Uuid {
    insert_trade(
        db,
        f.account,
        f.security,
        TradeSpec {
            name: "Buy",
            date,
            amount: Decimal::from(100),
            qty: Decimal::from(qty),
            price: dec!(20),
            currency,
            label: None,
        },
    )
    .await
    .entry_id
}

/// Sure: test/models/security/manual_price_import_test.rb: "creates closes in the security's currency and reports what it wrote"
#[tokio::test]
async fn creates_closes_in_the_security_s_currency_and_reports_what_it_wrote() {
    let db = fixture_db().await;
    let f = setup(&db).await;

    let result = run(
        &db,
        &f,
        &[
            row(days_ago(2), "21.5", "AUD"),
            row(days_ago(1), "22.25", "AUD"),
        ],
    )
    .await
    .unwrap();

    assert_eq!("AUD", result.currency);
    assert_eq!(2, result.created);
    assert_eq!(0, result.updated);
    assert_eq!(days_ago(2), result.start_date);
    assert_eq!(days_ago(1), result.end_date);
    let stored: Vec<Decimal> = prices(&db, f.security)
        .await
        .into_iter()
        .map(|p| p.1)
        .collect();
    assert_eq!(vec![dec!(21.5), dec!(22.25)], stored);
}

/// Sure: test/models/security/manual_price_import_test.rb: "a resubmitted date replaces the earlier close and clears provisional"
#[tokio::test]
async fn a_resubmitted_date_replaces_the_earlier_close_and_clears_provisional() {
    let db = fixture_db().await;
    let f = setup(&db).await;
    create_price(
        &db,
        NewPrice {
            security_id: f.security,
            date: days_ago(1),
            price: dec!(20),
            currency: "AUD".into(),
            provisional: true,
            carried_forward: false,
        },
    )
    .await
    .unwrap();

    let result = run(&db, &f, &[row(days_ago(1), "23", "AUD")])
        .await
        .unwrap();

    assert_eq!([0, 1], [result.created, result.updated]);
    let stored = prices(&db, f.security).await;
    assert_eq!(dec!(23), stored[0].1);
    assert!(!stored[0].3, "provisional should be cleared");
}

/// Sure: test/models/security/manual_price_import_test.rb: "a close over a carried-forward price counts as a real quote"
#[tokio::test]
async fn a_close_over_a_carried_forward_price_counts_as_a_real_quote() {
    let db = fixture_db().await;
    let f = setup(&db).await;
    create_price(
        &db,
        NewPrice {
            security_id: f.security,
            date: days_ago(1),
            price: dec!(20),
            currency: "AUD".into(),
            provisional: false,
            carried_forward: true,
        },
    )
    .await
    .unwrap();

    run(&db, &f, &[row(days_ago(1), "23", "AUD")])
        .await
        .unwrap();

    assert!(!prices(&db, f.security).await[0].4);
}

/// Sure: test/models/security/manual_price_import_test.rb: "one bad row leaves every row in the batch unwritten"
#[tokio::test]
async fn one_bad_row_leaves_every_row_in_the_batch_unwritten() {
    let db = fixture_db().await;
    let f = setup(&db).await;
    create_price(
        &db,
        NewPrice {
            security_id: f.security,
            date: days_ago(5),
            price: dec!(19),
            currency: "AUD".into(),
            provisional: false,
            carried_forward: false,
        },
    )
    .await
    .unwrap();

    let error = run(
        &db,
        &f,
        &[
            row(days_ago(2), "21", "AUD"),
            row(days_ago(5), "18", "AUD"),
            row(days_ago(1), "-1", "AUD"),
        ],
    )
    .await
    .unwrap_err();

    assert_eq!(
        [(Some(2), "price must be greater than 0".to_string())],
        error
            .errors()
            .iter()
            .map(|e| (e.index, e.message.clone()))
            .collect::<Vec<_>>()[..]
    );
    assert_eq!(
        vec![dec!(19)],
        prices(&db, f.security)
            .await
            .into_iter()
            .map(|p| p.1)
            .collect::<Vec<_>>()
    );
}

/// Sure: test/models/security/manual_price_import_test.rb: "a currency mismatch is reported beside a row that did not parse"
#[tokio::test]
async fn a_currency_mismatch_is_reported_beside_a_row_that_did_not_parse() {
    let db = fixture_db().await;
    let f = setup(&db).await;
    let before = price_count(&db, f.security).await;

    let error = run(
        &db,
        &f,
        &[row(days_ago(2), "0", "AUD"), row(days_ago(1), "20", "NZD")],
    )
    .await
    .unwrap_err();

    assert_eq!(
        vec![
            (Some(0), "price must be greater than 0".to_string()),
            (
                Some(1),
                "currency must be AUD, the currency of your holdings in this security".to_string()
            ),
        ],
        error
            .errors()
            .iter()
            .map(|e| (e.index, e.message.clone()))
            .collect::<Vec<_>>()
    );
    assert_eq!(before, price_count(&db, f.security).await);
}

/// Sure: test/models/security/manual_price_import_test.rb: "rejects each malformed row by its index"
#[tokio::test]
async fn rejects_each_malformed_row_by_its_index() {
    let db = fixture_db().await;
    let f = setup(&db).await;

    let rows = vec![
        row(days_ago(1), "0", "AUD"),
        row(days_ago(1), "1.23456", "AUD"),
        row(today() + Duration::days(1), "5", "AUD"),
        ImportRow::Object {
            date: "06/11/2026".into(),
            price: "5".into(),
            currency: "AUD".into(),
        },
        row(days_ago(2), "abc", "AUD"),
        row(days_ago(3), "5", "ZZZ"),
        ImportRow::Other,
        row(days_ago(4), "5", "AUD"),
        row(days_ago(4), "6", "AUD"),
    ];
    let error = run(&db, &f, &rows).await.unwrap_err();

    assert_eq!(
        vec![
            (Some(0), "price must be greater than 0".to_string()),
            (
                Some(1),
                "price must have at most 4 decimal places".to_string()
            ),
            (Some(2), "date must not be in the future".to_string()),
            (Some(3), "date must be an ISO 8601 date".to_string()),
            (Some(4), "price must be a number".to_string()),
            (Some(5), "currency must be an ISO 4217 code".to_string()),
            (
                Some(6),
                "row must be an object with date, price and currency".to_string()
            ),
            (
                Some(8),
                "date appears more than once in this batch".to_string()
            ),
        ],
        error
            .errors()
            .iter()
            .map(|e| (e.index, e.message.clone()))
            .collect::<Vec<_>>()
    );
}

/// Sure: test/models/security/manual_price_import_test.rb: "a currency other than the security's own is rejected"
#[tokio::test]
async fn a_currency_other_than_the_security_s_own_is_rejected() {
    let db = fixture_db().await;
    let f = setup(&db).await;
    create_price(
        &db,
        NewPrice {
            security_id: f.security,
            date: days_ago(5),
            price: dec!(19),
            currency: "AUD".into(),
            provisional: false,
            carried_forward: false,
        },
    )
    .await
    .unwrap();

    let error = run(&db, &f, &[row(days_ago(1), "20", "USD")])
        .await
        .unwrap_err();

    assert_eq!(
        vec![(
            Some(0),
            "currency must be AUD, the currency of this security's prices".to_string()
        )],
        error
            .errors()
            .iter()
            .map(|e| (e.index, e.message.clone()))
            .collect::<Vec<_>>()
    );
}

/// Sure: test/models/security/manual_price_import_test.rb: "with no prices yet, the currency comes from the caller's trades before holdings"
#[tokio::test]
async fn with_no_prices_yet_the_currency_comes_from_the_caller_s_trades_before_holdings() {
    let db = fixture_db().await;
    let f = setup(&db).await;
    add_trade(&db, &f, days_ago(3), 5, "NZD").await;

    let result = run(&db, &f, &[row(days_ago(1), "20", "NZD")])
        .await
        .unwrap();

    assert_eq!("NZD", result.currency);
}

/// Sure: test/models/security/manual_price_import_test.rb: "trades in more than one currency leave the currency undecidable"
#[tokio::test]
async fn trades_in_more_than_one_currency_leave_the_currency_undecidable() {
    let db = fixture_db().await;
    let f = setup(&db).await;
    for currency in ["NZD", "USD"] {
        add_trade(&db, &f, days_ago(3), 5, currency).await;
    }

    let error = run(&db, &f, &[row(days_ago(1), "20", "NZD")])
        .await
        .unwrap_err();

    assert_eq!(
        vec![(None, "this security's trades are in more than one currency (NZD, USD); none can be chosen for its prices".to_string())],
        error.errors().iter().map(|e| (e.index, e.message.clone())).collect::<Vec<_>>()
    );
}

/// Sure: test/models/security/manual_price_import_test.rb: "a security priced in several currencies accepts only those"
#[tokio::test]
async fn a_security_priced_in_several_currencies_accepts_only_those() {
    let db = fixture_db().await;
    let f = setup(&db).await;
    for (amount, currency) in [(dec!(19), "AUD"), (dec!(12), "USD")] {
        create_price(
            &db,
            NewPrice {
                security_id: f.security,
                date: days_ago(5),
                price: amount,
                currency: currency.into(),
                provisional: false,
                carried_forward: false,
            },
        )
        .await
        .unwrap();
    }

    assert_eq!(
        "USD",
        run(&db, &f, &[row(days_ago(1), "13", "USD")])
            .await
            .unwrap()
            .currency
    );
    let error = run(&db, &f, &[row(days_ago(1), "13", "EUR")])
        .await
        .unwrap_err();
    assert_eq!(
        "currency must be AUD or USD, the currencies of this security's prices",
        error.errors()[0].message
    );
}

/// Sure: test/models/security/manual_price_import_test.rb: "one batch carries one currency"
#[tokio::test]
async fn one_batch_carries_one_currency() {
    let db = fixture_db().await;
    let f = setup(&db).await;
    for (amount, currency) in [(dec!(19), "AUD"), (dec!(12), "USD")] {
        create_price(
            &db,
            NewPrice {
                security_id: f.security,
                date: days_ago(5),
                price: amount,
                currency: currency.into(),
                provisional: false,
                carried_forward: false,
            },
        )
        .await
        .unwrap();
    }

    let error = run(
        &db,
        &f,
        &[row(days_ago(2), "13", "USD"), row(days_ago(1), "20", "AUD")],
    )
    .await
    .unwrap_err();

    assert_eq!(
        vec![(
            Some(1),
            "every row in one request must use the same currency".to_string()
        )],
        error
            .errors()
            .iter()
            .map(|e| (e.index, e.message.clone()))
            .collect::<Vec<_>>()
    );
}

/// Sure: test/models/security/manual_price_import_test.rb: "an offline security a provider tracks is refused"
#[tokio::test]
async fn an_offline_security_a_provider_tracks_is_refused() {
    let db = fixture_db().await;
    let f = setup(&db).await;

    for (offline_reason, price_provider) in [
        (Some("health_check_failed"), None),
        (Some("provider_disabled"), None),
        (Some("resolution_pending"), None),
        (None, Some("twelve_data")),
    ] {
        sqlx::query("UPDATE securities SET offline_reason = $2, price_provider = $3 WHERE id = $1")
            .bind(f.security)
            .bind(offline_reason)
            .bind(price_provider)
            .execute(&*db)
            .await
            .unwrap();

        let error = run(&db, &f, &[row(days_ago(1), "20", "AUD")])
            .await
            .unwrap_err();

        assert_eq!(
            vec![(
                None,
                "prices can only be imported for a security no provider tracks".to_string()
            )],
            error
                .errors()
                .iter()
                .map(|e| (e.index, e.message.clone()))
                .collect::<Vec<_>>()
        );
    }
    assert_eq!(0, price_count(&db, f.security).await);
}

/// Sure: test/models/security/manual_price_import_test.rb: "an online security is refused"
#[tokio::test]
async fn an_online_security_is_refused() {
    let db = fixture_db().await;
    let f = setup(&db).await;
    sqlx::query("UPDATE securities SET offline = false WHERE id = $1")
        .bind(f.security)
        .execute(&*db)
        .await
        .unwrap();

    let error = run(&db, &f, &[row(days_ago(1), "20", "AUD")])
        .await
        .unwrap_err();

    assert_eq!(
        vec![(
            None,
            "prices can only be imported for a security no provider tracks".to_string()
        )],
        error
            .errors()
            .iter()
            .map(|e| (e.index, e.message.clone()))
            .collect::<Vec<_>>()
    );
    assert_eq!(0, price_count(&db, f.security).await);
}

/// Sure: test/models/security/manual_price_import_test.rb: "a cash position's security is refused although it is offline"
#[tokio::test]
async fn a_cash_position_s_security_is_refused_although_it_is_offline() {
    let db = fixture_db().await;
    let f = setup(&db).await;
    let cash = sec::cash_for(&db, f.account, "USD", None).await.unwrap();
    assert!(cash.offline);

    let error = import(
        &db,
        cash.id,
        &[row(days_ago(1), "1000", "USD")],
        &f.accounts,
        today(),
    )
    .await
    .unwrap_err();

    assert_eq!(
        vec![(
            None,
            "prices cannot be imported for a cash position".to_string()
        )],
        error
            .errors()
            .iter()
            .map(|e| (e.index, e.message.clone()))
            .collect::<Vec<_>>()
    );
    assert_eq!(0, price_count(&db, cash.id).await);
}

/// Sure: test/models/security/manual_price_import_test.rb: "holdings in more than one currency leave the currency undecidable"
#[tokio::test]
async fn holdings_in_more_than_one_currency_leave_the_currency_undecidable() {
    let db = fixture_db().await;
    let f = setup(&db).await;
    let family: Uuid = sqlx::query_scalar("SELECT family_id FROM accounts WHERE id = $1")
        .bind(f.account)
        .fetch_one(&*db)
        .await
        .unwrap();
    let other = create_account(&db, family, "USD broker", "USD", 1).await;
    create_holding(
        &db,
        other,
        f.security,
        days_ago(3),
        Decimal::ONE,
        dec!(20),
        dec!(20),
        "USD",
        None,
    )
    .await;

    let error = import(
        &db,
        f.security,
        &[row(days_ago(1), "20", "AUD")],
        &[f.account, other],
        today(),
    )
    .await
    .unwrap_err();

    assert_eq!(
        vec![(None, "this security's holdings are in more than one currency (AUD, USD); none can be chosen for its prices".to_string())],
        error.errors().iter().map(|e| (e.index, e.message.clone())).collect::<Vec<_>>()
    );
}

/// Sure: test/models/security/manual_price_import_test.rb: "a trade with no currency does not count as a second currency"
#[tokio::test]
async fn a_trade_with_no_currency_does_not_count_as_a_second_currency() {
    let db = fixture_db().await;
    let f = setup(&db).await;
    add_trade(&db, &f, days_ago(3), 5, "AUD").await;
    let last = add_trade(&db, &f, days_ago(4), 5, "AUD").await;
    sqlx::query("UPDATE trades SET currency = NULL WHERE id = (SELECT entryable_id FROM entries WHERE id = $1)")
        .bind(last)
        .execute(&*db)
        .await
        .unwrap();

    assert_eq!(
        "AUD",
        run(&db, &f, &[row(days_ago(1), "20", "AUD")])
            .await
            .unwrap()
            .currency
    );
}

/// Sure: test/models/security/manual_price_import_test.rb: "a position with no recorded currency is refused with a reason"
#[tokio::test]
async fn a_position_with_no_recorded_currency_is_refused_with_a_reason() {
    let db = fixture_db().await;
    let f = setup(&db).await;
    sqlx::query("DELETE FROM holdings WHERE account_id = $1 AND security_id = $2")
        .bind(f.account)
        .bind(f.security)
        .execute(&*db)
        .await
        .unwrap();
    let entry = add_trade(&db, &f, days_ago(3), 5, "AUD").await;
    sqlx::query("UPDATE trades SET currency = NULL WHERE id = (SELECT entryable_id FROM entries WHERE id = $1)")
        .bind(entry)
        .execute(&*db)
        .await
        .unwrap();

    let error = run(&db, &f, &[row(days_ago(1), "20", "AUD")])
        .await
        .unwrap_err();

    assert_eq!(
        vec![(None, "no trade or holding of this security records a currency, so none can be chosen for its prices".to_string())],
        error.errors().iter().map(|e| (e.index, e.message.clone())).collect::<Vec<_>>()
    );
    assert_eq!(0, price_count(&db, f.security).await);
}

/// Sure: test/models/security/manual_price_import_test.rb: "only calendar dates are accepted"
#[tokio::test]
async fn only_calendar_dates_are_accepted() {
    let db = fixture_db().await;
    let f = setup(&db).await;
    let with_date = |date: &str| ImportRow::Object {
        date: date.into(),
        price: "5".into(),
        currency: "AUD".into(),
    };

    let error = run(
        &db,
        &f,
        &[
            with_date("2026-001"),
            with_date("20260101"),
            with_date("2026-W01-1"),
        ],
    )
    .await
    .unwrap_err();

    assert_eq!(
        vec![Some(0), Some(1), Some(2)],
        error.errors().iter().map(|e| e.index).collect::<Vec<_>>()
    );
    assert!(
        error
            .errors()
            .iter()
            .all(|e| e.message == "date must be an ISO 8601 date")
    );
}

/// Sure: test/models/security/manual_price_import_test.rb: "an empty batch and one over the limit are refused"
#[tokio::test]
async fn an_empty_batch_and_one_over_the_limit_are_refused() {
    let db = fixture_db().await;
    let f = setup(&db).await;

    assert!(run(&db, &f, &[]).await.is_err());

    let too_many: Vec<ImportRow> = (1..=(MAX_ROWS as i64 + 1))
        .map(|i| row(today() - Duration::days(i), "1", "AUD"))
        .collect();
    let error = run(&db, &f, &too_many).await.unwrap_err();
    assert_eq!(
        format!("a request can carry at most {MAX_ROWS} prices"),
        error.errors()[0].message
    );
}

/// Sure: test/models/security/manual_price_import_test.rb: "an imported close is what the holding is valued at, not the trade price"
#[tokio::test]
async fn an_imported_close_is_what_the_holding_is_valued_at_not_the_trade_price() {
    let db = fixture_db().await;
    let f = setup(&db).await;
    let date = days_ago(1);
    insert_trade(
        &db,
        f.account,
        f.security,
        TradeSpec {
            name: "Buy",
            date,
            amount: dec!(200),
            qty: dec!(10),
            price: dec!(20),
            currency: "USD",
            label: None,
        },
    )
    .await;
    sqlx::query("DELETE FROM holdings WHERE security_id = $1")
        .bind(f.security)
        .execute(&*db)
        .await
        .unwrap();

    let before = price(&cache(&db, f.account, false).await, f.security, date).unwrap();
    run(
        &db,
        &f,
        &[ImportRow::Object {
            date: date.format("%Y-%m-%d").to_string(),
            price: "31".into(),
            currency: "USD".into(),
        }],
    )
    .await
    .unwrap();
    let after = price(&cache(&db, f.account, false).await, f.security, date).unwrap();

    assert_eq!(dec!(20), before.price);
    assert_eq!(dec!(31), after.price);
}
