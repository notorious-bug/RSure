//! Port of test/models/trade_test.rb.
//!
//! The clock is June 2024 (`trade_support::d`), where Sure's fixtures use March 2026. Each test
//! keeps the same days relative to each other.

mod common;
mod trade_support;

use std::collections::HashMap;

use common::{
    create_account, create_ticker, create_trade_fx, empty_family, fixture_db, set_entry_id,
    set_trade_label,
};
use feat_investments::engine::trade_helpers::{INTERNAL_MOVEMENT_LABELS, internal_movement};
use feat_investments::trade::{
    TradeRecord, build_name, exchange_rate_extra, label_for_side, normalize_activity_label,
    validate_exchange_rate,
};
use kernel::db::Db;
use kernel::money::Money;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use serde_json::json;
use trade_support::*;
use uuid::Uuid;

/// `Transaction::INTERNAL_MOVEMENT_LABELS` (app/models/transaction.rb), which keeps "Exchange". It
/// lives in the cash-transaction code, outside this crate, so the list is copied here.
const TRANSACTION_INTERNAL_MOVEMENT_LABELS: [&str; 4] =
    ["Transfer", "Sweep In", "Sweep Out", "Exchange"];

/// `families(:empty).accounts.create!(name: "Brokerage", balance: 10_000, currency: "USD")` and a
/// EUR-listed security with a unique ticker.
async fn cross_currency_account(db: &Db) -> (Uuid, Uuid) {
    let account = create_account(db, empty_family(), "Brokerage", "USD", 10_000).await;
    let security = create_ticker(db, &unique_ticker("EUX"), "Euro Listed").await;
    (account, security)
}

/// A ticker no other security in the test database uses.
fn unique_ticker(prefix: &str) -> String {
    let suffix = Uuid::new_v4().simple().to_string();
    format!("{prefix}{}", &suffix[..8]).to_uppercase()
}

/// `create_trade(security, account:, qty:, date:, price:, currency:, fee:)`: returns the entry id.
#[allow(clippy::too_many_arguments)]
async fn book(
    db: &Db,
    account: Uuid,
    security: Uuid,
    qty: Decimal,
    day: u32,
    price: Decimal,
    currency: &str,
    fee: Decimal,
) -> Uuid {
    create_trade_fx(db, account, security, qty, d(day), price, currency, fee)
        .await
        .entry_id
}

/// `Trade.find(entry)`: the record a test reads its answers from.
async fn record(db: &Db, entry: Uuid) -> TradeRecord {
    TradeRecord::find(db, entry).await.unwrap()
}

/// `Trade.find(entry).realized_gain_loss`.
async fn realized(db: &Db, entry: Uuid) -> Option<feat_investments::holding::Trend> {
    record(db, entry)
        .await
        .realized_gain_loss(db)
        .await
        .unwrap()
}

/// `cross_currency_disposal(rate:, rate_date:, fee:)`: a USD account holding a EUR-listed security,
/// with one disposal in it. Returns the sale's entry id.
async fn cross_currency_disposal(
    db: &Db,
    rate_value: Decimal,
    rate_date: chrono::NaiveDate,
    fee: Decimal,
) -> Uuid {
    let (account, security) = cross_currency_account(db).await;
    let date = d(10);

    rate(db, "EUR", "USD", rate_date, rate_value).await;
    holding_with_basis(
        db,
        account,
        security,
        date,
        dec!(5),
        dec!(150),
        dec!(750),
        "USD",
        Some(dec!(100)),
    )
    .await;
    book(db, account, security, dec!(-2), 10, dec!(150), "EUR", fee).await
}

/// `cross_currency_purchase`: a EUR account buying a USD-listed security at 180 EUR.
async fn cross_currency_purchase(db: &Db) -> Uuid {
    let account = create_account(db, empty_family(), "Depot", "EUR", 10_000).await;
    let security = create_ticker(db, &unique_ticker("USX"), "Dollar Listed").await;
    book(
        db,
        account,
        security,
        dec!(10),
        10,
        dec!(180),
        "EUR",
        dec!(0),
    )
    .await
}

/// `position_with_known_cost_basis`: a wallet holding 100 units at a cost of 1.
async fn position_with_known_cost_basis(db: &Db) -> (Uuid, Uuid) {
    let account = create_account(db, empty_family(), "Wallet", "USD", 100).await;
    let security = create_ticker(db, "MOVE", "Movable").await;
    holding_with_basis(
        db,
        account,
        security,
        d(1),
        dec!(100),
        dec!(2),
        dec!(200),
        "USD",
        Some(dec!(1)),
    )
    .await;
    (account, security)
}

/// `build_negative_trade(account, security, label:)`: a sale of 40 at 3, entered with the label.
async fn build_negative_trade(db: &Db, account: Uuid, security: Uuid, label: &str) -> Uuid {
    let entry = book(db, account, security, dec!(-40), 3, dec!(3), "USD", dec!(0)).await;
    set_trade_label(db, entry, label).await;
    entry
}

/// `Trade#price` of a trade row.
async fn trade_price_of(db: &Db, trade: Uuid) -> Option<Decimal> {
    sqlx::query_scalar("SELECT price FROM trades WHERE id = $1")
        .bind(trade)
        .fetch_one(db)
        .await
        .unwrap()
}

/// `Trade#fee` of a trade row.
async fn trade_fee_of(db: &Db, trade: Uuid) -> Decimal {
    sqlx::query_scalar("SELECT fee FROM trades WHERE id = $1")
        .bind(trade)
        .fetch_one(db)
        .await
        .unwrap()
}

/// Sure: test/models/trade_test.rb: "a disposal priced in another currency converts its proceeds at the trade date"
#[tokio::test]
async fn a_disposal_priced_in_another_currency_converts_its_proceeds_at_the_trade_date() {
    let db = fixture_db().await;
    let sell = cross_currency_disposal(&db, dec!(1.5), d(10), dec!(0)).await;

    let gain = realized(&db, sell).await.unwrap();

    assert_eq!(gain.value().amount(), dec!(250));
    assert_eq!(
        gain.value().currency().iso_code,
        "USD",
        "the figure is carried in the currency the position is held in"
    );
}

