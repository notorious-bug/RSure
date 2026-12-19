//! Ported from `test/models/ibkr_account/historical_balances_sync_test.rb`.

mod common;

#[path = "common/history_helpers.rs"]
mod history_helpers;

use feat_ibkr::historical_balances_sync::sync;
use feat_ibkr::models::IbkrAccount;
use feat_ibkr::models::account::ensure_account_provider;
use history_helpers::{
    balance_on, create_ibkr_account, create_investment_account, create_security,
    create_trade_entry, d, dec, entry_count, load_account, seed_balance, update_ibkr_account,
};
use kernel::db::Db;
use kernel::models::Account;
use serde_json::{Value, json};

use common::{fixture_db, now};

/// The Sure setup: a CHF brokerage account linked to the "Main" IBKR account, whose equity summary
/// is `payload`.
async fn setup(db: &Db, payload: Value) -> (Account, IbkrAccount) {
    let account_id = create_investment_account(db, "IBKR Brokerage", "CHF").await;
    let ibkr = create_ibkr_account(db, "CHF", payload).await;
    let mut conn = db.acquire().await.expect("connection");
    ensure_account_provider(&mut conn, ibkr.id, Some(account_id), now())
        .await
        .expect("account provider linked");
    drop(conn);
    (load_account(db, account_id).await, ibkr)
}

fn two_days() -> Value {
    json!([
        { "report_date": "2026-05-07", "total": "3201.00" },
        { "report_date": "2026-05-08", "total": "3351.00" }
    ])
}

async fn run(db: &Db, ibkr: &IbkrAccount, account: &Account) {
    sync(db, ibkr, account, now()).await.expect("sync");
}

#[tokio::test]
async fn overrides_total_from_ibkr_equity_summary_while_preserving_materializer_cash_split() {
    let db = fixture_db().await;
    let (account, ibkr) = setup(&db, two_days()).await;
    seed_balance(
        &db,
        account.id,
        d(2026, 5, 7),
        dec("3000.00"),
        dec("900.50"),
        "CHF",
    )
    .await;
    seed_balance(
        &db,
        account.id,
        d(2026, 5, 8),
        dec("3100.00"),
        dec("1000.50"),
        "CHF",
    )
    .await;

    let entries_before = entry_count(&db, account.id).await;
    run(&db, &ibkr, &account).await;
    assert_eq!(entries_before, entry_count(&db, account.id).await);

    let (first_total, first_cash, first_non_cash, _) =
        balance_on(&db, account.id, d(2026, 5, 7), "CHF")
            .await
            .expect("first");
    let (second_total, second_cash, second_non_cash, _) =
        balance_on(&db, account.id, d(2026, 5, 8), "CHF")
            .await
            .expect("second");

    // Total overridden with IBKR's reported figure
    assert_eq!(Some(dec("3201.00")), first_total);
    assert_eq!(Some(dec("3351.00")), second_total);

    // Cash preserved from the materializer, not read from equity summary
    assert_eq!(Some(dec("900.50")), first_cash);
    assert_eq!(Some(dec("1000.50")), second_cash);

    // Non-cash = IBKR total - materializer cash
    assert_eq!(Some(dec("2300.50")), first_non_cash);
    assert_eq!(Some(dec("2350.50")), second_non_cash);
}

#[tokio::test]
async fn uses_zero_cash_when_no_prior_materializer_balance_exists_for_a_date() {
    let db = fixture_db().await;
    let (account, ibkr) = setup(&db, two_days()).await;

    run(&db, &ibkr, &account).await;

    let (total, cash, non_cash, _) = balance_on(&db, account.id, d(2026, 5, 7), "CHF")
        .await
        .expect("balance");
    assert_eq!(Some(dec("3201.00")), total);
    assert_eq!(Some(dec("0")), cash);
    assert_eq!(Some(dec("3201.00")), non_cash);
}

