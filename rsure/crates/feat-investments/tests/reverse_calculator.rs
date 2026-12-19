//! Port of test/models/holding/reverse_calculator_test.rb. Each test keeps Sure's setup, values and
//! assertions, in Sure's order. Sure's `OpenStruct` snapshot is a `PortfolioSnapshot::from_parts`;
//! its private `precompute_cost_basis` and `cost_basis_for` are the public methods of the same name.

mod common;

use std::collections::HashMap;

use chrono::NaiveDate;
use common::*;
use feat_investments::engine::cost_book::{CalcInputs, load_inputs};
use feat_investments::engine::holding_data::HoldingData;
use feat_investments::engine::lot_book::{CostBasisMethod, LotBook};
use feat_investments::engine::portfolio_cache::AccountCtx;
use feat_investments::engine::portfolio_snapshot::PortfolioSnapshot;
use feat_investments::engine::reverse_calculator::{self, ReverseCalculator};
use kernel::db::Db;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use uuid::Uuid;

/// `families(:empty).accounts.create!(name: "Test", balance: 20000, currency: "USD")`.
async fn test_account(db: &Db) -> Uuid {
    create_account(db, empty_family(), "Test", "USD", 20000).await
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

/// `OpenStruct.new(to_h: { id => qty, ... })`: a snapshot with no effective dates.
fn snapshot_of(entries: &[(Uuid, Decimal)]) -> PortfolioSnapshot {
    PortfolioSnapshot::from_parts(entries.to_vec(), HashMap::new())
}

/// The reverse calculation as of the real date, over `snapshot`.
async fn reverse(db: &Db, account: Uuid, snapshot: &PortfolioSnapshot) -> Vec<HoldingData> {
    reverse_calculator::calculate(db, account, today(), None, snapshot)
        .await
        .unwrap()
        .holdings
}

/// `Holding::ReverseCalculator.new(@account, portfolio_snapshot:)` loaded as of the real date, held
/// until the test has built its calculator, so `precompute_cost_basis` can run on it.
struct Loaded {
    inputs: CalcInputs,
    snapshot: PortfolioSnapshot,
}

async fn loaded(db: &Db, account: Uuid, snapshot: PortfolioSnapshot) -> Loaded {
    let inputs = load_inputs(db, account, today(), true, None).await.unwrap();
    Loaded { inputs, snapshot }
}

/// The calculator Sure builds, with the lot book Sure uses.
fn new_calculator(
    loaded: &Loaded,
) -> ReverseCalculator<'_, LotBook, fn(CostBasisMethod) -> LotBook> {
    ReverseCalculator::new(
        &loaded.inputs,
        &loaded.snapshot,
        None,
        today(),
        LotBook::new as fn(CostBasisMethod) -> LotBook,
    )
}

/// `calculator_with_trades(security, held:)`: the trades the test has made, the snapshot holding
/// `held` of the security, then `precompute_cost_basis`.
async fn calculator_with_trades(db: &Db, account: Uuid, security: Uuid, held: Decimal) -> Loaded {
    loaded(db, account, snapshot_of(&[(security, held)])).await
}

/// `Security::Split.create!(... source: "manual")`.
async fn add_split(db: &Db, security: Uuid, ex_date: NaiveDate, numerator: i32, denominator: i32) {
    create_split(db, security, ex_date, numerator, denominator).await;
}

/// `split_security(before:, after:)`: prices `before` up to the day before the ex-date, then `after`.
async fn split_security(db: &Db, ticker: &str, before: Decimal, after: Decimal) -> Uuid {
    let security = create_ticker(db, ticker, "Split Test").await;
    for day in days_between(days_ago(5), today()) {
        let price = if day < days_ago(2) { before } else { after };
        create_price(db, security, day, price, "USD").await;
    }
    security
}

/// `reverse_holdings(security, today_qty:)`: today's row from the provider, then the calculation
/// over a snapshot holding `today_qty`, by date.
async fn reverse_holdings(
    db: &Db,
    account: Uuid,
    security: Uuid,
    today_qty: Decimal,
) -> HashMap<NaiveDate, HoldingData> {
    let price: Decimal = sqlx::query_scalar(
        "SELECT price FROM security_prices WHERE security_id = $1 AND date = $2",
    )
    .bind(security)
    .bind(today())
    .fetch_one(db)
    .await
    .unwrap();
    create_holding(
        db,
        account,
        security,
        today(),
        today_qty,
        price,
        today_qty * price,
        "USD",
        None,
    )
    .await;
    let snapshot = snapshot_of(&[(security, today_qty)]);
    reverse(db, account, &snapshot)
        .await
        .into_iter()
        .filter(|h| h.security_id == security)
        .map(|h| (h.date, h))
        .collect()
}

/// `@account.entries.create!(entryable: Valuation.new(kind:))`: an entry that only sets the start.
async fn create_valuation_entry(
    db: &Db,
    account: Uuid,
    date: NaiveDate,
    amount: Decimal,
    kind: &str,
) {
    let valuation_id: Uuid = sqlx::query_scalar(
        "INSERT INTO valuations (kind, created_at, updated_at) VALUES ($1, now(), now()) RETURNING id",
    )
    .bind(kind)
    .fetch_one(db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO entries (account_id, name, date, amount, currency, entryable_type, entryable_id, \
           created_at, updated_at) \
         VALUES ($1, 'Opening', $2, $3, 'USD', 'Valuation', $4, now(), now())",
    )
    .bind(account)
    .bind(date)
    .bind(amount)
    .bind(valuation_id)
    .execute(db)
    .await
    .unwrap();
}

/// `load_prices`: VOO, WMT and AMZN, a price for each of the last five days.
async fn load_prices(db: &Db) -> (Uuid, Uuid, Uuid) {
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

    (voo, wmt, amzn)
}