/// Sure: test/models/trade_test.rb: "a disposal at a rate below parity is not overstated"
#[tokio::test]
async fn a_disposal_at_a_rate_below_parity_is_not_overstated() {
    let db = fixture_db().await;
    let sell = cross_currency_disposal(&db, dec!(0.7), d(10), dec!(0)).await;

    assert_eq!(
        realized(&db, sell).await.unwrap().value().amount(),
        dec!(10)
    );
}

/// Sure: test/models/trade_test.rb: "a disposal's fee comes off its proceeds"
#[tokio::test]
async fn a_disposal_s_fee_comes_off_its_proceeds() {
    let db = fixture_db().await;
    let sell = cross_currency_disposal(&db, dec!(1.5), d(10), dec!(10)).await;

    assert_eq!(
        realized(&db, sell).await.unwrap().value().amount(),
        dec!(235)
    );
}

/// Sure: test/models/trade_test.rb: "a purchase's unrealized gain is measured against its price plus its fee"
#[tokio::test]
async fn a_purchase_s_unrealized_gain_is_measured_against_its_price_plus_its_fee() {
    let db = fixture_db().await;
    let (account, security) = cross_currency_account(&db).await;
    let buy = create_trade_fx(
        &db,
        account,
        security,
        dec!(10),
        d(10),
        dec!(100),
        "USD",
        dec!(20),
    )
    .await
    .entry_id;

    // `buy.security.stubs(:current_price).returns(Money.new(120, "USD"))`: the quote is passed in.
    let gain = record(&db, buy)
        .await
        .unrealized_gain_loss(&db, Some(Money::new(dec!(120), "USD")), d(10))
        .await
        .unwrap()
        .unwrap();

    assert_eq!(gain.value().amount(), dec!(180));
}

/// Sure: test/models/trade_test.rb: "a purchase's unrealized gain converts a quote in another currency to the trade's"
#[tokio::test]
async fn a_purchase_s_unrealized_gain_converts_a_quote_in_another_currency_to_the_trade_s() {
    let db = fixture_db().await;
    let buy = cross_currency_purchase(&db).await;
    rate(&db, "USD", "EUR", d(10), dec!(0.9)).await;

    let gain = record(&db, buy)
        .await
        .unrealized_gain_loss(&db, Some(Money::new(dec!(200), "USD")), d(10))
        .await
        .unwrap()
        .unwrap();

    assert_eq!(gain.value().amount(), dec!(0));
    assert_eq!(gain.value().currency().iso_code, "EUR");
    assert_eq!(gain.current().amount(), dec!(1800));
}

/// Sure: test/models/trade_test.rb: "a purchase quoted in another currency with no rate has no unrealized gain"
#[tokio::test]
async fn a_purchase_quoted_in_another_currency_with_no_rate_has_no_unrealized_gain() {
    let db = fixture_db().await;
    let buy = cross_currency_purchase(&db).await;

    let gain = record(&db, buy)
        .await
        .unrealized_gain_loss(&db, Some(Money::new(dec!(200), "USD")), d(10))
        .await
        .unwrap();

    assert!(
        gain.is_none(),
        "no rate means the gain is unknown, not the figure a rate of 1.0 would give"
    );
}

/// Sure: test/models/trade_test.rb: "a cross-currency disposal with no rate for its date has no figure"
#[tokio::test]
async fn a_cross_currency_disposal_with_no_rate_for_its_date_has_no_figure() {
    let db = fixture_db().await;
    let sell = cross_currency_disposal(&db, dec!(1.5), d(9), dec!(0)).await;

    assert!(
        realized(&db, sell).await.is_none(),
        "a neighbouring day's rate is not this day's"
    );
    assert!(
        record(&db, sell)
            .await
            .realized_gain_unconvertible(&db)
            .await
            .unwrap()
    );
}

/// Sure: test/models/trade_test.rb: "a cross-currency disposal with no rate at all has no figure and says why"
#[tokio::test]
async fn a_cross_currency_disposal_with_no_rate_at_all_has_no_figure_and_says_why() {
    let db = fixture_db().await;
    let sell = cross_currency_disposal(&db, dec!(1.5), d(10), dec!(0)).await;
    delete_rates(&db, "EUR", "USD").await;

    assert!(realized(&db, sell).await.is_none());
    assert!(
        record(&db, sell)
            .await
            .realized_gain_unconvertible(&db)
            .await
            .unwrap()
    );
}

/// Sure: test/models/trade_test.rb: "a disposal whose rate cannot convert has no figure"
#[tokio::test]
async fn a_disposal_whose_rate_cannot_convert_has_no_figure() {
    let db = fixture_db().await;
    for rate_value in [dec!(0), dec!(-1.5)] {
        // Each case needs the same EUR->USD date, which is unique per pair.
        delete_rates(&db, "EUR", "USD").await;
        let sell = cross_currency_disposal(&db, dec!(1.5), d(10), dec!(0)).await;
        let mut sale = record(&db, sell).await;
        sale.set_preloaded_exchange_rates(HashMap::from([(
            ("EUR".to_string(), "USD".to_string(), d(10)),
            rate_value,
        )]));

        assert!(
            sale.realized_gain_loss(&db).await.unwrap().is_none(),
            "a rate of {rate_value} converts nothing"
        );
    }
}