#[tokio::test]
async fn accepts_rows_without_a_currency_field_flex_configs_that_omit_the_attribute() {
    let db = fixture_db().await;
    let (account, ibkr) = setup(&db, two_days()).await;
    // no currency key
    let ibkr = update_ibkr_account(
        &db,
        ibkr.id,
        None,
        json!([{ "report_date": "2026-05-07", "total": "3201.00" }]),
    )
    .await;
    seed_balance(
        &db,
        account.id,
        d(2026, 5, 7),
        dec("3000.00"),
        dec("900.50"),
        "CHF",
    )
    .await;

    run(&db, &ibkr, &account).await;

    let (total, cash, _, _) = balance_on(&db, account.id, d(2026, 5, 7), "CHF")
        .await
        .expect("balance");
    assert_eq!(Some(dec("3201.00")), total);
    assert_eq!(Some(dec("900.50")), cash);
}

#[tokio::test]
async fn accepts_rows_when_account_currency_casing_differs_from_payload() {
    let db = fixture_db().await;
    let (account, ibkr) = setup(&db, two_days()).await;
    let ibkr = update_ibkr_account(
        &db,
        ibkr.id,
        Some("chf"),
        json!([{ "currency": "CHF", "report_date": "2026-05-07", "total": "3201.00" }]),
    )
    .await;
    seed_balance(
        &db,
        account.id,
        d(2026, 5, 7),
        dec("3000.00"),
        dec("900.50"),
        "CHF",
    )
    .await;

    run(&db, &ibkr, &account).await;

    let (total, _, _, _) = balance_on(&db, account.id, d(2026, 5, 7), "CHF")
        .await
        .expect("balance");
    assert_eq!(Some(dec("3201.00")), total);
}

#[tokio::test]
async fn skips_base_summary_rows() {
    let db = fixture_db().await;
    let (account, ibkr) = setup(&db, two_days()).await;
    let ibkr = update_ibkr_account(
        &db,
        ibkr.id,
        None,
        json!([
            { "currency": "BASE_SUMMARY", "report_date": "2026-05-07", "total": "9999.00" },
            { "currency": "CHF", "report_date": "2026-05-07", "total": "3201.00" }
        ]),
    )
    .await;

    run(&db, &ibkr, &account).await;

    let (total, _, _, _) = balance_on(&db, account.id, d(2026, 5, 7), "CHF")
        .await
        .expect("balance");
    assert_eq!(Some(dec("3201.00")), total);
}

#[tokio::test]
async fn skips_rows_with_a_mismatched_explicit_currency() {
    let db = fixture_db().await;
    let (account, ibkr) = setup(&db, two_days()).await;
    let ibkr = update_ibkr_account(
        &db,
        ibkr.id,
        None,
        json!([
            { "currency": "USD", "report_date": "2026-05-07", "total": "9999.00" },
            { "currency": "CHF", "report_date": "2026-05-07", "total": "3201.00" }
        ]),
    )
    .await;

    run(&db, &ibkr, &account).await;

    let (total, _, _, _) = balance_on(&db, account.id, d(2026, 5, 7), "CHF")
        .await
        .expect("balance");
    assert_eq!(Some(dec("3201.00")), total);
}

#[tokio::test]
async fn skips_malformed_rows_and_still_imports_valid_ones() {
    let db = fixture_db().await;
    let (account, ibkr) = setup(&db, two_days()).await;
    let ibkr = update_ibkr_account(
        &db,
        ibkr.id,
        None,
        json!([
            null,
            "bad-row",
            [],
            { "report_date": "2026-05-11", "total": "3400.00" }
        ]),
    )
    .await;
    seed_balance(
        &db,
        account.id,
        d(2026, 5, 11),
        dec("3300.00"),
        dec("1100.50"),
        "CHF",
    )
    .await;

    run(&db, &ibkr, &account).await;

    let (total, cash, _, _) = balance_on(&db, account.id, d(2026, 5, 11), "CHF")
        .await
        .expect("balance");
    assert_eq!(Some(dec("3400.00")), total);
    assert_eq!(Some(dec("1100.50")), cash);
}

