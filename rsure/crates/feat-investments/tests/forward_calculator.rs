//! Port of test/models/holding/forward_calculator_test.rb. Each test keeps Sure's setup, values and
//! assertions, in Sure's order. Sure's `travel_to` is the `today` argument; its mocha stubs of
//! `Security::Price.find_price` are the price rows the stub would have returned, so a day the
//! stub made unpriced has no row here.

mod common;

use chrono::{NaiveDate, NaiveDateTime};
use common::*;
use feat_investments::engine::cost_book::load_inputs;
use feat_investments::engine::forward_calculator;
use feat_investments::engine::holding_data::HoldingData;
use feat_investments::engine::portfolio_cache::EntryTrade;
use feat_investments::engine::trade_helpers::effective_trade_price;
use kernel::db::Db;
use kernel::test_support::identify;
use rust_decimal_macros::dec;
use uuid::Uuid;

/// `families(:empty)`.
fn family() -> Uuid {
    empty_family()
}

/// `families(:empty).accounts.create!(name: "Test", balance: 20000, currency: "USD", accountable: Investment.new)`.
async fn test_account(db: &Db) -> Uuid {
    create_account(db, family(), "Test", "USD", 20000).await
}

fn uuid(text: &str) -> Uuid {
    Uuid::parse_str(text).unwrap()
}

/// `Time.zone.parse("2026-01-01 10:00:00")`: the created_at a batch import stamps on its rows.
fn stamped() -> NaiveDateTime {
    NaiveDateTime::parse_from_str("2026-01-01 10:00:00", "%Y-%m-%d %H:%M:%S").unwrap()
}

fn date(text: &str) -> NaiveDate {
    NaiveDate::parse_from_str(text, "%Y-%m-%d").unwrap()
}

/// Every day from `from` through `to`, both included.
fn days_between(from: NaiveDate, to: NaiveDate) -> Vec<NaiveDate> {
    let mut days = Vec::new();
    let mut day = from;
    while day <= to {
        days.push(day);
        day = day.succ_opt().unwrap();
    }
    days
}

/// `Holding::ForwardCalculator.new(@account).calculate` as of the real date.
async fn calculate(db: &Db, account_id: Uuid) -> Vec<HoldingData> {
    forward_calculator::calculate(db, account_id, today(), None)
        .await
        .unwrap()
        .holdings
}

/// `calculated.find { |h| h.security_id == security && h.date == date }`.
fn holding_on(holdings: &[HoldingData], security_id: Uuid, date: NaiveDate) -> HoldingData {
    holdings
        .iter()
        .find(|h| h.security_id == security_id && h.date == date)
        .cloned()
        .expect("a holding on that date")
}

/// `assert_holdings(expected, calculated)`: qty, price and amount of each expected entry.
fn assert_holdings(
    expected: &[(Uuid, NaiveDate, Decimal4, Decimal4, Decimal4)],
    calculated: &[HoldingData],
) {
    for (security_id, date, qty, price, amount) in expected {
        let found = holding_on(calculated, *security_id, *date);
        assert_eq!(
            *qty, found.qty,
            "Qty mismatch for security_id={security_id} on {date}"
        );
        assert_eq!(
            *price, found.price,
            "Price mismatch for security_id={security_id} on {date}"
        );
        assert_eq!(
            *amount, found.amount,
            "Amount mismatch for security_id={security_id} on {date}"
        );
    }
}

type Decimal4 = rust_decimal::Decimal;

struct Prices {
    voo: Uuid,
    wmt: Uuid,
    amzn: Uuid,
}

/// `load_prices`: VOO, WMT and AMZN with a price for each of the last five days.
async fn load_prices(db: &Db) -> Prices {
    let voo = create_ticker(db, "VOO", "Vanguard S&P 500 ETF").await;
    create_price(db, voo, days_ago(4), dec!(460), "USD").await;
    create_price(db, voo, days_ago(3), dec!(470), "USD").await;
    create_price(db, voo, days_ago(2), dec!(480), "USD").await;
    create_price(db, voo, days_ago(1), dec!(490), "USD").await;
    create_price(db, voo, today(), dec!(500), "USD").await;

    let wmt = create_ticker(db, "WMT", "Walmart Inc.").await;
    for offset in [4, 3, 2, 1] {
        create_price(db, wmt, days_ago(offset), dec!(100), "USD").await;
    }
    create_price(db, wmt, today(), dec!(100), "USD").await;

    let amzn = create_ticker(db, "AMZN", "Amazon.com Inc.").await;
    for offset in [4, 3, 2, 1] {
        create_price(db, amzn, days_ago(offset), dec!(200), "USD").await;
    }
    create_price(db, amzn, today(), dec!(200), "USD").await;

    Prices { voo, wmt, amzn }
}