/// Sure: test/models/trade_test.rb: "preloading answers every disposal's rate in one query"
#[tokio::test]
async fn preloading_answers_every_disposal_s_rate_in_one_query() {
    let db = fixture_db().await;
    let (account, security) = cross_currency_account(&db).await;

    let mut entries = Vec::new();
    for offset in 0..4 {
        let date = d(10 + offset);
        rate(&db, "EUR", "USD", date, dec!(1.5)).await;
        holding_with_basis(
            &db,
            account,
            security,
            date,
            dec!(5),
            dec!(150),
            dec!(750),
            "USD",
            Some(dec!(100)),
        )
        .await;
        entries.push(
            book(
                &db,
                account,
                security,
                dec!(-2),
                10 + offset,
                dec!(150),
                "EUR",
                dec!(0),
            )
            .await,
        );
    }

    // Outside the capture on purpose: the cost being counted is the rates', not the holdings'.
    let holdings = account_holdings(&db, account).await;
    let mut trades = Vec::new();
    for entry in &entries {
        let mut trade = record(&db, *entry).await;
        trade.set_preloaded_holdings(holdings.clone());
        trades.push(trade);
    }

    let (amounts, queries) = kernel::test_support::capture_sql(async {
        feat_investments::trade::preload_exchange_rates(&db, &mut trades)
            .await
            .unwrap();
        let mut amounts = Vec::new();
        for trade in &trades {
            amounts.push(
                trade
                    .realized_gain_loss(&db)
                    .await
                    .unwrap()
                    .unwrap()
                    .value()
                    .amount(),
            );
        }
        amounts
    })
    .await;
    let rate_queries = queries
        .iter()
        .filter(|sql| sql.contains("exchange_rates"))
        .count();

    assert_eq!(
        rate_queries, 1,
        "four disposals on four dates cost one rate query, not one each"
    );
    assert_eq!(amounts, vec![dec!(250); 4]);
}

/// Sure: test/models/trade_test.rb: "preloading answers a disposal against a position carried in a third currency"
#[tokio::test]
async fn preloading_answers_a_disposal_against_a_position_carried_in_a_third_currency() {
    let db = fixture_db().await;
    let (account, security) = cross_currency_account(&db).await;

    let mut entries = Vec::new();
    for offset in 0..4 {
        let date = d(10 + offset);
        rate(&db, "EUR", "GBP", date, dec!(0.8)).await;
        holding_with_basis(
            &db,
            account,
            security,
            date,
            dec!(5),
            dec!(150),
            dec!(750),
            "GBP",
            Some(dec!(100)),
        )
        .await;
        entries.push(
            book(
                &db,
                account,
                security,
                dec!(-2),
                10 + offset,
                dec!(150),
                "EUR",
                dec!(0),
            )
            .await,
        );
    }

    let holdings = account_holdings(&db, account).await;
    let mut trades = Vec::new();
    for entry in &entries {
        let mut trade = record(&db, *entry).await;
        trade.set_preloaded_holdings(holdings.clone());
        trades.push(trade);
    }

    let (amounts, queries) = kernel::test_support::capture_sql(async {
        feat_investments::trade::preload_exchange_rates(&db, &mut trades)
            .await
            .unwrap();
        let mut amounts = Vec::new();
        for trade in &trades {
            amounts.push(
                trade
                    .realized_gain_loss(&db)
                    .await
                    .unwrap()
                    .unwrap()
                    .value()
                    .amount(),
            );
        }
        amounts
    })
    .await;
    let rate_queries = queries
        .iter()
        .filter(|sql| sql.contains("exchange_rates"))
        .count();

    assert_eq!(
        rate_queries, 1,
        "a position in a third currency costs one rate query for the set, not one each"
    );
    // 2 units at 150 EUR is 300 EUR of proceeds, 240 GBP at 0.8, against a basis of 2 x 100 GBP.
    assert_eq!(amounts, vec![dec!(40); 4]);
}

/// Sure: test/models/trade_test.rb: "a sale that closes the position realises its gain against the cost before the sale"
#[tokio::test]
async fn a_sale_that_closes_the_position_realises_its_gain_against_the_cost_before_the_sale() {
    let db = fixture_db().await;
    let (account, security) = cross_currency_account(&db).await;
    book(
        &db,
        account,
        security,
        dec!(10),
        2,
        dec!(100),
        "USD",
        dec!(0),
    )
    .await;
    book(
        &db,
        account,
        security,
        dec!(10),
        3,
        dec!(200),
        "USD",
        dec!(0),
    )
    .await;
    let sell = book(
        &db,
        account,
        security,
        dec!(-20),
        4,
        dec!(180),
        "USD",
        dec!(0),
    )
    .await;
    closed_snapshot(&db, account, security, d(4)).await;

    let gain = realized(&db, sell).await;

    let gain = gain.expect("a closing sale still realises a gain");
    assert_eq!(gain.previous().amount(), dec!(3000));
    assert_eq!(gain.value().amount(), dec!(600));
}

/// Sure: test/models/trade_test.rb: "a position bought and sold on the same day realises its gain"
#[tokio::test]
async fn a_position_bought_and_sold_on_the_same_day_realises_its_gain() {
    let db = fixture_db().await;
    let (account, security) = cross_currency_account(&db).await;
    book(
        &db,
        account,
        security,
        dec!(10),
        4,
        dec!(100),
        "USD",
        dec!(0),
    )
    .await;
    let sell = book(
        &db,
        account,
        security,
        dec!(-10),
        4,
        dec!(130),
        "USD",
        dec!(0),
    )
    .await;
    closed_snapshot(&db, account, security, d(4)).await;

    let gain = realized(&db, sell).await;

    let gain = gain.expect("the same day's buy is the cost");
    assert_eq!(gain.value().amount(), dec!(300));
}

/// Sure: test/models/trade_test.rb: "a same-day sale imported with its buy realises its gain whatever the ids"
#[tokio::test]
async fn a_same_day_sale_imported_with_its_buy_realises_its_gain_whatever_the_ids() {
    let db = fixture_db().await;
    let (account, security) = cross_currency_account(&db).await;
    let buy = book(
        &db,
        account,
        security,
        dec!(10),
        4,
        dec!(100),
        "USD",
        dec!(0),
    )
    .await;
    let sell_entry = book(
        &db,
        account,
        security,
        dec!(-10),
        4,
        dec!(130),
        "USD",
        dec!(0),
    )
    .await;
    let stamp = d(4).and_hms_opt(9, 0, 0).unwrap();
    set_created_at(&db, buy, stamp).await;
    set_created_at(&db, sell_entry, stamp).await;
    let low_id: Uuid = "00000000-0000-0000-0000-000000000001".parse().unwrap();
    set_entry_id(&db, sell_entry, low_id).await;
    closed_snapshot(&db, account, security, d(4)).await;

    let gain = realized(&db, low_id).await;

    let gain = gain.expect("the same day's buy is the cost");
    assert_eq!(gain.value().amount(), dec!(300));
}

