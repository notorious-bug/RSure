//! Ported from `test/models/ibkr_account/holdings_processor_test.rb`.

mod common;
#[path = "common/holdings_helpers.rs"]
mod holdings_helpers;

use common::{fixture_db, now};
use feat_ibkr::holdings_processor::process;
use feat_ibkr::models::IbkrAccount;
use holdings_helpers::{
    Statement, crypto_position, holdings_by_ticker, holdings_count, ibkr_item_id, insert_security,
    investment_account, link, merged, metal_position, security_by_ticker, security_count,
    stock_position, write_statement,
};
use kernel::db::Db;
use kernel::models::Account;
use kernel::test_support::identify;
use rust_decimal_macros::dec;
use serde_json::{Value, json};

/// `setup`: an empty family's USD brokerage account, linked to an IBKR account reported on
/// 2026-05-08.
async fn setup(db: &Db, positions: Value) -> (IbkrAccount, Account) {
    let family = identify("empty");
    let account = investment_account(db, family, "USD").await;
    let item = ibkr_item_id(db, family).await;
    let ibkr = write_statement(
        db,
        item,
        Statement {
            ibkr_account_id: "U1234567",
            currency: "USD",
            report_date: Some(chrono::NaiveDate::from_ymd_opt(2026, 5, 8).expect("date")),
            current_balance: None,
            cash_balance: None,
            positions,
        },
    )
    .await;
    link(db, &ibkr, &account).await;
    (ibkr, account)
}

async fn run(db: &Db, ibkr: &IbkrAccount, account: &Account) {
    process(db, ibkr, account, now())
        .await
        .expect("holdings processed");
}

#[tokio::test]
async fn imports_crypto_and_commodity_positions_alongside_stocks() {
    let db = fixture_db().await;
    let (ibkr, account) = setup(
        &db,
        json!([stock_position(), crypto_position(), metal_position()]),
    )
    .await;

    run(&db, &ibkr, &account).await;

    let by_ticker = holdings_by_ticker(&db, account.id).await;
    let tickers: Vec<&str> = by_ticker.keys().map(String::as_str).collect();
    assert_eq!(vec!["AAPL", "CMDTY:USGOLD", "CRYPTO:BTC"], tickers);

    let bitcoin = &by_ticker["CRYPTO:BTC"];
    assert_eq!(dec!(0.5), bitcoin.qty);
    assert_eq!(dec!(60000), bitcoin.price);
    assert_eq!(dec!(30000), bitcoin.amount);

    let gold = &by_ticker["CMDTY:USGOLD"];
    assert_eq!(dec!(2), gold.qty);
    assert_eq!(dec!(4000), gold.amount);
}

// The crypto namespace is quotable, so the row stays eligible for the price history every other
// integration sharing it expects. A spot metal is quoted by nobody, and offline keeps the daily
// fetch off it.
#[tokio::test]
async fn crypto_is_bound_to_the_crypto_price_provider_and_a_commodity_is_offline() {
    let db = fixture_db().await;
    let (ibkr, account) = setup(&db, json!([crypto_position(), metal_position()])).await;

    run(&db, &ibkr, &account).await;

    let bitcoin = security_by_ticker(&db, "CRYPTO:BTC").await;
    assert!(!bitcoin.offline);
    assert_eq!(Some("binance_public"), bitcoin.price_provider.as_deref());
    assert_eq!(Some("BNCX"), bitcoin.exchange_operating_mic.as_deref());
    assert_eq!(Some("BITCOIN"), bitcoin.name.as_deref());

    let gold = security_by_ticker(&db, "CMDTY:USGOLD").await;
    assert!(gold.offline);
    assert_eq!(Some("ibkr_commodity"), gold.offline_reason.as_deref());
    assert_eq!(Some("Gold (London Fix) USD/oz"), gold.name.as_deref());
}

// Securities are global: whichever flow created the row chose its pricing.
#[tokio::test]
async fn an_unlisted_position_reuses_an_existing_security_as_it_stands() {
    let db = fixture_db().await;
    let existing = insert_security(
        &db,
        "CRYPTO:BTC",
        "Bitcoin",
        Some("XCBS"),
        Some("twelve_data"),
    )
    .await;
    let (ibkr, account) = setup(&db, json!([crypto_position()])).await;

    let before = security_count(&db).await;
    run(&db, &ibkr, &account).await;
    assert_eq!(before, security_count(&db).await);

    let by_ticker = holdings_by_ticker(&db, account.id).await;
    assert_eq!(existing.id, by_ticker["CRYPTO:BTC"].security_id);
    let reloaded = security_by_ticker(&db, "CRYPTO:BTC").await;
    assert_eq!(Some("twelve_data"), reloaded.price_provider.as_deref());
    assert_eq!(Some("XCBS"), reloaded.exchange_operating_mic.as_deref());
}