/// `split_security(before:, after:)`: prices `before` up to the day before the ex-date, then `after`.
async fn split_security(db: &Db, ticker: &str, before: Decimal4, after: Decimal4) -> Uuid {
    let security = create_ticker(db, ticker, "Split Test").await;
    for day in days_between(days_ago(4), today()) {
        let price = if day < days_ago(2) { before } else { after };
        create_price(db, security, day, price, "USD").await;
    }
    security
}

/// `Security::Split.create!(... source: "manual")`.
async fn add_split(db: &Db, security: Uuid, ex_date: NaiveDate, numerator: i32, denominator: i32) {
    create_split(db, security, ex_date, numerator, denominator).await;
}

/// `Entry.where(id: [sale, purchase]).update_all(created_at:)` and the ids that sort sale-first.
async fn stamp_together(db: &Db, sale: &TradeEntry, purchase: &TradeEntry) {
    set_created_at(db, sale.entry_id, stamped()).await;
    set_created_at(db, purchase.entry_id, stamped()).await;
    set_entry_id(
        db,
        sale.entry_id,
        uuid("00000000-0000-0000-0000-000000000001"),
    )
    .await;
    set_entry_id(
        db,
        purchase.entry_id,
        uuid("ffffffff-ffff-ffff-ffff-ffffffffffff"),
    )
    .await;
}

/// Sure: test/models/holding/forward_calculator_test.rb: "no holdings"
#[tokio::test]
async fn no_holdings() {
    let db = fixture_db().await;
    let account = test_account(&db).await;

    let calculated = calculate(&db, account).await;
    assert!(calculated.is_empty());
}

/// Sure: test/models/holding/forward_calculator_test.rb: "holding generation respects user timezone and last generated date is current user date"
#[tokio::test]
async fn holding_generation_respects_user_timezone_and_last_generated_date_is_current_user_date() {
    let db = fixture_db().await;
    let account = test_account(&db).await;
    // Sure travels to 1am UTC on Jan 5, 2025, which is Jan 4 in the user's zone: the last date.
    let user_today = date("2025-01-04");

    let voo = create_ticker(&db, "VOO", "Vanguard S&P 500 ETF").await;
    create_price(&db, voo, date("2025-01-02"), dec!(500), "USD").await;
    create_price(&db, voo, date("2025-01-03"), dec!(500), "USD").await;
    create_price(&db, voo, date("2025-01-04"), dec!(500), "USD").await;
    create_trade(&db, account, voo, dec!(10), date("2025-01-03"), dec!(500)).await;

    let expected = vec![
        ("2025-01-02".to_string(), dec!(0)),
        ("2025-01-03".to_string(), dec!(5000)),
        ("2025-01-04".to_string(), dec!(5000)),
    ];
    let calculated = forward_calculator::calculate(&db, account, user_today, None)
        .await
        .unwrap()
        .holdings;

    let actual: Vec<(String, rust_decimal::Decimal)> = calculated
        .iter()
        .map(|b| (b.date.to_string(), b.amount))
        .collect();
    assert_eq!(expected, actual);
}

/// Sure: test/models/holding/forward_calculator_test.rb: "forward portfolio calculation"
#[tokio::test]
async fn forward_portfolio_calculation() {
    let db = fixture_db().await;
    let account = test_account(&db).await;
    let p = load_prices(&db).await;

    // Build up to 10 shares of VOO (current value $5000)
    create_trade(&db, account, p.voo, dec!(20), days_ago(3), dec!(470)).await;
    create_trade(&db, account, p.voo, dec!(-15), days_ago(2), dec!(480)).await;
    create_trade(&db, account, p.voo, dec!(5), days_ago(1), dec!(490)).await;

    // Amazon won't exist in current holdings because qty is zero, but should show up in historical portfolio
    create_trade(&db, account, p.amzn, dec!(1), days_ago(2), dec!(200)).await;
    create_trade(&db, account, p.amzn, dec!(-1), days_ago(1), dec!(200)).await;

    // Build up to 100 shares of WMT (current value $10000)
    create_trade(&db, account, p.wmt, dec!(100), days_ago(1), dec!(100)).await;

    let expected = [
        // 4 days ago
        (p.voo, days_ago(4), dec!(0), dec!(460), dec!(0)),
        (p.wmt, days_ago(4), dec!(0), dec!(100), dec!(0)),
        (p.amzn, days_ago(4), dec!(0), dec!(200), dec!(0)),
        // 3 days ago
        (p.voo, days_ago(3), dec!(20), dec!(470), dec!(9400)),
        (p.wmt, days_ago(3), dec!(0), dec!(100), dec!(0)),
        (p.amzn, days_ago(3), dec!(0), dec!(200), dec!(0)),
        // 2 days ago
        (p.voo, days_ago(2), dec!(5), dec!(480), dec!(2400)),
        (p.wmt, days_ago(2), dec!(0), dec!(100), dec!(0)),
        (p.amzn, days_ago(2), dec!(1), dec!(200), dec!(200)),
        // 1 day ago
        (p.voo, days_ago(1), dec!(10), dec!(490), dec!(4900)),
        (p.wmt, days_ago(1), dec!(100), dec!(100), dec!(10000)),
        (p.amzn, days_ago(1), dec!(0), dec!(200), dec!(0)),
        // Today
        (p.voo, today(), dec!(10), dec!(500), dec!(5000)),
        (p.wmt, today(), dec!(100), dec!(100), dec!(10000)),
        (p.amzn, today(), dec!(0), dec!(200), dec!(0)),
    ];

    let calculated = calculate(&db, account).await;

    assert_eq!(expected.len(), calculated.len());
    let expected: Vec<(Uuid, NaiveDate, Decimal4, Decimal4, Decimal4)> = expected.to_vec();
    assert_holdings(&expected, &calculated);
}