/// Sure: test/models/trade_test.rb: "a closing sale of a position held in another currency realises its gain in that currency"
#[tokio::test]
async fn a_closing_sale_of_a_position_held_in_another_currency_realises_its_gain_in_that_currency()
{
    let db = fixture_db().await;
    let (account, security) = cross_currency_account(&db).await;
    rate(&db, "EUR", "USD", d(2), dec!(1.5)).await;
    book(
        &db,
        account,
        security,
        dec!(10),
        2,
        dec!(100),
        "EUR",
        dec!(0),
    )
    .await;
    let sell = book(
        &db,
        account,
        security,
        dec!(-10),
        4,
        dec!(130),
        "EUR",
        dec!(0),
    )
    .await;
    holding_with_basis(
        &db,
        account,
        security,
        d(4),
        dec!(0),
        dec!(0),
        dec!(0),
        "EUR",
        None,
    )
    .await;

    let gain = realized(&db, sell).await.unwrap();

    assert_eq!(gain.previous().amount(), dec!(1000));
    assert_eq!(gain.previous().currency().iso_code, "EUR");
    assert_eq!(gain.value().amount(), dec!(300));
    assert_eq!(gain.value().currency().iso_code, "EUR");
}

/// Sure: test/models/trade_test.rb: "a closing sale after a split uses the split-adjusted cost"
#[tokio::test]
async fn a_closing_sale_after_a_split_uses_the_split_adjusted_cost() {
    let db = fixture_db().await;
    let (account, security) = cross_currency_account(&db).await;
    book(
        &db,
        account,
        security,
        dec!(10),
        2,
        dec!(100),
        "USD",
        dec!(0),
    )
    .await;
    split(&db, security, d(4), 2, 1).await;
    let sell = book(
        &db,
        account,
        security,
        dec!(-20),
        4,
        dec!(70),
        "USD",
        dec!(0),
    )
    .await;
    closed_snapshot(&db, account, security, d(4)).await;

    let gain = realized(&db, sell).await;

    let gain = gain.expect("a closing sale after a split still realises a gain");
    assert_eq!(gain.previous().amount(), dec!(1000));
    assert_eq!(gain.value().amount(), dec!(400));
}

/// Sure: test/models/trade_test.rb: "a partial sale's realized gain is unchanged"
#[tokio::test]
async fn a_partial_sale_s_realized_gain_is_unchanged() {
    let db = fixture_db().await;
    let (account, security) = cross_currency_account(&db).await;
    book(
        &db,
        account,
        security,
        dec!(10),
        2,
        dec!(100),
        "USD",
        dec!(0),
    )
    .await;
    book(
        &db,
        account,
        security,
        dec!(10),
        3,
        dec!(200),
        "USD",
        dec!(0),
    )
    .await;
    let sell = book(
        &db,
        account,
        security,
        dec!(-5),
        4,
        dec!(180),
        "USD",
        dec!(0),
    )
    .await;
    holding_with_basis(
        &db,
        account,
        security,
        d(4),
        dec!(15),
        dec!(180),
        dec!(2700),
        "USD",
        Some(dec!(160)),
    )
    .await;

    let gain = realized(&db, sell).await.unwrap();

    assert_eq!(gain.previous().amount(), dec!(800));
    assert_eq!(gain.value().amount(), dec!(100));
}

/// Sure: test/models/trade_test.rb: "realized gain on a closing sale with no stored basis replays the history once"
#[tokio::test]
async fn realized_gain_on_a_closing_sale_with_no_stored_basis_replays_the_history_once() {
    let db = fixture_db().await;
    let (account, security) = cross_currency_account(&db).await;
    book(
        &db,
        account,
        security,
        dec!(10),
        2,
        dec!(100),
        "USD",
        dec!(0),
    )
    .await;
    book(
        &db,
        account,
        security,
        dec!(10),
        3,
        dec!(200),
        "USD",
        dec!(0),
    )
    .await;
    let sell = book(
        &db,
        account,
        security,
        dec!(-20),
        4,
        dec!(180),
        "USD",
        dec!(0),
    )
    .await;
    closed_snapshot(&db, account, security, d(4)).await;
    let sale = record(&db, sell).await;

    let (gain, queries) =
        kernel::test_support::capture_sql(async { sale.realized_gain_loss(&db).await.unwrap() })
            .await;

    assert_eq!(
        queries
            .iter()
            .filter(|sql| sql.contains("FROM trades"))
            .count(),
        1
    );
    assert_eq!(
        queries
            .iter()
            .filter(|sql| sql.contains("FROM security_splits"))
            .count(),
        1
    );
    assert_eq!(gain.unwrap().value().amount(), dec!(600));
}

/// Sure: test/models/trade_test.rb: "a sale beyond the position prices the units held at the average and the rest at their cover"
#[tokio::test]
async fn a_sale_beyond_the_position_prices_the_units_held_at_the_average_and_the_rest_at_their_cover()
 {
    let db = fixture_db().await;
    let (account, security) = cross_currency_account(&db).await;
    closed_snapshot(&db, account, security, d(1)).await;
    book(
        &db,
        account,
        security,
        dec!(5),
        2,
        dec!(100),
        "USD",
        dec!(0),
    )
    .await;
    let sale = book(
        &db,
        account,
        security,
        dec!(-10),
        3,
        dec!(180),
        "USD",
        dec!(0),
    )
    .await;
    let cover = book(
        &db,
        account,
        security,
        dec!(10),
        3,
        dec!(200),
        "USD",
        dec!(0),
    )
    .await;
    let sale_created_at = entry_created_at(&db, sale).await;
    set_created_at(&db, cover, sale_created_at + chrono::Duration::seconds(1)).await;

    assert_eq!(
        realized(&db, sale).await.unwrap().value().amount(),
        dec!(300)
    );
}