/// `load_today_portfolio`: the prices, and today's VOO and WMT rows from the provider.
async fn load_today_portfolio(db: &Db, account: Uuid) -> (Uuid, Uuid, Uuid) {
    let (voo, wmt, amzn) = load_prices(db).await;
    create_holding(
        db,
        account,
        voo,
        today(),
        dec!(10),
        dec!(500),
        dec!(5000),
        "USD",
        None,
    )
    .await;
    create_holding(
        db,
        account,
        wmt,
        today(),
        dec!(100),
        dec!(100),
        dec!(10000),
        "USD",
        None,
    )
    .await;
    (voo, wmt, amzn)
}

/// Sure: test/models/holding/reverse_calculator_test.rb: "no holdings"
#[tokio::test]
async fn no_holdings() {
    let db = fixture_db().await;
    let account = test_account(&db).await;

    let calculated = reverse(&db, account, &snapshot_of(&[])).await;
    assert!(calculated.is_empty());
}

/// Sure: test/models/holding/reverse_calculator_test.rb: "holding generation respects user timezone and last generated date is current user date"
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

    // Today's holdings (provided)
    create_holding(
        &db,
        account,
        voo,
        date("2025-01-04"),
        dec!(10),
        dec!(500),
        dec!(5000),
        "USD",
        None,
    )
    .await;

    create_trade(&db, account, voo, dec!(10), date("2025-01-03"), dec!(500)).await;

    let expected = vec![
        ("2025-01-02".to_string(), dec!(0)),
        ("2025-01-03".to_string(), dec!(5000)),
        ("2025-01-04".to_string(), dec!(5000)),
    ];
    // Mock snapshot with the holdings we created
    let snapshot = snapshot_of(&[(voo, dec!(10))]);
    let mut calculated = reverse_calculator::calculate(&db, account, user_today, None, &snapshot)
        .await
        .unwrap()
        .holdings;
    calculated.sort_by_key(|h| h.date);

    let actual: Vec<(String, Decimal)> = calculated
        .iter()
        .map(|b| (b.date.to_string(), b.amount))
        .collect();
    assert_eq!(expected, actual);
}

/// Sure: test/models/holding/reverse_calculator_test.rb: "reverse portfolio with trades but without current day holdings"
#[tokio::test]
async fn reverse_portfolio_with_trades_but_without_current_day_holdings() {
    let db = fixture_db().await;
    let account = test_account(&db).await;
    let voo = create_ticker(&db, "VOO", "Vanguard S&P 500 ETF").await;
    create_price(&db, voo, today(), dec!(470), "USD").await;
    create_price(&db, voo, days_ago(1), dec!(470), "USD").await;

    create_trade(&db, account, voo, dec!(-10), today(), dec!(470)).await;

    // Mock empty portfolio since no current day holdings
    let snapshot = snapshot_of(&[(voo, dec!(0))]);
    let calculated = reverse(&db, account, &snapshot).await;
    assert_eq!(2, calculated.len());
}

/// Sure: test/models/holding/reverse_calculator_test.rb: "reverse portfolio calculation"
#[tokio::test]
async fn reverse_portfolio_calculation() {
    let db = fixture_db().await;
    let account = test_account(&db).await;
    let (voo, wmt, amzn) = load_today_portfolio(&db, account).await;

    // Build up to 10 shares of VOO (current value $5000)
    create_trade(&db, account, voo, dec!(20), days_ago(3), dec!(470)).await;
    create_trade(&db, account, voo, dec!(-15), days_ago(2), dec!(480)).await;
    create_trade(&db, account, voo, dec!(5), days_ago(1), dec!(490)).await;

    // Amazon won't exist in current holdings because qty is zero, but should show up in historical portfolio
    create_trade(&db, account, amzn, dec!(1), days_ago(2), dec!(200)).await;
    create_trade(&db, account, amzn, dec!(-1), days_ago(1), dec!(200)).await;

    // Build up to 100 shares of WMT (current value $10000)
    create_trade(&db, account, wmt, dec!(100), days_ago(1), dec!(100)).await;

    let expected = [
        // 4 days ago
        (voo, days_ago(4), dec!(0), dec!(460), dec!(0)),
        (wmt, days_ago(4), dec!(0), dec!(100), dec!(0)),
        (amzn, days_ago(4), dec!(0), dec!(200), dec!(0)),
        // 3 days ago
        (voo, days_ago(3), dec!(20), dec!(470), dec!(9400)),
        (wmt, days_ago(3), dec!(0), dec!(100), dec!(0)),
        (amzn, days_ago(3), dec!(0), dec!(200), dec!(0)),
        // 2 days ago
        (voo, days_ago(2), dec!(5), dec!(480), dec!(2400)),
        (wmt, days_ago(2), dec!(0), dec!(100), dec!(0)),
        (amzn, days_ago(2), dec!(1), dec!(200), dec!(200)),
        // 1 day ago
        (voo, days_ago(1), dec!(10), dec!(490), dec!(4900)),
        (wmt, days_ago(1), dec!(100), dec!(100), dec!(10000)),
        (amzn, days_ago(1), dec!(0), dec!(200), dec!(0)),
        // Today
        (voo, today(), dec!(10), dec!(500), dec!(5000)),
        (wmt, today(), dec!(100), dec!(100), dec!(10000)),
        (amzn, today(), dec!(0), dec!(200), dec!(0)),
    ];

    // Mock snapshot with today's portfolio from load_today_portfolio
    let snapshot = snapshot_of(&[(voo, dec!(10)), (wmt, dec!(100)), (amzn, dec!(0))]);
    let calculated = reverse(&db, account, &snapshot).await;

    assert_eq!(expected.len(), calculated.len());

    for (security_id, day, qty, price, amount) in expected {
        let entry = calculated
            .iter()
            .find(|c| c.security_id == security_id && c.date == day);
        assert!(
            entry.is_some(),
            "No calculated entry for security_id={security_id} on {day}"
        );
        let entry = entry.expect("asserted above");

        assert_eq!(
            qty, entry.qty,
            "Qty mismatch for security_id={security_id} on {day}"
        );
        assert_eq!(
            price, entry.price,
            "Price mismatch for security_id={security_id} on {day}"
        );
        assert_eq!(
            amount, entry.amount,
            "Amount mismatch for security_id={security_id} on {day}"
        );
    }
}