/// Sure: test/models/holding/forward_calculator_test.rb: "uses locf to fill missing holdings"
#[tokio::test]
async fn uses_locf_to_fill_missing_holdings() {
    let db = fixture_db().await;
    let account = test_account(&db).await;

    // Sure stubs find_price to nil for today, so WMT has no row for today here.
    let wmt = create_ticker(&db, "WMT", "Walmart Inc.").await;
    create_price(&db, wmt, days_ago(2), dec!(100), "USD").await;
    create_price(&db, wmt, days_ago(1), dec!(100), "USD").await;

    create_trade(&db, account, wmt, dec!(100), days_ago(1), dec!(100)).await;

    let expected = [
        (wmt, days_ago(2), dec!(0), dec!(100), dec!(0)),
        (wmt, days_ago(1), dec!(100), dec!(100), dec!(10000)),
        (wmt, today(), dec!(100), dec!(100), dec!(10000)),
    ];

    // Price missing today, so we should carry forward the holding from 1 day ago
    let calculated = calculate(&db, account).await;

    assert_eq!(expected.len(), calculated.len());
    let expected: Vec<(Uuid, NaiveDate, Decimal4, Decimal4, Decimal4)> = expected.to_vec();
    assert_holdings(&expected, &calculated);
}

/// Sure: test/models/holding/forward_calculator_test.rb: "carries cost basis forward onto gap-filled dates"
#[tokio::test]
async fn carries_cost_basis_forward_onto_gap_filled_dates() {
    let db = fixture_db().await;
    let account = test_account(&db).await;
    let p = load_prices(&db).await;

    create_trade(&db, account, p.wmt, dec!(100), days_ago(3), dec!(100)).await;

    let calculated = calculate(&db, account).await;

    let wmt_holdings: Vec<&HoldingData> = calculated
        .iter()
        .filter(|h| h.security_id == p.wmt && h.qty > dec!(0))
        .collect();

    assert!(
        !wmt_holdings.is_empty(),
        "expected WMT holdings to be generated"
    );
    for holding in wmt_holdings {
        assert_eq!(
            Some(dec!(100)),
            holding.cost_basis,
            "Cost basis should carry forward on {}",
            holding.date
        );
    }
}

/// Sure: test/models/holding/forward_calculator_test.rb: "cost basis resets after a position is fully sold and repurchased"
#[tokio::test]
async fn cost_basis_resets_after_a_position_is_fully_sold_and_repurchased() {
    let db = fixture_db().await;
    let account = test_account(&db).await;
    let p = load_prices(&db).await;

    create_trade(&db, account, p.voo, dec!(10), days_ago(4), dec!(460)).await;
    create_trade(&db, account, p.voo, dec!(-10), days_ago(3), dec!(480)).await; // fully sold
    create_trade(&db, account, p.voo, dec!(10), days_ago(1), dec!(490)).await; // repurchased

    let calculated = calculate(&db, account).await;
    let current = holding_on(&calculated, p.voo, today());

    // Only the repurchased lot is held, so cost basis is $490 — not the
    // buggy (460 + 490) / 2 = $475 averaged over the sold-off shares.
    assert_eq!(Some(dec!(490)), current.cost_basis);
}