/// Sure: test/models/trade_test.rb: "a sale beyond the position is covered after an earlier sale's shortfall"
#[tokio::test]
async fn a_sale_beyond_the_position_is_covered_after_an_earlier_sale_s_shortfall() {
    let db = fixture_db().await;
    let (account, security) = cross_currency_account(&db).await;
    closed_snapshot(&db, account, security, d(1)).await;
    book(
        &db,
        account,
        security,
        dec!(-5),
        2,
        dec!(180),
        "USD",
        dec!(0),
    )
    .await;
    let sale = book(
        &db,
        account,
        security,
        dec!(-5),
        3,
        dec!(180),
        "USD",
        dec!(0),
    )
    .await;
    book(
        &db,
        account,
        security,
        dec!(5),
        4,
        dec!(100),
        "USD",
        dec!(0),
    )
    .await;
    book(
        &db,
        account,
        security,
        dec!(5),
        5,
        dec!(200),
        "USD",
        dec!(0),
    )
    .await;

    assert_eq!(
        realized(&db, sale).await.unwrap().value().amount(),
        dec!(-100)
    );
}

/// Sure: test/models/trade_test.rb: "a sale beyond the position with no known cover realises no gain"
#[tokio::test]
async fn a_sale_beyond_the_position_with_no_known_cover_realises_no_gain() {
    /// The steps of one case, in order.
    #[derive(Clone, Copy)]
    enum Step {
        /// A buy: quantity, price, day.
        Buy(i64, i64, u32),
        /// A sale of 10 at 180.
        Sale(u32),
        /// A transfer in of 5 at 100, labelled Transfer.
        Transfer(u32),
        /// A 2-for-1 split.
        Split(u32),
        /// A buy of 10 at 100 in CAD, which has no rate.
        Unpriced(u32),
    }
    use Step::*;
    let cases: [(&str, Vec<Step>); 5] = [
        ("uncovered", vec![Buy(5, 100, 2), Sale(3)]),
        ("transfer_cover", vec![Sale(2), Transfer(3), Buy(5, 100, 4)]),
        ("unpriced_cover", vec![Sale(2), Unpriced(3)]),
        ("split_first", vec![Sale(2), Split(3), Buy(10, 100, 4)]),
        ("unknown_held", vec![Transfer(2), Sale(3), Buy(10, 200, 4)]),
    ];

    let db = fixture_db().await;
    let mut gains = Vec::new();
    for (name, steps) in cases {
        let (account, security) = cross_currency_account(&db).await;
        closed_snapshot(&db, account, security, d(1)).await;
        let mut sale = None;
        for step in steps {
            match step {
                Buy(qty, price, day) => {
                    book(
                        &db,
                        account,
                        security,
                        Decimal::from(qty),
                        day,
                        Decimal::from(price),
                        "USD",
                        dec!(0),
                    )
                    .await;
                }
                Sale(day) => {
                    sale = Some(
                        book(
                            &db,
                            account,
                            security,
                            dec!(-10),
                            day,
                            dec!(180),
                            "USD",
                            dec!(0),
                        )
                        .await,
                    );
                }
                Transfer(day) => {
                    let moved_in = book(
                        &db,
                        account,
                        security,
                        dec!(5),
                        day,
                        dec!(100),
                        "USD",
                        dec!(0),
                    )
                    .await;
                    set_trade_label(&db, moved_in, "Transfer").await;
                }
                Split(day) => split(&db, security, d(day), 2, 1).await,
                Unpriced(day) => {
                    book(
                        &db,
                        account,
                        security,
                        dec!(10),
                        day,
                        dec!(100),
                        "CAD",
                        dec!(0),
                    )
                    .await;
                }
            }
        }
        let gain = realized(&db, sale.unwrap()).await;
        gains.push((name, gain.map(|trend| trend.value().amount())));
    }

    assert_eq!(
        gains,
        vec![
            ("uncovered", None),
            ("transfer_cover", None),
            ("unpriced_cover", None),
            ("split_first", None),
            ("unknown_held", None),
        ]
    );
}

/// Sure: test/models/trade_test.rb: "a sale after opening shares kept transferred units held realises no gain"
#[tokio::test]
async fn a_sale_after_opening_shares_kept_transferred_units_held_realises_no_gain() {
    let db = fixture_db().await;
    let (account, security) = cross_currency_account(&db).await;
    book(
        &db,
        account,
        security,
        dec!(10),
        2,
        dec!(100),
        "USD",
        dec!(0),
    )
    .await;
    let transfer_in = book(
        &db,
        account,
        security,
        dec!(5),
        3,
        dec!(120),
        "USD",
        dec!(0),
    )
    .await;
    set_trade_label(&db, transfer_in, "Transfer").await;
    book(
        &db,
        account,
        security,
        dec!(-15),
        4,
        dec!(130),
        "USD",
        dec!(0),
    )
    .await;
    book(
        &db,
        account,
        security,
        dec!(8),
        5,
        dec!(150),
        "USD",
        dec!(0),
    )
    .await;
    let sell = book(
        &db,
        account,
        security,
        dec!(-3),
        6,
        dec!(170),
        "USD",
        dec!(0),
    )
    .await;
    holding_with_basis(
        &db,
        account,
        security,
        d(6),
        dec!(7),
        dec!(170),
        dec!(1190),
        "USD",
        None,
    )
    .await;

    assert!(realized(&db, sell).await.is_none());
}