/// Sure: test/models/holding/reverse_calculator_test.rb: "current day holdings always match provided holdings and prices"
#[tokio::test]
async fn current_day_holdings_always_match_provided_holdings_and_prices() {
    let db = fixture_db().await;
    let account = test_account(&db).await;

    let wmt = create_ticker(&db, "WMT", "Walmart Inc.").await;
    create_trade(&db, account, wmt, dec!(50), days_ago(1), dec!(98)).await;

    create_holding(
        &db,
        account,
        wmt,
        today(),
        dec!(50),
        dec!(100),
        dec!(5000),
        "USD",
        None,
    )
    .await;

    create_price(&db, wmt, today(), dec!(102), "USD").await; // This price should be ignored on current day
    create_price(&db, wmt, days_ago(1), dec!(98), "USD").await; // This price will be used for historical holding calculation
    create_price(&db, wmt, days_ago(2), dec!(95), "USD").await; // This price will be used for historical holding calculation

    let expected = [
        (wmt, days_ago(2), dec!(0), dec!(95), dec!(0)), // Uses market price, empty holding
        (wmt, days_ago(1), dec!(50), dec!(98), dec!(4900)), // Uses market price
        (wmt, today(), dec!(50), dec!(100), dec!(5000)), // Uses holding price, not market price
    ];

    // Mock snapshot with WMT holding from the test setup
    let snapshot = snapshot_of(&[(wmt, dec!(50))]);
    let calculated = reverse(&db, account, &snapshot).await;

    assert_eq!(expected.len(), calculated.len());

    for (security_id, day, qty, price, amount) in expected {
        let entry = calculated
            .iter()
            .find(|c| c.security_id == security_id && c.date == day);
        assert!(
            entry.is_some(),
            "No calculated entry for security_id={security_id} on {day}"
        );
        let entry = entry.expect("asserted above");

        assert_eq!(
            qty, entry.qty,
            "Qty mismatch for security_id={security_id} on {day}"
        );
        assert_eq!(
            price, entry.price,
            "Price mismatch for security_id={security_id} on {day}"
        );
        assert_eq!(
            amount, entry.amount,
            "Amount mismatch for security_id={security_id} on {day}"
        );
    }
}

/// Sure: test/models/holding/reverse_calculator_test.rb: "cost_basis_for returns nil when there are no buy trades"
#[tokio::test]
async fn cost_basis_for_returns_nil_when_there_are_no_buy_trades() {
    let db = fixture_db().await;
    let account = test_account(&db).await;
    let security = create_ticker(&db, "TST", "Test").await;
    let l = calculator_with_trades(&db, account, security, dec!(10)).await;
    let mut calc = new_calculator(&l);
    calc.precompute_cost_basis();

    assert_eq!(None, calc.cost_basis_for(security, today()));
}

/// Sure: test/models/holding/reverse_calculator_test.rb: "cost_basis_for returns nil for dates before the first buy"
#[tokio::test]
async fn cost_basis_for_returns_nil_for_dates_before_the_first_buy() {
    let db = fixture_db().await;
    let account = test_account(&db).await;
    let security = create_ticker(&db, "TST", "Test").await;
    let buy_date = days_ago(5);

    create_trade(&db, account, security, dec!(10), buy_date, dec!(100)).await;
    let l = calculator_with_trades(&db, account, security, dec!(10)).await;
    let mut calc = new_calculator(&l);
    calc.precompute_cost_basis();

    assert_eq!(
        None,
        calc.cost_basis_for(security, buy_date - chrono::Duration::days(1))
    );
}

/// Sure: test/models/holding/reverse_calculator_test.rb: "cost_basis_for returns weighted average cost on buy date"
#[tokio::test]
async fn cost_basis_for_returns_weighted_average_cost_on_buy_date() {
    let db = fixture_db().await;
    let account = test_account(&db).await;
    let security = create_ticker(&db, "TST", "Test").await;
    let buy_date = days_ago(5);

    create_trade(&db, account, security, dec!(10), buy_date, dec!(100)).await;
    let l = calculator_with_trades(&db, account, security, dec!(10)).await;
    let mut calc = new_calculator(&l);
    calc.precompute_cost_basis();

    assert_eq!(Some(dec!(100)), calc.cost_basis_for(security, buy_date));
}

/// Sure: test/models/holding/reverse_calculator_test.rb: "cost_basis_for includes the fee charged on an acquisition"
#[tokio::test]
async fn cost_basis_for_includes_the_fee_charged_on_an_acquisition() {
    let db = fixture_db().await;
    let account = test_account(&db).await;
    let security = create_ticker(&db, "TST", "Test").await;
    let buy_date = days_ago(5);

    create_trade_fx(
        &db,
        account,
        security,
        dec!(10),
        buy_date,
        dec!(100),
        "USD",
        dec!(25),
    )
    .await;
    let l = calculator_with_trades(&db, account, security, dec!(10)).await;
    let mut calc = new_calculator(&l);
    calc.precompute_cost_basis();

    // 10 * 100 + 25 = 1,025 for 10 units
    assert_eq!(Some(dec!(102.5)), calc.cost_basis_for(security, buy_date));
}