/// Sure: test/models/holding/forward_calculator_test.rb: "an outbound transfer relieves the tracker instead of contaminating a later buy"
#[tokio::test]
async fn an_outbound_transfer_relieves_the_tracker_instead_of_contaminating_a_later_buy() {
    let db = fixture_db().await;
    let account = test_account(&db).await;
    let p = load_prices(&db).await;

    create_trade(&db, account, p.voo, dec!(10), days_ago(4), dec!(460)).await;
    let transfer_out = create_trade(&db, account, p.voo, dec!(-10), days_ago(3), dec!(470)).await;
    set_trade_label(&db, transfer_out.entry_id, "Transfer").await; // transferred out, not sold
    create_trade(&db, account, p.voo, dec!(10), days_ago(1), dec!(490)).await;

    let calculated = calculate(&db, account).await;
    let current = holding_on(&calculated, p.voo, today());

    // Repurchased lot stands alone at $490, not (460 + 490) / 2 = $475.
    assert_eq!(Some(dec!(490)), current.cost_basis);
    assert!(
        !current.cost_basis_unknown,
        "an outbound-only transfer should not mark the basis unknown"
    );
}

/// Sure: test/models/holding/forward_calculator_test.rb: "an inbound transfer stops shadowing the basis once the position is closed and repurchased"
#[tokio::test]
async fn an_inbound_transfer_stops_shadowing_the_basis_once_the_position_is_closed_and_repurchased()
{
    let db = fixture_db().await;
    let account = test_account(&db).await;
    let p = load_prices(&db).await;

    create_trade(&db, account, p.voo, dec!(10), days_ago(4), dec!(460)).await;
    let transfer_in = create_trade(&db, account, p.voo, dec!(5), days_ago(3), dec!(470)).await;
    set_trade_label(&db, transfer_in.entry_id, "Transfer").await; // moved in, unknown cost
    create_trade(&db, account, p.voo, dec!(-15), days_ago(2), dec!(480)).await; // fully closed
    create_trade(&db, account, p.voo, dec!(10), days_ago(1), dec!(490)).await; // repurchased

    let calculated = forward_calculator::calculate(&db, account, today(), None)
        .await
        .unwrap()
        .holdings;

    // While the transferred-in units are held, the basis is unknown.
    let while_held = holding_on(&calculated, p.voo, days_ago(3));
    assert!(while_held.cost_basis_unknown);
    assert_eq!(None, while_held.cost_basis);

    // After the position is fully closed and bought again, the new lot is known.
    let current = holding_on(&calculated, p.voo, today());
    assert!(!current.cost_basis_unknown);
    assert_eq!(Some(dec!(490)), current.cost_basis);
}

/// Sure: test/models/holding/forward_calculator_test.rb: "an inbound transfer is released even when the position crosses zero within a day"
#[tokio::test]
async fn an_inbound_transfer_is_released_even_when_the_position_crosses_zero_within_a_day() {
    let db = fixture_db().await;
    let account = test_account(&db).await;
    let p = load_prices(&db).await;

    create_trade(&db, account, p.voo, dec!(10), days_ago(4), dec!(460)).await;
    // All on the same day: transfer in, sell the whole position to zero, buy back.
    let transfer_in = create_trade(&db, account, p.voo, dec!(5), days_ago(2), dec!(480)).await;
    set_trade_label(&db, transfer_in.entry_id, "Transfer").await;
    create_trade(&db, account, p.voo, dec!(-15), days_ago(2), dec!(480)).await;
    create_trade(&db, account, p.voo, dec!(10), days_ago(2), dec!(480)).await;

    let calculated = calculate(&db, account).await;
    let current = holding_on(&calculated, p.voo, today());

    // The intra-day liquidation released the mark, so the repurchase is known.
    assert!(!current.cost_basis_unknown);
    assert_eq!(Some(dec!(480)), current.cost_basis);
}

/// Sure: test/models/holding/forward_calculator_test.rb: "a same-day sale and purchase stamped together replay the purchase first"
#[tokio::test]
async fn a_same_day_sale_and_purchase_stamped_together_replay_the_purchase_first() {
    let db = fixture_db().await;
    let account = test_account(&db).await;
    let p = load_prices(&db).await;

    create_trade(&db, account, p.voo, dec!(10), days_ago(4), dec!(100)).await;
    let sale = create_trade(&db, account, p.voo, dec!(-10), days_ago(2), dec!(480)).await;
    let purchase = create_trade(&db, account, p.voo, dec!(10), days_ago(2), dec!(200)).await;
    stamp_together(&db, &sale, &purchase).await;

    let calculated = calculate(&db, account).await;
    let current = holding_on(&calculated, p.voo, today());

    // 10 at 100 and 10 at 200 average to 150; selling 10 leaves 10 at 150. Had
    // the sale replayed first it would have sold the 100s and left 10 at 200.
    assert_eq!(Some(dec!(150)), current.cost_basis);
}