// A holding is keyed on (security, date, currency), so two groups for one security would
// overwrite each other rather than sum.
#[tokio::test]
async fn one_symbol_reported_under_two_conids_sums_into_a_single_holding() {
    let db = fixture_db().await;
    let second = merged(
        &crypto_position(),
        json!({ "conid": "641027225", "position": "1.5", "cost_basis_price": "50000.00" }),
    );
    let (ibkr, account) = setup(&db, json!([crypto_position(), second])).await;

    run(&db, &ibkr, &account).await;

    assert_eq!(1, holdings_count(&db, account.id).await);
    let by_ticker = holdings_by_ticker(&db, account.id).await;
    let bitcoin = &by_ticker["CRYPTO:BTC"];
    assert_eq!(dec!(2), bitcoin.qty);
    assert_eq!(dec!(120000), bitcoin.amount);
}

// A group holds every lot of one asset, and IBKR marks each conid on its own.
#[tokio::test]
async fn each_lot_is_valued_at_its_own_mark_price() {
    let db = fixture_db().await;
    let second = merged(
        &crypto_position(),
        json!({ "conid": "641027225", "position": "1.5", "mark_price": "40000.00" }),
    );
    let (ibkr, account) = setup(&db, json!([crypto_position(), second])).await;

    run(&db, &ibkr, &account).await;

    let bitcoin = holdings_by_ticker(&db, account.id).await["CRYPTO:BTC"].clone();
    assert_eq!(dec!(2), bitcoin.qty);
    assert_eq!(
        dec!(90000),
        bitcoin.amount,
        "0.5 at 60,000 plus 1.5 at 40,000"
    );
    assert_eq!(
        dec!(45000),
        bitcoin.price,
        "the weighted average the amount implies"
    );
}

// supported_position? only asks that mark_price be present, and a group's other lots carry it
// past that check, so an unparseable one would otherwise add its quantity to the group at no value.
#[tokio::test]
async fn a_lot_with_an_unusable_mark_price_does_not_inflate_its_groups_quantity() {
    let db = fixture_db().await;
    let (ibkr, account) = setup(
        &db,
        json!([
            crypto_position(),
            merged(
                &crypto_position(),
                json!({ "mark_price": "N/A", "position": "9" })
            ),
            merged(
                &crypto_position(),
                json!({ "mark_price": "", "position": "7" })
            ),
        ]),
    )
    .await;

    run(&db, &ibkr, &account).await;

    let bitcoin = holdings_by_ticker(&db, account.id).await["CRYPTO:BTC"].clone();
    assert_eq!(dec!(0.5), bitcoin.qty);
    assert_eq!(dec!(30000), bitcoin.amount);
}

// A group that cannot be imported must not leave a security behind with no holding on it.
#[tokio::test]
async fn an_unparseable_mark_price_creates_no_security() {
    let db = fixture_db().await;
    let (ibkr, account) = setup(
        &db,
        json!([merged(&crypto_position(), json!({ "mark_price": "N/A" }))]),
    )
    .await;

    let before = security_count(&db).await;
    run(&db, &ibkr, &account).await;

    assert_eq!(before, security_count(&db).await);
    assert_eq!(0, holdings_count(&db, account.id).await);
}

// Only the securityID requirement is lifted for an unlisted position.
#[tokio::test]
async fn unsupported_categories_and_incomplete_rows_are_still_skipped() {
    let db = fixture_db().await;
    let (ibkr, account) = setup(
        &db,
        json!([
            merged(&crypto_position(), json!({ "asset_category": "OPT" })),
            merged(
                &crypto_position(),
                json!({ "symbol": "ETH", "conid": "99", "side": "Short" })
            ),
            merged(
                &crypto_position(),
                json!({ "symbol": "SOL", "conid": "98", "mark_price": "" })
            ),
        ]),
    )
    .await;

    run(&db, &ibkr, &account).await;

    assert_eq!(0, holdings_count(&db, account.id).await);
}

// Sure: test/models/ibkr_account_processor_test.rb: "processor computes weighted provider cost basis
// for grouped lots"
#[tokio::test]
async fn lots_of_one_security_get_the_weighted_provider_cost_basis() {
    let db = fixture_db().await;
    let second = merged(
        &stock_position(),
        json!({ "position": "20", "cost_basis_price": "122.00" }),
    );
    let (ibkr, account) = setup(&db, json!([stock_position(), second])).await;

    run(&db, &ibkr, &account).await;

    let holding = holdings_by_ticker(&db, account.id).await["AAPL"].clone();
    assert_eq!(dec!(30), holding.qty);
    let cost_basis = holding.cost_basis.expect("cost basis");
    assert!(
        (cost_basis - dec!(123.1667)).abs() <= dec!(0.0001),
        "weighted cost basis was {cost_basis}"
    );
}