/// Sure: test/models/holding/reverse_calculator_test.rb: "cost_basis_for carries forward to dates between buys"
#[tokio::test]
async fn cost_basis_for_carries_forward_to_dates_between_buys() {
    let db = fixture_db().await;
    let account = test_account(&db).await;
    let security = create_ticker(&db, "TST", "Test").await;
    let first_buy = days_ago(10);
    let second_buy = days_ago(3);

    create_trade(&db, account, security, dec!(10), first_buy, dec!(100)).await;
    create_trade(&db, account, security, dec!(5), second_buy, dec!(130)).await;
    let l = calculator_with_trades(&db, account, security, dec!(15)).await;
    let mut calc = new_calculator(&l);
    calc.precompute_cost_basis();

    // Between the two buys, cost basis is from the first buy only
    assert_eq!(
        Some(dec!(100)),
        calc.cost_basis_for(security, first_buy + chrono::Duration::days(1))
    );
    assert_eq!(
        Some(dec!(100)),
        calc.cost_basis_for(security, second_buy - chrono::Duration::days(1))
    );

    // After second buy: WAC = (10*100 + 5*130) / 15 = 110.0
    assert_eq!(Some(dec!(110)), calc.cost_basis_for(security, second_buy));
    assert_eq!(Some(dec!(110)), calc.cost_basis_for(security, today()));
}

/// Sure: test/models/holding/reverse_calculator_test.rb: "cost_basis_for accumulates multiple buys on the same date"
#[tokio::test]
async fn cost_basis_for_accumulates_multiple_buys_on_the_same_date() {
    let db = fixture_db().await;
    let account = test_account(&db).await;
    let security = create_ticker(&db, "TST", "Test").await;
    let buy_date = days_ago(5);

    create_trade(&db, account, security, dec!(10), buy_date, dec!(100)).await;
    create_trade(&db, account, security, dec!(5), buy_date, dec!(130)).await;
    let l = calculator_with_trades(&db, account, security, dec!(15)).await;
    let mut calc = new_calculator(&l);
    calc.precompute_cost_basis();

    // WAC = (10*100 + 5*130) / 15 = 110.0 — not the intermediate value after only the first trade
    assert_eq!(Some(dec!(110)), calc.cost_basis_for(security, buy_date));
}

/// Sure: test/models/holding/reverse_calculator_test.rb: "cost_basis_for ignores sell trades"
#[tokio::test]
async fn cost_basis_for_ignores_sell_trades() {
    let db = fixture_db().await;
    let account = test_account(&db).await;
    let security = create_ticker(&db, "TST", "Test").await;
    let buy_date = days_ago(10);
    let sell_date = days_ago(5);

    create_trade(&db, account, security, dec!(10), buy_date, dec!(100)).await;
    create_trade(&db, account, security, dec!(-5), sell_date, dec!(120)).await;
    let l = calculator_with_trades(&db, account, security, dec!(10)).await;
    let mut calc = new_calculator(&l);
    calc.precompute_cost_basis();

    // Sell does not change cost basis
    assert_eq!(Some(dec!(100)), calc.cost_basis_for(security, sell_date));
    assert_eq!(Some(dec!(100)), calc.cost_basis_for(security, today()));
}

/// Sure: test/models/holding/reverse_calculator_test.rb: "cost_basis_for is nil while fully sold and resets after repurchase"
#[tokio::test]
async fn cost_basis_for_is_nil_while_fully_sold_and_resets_after_repurchase() {
    let db = fixture_db().await;
    let account = test_account(&db).await;
    let security = create_ticker(&db, "TST", "Test").await;
    let buy_date = days_ago(10);
    let sell_all_date = days_ago(6);
    let rebuy_date = days_ago(3);

    create_trade(&db, account, security, dec!(10), buy_date, dec!(100)).await;
    create_trade(&db, account, security, dec!(-10), sell_all_date, dec!(130)).await; // fully sold
    create_trade(&db, account, security, dec!(10), rebuy_date, dec!(150)).await; // repurchased
    let l = calculator_with_trades(&db, account, security, dec!(10)).await;
    let mut calc = new_calculator(&l);
    calc.precompute_cost_basis();

    assert_eq!(Some(dec!(100)), calc.cost_basis_for(security, buy_date));
    // Fully sold: no basis, not the stale $100 carried forward from the first buy
    assert_eq!(None, calc.cost_basis_for(security, sell_all_date));
    assert_eq!(
        None,
        calc.cost_basis_for(security, rebuy_date - chrono::Duration::days(1))
    );
    // Repurchased lot stands alone at $150, not (100 + 150) / 2 = $125
    assert_eq!(Some(dec!(150)), calc.cost_basis_for(security, rebuy_date));
    assert_eq!(Some(dec!(150)), calc.cost_basis_for(security, today()));
}

/// Sure: test/models/holding/reverse_calculator_test.rb: "cost_basis_for relieves an outbound transfer instead of contaminating a later buy"
#[tokio::test]
async fn cost_basis_for_relieves_an_outbound_transfer_instead_of_contaminating_a_later_buy() {
    let db = fixture_db().await;
    let account = test_account(&db).await;
    let security = create_ticker(&db, "TST", "Test").await;
    let buy_date = days_ago(10);
    let transfer_date = days_ago(6);
    let rebuy_date = days_ago(3);

    create_trade(&db, account, security, dec!(10), buy_date, dec!(100)).await;
    let transfer_out =
        create_trade(&db, account, security, dec!(-10), transfer_date, dec!(120)).await;
    set_trade_label(&db, transfer_out.entry_id, "Transfer").await; // transferred out, not sold
    create_trade(&db, account, security, dec!(10), rebuy_date, dec!(150)).await;
    let l = calculator_with_trades(&db, account, security, dec!(10)).await;
    let mut calc = new_calculator(&l);
    calc.precompute_cost_basis();

    // Transferred-out lot is relieved, so the repurchase stands alone at $150.
    assert_eq!(Some(dec!(150)), calc.cost_basis_for(security, rebuy_date));
    assert_eq!(Some(dec!(150)), calc.cost_basis_for(security, today()));
}