/// Sure: test/models/holding/forward_calculator_test.rb: "a same-day sale entered before a purchase replays first when their created_at differ"
#[tokio::test]
async fn a_same_day_sale_entered_before_a_purchase_replays_first_when_their_created_at_differ() {
    let db = fixture_db().await;
    let account = test_account(&db).await;
    let p = load_prices(&db).await;

    create_trade(&db, account, p.voo, dec!(10), days_ago(4), dec!(100)).await;
    let sale = create_trade(&db, account, p.voo, dec!(-10), days_ago(2), dec!(480)).await;
    let purchase = create_trade(&db, account, p.voo, dec!(10), days_ago(2), dec!(200)).await;
    set_created_at(&db, sale.entry_id, hours_ago(2)).await;
    set_created_at(&db, purchase.entry_id, hours_ago(1)).await;

    let calculated = calculate(&db, account).await;
    let current = holding_on(&calculated, p.voo, today());

    // The order the user entered them in is theirs to set.
    assert_eq!(Some(dec!(200)), current.cost_basis);
}

/// Sure: test/models/holding/forward_calculator_test.rb: "an acquisition fee is part of the cost basis"
#[tokio::test]
async fn an_acquisition_fee_is_part_of_the_cost_basis() {
    let db = fixture_db().await;
    let account = test_account(&db).await;
    let p = load_prices(&db).await;

    create_trade_fx(
        &db,
        account,
        p.voo,
        dec!(10),
        days_ago(1),
        dec!(460),
        "USD",
        dec!(20),
    )
    .await;

    let calculated = calculate(&db, account).await;
    let current = holding_on(&calculated, p.voo, today());

    // 10 * 460 + 20 = 4,620 for 10 units
    assert_eq!(Some(dec!(462)), current.cost_basis);
}

/// Sure: test/models/holding/forward_calculator_test.rb: "a foreign-currency price and fee are converted at the trade's own rate"
#[tokio::test]
async fn a_foreign_currency_price_and_fee_are_converted_at_the_trade_s_own_rate() {
    let db = fixture_db().await;
    let account = test_account(&db).await;
    let p = load_prices(&db).await;
    let trade_date = days_ago(1);
    create_rate(&db, "EUR", "USD", trade_date, dec!(2.0)).await;
    create_rate(&db, "EUR", "USD", today(), dec!(1.0)).await;

    create_trade_fx(
        &db,
        account,
        p.voo,
        dec!(10),
        trade_date,
        dec!(100),
        "EUR",
        dec!(10),
    )
    .await;

    let calculated = calculate(&db, account).await;
    let current = holding_on(&calculated, p.voo, today());

    // (10 * 100 + 10) EUR at 2.0 = 2,020 USD for 10 units, not 1,010 at today's rate
    assert_eq!(Some(dec!(202)), current.cost_basis);
}

/// Sure: test/models/holding/forward_calculator_test.rb: "a foreign purchase with no rate for its day leaves the basis unknown"
#[tokio::test]
async fn a_foreign_purchase_with_no_rate_for_its_day_leaves_the_basis_unknown() {
    let db = fixture_db().await;
    let account = test_account(&db).await;
    let p = load_prices(&db).await;
    // Sure stubs find_or_fetch_rate to nil: the database holds no EUR rate here.

    create_trade_fx(
        &db,
        account,
        p.voo,
        dec!(10),
        days_ago(1),
        dec!(100),
        "EUR",
        dec!(10),
    )
    .await;

    let calculated = calculate(&db, account).await;
    let current = holding_on(&calculated, p.voo, today());

    assert_eq!(None, current.cost_basis);
}

/// Sure: test/models/holding/forward_calculator_test.rb: "an account-currency lock wins over a same-date lock in another currency"
#[tokio::test]
async fn an_account_currency_lock_wins_over_a_same_date_lock_in_another_currency() {
    let db = fixture_db().await;
    let account = test_account(&db).await;
    let p = load_prices(&db).await;
    let lock_date = days_ago(1);
    create_rate(&db, "EUR", "USD", lock_date, dec!(2.0)).await;

    create_trade(&db, account, p.voo, dec!(10), days_ago(2), dec!(480)).await;
    for (price, amount, currency, cost_basis) in [
        (dec!(490), dec!(4900), "USD", dec!(300)),
        (dec!(245), dec!(2450), "EUR", dec!(100)),
    ] {
        sqlx::query(
            "INSERT INTO holdings (account_id, security_id, date, qty, price, amount, currency, \
               cost_basis, cost_basis_source, cost_basis_locked, created_at, updated_at) \
             VALUES ($1, $2, $3, 10, $4, $5, $6, $7, 'manual', true, now(), now())",
        )
        .bind(account)
        .bind(p.voo)
        .bind(lock_date)
        .bind(price)
        .bind(amount)
        .bind(currency)
        .bind(cost_basis)
        .execute(&*db)
        .await
        .unwrap();
    }

    let calculated = calculate(&db, account).await;
    let current = holding_on(&calculated, p.voo, today());

    // 300 USD as stated, not the EUR lock's 100 at 2.0 = 200
    assert_eq!(Some(dec!(300)), current.cost_basis);
}