#[tokio::test]
async fn fills_weekend_and_holiday_gaps_by_carrying_forward_the_last_ibkr_total_with_materializer_cash()
 {
    let db = fixture_db().await;
    let (account, ibkr) = setup(&db, two_days()).await;
    // Friday, then Saturday and Sunday absent, then Monday
    let ibkr = update_ibkr_account(
        &db,
        ibkr.id,
        None,
        json!([
            { "report_date": "2026-05-08", "total": "3351.00" },
            { "report_date": "2026-05-11", "total": "3400.00" }
        ]),
    )
    .await;

    seed_balance(
        &db,
        account.id,
        d(2026, 5, 8),
        dec("3351.00"),
        dec("900.50"),
        "CHF",
    )
    .await;
    seed_balance(
        &db,
        account.id,
        d(2026, 5, 9),
        dec("900.50"),
        dec("900.50"),
        "CHF",
    )
    .await;
    seed_balance(
        &db,
        account.id,
        d(2026, 5, 10),
        dec("900.50"),
        dec("900.50"),
        "CHF",
    )
    .await;
    seed_balance(
        &db,
        account.id,
        d(2026, 5, 11),
        dec("3400.00"),
        dec("910.00"),
        "CHF",
    )
    .await;

    run(&db, &ibkr, &account).await;

    let (sat_total, sat_cash, sat_non_cash, _) = balance_on(&db, account.id, d(2026, 5, 9), "CHF")
        .await
        .expect("saturday");
    let (sun_total, sun_cash, sun_non_cash, _) = balance_on(&db, account.id, d(2026, 5, 10), "CHF")
        .await
        .expect("sunday");

    assert_eq!(Some(dec("3351.00")), sat_total);
    assert_eq!(Some(dec("900.50")), sat_cash);
    assert_eq!(Some(dec("2450.50")), sat_non_cash);

    assert_eq!(Some(dec("3351.00")), sun_total);
    assert_eq!(Some(dec("900.50")), sun_cash);
    assert_eq!(Some(dec("2450.50")), sun_non_cash);
}

#[tokio::test]
async fn skips_rows_with_missing_or_unparseable_total() {
    let db = fixture_db().await;
    let (account, ibkr) = setup(&db, two_days()).await;
    let ibkr = update_ibkr_account(
        &db,
        ibkr.id,
        None,
        json!([
            { "report_date": "2026-05-06", "total": "N/A" },
            { "report_date": "2026-05-07", "total": null },
            { "report_date": "2026-05-08", "total": "3351.00" }
        ]),
    )
    .await;

    run(&db, &ibkr, &account).await;

    // Gap-fill starts at the first valid trading day (May 8), so pre-range
    // dates with bad totals must not produce any balance row.
    assert!(
        balance_on(&db, account.id, d(2026, 5, 6), "CHF")
            .await
            .is_none()
    );
    assert!(
        balance_on(&db, account.id, d(2026, 5, 7), "CHF")
            .await
            .is_none()
    );
    assert!(
        balance_on(&db, account.id, d(2026, 5, 8), "CHF")
            .await
            .is_some()
    );
}