/// Sure: test/models/holding/reverse_calculator_test.rb: "cost_basis_for clears the unknown state once a transferred-in position is fully closed"
#[tokio::test]
async fn cost_basis_for_clears_the_unknown_state_once_a_transferred_in_position_is_fully_closed() {
    let db = fixture_db().await;
    let account = test_account(&db).await;
    let security = create_ticker(&db, "TST", "Test").await;
    let buy_date = days_ago(12);
    let transfer_date = days_ago(9);
    let close_date = days_ago(6);
    let rebuy_date = days_ago(3);

    create_trade(&db, account, security, dec!(10), buy_date, dec!(100)).await;
    let transfer_in = create_trade(&db, account, security, dec!(5), transfer_date, dec!(120)).await;
    set_trade_label(&db, transfer_in.entry_id, "Transfer").await; // moved in, unknown cost
    create_trade(&db, account, security, dec!(-15), close_date, dec!(130)).await; // fully closed
    create_trade(&db, account, security, dec!(10), rebuy_date, dec!(150)).await; // repurchased
    let l = calculator_with_trades(&db, account, security, dec!(10)).await;
    let mut calc = new_calculator(&l);
    calc.precompute_cost_basis();

    // Trades net to 10, matching the 10-share snapshot, so the position really does
    // hit zero at the close before the repurchase.
    // Unknown while the transferred-in units are held
    assert_eq!(None, calc.cost_basis_for(security, transfer_date));
    assert_eq!(
        None,
        calc.cost_basis_for(security, close_date - chrono::Duration::days(1))
    );
    // Known again once the position is fully closed and bought back
    assert_eq!(Some(dec!(150)), calc.cost_basis_for(security, rebuy_date));
    assert_eq!(Some(dec!(150)), calc.cost_basis_for(security, today()));
}

/// Sure: test/models/holding/reverse_calculator_test.rb: "cost_basis_for keeps a transferred position unknown when opening shares prevent liquidation"
#[tokio::test]
async fn cost_basis_for_keeps_a_transferred_position_unknown_when_opening_shares_prevent_liquidation()
 {
    let db = fixture_db().await;
    let account = test_account(&db).await;
    let security = create_ticker(&db, "TST", "Test").await;
    let buy_date = days_ago(12);
    let transfer_date = days_ago(9);
    let sell_date = days_ago(6);
    let rebuy_date = days_ago(3);

    create_trade(&db, account, security, dec!(10), buy_date, dec!(100)).await;
    let transfer_in = create_trade(&db, account, security, dec!(5), transfer_date, dec!(120)).await;
    set_trade_label(&db, transfer_in.entry_id, "Transfer").await; // moved in, unknown cost
    create_trade(&db, account, security, dec!(-15), sell_date, dec!(130)).await;
    create_trade(&db, account, security, dec!(8), rebuy_date, dec!(150)).await;
    let l = calculator_with_trades(&db, account, security, dec!(10)).await;
    let mut calc = new_calculator(&l);
    calc.precompute_cost_basis();

    assert_eq!(None, calc.cost_basis_for(security, rebuy_date));
    assert_eq!(None, calc.cost_basis_for(security, today()));
}

/// Sure: test/models/holding/reverse_calculator_test.rb: "cost_basis_for keeps a transferred position unknown when a gapped import gives a negative baseline"
#[tokio::test]
async fn cost_basis_for_keeps_a_transferred_position_unknown_when_a_gapped_import_gives_a_negative_baseline()
 {
    let db = fixture_db().await;
    let account = test_account(&db).await;
    let security = create_ticker(&db, "TST", "Test").await;
    let transfer_date = days_ago(9);
    let buy_date = days_ago(5);

    let transfer_in = create_trade(&db, account, security, dec!(5), transfer_date, dec!(120)).await;
    set_trade_label(&db, transfer_in.entry_id, "Transfer").await; // moved in, unknown cost
    create_trade(&db, account, security, dec!(5), buy_date, dec!(150)).await;

    // Snapshot shows no current holding, but the trades net to +10, so the seeded
    // baseline is -10 and the transfer lands while the running position is negative.
    let l = loaded(&db, account, snapshot_of(&[(security, dec!(0))])).await;
    let mut calc = new_calculator(&l);
    calc.precompute_cost_basis();

    assert_eq!(None, calc.cost_basis_for(security, transfer_date));
    assert_eq!(None, calc.cost_basis_for(security, today()));
}

/// Sure: test/models/holding/reverse_calculator_test.rb: "walking back past a 2-for-1 split halves the provider's share count"
#[tokio::test]
async fn walking_back_past_a_2_for_1_split_halves_the_provider_s_share_count() {
    let db = fixture_db().await;
    let account = test_account(&db).await;
    let security = split_security(&db, "SPLT", dec!(100), dec!(50)).await;
    create_trade(&db, account, security, dec!(10), days_ago(4), dec!(100)).await;
    add_split(&db, security, days_ago(2), 2, 1).await;

    let holdings = reverse_holdings(&db, account, security, dec!(20)).await;

    assert_eq!(dec!(20), holdings[&today()].qty);
    assert_eq!(dec!(20), holdings[&days_ago(2)].qty);
    assert_eq!(dec!(10), holdings[&days_ago(3)].qty);
    assert_eq!(
        dec!(0),
        holdings[&days_ago(5)].qty,
        "the buy is undone in pre-split shares"
    );
}

/// Sure: test/models/holding/reverse_calculator_test.rb: "the cost per share halves at the split and the total cost does not move"
#[tokio::test]
async fn the_cost_per_share_halves_at_the_split_and_the_total_cost_does_not_move() {
    let db = fixture_db().await;
    let account = test_account(&db).await;
    let security = split_security(&db, "SPLT", dec!(100), dec!(50)).await;
    create_trade(&db, account, security, dec!(10), days_ago(4), dec!(100)).await;
    add_split(&db, security, days_ago(2), 2, 1).await;

    let holdings = reverse_holdings(&db, account, security, dec!(20)).await;
    let day_before = &holdings[&days_ago(3)];
    let ex_day = &holdings[&days_ago(2)];

    assert_eq!(
        [Some(dec!(100)), Some(dec!(50))],
        [day_before.cost_basis, ex_day.cost_basis]
    );
    assert_eq!(
        day_before.qty * day_before.cost_basis.unwrap(),
        ex_day.qty * ex_day.cost_basis.unwrap()
    );
}