/// Sure: test/models/holding/forward_calculator_test.rb: "a foreign purchase converts at the rate it carries when the table has none"
#[tokio::test]
async fn a_foreign_purchase_converts_at_the_rate_it_carries_when_the_table_has_none() {
    let db = fixture_db().await;
    let account = test_account(&db).await;
    let p = load_prices(&db).await;
    // Sure stubs find_or_fetch_rate to nil: the database holds no EUR rate here.

    let entry = create_trade_fx(
        &db,
        account,
        p.voo,
        dec!(10),
        days_ago(1),
        dec!(100),
        "EUR",
        dec!(10),
    )
    .await;
    set_trade_exchange_rate(&db, entry.entry_id, dec!(2.0)).await;

    let calculated = calculate(&db, account).await;
    let current = holding_on(&calculated, p.voo, today());

    // (10 * 100 + 10) EUR at the trade's own 2.0 = 2,020 USD for 10 units
    assert_eq!(Some(dec!(202)), current.cost_basis);
}

/// Sure: test/models/holding/forward_calculator_test.rb: "a disposal's price is returned without its fee"
#[tokio::test]
async fn a_disposal_s_price_is_returned_without_its_fee() {
    let db = fixture_db().await;
    let account = test_account(&db).await;
    let p = load_prices(&db).await;

    let sell = create_trade_fx(
        &db,
        account,
        p.voo,
        dec!(-5),
        days_ago(1),
        dec!(480),
        "USD",
        dec!(30),
    )
    .await;

    // The tracker never reads a disposal's price, so this is pinned on the helper directly.
    let inputs = load_inputs(&db, account, today(), false, None)
        .await
        .unwrap();
    let trade: &EntryTrade = inputs
        .cache
        .get_trades(Some(days_ago(1)))
        .into_iter()
        .find(|t| t.entry.id == sell.entry_id)
        .expect("the sale is in the cache");
    let price = effective_trade_price(
        &inputs.account,
        inputs.cache.rates(),
        &trade.trade,
        days_ago(1),
    );

    assert_eq!(Some(dec!(480)), price);
}

/// Sure: test/models/holding/forward_calculator_test.rb: "offline tickers sync holdings based on most recent trade price"
#[tokio::test]
async fn offline_tickers_sync_holdings_based_on_most_recent_trade_price() {
    let db = fixture_db().await;
    let account = test_account(&db).await;
    let offline = create_ticker(&db, "OFFLINE", "Offline Ticker").await;

    create_trade(&db, account, offline, dec!(1), days_ago(3), dec!(90)).await;
    create_trade(&db, account, offline, dec!(1), days_ago(1), dec!(100)).await;

    let expected = [
        (offline, days_ago(3), dec!(1), dec!(90), dec!(90)),
        (offline, days_ago(2), dec!(1), dec!(90), dec!(90)),
        (offline, days_ago(1), dec!(2), dec!(100), dec!(200)),
        (offline, today(), dec!(2), dec!(100), dec!(200)),
    ];

    let calculated = calculate(&db, account).await;

    assert_eq!(expected.len(), calculated.len());
    let expected: Vec<(Uuid, NaiveDate, Decimal4, Decimal4, Decimal4)> = expected.to_vec();
    assert_holdings(&expected, &calculated);
}

/// Sure: test/models/holding/forward_calculator_test.rb: "a 2-for-1 split doubles the shares from the ex-date and halves the cost per share"
#[tokio::test]
async fn a_2_for_1_split_doubles_the_shares_from_the_ex_date_and_halves_the_cost_per_share() {
    let db = fixture_db().await;
    let account = test_account(&db).await;
    let security = split_security(&db, "SPLT", dec!(100), dec!(50)).await;
    create_trade(&db, account, security, dec!(10), days_ago(4), dec!(100)).await;
    add_split(&db, security, days_ago(2), 2, 1).await;

    let calculated = calculate(&db, account).await;
    let day_before = holding_on(&calculated, security, days_ago(3));
    let ex_day = holding_on(&calculated, security, days_ago(2));

    assert_eq!([dec!(10), dec!(20)], [day_before.qty, ex_day.qty]);
    assert_eq!(
        [Some(dec!(100)), Some(dec!(50))],
        [day_before.cost_basis, ex_day.cost_basis]
    );
    assert_eq!(
        day_before.qty * day_before.cost_basis.unwrap(),
        ex_day.qty * ex_day.cost_basis.unwrap(),
        "total cost is unchanged by a split"
    );
    assert_eq!(dec!(20), holding_on(&calculated, security, today()).qty);
}