#[tokio::test]
async fn computes_net_market_flows_from_equity_delta_minus_trade_flows() {
    let db = fixture_db().await;
    let (account, ibkr) = setup(
        &db,
        json!([
            { "report_date": "2026-05-07", "total": "3000.00" },
            { "report_date": "2026-05-08", "total": "3200.00" }
        ]),
    )
    .await;
    seed_balance(
        &db,
        account.id,
        d(2026, 5, 7),
        dec("3000.00"),
        dec("500.00"),
        "CHF",
    )
    .await;
    seed_balance(
        &db,
        account.id,
        d(2026, 5, 8),
        dec("3200.00"),
        dec("500.00"),
        "CHF",
    )
    .await;

    let security = create_security(&db, "TEST", "Test Stock").await;
    create_trade_entry(
        &db,
        account.id,
        security,
        "Buy 100 TEST",
        d(2026, 5, 8),
        dec("150.00"),
        "CHF",
        dec("100"),
        json!({}),
    )
    .await;

    run(&db, &ibkr, &account).await;

    let (_, _, _, day1_nmf) = balance_on(&db, account.id, d(2026, 5, 7), "CHF")
        .await
        .expect("day1");
    let (_, _, day2_non_cash, day2_nmf) = balance_on(&db, account.id, d(2026, 5, 8), "CHF")
        .await
        .expect("day2");

    assert_eq!(dec("0"), day1_nmf);
    assert_eq!(dec("50"), day2_nmf);

    // Virtual column must still resolve to IBKR's equity total minus cash
    let (_, _, day1_non_cash, _) = balance_on(&db, account.id, d(2026, 5, 7), "CHF")
        .await
        .expect("day1");
    assert_eq!(Some(dec("2500.00")), day1_non_cash);
    assert_eq!(Some(dec("2700.00")), day2_non_cash);
}

#[tokio::test]
async fn applies_fx_rate_to_base_when_trade_currency_differs_from_account_currency() {
    let db = fixture_db().await;
    let (account, ibkr) = setup(
        &db,
        json!([
            { "report_date": "2026-05-07", "total": "3000.00" },
            { "report_date": "2026-05-08", "total": "3200.00" }
        ]),
    )
    .await;
    seed_balance(
        &db,
        account.id,
        d(2026, 5, 7),
        dec("3000.00"),
        dec("500.00"),
        "CHF",
    )
    .await;
    seed_balance(
        &db,
        account.id,
        d(2026, 5, 8),
        dec("3200.00"),
        dec("500.00"),
        "CHF",
    )
    .await;

    let security = create_security(&db, "TEST2", "Test Stock EUR").await;
    create_trade_entry(
        &db,
        account.id,
        security,
        "Buy 100 TEST2",
        d(2026, 5, 8),
        dec("150.00"),
        "EUR",
        dec("100"),
        json!({ "exchange_rate": 1.1 }),
    )
    .await;

    run(&db, &ibkr, &account).await;

    let (_, _, day2_non_cash, day2_nmf) = balance_on(&db, account.id, d(2026, 5, 8), "CHF")
        .await
        .expect("day2");
    // nmf = 200 - 165 (150 EUR at 1.1)
    assert_eq!(dec("35"), day2_nmf);
    assert_eq!(Some(dec("2700.00")), day2_non_cash);
}

#[tokio::test]
async fn excludes_balance_row_from_upsert_when_money_conversion_error_prevents_fx_conversion() {
    // EUR trade with no exchange_rate stored and no EUR→CHF rate in the fixtures: the conversion
    // fails. The affected date is not written, so its seeded values survive.
    let db = fixture_db().await;
    let (account, ibkr) = setup(
        &db,
        json!([
            { "report_date": "2026-05-07", "total": "3000.00" },
            { "report_date": "2026-05-08", "total": "3200.00" }
        ]),
    )
    .await;
    seed_balance(
        &db,
        account.id,
        d(2026, 5, 7),
        dec("3000.00"),
        dec("500.00"),
        "CHF",
    )
    .await;
    seed_balance(
        &db,
        account.id,
        d(2026, 5, 8),
        dec("3150.00"),
        dec("500.00"),
        "CHF",
    )
    .await;

    let security = create_security(&db, "NORATE", "No Rate EUR Stock").await;
    create_trade_entry(
        &db,
        account.id,
        security,
        "Buy 100 NORATE",
        d(2026, 5, 8),
        dec("150.00"),
        "EUR",
        dec("100"),
        json!({}),
    )
    .await;

    run(&db, &ibkr, &account).await;

    // Day 1 is unaffected — still synced normally
    let (day1_total, _, _, _) = balance_on(&db, account.id, d(2026, 5, 7), "CHF")
        .await
        .expect("day1");
    assert_eq!(Some(dec("3000.00")), day1_total);

    // Day 2 was excluded from the upsert — seeded values are preserved, not overwritten
    let (day2_total, _, _, day2_nmf) = balance_on(&db, account.id, d(2026, 5, 8), "CHF")
        .await
        .expect("day2");
    assert_eq!(Some(dec("3150.00")), day2_total); // seeded, not IBKR's 3200
    assert_eq!(dec("0"), day2_nmf); // seeded, not recomputed
}