/// Sure: test/models/holding/reverse_calculator_test.rb: "walking back past a 1-for-10 reverse split multiplies the share count"
#[tokio::test]
async fn walking_back_past_a_1_for_10_reverse_split_multiplies_the_share_count() {
    let db = fixture_db().await;
    let account = test_account(&db).await;
    let security = split_security(&db, "SPLT", dec!(5), dec!(50)).await;
    create_trade(&db, account, security, dec!(100), days_ago(4), dec!(5)).await;
    add_split(&db, security, days_ago(2), 1, 10).await;

    let holdings = reverse_holdings(&db, account, security, dec!(10)).await;

    assert_eq!(
        [dec!(100), dec!(10)],
        [holdings[&days_ago(3)].qty, holdings[&days_ago(2)].qty]
    );
    assert_eq!(
        [Some(dec!(5)), Some(dec!(50))],
        [
            holdings[&days_ago(3)].cost_basis,
            holdings[&days_ago(2)].cost_basis
        ]
    );
}

/// Sure: test/models/holding/reverse_calculator_test.rb: "a provider snapshot older than the split is brought forward before the walk"
#[tokio::test]
async fn a_provider_snapshot_older_than_the_split_is_brought_forward_before_the_walk() {
    let db = fixture_db().await;
    let account = test_account(&db).await;
    let security = create_ticker(&db, "STAL", "Stale Snapshot").await;
    create_price(&db, security, days_ago(2), dec!(100), "USD").await;
    create_price(&db, security, days_ago(1), dec!(50), "USD").await;
    create_price(&db, security, today(), dec!(50), "USD").await;

    // An entry so the walk reaches back past the snapshot's own day; account
    // history starts the day before the first entry.
    create_valuation_entry(&db, account, days_ago(4), dec!(20000), "opening_anchor").await;

    let provider = provider_link(&db, empty_family(), account).await;
    create_holding(
        &db,
        account,
        security,
        days_ago(2),
        dec!(10),
        dec!(100),
        dec!(1000),
        "USD",
        Some(provider),
    )
    .await;

    add_split(&db, security, days_ago(1), 2, 1).await;

    let snapshot = PortfolioSnapshot::load(&db, account).await.unwrap();
    let holdings: HashMap<NaiveDate, HoldingData> = reverse(&db, account, &snapshot)
        .await
        .into_iter()
        .filter(|h| h.security_id == security)
        .map(|h| (h.date, h))
        .collect();

    assert_eq!(
        dec!(20),
        holdings[&today()].qty,
        "the split the provider has already applied"
    );
    assert_eq!(
        dec!(1000),
        holdings[&today()].amount,
        "20 shares at the post-split price"
    );
    assert_eq!(
        dec!(10),
        holdings[&days_ago(2)].qty,
        "the day the provider actually reported"
    );
}

/// Sure: test/models/holding/reverse_calculator_test.rb: "a provider snapshot older than the account's history is still brought through a split"
#[tokio::test]
async fn a_provider_snapshot_older_than_the_account_s_history_is_still_brought_through_a_split() {
    let db = fixture_db().await;
    let account = test_account(&db).await;
    let security = create_ticker(&db, "PRE", "Pre-start Split").await;
    create_price(&db, security, days_ago(1), dec!(50), "USD").await;
    create_price(&db, security, today(), dec!(50), "USD").await;

    let provider = provider_link(&db, empty_family(), account).await;
    create_holding(
        &db,
        account,
        security,
        days_ago(10),
        dec!(10),
        dec!(100),
        dec!(1000),
        "USD",
        Some(provider),
    )
    .await;
    add_split(&db, security, days_ago(5), 2, 1).await;
    // The split is before the account's history.
    let start = AccountCtx::load(&db, account, today())
        .await
        .unwrap()
        .start_date;
    assert_eq!(days_ago(1), start);

    let snapshot = PortfolioSnapshot::load(&db, account).await.unwrap();
    let holdings: HashMap<NaiveDate, HoldingData> = reverse(&db, account, &snapshot)
        .await
        .into_iter()
        .filter(|h| h.security_id == security)
        .map(|h| (h.date, h))
        .collect();

    assert_eq!(dec!(20), holdings[&today()].qty);
}

/// Sure: test/models/holding/reverse_calculator_test.rb: "walking back past a 1-for-3 reverse split of one share gives exactly three"
#[tokio::test]
async fn walking_back_past_a_1_for_3_reverse_split_of_one_share_gives_exactly_three() {
    let db = fixture_db().await;
    let account = test_account(&db).await;
    let security = split_security(&db, "SPLT", dec!(10), dec!(30)).await;
    create_trade(&db, account, security, dec!(3), days_ago(4), dec!(10)).await;
    add_split(&db, security, days_ago(2), 1, 3).await;

    let holdings = reverse_holdings(&db, account, security, dec!(1)).await;

    assert_eq!(dec!(3), holdings[&days_ago(3)].qty);
    // The cost-basis replay walks the same split both ways; 30.000...03 here
    // means it rounded.
    assert_eq!(dec!(30), holdings[&days_ago(2)].cost_basis.unwrap());
}