/// Sure: test/models/trade_test.rb: "a sale after the snapshot's date walks back only the snapshot's trades"
#[tokio::test]
async fn a_sale_after_the_snapshot_s_date_walks_back_only_the_snapshot_s_trades() {
    let db = fixture_db().await;
    let (account, security) = cross_currency_account(&db).await;
    book(
        &db,
        account,
        security,
        dec!(10),
        2,
        dec!(100),
        "USD",
        dec!(0),
    )
    .await;
    let transfer_in = book(
        &db,
        account,
        security,
        dec!(5),
        3,
        dec!(120),
        "USD",
        dec!(0),
    )
    .await;
    set_trade_label(&db, transfer_in, "Transfer").await;
    book(
        &db,
        account,
        security,
        dec!(-15),
        4,
        dec!(130),
        "USD",
        dec!(0),
    )
    .await;
    book(
        &db,
        account,
        security,
        dec!(8),
        5,
        dec!(150),
        "USD",
        dec!(0),
    )
    .await;
    book(
        &db,
        account,
        security,
        dec!(-3),
        6,
        dec!(160),
        "USD",
        dec!(0),
    )
    .await;
    let sell = book(
        &db,
        account,
        security,
        dec!(-2),
        7,
        dec!(170),
        "USD",
        dec!(0),
    )
    .await;
    holding_with_basis(
        &db,
        account,
        security,
        d(5),
        dec!(8),
        dec!(150),
        dec!(1200),
        "USD",
        None,
    )
    .await;

    let gain = realized(&db, sell).await;

    let gain = gain.expect("the history explains the whole position, so the rebuy is the cost");
    assert_eq!(gain.previous().amount(), dec!(300));
    assert_eq!(gain.value().amount(), dec!(40));
}

/// Sure: test/models/trade_test.rb: "preloading reads each disposal's basis position in one query"
#[tokio::test]
async fn preloading_reads_each_disposal_s_basis_position_in_one_query() {
    let db = fixture_db().await;
    let (account, security) = cross_currency_account(&db).await;
    let other = create_ticker(&db, &unique_ticker("OTH"), "Other").await;

    for offset in 0..10 {
        let date = d(1 + offset);
        holding_with_basis(
            &db,
            account,
            security,
            date,
            dec!(5),
            dec!(150),
            dec!(750),
            "USD",
            Some(dec!(100) + Decimal::from(offset)),
        )
        .await;
        holding_with_basis(
            &db,
            account,
            other,
            date,
            dec!(5),
            dec!(10),
            dec!(50),
            "USD",
            Some(dec!(8)),
        )
        .await;
    }
    let early = book(
        &db,
        account,
        security,
        dec!(-2),
        3,
        dec!(150),
        "USD",
        dec!(0),
    )
    .await;
    let late = book(
        &db,
        account,
        security,
        dec!(-2),
        20,
        dec!(150),
        "USD",
        dec!(0),
    )
    .await;
    let unheld_security = create_ticker(&db, &unique_ticker("NEW"), "Never held").await;
    let unheld = book(
        &db,
        account,
        unheld_security,
        dec!(-1),
        5,
        dec!(10),
        "USD",
        dec!(0),
    )
    .await;
    let mut trades = vec![
        record(&db, early).await,
        record(&db, late).await,
        record(&db, unheld).await,
    ];

    let ((), queries) = kernel::test_support::capture_sql(async {
        feat_investments::trade::preload_basis_holdings(&db, &mut trades)
            .await
            .unwrap()
    })
    .await;

    assert_eq!(
        queries
            .iter()
            .filter(|sql| sql.contains("holdings"))
            .count(),
        1,
        "three disposals cost one holdings query, not one each"
    );
    // The position on the sale's own date, and for a sale after the last snapshot the last one:
    // never a later day's, nor another security's.
    assert_eq!(
        trades[0]
            .realized_gain_loss(&db)
            .await
            .unwrap()
            .unwrap()
            .value()
            .amount(),
        dec!(2) * dec!(150) - dec!(2) * dec!(102)
    );
    assert_eq!(
        trades[1]
            .realized_gain_loss(&db)
            .await
            .unwrap()
            .unwrap()
            .value()
            .amount(),
        dec!(2) * dec!(150) - dec!(2) * dec!(109)
    );
    let (_, unheld_queries) = kernel::test_support::capture_sql(async {
        trades[2].realized_gain_loss(&db).await.unwrap()
    })
    .await;
    assert!(
        unheld_queries.iter().all(|sql| !sql.contains("holdings")),
        "no holdings query for a sale whose security was never held"
    );
}

/// Sure: test/models/trade_test.rb: "preloading reads the basis positions' average costs in the same pass"
#[tokio::test]
async fn preloading_reads_the_basis_positions_average_costs_in_the_same_pass() {
    let db = fixture_db().await;
    let (account, security) = cross_currency_account(&db).await;
    book(
        &db,
        account,
        security,
        dec!(10),
        1,
        dec!(100),
        "USD",
        dec!(0),
    )
    .await;
    for day in 1..=5 {
        holding_with_basis(
            &db,
            account,
            security,
            d(day),
            dec!(10),
            dec!(150),
            dec!(1500),
            "USD",
            None,
        )
        .await;
    }
    let mut sales = Vec::new();
    for day in [3, 5] {
        let entry = book(
            &db,
            account,
            security,
            dec!(-2),
            day,
            dec!(150),
            "USD",
            dec!(0),
        )
        .await;
        sales.push(record(&db, entry).await);
    }
    feat_investments::trade::preload_basis_holdings(&db, &mut sales)
        .await
        .unwrap();

    let (amounts, queries) = kernel::test_support::capture_sql(async {
        let mut amounts = Vec::new();
        for sale in &sales {
            amounts.push(
                sale.realized_gain_loss(&db)
                    .await
                    .unwrap()
                    .unwrap()
                    .value()
                    .amount(),
            );
        }
        amounts
    })
    .await;

    assert!(
        queries.iter().all(|sql| !sql.contains("SUM(")),
        "no sale averages its buys on its own"
    );
    assert_eq!(amounts, vec![dec!(100); 2]);
}

/// Sure: test/models/trade_test.rb: "a preloaded disposal measures the same as one that looks its position up"
#[tokio::test]
async fn a_preloaded_disposal_measures_the_same_as_one_that_looks_its_position_up() {
    let db = fixture_db().await;
    let (account, security) = cross_currency_account(&db).await;
    holding_with_basis(
        &db,
        account,
        security,
        d(10),
        dec!(5),
        dec!(150),
        dec!(750),
        "USD",
        Some(dec!(100)),
    )
    .await;
    let sale = book(
        &db,
        account,
        security,
        dec!(-2),
        12,
        dec!(150),
        "USD",
        dec!(0),
    )
    .await;

    let looked_up = realized(&db, sale).await.map(|gain| {
        (
            gain.value().amount(),
            gain.value().currency().iso_code.to_string(),
        )
    });
    let mut preloaded = vec![record(&db, sale).await];
    feat_investments::trade::preload_basis_holdings(&db, &mut preloaded)
        .await
        .unwrap();
    let preloaded = preloaded[0]
        .realized_gain_loss(&db)
        .await
        .unwrap()
        .map(|gain| {
            (
                gain.value().amount(),
                gain.value().currency().iso_code.to_string(),
            )
        });

    assert_eq!(looked_up, preloaded);
}