#[tokio::test]
async fn net_market_flows_equals_full_non_cash_delta_when_account_has_no_trades() {
    let db = fixture_db().await;
    let (account, ibkr) = setup(
        &db,
        json!([
            { "report_date": "2026-05-07", "total": "3000.00" },
            { "report_date": "2026-05-08", "total": "3300.00" }
        ]),
    )
    .await;
    seed_balance(
        &db,
        account.id,
        d(2026, 5, 7),
        dec("3000.00"),
        dec("500.00"),
        "CHF",
    )
    .await;
    seed_balance(
        &db,
        account.id,
        d(2026, 5, 8),
        dec("3300.00"),
        dec("500.00"),
        "CHF",
    )
    .await;

    run(&db, &ibkr, &account).await;

    let (_, _, _, day1_nmf) = balance_on(&db, account.id, d(2026, 5, 7), "CHF")
        .await
        .expect("day1");
    let (_, _, day2_non_cash, day2_nmf) = balance_on(&db, account.id, d(2026, 5, 8), "CHF")
        .await
        .expect("day2");

    assert_eq!(dec("0"), day1_nmf);
    assert_eq!(dec("300"), day2_nmf);
    assert_eq!(Some(dec("2800.00")), day2_non_cash);
}

#[tokio::test]
async fn sell_trades_reduce_net_buy_sell_so_market_loss_is_isolated_in_net_market_flows() {
    let db = fixture_db().await;
    let (account, ibkr) = setup(
        &db,
        json!([
            { "report_date": "2026-05-07", "total": "3000.00" },
            { "report_date": "2026-05-08", "total": "2700.00" }
        ]),
    )
    .await;
    seed_balance(
        &db,
        account.id,
        d(2026, 5, 7),
        dec("3000.00"),
        dec("500.00"),
        "CHF",
    )
    .await;
    seed_balance(
        &db,
        account.id,
        d(2026, 5, 8),
        dec("2700.00"),
        dec("700.00"),
        "CHF",
    )
    .await;

    let security = create_security(&db, "SELL_TEST", "Sell Test Stock").await;
    create_trade_entry(
        &db,
        account.id,
        security,
        "Sell 100 SELL_TEST",
        d(2026, 5, 8),
        dec("-150.00"),
        "CHF",
        dec("-100"),
        json!({}),
    )
    .await;

    run(&db, &ibkr, &account).await;

    let (_, _, day2_non_cash, day2_nmf) = balance_on(&db, account.id, d(2026, 5, 8), "CHF")
        .await
        .expect("day2");
    assert_eq!(dec("-350"), day2_nmf);
    assert_eq!(Some(dec("2000.00")), day2_non_cash);
}

#[tokio::test]
async fn writes_balance_row_with_zero_total_for_fully_liquidated_dates() {
    let db = fixture_db().await;
    let (account, ibkr) = setup(
        &db,
        json!([
            { "report_date": "2026-05-07", "total": "0" },
            { "report_date": "2026-05-08", "total": "3351.00" }
        ]),
    )
    .await;

    run(&db, &ibkr, &account).await;

    let (total, _, _, _) = balance_on(&db, account.id, d(2026, 5, 7), "CHF")
        .await
        .expect("balance");
    assert_eq!(Some(dec("0")), total);
}