/// Sure: test/models/holding/forward_calculator_test.rb: "a trade on the ex-date is in post-split shares, applied after the split"
#[tokio::test]
async fn a_trade_on_the_ex_date_is_in_post_split_shares_applied_after_the_split() {
    let db = fixture_db().await;
    let account = test_account(&db).await;
    let security = split_security(&db, "SPLT", dec!(100), dec!(50)).await;
    create_trade(&db, account, security, dec!(10), days_ago(4), dec!(100)).await;
    create_trade(&db, account, security, dec!(5), days_ago(2), dec!(50)).await;
    add_split(&db, security, days_ago(2), 2, 1).await;

    let calculated = calculate(&db, account).await;
    let ex_day = holding_on(&calculated, security, days_ago(2));

    // 10 become 20 at the open, then 5 are bought: 25 shares that cost 1,250.
    assert_eq!(dec!(25), ex_day.qty);
    assert_eq!(Some(dec!(50)), ex_day.cost_basis);
}

/// Sure: test/models/holding/forward_calculator_test.rb: "a 1-for-10 reverse split cuts the shares from the ex-date and keeps the total cost"
#[tokio::test]
async fn a_1_for_10_reverse_split_cuts_the_shares_from_the_ex_date_and_keeps_the_total_cost() {
    let db = fixture_db().await;
    let account = test_account(&db).await;
    let security = split_security(&db, "SPLT", dec!(5), dec!(50)).await;
    create_trade(&db, account, security, dec!(100), days_ago(4), dec!(5)).await;
    add_split(&db, security, days_ago(2), 1, 10).await;

    let calculated = calculate(&db, account).await;
    let day_before = holding_on(&calculated, security, days_ago(3));
    let ex_day = holding_on(&calculated, security, days_ago(2));

    assert_eq!([dec!(100), dec!(10)], [day_before.qty, ex_day.qty]);
    assert_eq!(
        [Some(dec!(5)), Some(dec!(50))],
        [day_before.cost_basis, ex_day.cost_basis]
    );
}

/// Sure: test/models/holding/forward_calculator_test.rb: "a 1-for-3 reverse split of three shares leaves exactly one"
#[tokio::test]
async fn a_1_for_3_reverse_split_of_three_shares_leaves_exactly_one() {
    let db = fixture_db().await;
    let account = test_account(&db).await;
    let security = split_security(&db, "SPLT", dec!(10), dec!(30)).await;
    create_trade(&db, account, security, dec!(3), days_ago(4), dec!(10)).await;
    add_split(&db, security, days_ago(2), 1, 3).await;

    let calculated = calculate(&db, account).await;

    assert_eq!(dec!(1), holding_on(&calculated, security, days_ago(2)).qty);
}

/// Sure: test/models/holding/forward_calculator_test.rb: "a split on a security held in two accounts applies once in each"
#[tokio::test]
async fn a_split_on_a_security_held_in_two_accounts_applies_once_in_each() {
    let db = fixture_db().await;
    let security = split_security(&db, "SPLT", dec!(100), dec!(50)).await;
    let account = test_account(&db).await;
    let other = create_account(&db, identify("dylan_family"), "Other", "USD", 0).await;
    create_trade(&db, account, security, dec!(10), days_ago(4), dec!(100)).await;
    create_trade(&db, other, security, dec!(3), days_ago(4), dec!(100)).await;
    add_split(&db, security, days_ago(2), 2, 1).await;

    let calculated = calculate(&db, account).await;
    let other_calculated = calculate(&db, other).await;
    let other_on = |day: NaiveDate| holding_on(&other_calculated, security, day);

    assert_eq!(
        [dec!(10), dec!(20)],
        [
            holding_on(&calculated, security, days_ago(3)).qty,
            holding_on(&calculated, security, days_ago(2)).qty
        ]
    );
    assert_eq!(
        [dec!(3), dec!(6)],
        [other_on(days_ago(3)).qty, other_on(days_ago(2)).qty]
    );
    assert_eq!(
        [Some(dec!(100)), Some(dec!(50))],
        [
            other_on(days_ago(3)).cost_basis,
            other_on(days_ago(2)).cost_basis
        ]
    );
}