/// Sure: test/models/trade_test.rb: "a same-day tie resolves to the account's currency on every path"
#[tokio::test]
async fn a_same_day_tie_resolves_to_the_account_s_currency_on_every_path() {
    let db = fixture_db().await;
    let (account, security) = cross_currency_account(&db).await;
    let date = d(10);
    let usd = holding_with_basis(
        &db,
        account,
        security,
        date,
        dec!(5),
        dec!(150),
        dec!(750),
        "USD",
        Some(dec!(100)),
    )
    .await;
    holding_with_basis(
        &db,
        account,
        security,
        date,
        dec!(5),
        dec!(140),
        dec!(700),
        "EUR",
        Some(dec!(90)),
    )
    .await;
    let sale = book(
        &db,
        account,
        security,
        dec!(-2),
        12,
        dec!(150),
        "USD",
        dec!(0),
    )
    .await;
    let rows = account_holdings(&db, account).await;
    assert_eq!(rows.len(), 2, "the two snapshots of the same day");

    let looked_up = record(&db, sale)
        .await
        .basis_holding(&db)
        .await
        .unwrap()
        .unwrap()
        .row
        .id;
    let mut preloaded = vec![record(&db, sale).await];
    feat_investments::trade::preload_basis_holdings(&db, &mut preloaded)
        .await
        .unwrap();
    let preloaded = preloaded[0]
        .basis_holding(&db)
        .await
        .unwrap()
        .unwrap()
        .row
        .id;
    let mut given = Vec::new();
    for eur_first in [true, false] {
        let mut ordered = rows.clone();
        ordered.sort_by_key(|row| (row.currency == "EUR") != eur_first);
        let mut trade = record(&db, sale).await;
        trade.set_preloaded_holdings(ordered);
        given.push(trade.basis_holding(&db).await.unwrap().unwrap().row.id);
    }

    assert_eq!(
        vec![looked_up, preloaded, given[0], given[1]],
        vec![usd, usd, usd, usd]
    );
}

/// Sure: test/models/trade_test.rb: "build_name generates buy trade name"
#[test]
fn build_name_generates_buy_trade_name() {
    assert_eq!(
        build_name("buy", dec!(10), "AAPL"),
        "Buy 10.0 shares of AAPL"
    );
}

/// Sure: test/models/trade_test.rb: "build_name generates sell trade name"
#[test]
fn build_name_generates_sell_trade_name() {
    assert_eq!(
        build_name("sell", dec!(5), "MSFT"),
        "Sell 5.0 shares of MSFT"
    );
}

/// Sure: test/models/trade_test.rb: "build_name handles absolute value for negative quantities"
#[test]
fn build_name_handles_absolute_value_for_negative_quantities() {
    assert_eq!(
        build_name("sell", dec!(-5), "GOOGL"),
        "Sell 5.0 shares of GOOGL"
    );
}

/// Sure: test/models/trade_test.rb: "build_name handles decimal quantities"
#[test]
fn build_name_handles_decimal_quantities() {
    assert_eq!(
        build_name("buy", dec!(0.25), "BTC"),
        "Buy 0.25 shares of BTC"
    );
}

/// Sure: test/models/trade_test.rb: "price scale is preserved at 10 decimal places"
#[tokio::test]
async fn price_scale_is_preserved_at_10_decimal_places() {
    let db = fixture_db().await;
    let security = create_ticker(&db, "TEST", "TEST").await;

    // up to 10 decimal places: should persist exactly
    let precise_price = dec!(12.3456789012);
    let trade = insert_bare_trade(
        &db,
        security,
        Some(precise_price),
        Some(dec!(10000)),
        "USD",
        "Buy",
    )
    .await;

    assert_eq!(trade_price_of(&db, trade).await, Some(precise_price));
}

/// Sure: test/models/trade_test.rb: "fee defaults to 0"
#[tokio::test]
async fn fee_defaults_to_0() {
    let db = fixture_db().await;
    let security = create_ticker(&db, "FEETEST", "FEETEST").await;
    let trade =
        insert_bare_trade(&db, security, Some(dec!(100)), Some(dec!(10)), "USD", "Buy").await;

    assert_eq!(trade_fee_of(&db, trade).await, dec!(0));
}

/// Sure: test/models/trade_test.rb: "exchange_rate setter stores normalized numeric value in extra"
#[test]
fn exchange_rate_setter_stores_normalized_numeric_value_in_extra() {
    let extra = exchange_rate_extra(&json!({}), Some("0.91"));

    assert_eq!(extra["exchange_rate"], json!(0.91));
}

/// Sure: test/models/trade_test.rb: "exchange_rate validation rejects invalid values"
#[test]
fn exchange_rate_validation_rejects_invalid_values() {
    let extra = exchange_rate_extra(&json!({}), Some("invalid"));

    assert_eq!(validate_exchange_rate(&extra), Err("must be a number"));
}

/// Sure: test/models/trade_test.rb: "exchange_rate validation rejects non-finite values"
#[test]
fn exchange_rate_validation_rejects_non_finite_values() {
    let extra = exchange_rate_extra(&json!({}), Some("NaN"));

    assert_eq!(validate_exchange_rate(&extra), Err("must be a number"));
}