/// Sure: test/models/holding/reverse_calculator_test.rb: "a transferred-in position sold down after a split becomes known again on the rebuy"
#[tokio::test]
async fn a_transferred_in_position_sold_down_after_a_split_becomes_known_again_on_the_rebuy() {
    let db = fixture_db().await;
    let account = test_account(&db).await;
    let security = create_ticker(&db, "TST", "Test").await;
    let buy_date = days_ago(12);
    let transfer_date = days_ago(9);
    let ex_date = days_ago(7);
    let close_date = days_ago(5);
    let rebuy_date = days_ago(3);

    create_trade(&db, account, security, dec!(10), buy_date, dec!(100)).await;
    let transfer_in = create_trade(&db, account, security, dec!(5), transfer_date, dec!(120)).await;
    set_trade_label(&db, transfer_in.entry_id, "Transfer").await;
    add_split(&db, security, ex_date, 2, 1).await;
    create_trade(&db, account, security, dec!(-30), close_date, dec!(65)).await; // all 30 post-split shares
    create_trade(&db, account, security, dec!(10), rebuy_date, dec!(150)).await;
    let l = calculator_with_trades(&db, account, security, dec!(10)).await;
    let mut calc = new_calculator(&l);
    calc.precompute_cost_basis();

    assert_eq!(
        None,
        calc.cost_basis_for(security, close_date - chrono::Duration::days(1))
    );
    assert_eq!(Some(dec!(150)), calc.cost_basis_for(security, rebuy_date));
}

/// Sure: test/models/holding/reverse_calculator_test.rb: "a transferred-in position sold to exactly zero after an uneven split becomes known again on the rebuy"
#[tokio::test]
async fn a_transferred_in_position_sold_to_exactly_zero_after_an_uneven_split_becomes_known_again_on_the_rebuy()
 {
    // { [1, 3] => 1, [2, 3] => 2 }
    for (numerator, denominator, sold) in [(1, 3, dec!(1)), (2, 3, dec!(2))] {
        let db = fixture_db().await;
        let account = test_account(&db).await;
        let security = create_ticker(
            &db,
            &format!("TS{numerator}"),
            &format!("Test {numerator}-for-{denominator}"),
        )
        .await;
        let close_date = days_ago(5);
        let rebuy_date = days_ago(3);

        let transfer_in =
            create_trade(&db, account, security, dec!(3), days_ago(9), dec!(120)).await;
        set_trade_label(&db, transfer_in.entry_id, "Transfer").await;
        add_split(&db, security, days_ago(7), numerator, denominator).await;
        create_trade(&db, account, security, -sold, close_date, dec!(65)).await;
        create_trade(&db, account, security, dec!(10), rebuy_date, dec!(150)).await;
        let l = calculator_with_trades(&db, account, security, dec!(10)).await;
        let mut calc = new_calculator(&l);
        calc.precompute_cost_basis();

        assert_eq!(
            Some(dec!(150)),
            calc.cost_basis_for(security, rebuy_date),
            "{numerator}-for-{denominator}"
        );
    }
}

/// Sure: test/models/holding/reverse_calculator_test.rb: "a provider snapshot older than the split seeds the cost-basis replay from today's count"
#[tokio::test]
async fn a_provider_snapshot_older_than_the_split_seeds_the_cost_basis_replay_from_today_s_count() {
    let db = fixture_db().await;
    let account = test_account(&db).await;
    let security = create_ticker(&db, "STSD", "Stale Seed").await;
    let transfer_date = days_ago(9);
    let close_date = days_ago(8);
    let rebuy_date = days_ago(7);

    let transfer_in = create_trade(&db, account, security, dec!(5), transfer_date, dec!(120)).await;
    set_trade_label(&db, transfer_in.entry_id, "Transfer").await;
    create_trade(&db, account, security, dec!(-5), close_date, dec!(130)).await;
    create_trade(&db, account, security, dec!(10), rebuy_date, dec!(150)).await;
    add_split(&db, security, days_ago(4), 2, 1).await;

    let snapshot = PortfolioSnapshot::from_parts(
        vec![(security, dec!(10))],
        HashMap::from([(security, days_ago(6))]),
    );
    let l = loaded(&db, account, snapshot).await;
    let mut calc = new_calculator(&l);
    calc.precompute_cost_basis();

    assert_eq!(None, calc.cost_basis_for(security, transfer_date));
    assert_eq!(Some(dec!(150)), calc.cost_basis_for(security, rebuy_date));
    assert_eq!(Some(dec!(75)), calc.cost_basis_for(security, today()));
}

/// Sure: test/models/holding/reverse_calculator_test.rb: "a split and a sale of everything on the ex-date walk back to the pre-split position"
#[tokio::test]
async fn a_split_and_a_sale_of_everything_on_the_ex_date_walk_back_to_the_pre_split_position() {
    let db = fixture_db().await;
    let account = test_account(&db).await;
    let security = split_security(&db, "SPLT", dec!(100), dec!(50)).await;
    create_trade(&db, account, security, dec!(10), days_ago(4), dec!(100)).await;
    add_split(&db, security, days_ago(2), 2, 1).await;
    create_trade(&db, account, security, dec!(-20), days_ago(2), dec!(50)).await;

    let holdings = reverse_holdings(&db, account, security, dec!(0)).await;

    assert_eq!(dec!(0), holdings[&days_ago(2)].qty);
    assert_eq!(
        dec!(10),
        holdings[&days_ago(3)].qty,
        "20 sold, then halved back to 10"
    );
    assert_eq!(dec!(0), holdings[&days_ago(5)].qty);
}