/// Sure: test/models/holding/forward_calculator_test.rb: "a split on one security leaves every other security's holdings as they were"
#[tokio::test]
async fn a_split_on_one_security_leaves_every_other_security_s_holdings_as_they_were() {
    let db = fixture_db().await;
    let account = test_account(&db).await;
    let p = load_prices(&db).await;
    create_trade(&db, account, p.voo, dec!(10), days_ago(3), dec!(470)).await;
    create_trade(&db, account, p.wmt, dec!(100), days_ago(3), dec!(100)).await;
    let voo_rows = |holdings: &[HoldingData]| -> Vec<(
        NaiveDate,
        rust_decimal::Decimal,
        rust_decimal::Decimal,
        Option<rust_decimal::Decimal>,
    )> {
        holdings
            .iter()
            .filter(|h| h.security_id == p.voo)
            .map(|h| (h.date, h.qty, h.amount, h.cost_basis))
            .collect()
    };

    let before = voo_rows(&calculate(&db, account).await);
    add_split(&db, p.wmt, days_ago(2), 2, 1).await;
    let after = calculate(&db, account).await;

    assert_eq!(before, voo_rows(&after));
    assert_eq!(
        dec!(200),
        holding_on(&after, p.wmt, today()).qty,
        "the split security itself did change"
    );
}

/// Sure: test/models/holding/forward_calculator_test.rb: "a split still lands when the ex-date and every day after it has no price"
#[tokio::test]
async fn a_split_still_lands_when_the_ex_date_and_every_day_after_it_has_no_price() {
    let db = fixture_db().await;
    let account = test_account(&db).await;
    let security = create_ticker(&db, "GAPS", "Gapfill Split").await;
    create_price(&db, security, days_ago(5), dec!(100), "USD").await;
    create_trade(&db, account, security, dec!(10), days_ago(5), dec!(100)).await;
    add_split(&db, security, days_ago(2), 2, 1).await;

    let calculated = calculate(&db, account).await;
    let today_holding = holding_on(&calculated, security, today());

    assert_eq!(
        dec!(20),
        today_holding.qty,
        "the split doubled the position even though no price was published"
    );
    assert_eq!(
        dec!(50),
        today_holding.price,
        "a split moves no money, so the carried price halves with the count"
    );
    assert_eq!(Some(dec!(50)), today_holding.cost_basis);
    assert_eq!(
        dec!(1000),
        today_holding.amount,
        "the position is worth what it was worth before the split"
    );
}

/// Sure: test/models/holding/forward_calculator_test.rb: "selling every representable share of a split position clears the unknown basis"
#[tokio::test]
async fn selling_every_representable_share_of_a_split_position_clears_the_unknown_basis() {
    let db = fixture_db().await;
    let account = test_account(&db).await;
    let security = create_ticker(&db, "FRAC", "Fractional").await;
    for day in days_between(days_ago(6), today()) {
        create_price(&db, security, day, dec!(150), "USD").await;
    }

    let transfer_in = create_trade(&db, account, security, dec!(10), days_ago(6), dec!(10)).await;
    set_trade_label(&db, transfer_in.entry_id, "Transfer").await; // moved in, unknown cost
    add_split(&db, security, days_ago(4), 1, 3).await;
    create_trade(
        &db,
        account,
        security,
        dec!(-3.333333333333333333),
        days_ago(2),
        dec!(150),
    )
    .await;
    create_trade(&db, account, security, dec!(1), days_ago(1), dec!(150)).await;

    let calculated = calculate(&db, account).await;
    let today_holding = holding_on(&calculated, security, today());

    assert_eq!(
        dec!(1),
        today_holding.qty,
        "the sell cleared the position exactly"
    );
    assert_eq!(
        Some(dec!(150)),
        today_holding.cost_basis,
        "the repurchase starts from a clean basis"
    );
    assert!(
        !today_holding.cost_basis_unknown,
        "the transfer's mark is released once the position is closed"
    );
}

/// Sure: test/models/holding/forward_calculator_test.rb: "a price kept at 1:1 stays marked on every day it is carried to"
/// (Sure stubs `ExchangeRate.find_or_fetch_rate` to nil; no EUR rate is stored here)
#[tokio::test]
async fn a_price_kept_at_1_1_stays_marked_on_every_day_it_is_carried_to() {
    let db = fixture_db().await;
    let account = test_account(&db).await;
    destroy_rates(&db).await;
    let euro = create_ticker(&db, "EURS", "Euro listed").await;
    let dollar = create_ticker(&db, "USDS", "Dollar listed").await;
    create_price(&db, euro, days_ago(5), dec!(100), "EUR").await;
    create_price(&db, dollar, days_ago(5), dec!(100), "USD").await;
    create_trade(&db, account, euro, dec!(10), days_ago(5), dec!(100)).await;
    create_trade(&db, account, dollar, dec!(10), days_ago(5), dec!(100)).await;
    add_split(&db, euro, days_ago(2), 2, 1).await;

    let calculated = calculate(&db, account).await;

    assert!(
        calculated
            .iter()
            .filter(|h| h.security_id == euro)
            .all(|h| h.price_at_parity),
        "priced day, carried days and the split day"
    );
    assert!(
        !calculated
            .iter()
            .filter(|h| h.security_id == dollar)
            .any(|h| h.price_at_parity)
    );
}