/// Sure: test/models/trade_test.rb: "price is rounded to 10 decimal places"
#[tokio::test]
async fn price_is_rounded_to_10_decimal_places() {
    let db = fixture_db().await;
    let security = create_ticker(&db, "TEST", "TEST").await;

    // over 10 decimal places: will be rounded
    let price_with_too_many_decimals = dec!(1.123456789012345);
    let trade = insert_bare_trade(
        &db,
        security,
        Some(price_with_too_many_decimals),
        Some(dec!(1)),
        "USD",
        "Buy",
    )
    .await;

    assert_eq!(trade_price_of(&db, trade).await, Some(dec!(1.1234567890)));
}

/// Sure: test/models/trade_test.rb: "a transfer out realises nothing, however it is priced"
#[tokio::test]
async fn a_transfer_out_realises_nothing_however_it_is_priced() {
    let db = fixture_db().await;
    let (account, security) = position_with_known_cost_basis(&db).await;

    let moved = build_negative_trade(&db, account, security, "Transfer").await;
    let sold = build_negative_trade(&db, account, security, "Sell").await;

    // Same sign, same shape, same price: only the label separates a sale from coins walking to
    // another wallet you own.
    assert!(realized(&db, moved).await.is_none());
    assert!(realized(&db, sold).await.is_some());
}

/// Sure: test/models/trade_test.rb: "every internal movement label realises nothing"
#[tokio::test]
async fn every_internal_movement_label_realises_nothing() {
    let db = fixture_db().await;
    let (account, security) = position_with_known_cost_basis(&db).await;

    for label in INTERNAL_MOVEMENT_LABELS {
        let trade = build_negative_trade(&db, account, security, label).await;
        assert!(
            realized(&db, trade).await.is_none(),
            "{label} should not realise a gain"
        );
    }
}

/// Sure: test/models/trade_test.rb: "an exchange is not treated as an internal movement on a trade"
#[test]
fn an_exchange_is_not_treated_as_an_internal_movement_on_a_trade() {
    assert!(!internal_movement(Some("Exchange")));
}

/// Sure: test/models/trade_test.rb: "the labels that unambiguously preserve ownership still are"
#[test]
fn the_labels_that_unambiguously_preserve_ownership_still_are() {
    for label in ["Transfer", "Sweep In", "Sweep Out"] {
        assert!(internal_movement(Some(label)), "{label}");
    }
}

/// Sure: test/models/trade_test.rb: "a trade does not borrow the cash list"
#[test]
fn a_trade_does_not_borrow_the_cash_list() {
    assert!(TRANSACTION_INTERNAL_MOVEMENT_LABELS.contains(&"Exchange"));
    assert!(!INTERNAL_MOVEMENT_LABELS.contains(&"Exchange"));
}

/// Sure: test/models/trade_test.rb: "a blank activity label means no label"
#[test]
fn a_blank_activity_label_means_no_label() {
    assert_eq!(normalize_activity_label(Some("")), None);
}

/// Sure: test/models/trade_test.rb: "label_for_side follows the side for Buy, Sell and a missing label, and keeps any other activity"
#[test]
fn label_for_side_follows_the_side_for_buy_sell_and_a_missing_label_and_keeps_any_other_activity() {
    assert_eq!(label_for_side(Some("Buy"), true), "Sell");
    assert_eq!(label_for_side(Some("Sell"), false), "Buy");
    assert_eq!(label_for_side(None, true), "Sell");
    assert_eq!(label_for_side(Some("Sweep In"), true), "Sweep In");
}

/// Sure: test/models/trade_test.rb: "preloading answers a disposal whose date has no rate without a lookup of its own"
#[tokio::test]
async fn preloading_answers_a_disposal_whose_date_has_no_rate_without_a_lookup_of_its_own() {
    let db = fixture_db().await;
    let (account, security) = cross_currency_account(&db).await;

    let mut entries = Vec::new();
    for offset in 0..4 {
        let date = d(10 + offset);
        holding_with_basis(
            &db,
            account,
            security,
            date,
            dec!(5),
            dec!(150),
            dec!(750),
            "USD",
            Some(dec!(100)),
        )
        .await;
        entries.push(
            book(
                &db,
                account,
                security,
                dec!(-2),
                10 + offset,
                dec!(150),
                "EUR",
                dec!(0),
            )
            .await,
        );
    }
    let holdings = account_holdings(&db, account).await;
    let mut trades = Vec::new();
    for entry in &entries {
        let mut trade = record(&db, *entry).await;
        trade.set_preloaded_holdings(holdings.clone());
        trades.push(trade);
    }

    let (gains, queries) = kernel::test_support::capture_sql(async {
        feat_investments::trade::preload_exchange_rates(&db, &mut trades)
            .await
            .unwrap();
        let mut gains = Vec::new();
        for trade in &trades {
            gains.push(trade.realized_gain_loss(&db).await.unwrap().is_none());
        }
        gains
    })
    .await;
    let rate_queries = queries
        .iter()
        .filter(|sql| sql.contains("exchange_rates"))
        .count();

    assert_eq!(
        1, rate_queries,
        "four disposals with no rate cost one query, not five"
    );
    assert_eq!(vec![true; 4], gains);
}

/// Sure: test/models/trade_test.rb: "a disposal whose pair the preload did not ask about still takes its lookup"
#[tokio::test]
async fn a_disposal_whose_pair_the_preload_did_not_ask_about_still_takes_its_lookup() {
    let db = fixture_db().await;
    let (account, security) = cross_currency_account(&db).await;
    rate(&db, "EUR", "GBP", d(10), dec!(0.8)).await;
    holding_with_basis(
        &db,
        account,
        security,
        d(10),
        dec!(5),
        dec!(150),
        dec!(750),
        "GBP",
        Some(dec!(100)),
    )
    .await;
    let entry = book(
        &db,
        account,
        security,
        dec!(-2),
        10,
        dec!(150),
        "EUR",
        dec!(0),
    )
    .await;
    let mut trades = vec![record(&db, entry).await];

    feat_investments::trade::preload_exchange_rates(&db, &mut trades)
        .await
        .unwrap();

    let gain = trades[0]
        .realized_gain_loss(&db)
        .await
        .unwrap()
        .unwrap()
        .value()
        .amount();
    assert_eq!(dec!(40), gain);
}