/// Sure: test/models/holding/reverse_calculator_test.rb: "a split on one security leaves every other security's history as it was"
#[tokio::test]
async fn a_split_on_one_security_leaves_every_other_security_s_history_as_it_was() {
    let db = fixture_db().await;
    let account = test_account(&db).await;
    let (voo, wmt, _amzn) = load_today_portfolio(&db, account).await;
    create_trade(&db, account, voo, dec!(5), days_ago(3), dec!(470)).await;
    create_trade(&db, account, wmt, dec!(10), days_ago(4), dec!(100)).await;
    let wmt_split_date = days_ago(2);
    let voo_rows = |holdings: &[HoldingData]| {
        let mut rows: Vec<(NaiveDate, Decimal, Decimal, Option<Decimal>)> = holdings
            .iter()
            .filter(|h| h.security_id == voo)
            .map(|h| (h.date, h.qty, h.amount, h.cost_basis))
            .collect();
        rows.sort_by_key(|row| row.0);
        rows
    };
    let snapshot = snapshot_of(&[(voo, dec!(10)), (wmt, dec!(100))]);

    let before = voo_rows(&reverse(&db, account, &snapshot).await);
    add_split(&db, wmt, wmt_split_date, 2, 1).await;
    let after = reverse(&db, account, &snapshot).await;

    assert_eq!(before, voo_rows(&after));
    let wmt_day_before = after
        .iter()
        .find(|h| h.security_id == wmt && h.date == wmt_split_date - chrono::Duration::days(1))
        .expect("a holding the day before the split");
    assert_eq!(
        dec!(50),
        wmt_day_before.qty,
        "the split security itself did change"
    );
}

/// Sure's `assert_holdings` helper. Sure's file defines it and never calls it, so it is kept
/// unused here too.
#[allow(dead_code)]
fn assert_holdings(
    expected: &[(Uuid, NaiveDate, Decimal, Decimal, Decimal)],
    calculated: &[HoldingData],
) {
    for (security_id, date, qty, price, amount) in expected {
        let entry = calculated
            .iter()
            .find(|c| c.security_id == *security_id && c.date == *date);
        assert!(
            entry.is_some(),
            "No calculated entry for security_id={security_id} on {date}"
        );
        let entry = entry.expect("asserted above");
        assert_eq!(
            *qty, entry.qty,
            "Qty mismatch for security_id={security_id} on {date}"
        );
        assert_eq!(
            *price, entry.price,
            "Price mismatch for security_id={security_id} on {date}"
        );
        assert_eq!(
            *amount, entry.amount,
            "Amount mismatch for security_id={security_id} on {date}"
        );
    }
}

/// Sure: test/models/holding/reverse_calculator_test.rb: "a price kept at 1:1 is marked on the calculated rows"
#[tokio::test]
async fn a_price_kept_at_1_1_is_marked_on_the_calculated_rows() {
    let db = fixture_db().await;
    let account = test_account(&db).await;
    destroy_rates(&db).await;
    let euro = create_ticker(&db, "EURR", "Euro listed").await;
    let dollar = create_ticker(&db, "USDR", "Dollar listed").await;
    for day in [days_ago(1), today()] {
        create_price(&db, euro, day, dec!(100), "EUR").await;
        create_price(&db, dollar, day, dec!(100), "USD").await;
    }
    create_holding(
        &db,
        account,
        euro,
        today(),
        dec!(10),
        dec!(100),
        dec!(1000),
        "EUR",
        None,
    )
    .await;
    create_holding(
        &db,
        account,
        dollar,
        today(),
        dec!(10),
        dec!(100),
        dec!(1000),
        "USD",
        None,
    )
    .await;

    let snapshot = snapshot_of(&[(euro, dec!(10)), (dollar, dec!(10))]);
    let calculated = reverse(&db, account, &snapshot).await;

    let marks = |security: Uuid| -> Vec<bool> {
        calculated
            .iter()
            .filter(|h| h.security_id == security)
            .map(|h| h.price_at_parity)
            .collect()
    };
    assert_eq!(vec![true, true], marks(euro));
    assert_eq!(vec![false, false], marks(dollar));
}

/// Sure: test/models/holding/reverse_calculator_test.rb: "a reused calculated price valued at 1:1 stays marked"
#[tokio::test]
async fn a_reused_calculated_price_valued_at_1_1_stays_marked() {
    let db = fixture_db().await;
    let account = test_account(&db).await;
    let security = create_ticker(&db, "EURP", "Euro listed").await;
    let yesterday = days_ago(1);
    create_holding(
        &db,
        account,
        security,
        yesterday,
        dec!(10),
        dec!(100),
        dec!(1000),
        "USD",
        None,
    )
    .await;
    create_holding(
        &db,
        account,
        security,
        today(),
        dec!(10),
        dec!(100),
        dec!(1000),
        "USD",
        None,
    )
    .await;
    mark_holdings_at_parity(&db, account, yesterday).await;

    let snapshot = snapshot_of(&[(security, dec!(10))]);
    let calculated = reverse(&db, account, &snapshot).await;

    let by_date: HashMap<NaiveDate, bool> = calculated
        .iter()
        .map(|h| (h.date, h.price_at_parity))
        .collect();
    assert_eq!(
        HashMap::from([(yesterday, true), (today(), false)]),
        by_date
    );
}

/// Sure: test/models/holding/reverse_calculator_test.rb: "a stored quote on the day clears a reused calculated price's 1:1 mark"
#[tokio::test]
async fn a_stored_quote_on_the_day_clears_a_reused_calculated_price_s_1_1_mark() {
    let db = fixture_db().await;
    let account = test_account(&db).await;
    let security = create_ticker(&db, "EURQ", "Euro listed").await;
    let yesterday = days_ago(1);
    create_price(&db, security, yesterday, dec!(105), "USD").await;
    create_holding(
        &db,
        account,
        security,
        yesterday,
        dec!(10),
        dec!(100),
        dec!(1000),
        "USD",
        None,
    )
    .await;
    create_holding(
        &db,
        account,
        security,
        today(),
        dec!(10),
        dec!(100),
        dec!(1000),
        "USD",
        None,
    )
    .await;
    mark_holdings_at_parity(&db, account, yesterday).await;

    let snapshot = snapshot_of(&[(security, dec!(10))]);
    let calculated = reverse(&db, account, &snapshot).await;
    let held = calculated.iter().find(|h| h.date == yesterday).unwrap();

    assert_eq!(dec!(105), held.price);
    assert!(!held.price_at_parity);
}
