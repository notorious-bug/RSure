//! Port of test/models/holding/portfolio_cache_test.rb. Each test keeps Sure's setup, values and
//! assertions, in Sure's order. Sure's `sale`/`exchange` loop is written out as two tests.

mod common;

use chrono::{Duration, NaiveDateTime};
use common::*;
use kernel::test_support::TestDb;
use rust_decimal_macros::dec;
use uuid::Uuid;

struct Setup {
    db: TestDb,
    family: Uuid,
    account: Uuid,
    security: Uuid,
    trade: TradeEntry,
}

/// `setup`: a USD brokerage with a buy of one share at 210.23 two days ago.
async fn setup() -> Setup {
    let db = fixture_db().await;
    let family = empty_family();
    let account = create_account(&db, family, "Test Brokerage", "USD", 10000).await;
    let security = create_security(&db, "TEST", "Test Security", "TEST").await;
    let trade = create_trade(&db, account, security, dec!(1), days_ago(2), dec!(210.23)).await;
    Setup {
        db,
        family,
        account,
        security,
        trade,
    }
}

fn uuid(text: &str) -> Uuid {
    Uuid::parse_str(text).unwrap()
}

/// `Time.zone.parse("2026-01-01 10:00:00")`: the created_at a batch import stamps on its rows.
fn stamped() -> NaiveDateTime {
    NaiveDateTime::parse_from_str("2026-01-01 10:00:00", "%Y-%m-%d %H:%M:%S").unwrap()
}

/// Sure: test/models/holding/portfolio_cache_test.rb: "a day's trades stamped together come back purchases first, whatever their ids"
#[tokio::test]
async fn a_day_s_trades_stamped_together_come_back_purchases_first_whatever_their_ids() {
    let s = setup().await;
    let sale = create_trade(
        &s.db,
        s.account,
        s.security,
        dec!(-1),
        days_ago(1),
        dec!(220),
    )
    .await;
    let purchase = create_trade(
        &s.db,
        s.account,
        s.security,
        dec!(1),
        days_ago(1),
        dec!(215),
    )
    .await;
    set_created_at(&s.db, sale.entry_id, stamped()).await;
    set_created_at(&s.db, purchase.entry_id, stamped()).await;
    set_entry_id(
        &s.db,
        sale.entry_id,
        uuid("00000000-0000-0000-0000-000000000001"),
    )
    .await;
    set_entry_id(
        &s.db,
        purchase.entry_id,
        uuid("ffffffff-ffff-ffff-ffff-ffffffffffff"),
    )
    .await;

    let cache = cache(&s.db, s.account, false).await;

    assert_eq!(
        vec![
            uuid("ffffffff-ffff-ffff-ffff-ffffffffffff"),
            uuid("00000000-0000-0000-0000-000000000001"),
        ],
        trade_ids(&cache, Some(days_ago(1)))
    );
}

/// Sure: test/models/holding/portfolio_cache_test.rb: "a day's trades with different created_at keep the order they were entered in"
#[tokio::test]
async fn a_day_s_trades_with_different_created_at_keep_the_order_they_were_entered_in() {
    let s = setup().await;
    let sale = create_trade(
        &s.db,
        s.account,
        s.security,
        dec!(-1),
        days_ago(1),
        dec!(220),
    )
    .await;
    let purchase = create_trade(
        &s.db,
        s.account,
        s.security,
        dec!(1),
        days_ago(1),
        dec!(215),
    )
    .await;
    set_created_at(&s.db, sale.entry_id, hours_ago(2)).await;
    set_created_at(&s.db, purchase.entry_id, hours_ago(1)).await;

    let cache = cache(&s.db, s.account, false).await;

    assert_eq!(
        vec![sale.entry_id, purchase.entry_id],
        trade_ids(&cache, Some(days_ago(1)))
    );
}

/// Sure: test/models/holding/portfolio_cache_test.rb: "gets price from DB if available"
#[tokio::test]
async fn gets_price_from_db_if_available() {
    let s = setup().await;
    let db_price = dec!(210);

    create_price(&s.db, s.security, today(), db_price, "USD").await;

    let cache = cache(&s.db, s.account, false).await;
    assert_eq!(db_price, price(&cache, s.security, today()).unwrap().price);
}

/// Sure: test/models/holding/portfolio_cache_test.rb: "if no price from db, try getting the price from trades"
#[tokio::test]
async fn if_no_price_from_db_try_getting_the_price_from_trades() {
    let s = setup().await;
    destroy_prices(&s.db).await;

    let cache = cache(&s.db, s.account, false).await;
    assert_eq!(
        s.trade.price,
        price(&cache, s.security, s.trade.date).unwrap().price
    );
}

/// Sure: test/models/holding/portfolio_cache_test.rb: "a day's price from trades ignores the replay order"
#[tokio::test]
async fn a_day_s_price_from_trades_ignores_the_replay_order() {
    let s = setup().await;
    destroy_prices(&s.db).await;
    let sale = create_trade(
        &s.db,
        s.account,
        s.security,
        dec!(-1),
        days_ago(1),
        dec!(220),
    )
    .await;
    let purchase = create_trade(
        &s.db,
        s.account,
        s.security,
        dec!(1),
        days_ago(1),
        dec!(215),
    )
    .await;
    set_created_at(&s.db, sale.entry_id, stamped()).await;
    set_created_at(&s.db, purchase.entry_id, stamped()).await;
    set_entry_id(
        &s.db,
        sale.entry_id,
        uuid("00000000-0000-0000-0000-000000000001"),
    )
    .await;
    set_entry_id(
        &s.db,
        purchase.entry_id,
        uuid("ffffffff-ffff-ffff-ffff-ffffffffffff"),
    )
    .await;

    let cache = cache(&s.db, s.account, false).await;

    assert_eq!(
        "ffffffff-ffff-ffff-ffff-ffffffffffff",
        cache
            .get_trades(Some(days_ago(1)))
            .first()
            .unwrap()
            .entry
            .id
            .to_string()
    );
    assert_eq!(
        dec!(220),
        price(&cache, s.security, days_ago(1)).unwrap().price
    );
}

/// Sure: test/models/holding/portfolio_cache_test.rb: "if no price from db or trades, search holdings"
#[tokio::test]
async fn if_no_price_from_db_or_trades_search_holdings() {
    let s = setup().await;
    destroy_prices(&s.db).await;
    destroy_entries(&s.db).await;

    let holding = create_holding(
        &s.db,
        s.account,
        s.security,
        today(),
        dec!(1),
        dec!(250),
        dec!(250) * dec!(1),
        "USD",
        None,
    )
    .await;

    let cache = cache(&s.db, s.account, true).await;
    assert_eq!(
        holding.price,
        price(&cache, s.security, holding.date).unwrap().price
    );
}

/// Sure: test/models/holding/portfolio_cache_test.rb: "excludes income trades with zero price from trade price sources"
#[tokio::test]
async fn excludes_income_trades_with_zero_price_from_trade_price_sources() {
    let s = setup().await;
    destroy_prices(&s.db).await;

    insert_trade(
        &s.db,
        s.account,
        s.security,
        TradeSpec {
            name: "Interest: TEST",
            date: today(),
            amount: dec!(-50),
            qty: dec!(0),
            price: dec!(0),
            currency: "USD",
            label: Some("Interest"),
        },
    )
    .await;

    let cache = cache(&s.db, s.account, false).await;

    // Income trade price=0 should be excluded; with no DB price for today,
    // get_price returns nil instead of 0.
    assert!(price(&cache, s.security, today()).is_none());

    // The buy trade's price is still available on its own date.
    assert_eq!(
        s.trade.price,
        price(&cache, s.security, s.trade.date).unwrap().price
    );
}

/// Sure: test/models/holding/portfolio_cache_test.rb: "an internal movement at no price takes the latest earlier price instead of zero"
#[tokio::test]
async fn an_internal_movement_at_no_price_takes_the_latest_earlier_price_instead_of_zero() {
    let s = setup().await;
    destroy_prices(&s.db).await;
    create_movement(&s.db, s.account, s.security, dec!(-0.5), days_ago(1)).await;

    let cache = cache(&s.db, s.account, false).await;

    assert_eq!(
        s.trade.price,
        price(&cache, s.security, days_ago(1)).unwrap().price
    );
}

/// Sure: test/models/holding/portfolio_cache_test.rb: "a first entry moved at no price takes the latest earlier price when a holding is dated before the stored one"
#[tokio::test]
async fn a_first_entry_moved_at_no_price_takes_the_latest_earlier_price_when_a_holding_is_dated_before_the_stored_one()
 {
    let s = setup().await;
    let account = create_account(&s.db, s.family, "Transfers only", "USD", 0).await;
    let moved_on = days_ago(5);
    destroy_prices(&s.db).await;
    let link = provider_link(&s.db, s.family, account).await;
    provider_holding(
        &s.db,
        account,
        s.security,
        link,
        moved_on - Duration::days(6),
        dec!(30),
        "USD",
    )
    .await;
    create_price(
        &s.db,
        s.security,
        moved_on - Duration::days(3),
        dec!(40),
        "USD",
    )
    .await;
    create_movement(&s.db, account, s.security, dec!(10), moved_on).await;

    let cache = cache(&s.db, account, true).await;

    assert_eq!(dec!(40), price(&cache, s.security, moved_on).unwrap().price);
}

/// Sure: test/models/holding/portfolio_cache_test.rb: "a stored price before the account's history outranks a holding price on the same day"
#[tokio::test]
async fn a_stored_price_before_the_account_s_history_outranks_a_holding_price_on_the_same_day() {
    let s = setup().await;
    let account = create_account(&s.db, s.family, "Transfers only", "USD", 0).await;
    let moved_on = days_ago(5);
    destroy_prices(&s.db).await;
    let link = provider_link(&s.db, s.family, account).await;
    provider_holding(
        &s.db,
        account,
        s.security,
        link,
        moved_on - Duration::days(3),
        dec!(35),
        "USD",
    )
    .await;
    create_price(
        &s.db,
        s.security,
        moved_on - Duration::days(3),
        dec!(40),
        "USD",
    )
    .await;
    create_movement(&s.db, account, s.security, dec!(10), moved_on).await;

    let cache = cache(&s.db, account, true).await;

    assert_eq!(dec!(40), price(&cache, s.security, moved_on).unwrap().price);
}

/// Sure: test/models/holding/portfolio_cache_test.rb: "a price filled in for a day moved at no price is found when its source is asked for"
#[tokio::test]
async fn a_price_filled_in_for_a_day_moved_at_no_price_is_found_when_its_source_is_asked_for() {
    let s = setup().await;
    destroy_prices(&s.db).await;
    destroy_entries(&s.db).await;
    let link = provider_link(&s.db, s.family, s.account).await;
    provider_holding(
        &s.db,
        s.account,
        s.security,
        link,
        days_ago(1),
        dec!(50),
        "USD",
    )
    .await;
    create_movement(&s.db, s.account, s.security, dec!(10), today()).await;

    let cache = cache(&s.db, s.account, true).await;

    assert_eq!(
        dec!(50),
        price_from(&cache, s.security, today(), "holding")
            .unwrap()
            .price
    );
}

/// Sure: test/models/holding/portfolio_cache_test.rb: "a first entry moved at no price takes the stored price from before the account's history"
#[tokio::test]
async fn a_first_entry_moved_at_no_price_takes_the_stored_price_from_before_the_account_s_history()
{
    let s = setup().await;
    let account = create_account(&s.db, s.family, "Transfers only", "USD", 0).await;
    let moved_on = days_ago(5);
    destroy_prices(&s.db).await;
    create_price(
        &s.db,
        s.security,
        moved_on - Duration::days(3),
        dec!(40),
        "USD",
    )
    .await;
    create_price(
        &s.db,
        s.security,
        moved_on + Duration::days(2),
        dec!(90),
        "USD",
    )
    .await;
    create_movement(&s.db, account, s.security, dec!(10), moved_on).await;

    let cache = cache(&s.db, account, false).await;

    assert_eq!(dec!(40), price(&cache, s.security, moved_on).unwrap().price);
}

/// Sure: test/models/holding/portfolio_cache_test.rb: "a priced trade outranks an unpriced movement on the same day, whichever was recorded first"
#[tokio::test]
async fn a_priced_trade_outranks_an_unpriced_movement_on_the_same_day_whichever_was_recorded_first()
{
    let s = setup().await;
    destroy_prices(&s.db).await;
    create_movement(&s.db, s.account, s.security, dec!(100), days_ago(1)).await;
    create_trade(
        &s.db,
        s.account,
        s.security,
        dec!(-40),
        days_ago(1),
        dec!(50),
    )
    .await;

    let cache = cache(&s.db, s.account, false).await;

    assert_eq!(
        dec!(50),
        price(&cache, s.security, days_ago(1)).unwrap().price
    );
}

/// Sure: test/models/holding/portfolio_cache_test.rb: "an unpriced movement with no earlier price takes the next one"
#[tokio::test]
async fn an_unpriced_movement_with_no_earlier_price_takes_the_next_one() {
    let s = setup().await;
    destroy_prices(&s.db).await;
    create_movement(&s.db, s.account, s.security, dec!(10), days_ago(3)).await;

    let cache = cache(&s.db, s.account, false).await;

    assert_eq!(
        s.trade.price,
        price(&cache, s.security, days_ago(3)).unwrap().price
    );
}

/// Sure: test/models/holding/portfolio_cache_test.rb: "the price an unpriced movement takes is carried across a split"
#[tokio::test]
async fn the_price_an_unpriced_movement_takes_is_carried_across_a_split() {
    let s = setup().await;
    destroy_prices(&s.db).await;
    create_split(&s.db, s.security, days_ago(1), 2, 1).await;
    create_movement(&s.db, s.account, s.security, dec!(10), today()).await;
    create_movement(&s.db, s.account, s.security, dec!(10), days_ago(3)).await;

    let cache = cache(&s.db, s.account, false).await;

    assert_eq!(
        s.trade.price / dec!(2),
        price(&cache, s.security, today()).unwrap().price
    );
    assert_eq!(
        s.trade.price,
        price(&cache, s.security, days_ago(3)).unwrap().price,
        "no split between it and the next price"
    );
}

/// Sure: test/models/holding/portfolio_cache_test.rb: "the next price an unpriced movement takes is carried back across a split"
#[tokio::test]
async fn the_next_price_an_unpriced_movement_takes_is_carried_back_across_a_split() {
    let s = setup().await;
    destroy_prices(&s.db).await;
    create_split(&s.db, s.security, days_ago(2), 2, 1).await;
    create_movement(&s.db, s.account, s.security, dec!(10), days_ago(3)).await;

    let cache = cache(&s.db, s.account, false).await;

    assert_eq!(
        s.trade.price * dec!(2),
        price(&cache, s.security, days_ago(3)).unwrap().price,
        "a trade on the ex-date is in the new shares"
    );
}

/// Sure: test/models/holding/portfolio_cache_test.rb: "an unpriced movement keeps its zero when the security has no price at all"
#[tokio::test]
async fn an_unpriced_movement_keeps_its_zero_when_the_security_has_no_price_at_all() {
    let s = setup().await;
    destroy_prices(&s.db).await;
    destroy_entries(&s.db).await;
    create_movement(&s.db, s.account, s.security, dec!(10), days_ago(1)).await;

    let cache = cache(&s.db, s.account, false).await;

    assert_eq!(
        dec!(0),
        price(&cache, s.security, days_ago(1)).unwrap().price,
        "the day still has a price, so its holding records the quantity"
    );
}

/// Sure: test/models/holding/portfolio_cache_test.rb: "a calculated holding at no price is not read back as a price"
#[tokio::test]
async fn a_calculated_holding_at_no_price_is_not_read_back_as_a_price() {
    let s = setup().await;
    destroy_prices(&s.db).await;
    create_movement(&s.db, s.account, s.security, dec!(10), days_ago(1)).await;
    create_holding(
        &s.db,
        s.account,
        s.security,
        days_ago(1),
        dec!(11),
        dec!(0),
        dec!(0),
        "USD",
        None,
    )
    .await;

    let cache = cache(&s.db, s.account, true).await;

    assert_eq!(
        s.trade.price,
        price(&cache, s.security, days_ago(1)).unwrap().price
    );
}

/// Sure: test/models/holding/portfolio_cache_test.rb: "an unpriced movement takes no price from across a trade at no price"
#[tokio::test]
async fn an_unpriced_movement_takes_no_price_from_across_a_trade_at_no_price() {
    let s = setup().await;
    destroy_prices(&s.db).await;
    // A split booked as a trade: the new shares arrive at no price, and the
    // prices on either side of it are in different shares
    create_movement_labelled(
        &s.db,
        s.account,
        s.security,
        dec!(1),
        days_ago(1),
        Some("Other"),
    )
    .await;
    create_movement(&s.db, s.account, s.security, dec!(1), today()).await;
    create_movement_labelled(
        &s.db,
        s.account,
        s.security,
        dec!(1),
        days_ago(3),
        Some("Other"),
    )
    .await;
    create_movement(&s.db, s.account, s.security, dec!(1), days_ago(4)).await;

    let cache = cache(&s.db, s.account, false).await;

    assert_eq!(
        dec!(0),
        price(&cache, s.security, today()).unwrap().price,
        "not the price from before the split"
    );
    assert_eq!(
        dec!(0),
        price(&cache, s.security, days_ago(4)).unwrap().price,
        "not the price from after it"
    );
}

/// Sure: test/models/holding/portfolio_cache_test.rb: "a stock dividend at no price takes the nearest price and does not block a later movement's"
/// SnapTrades books a STOCK_DIVIDEND as a Dividend trade at 0: the shares arrive, and nobody
/// observed a price.
#[tokio::test]
async fn a_stock_dividend_at_no_price_takes_the_nearest_price_and_does_not_block_a_later_movement_s()
 {
    let s = setup().await;
    destroy_prices(&s.db).await;
    create_movement_labelled(
        &s.db,
        s.account,
        s.security,
        dec!(1),
        days_ago(1),
        Some("Dividend"),
    )
    .await;
    create_movement(&s.db, s.account, s.security, dec!(1), today()).await;

    let cache = cache(&s.db, s.account, false).await;

    assert_eq!(
        s.trade.price,
        price(&cache, s.security, days_ago(1)).unwrap().price
    );
    assert_eq!(
        s.trade.price,
        price(&cache, s.security, today()).unwrap().price
    );
}

/// Sure: test/models/holding/portfolio_cache_test.rb: "a reinvestment at no price takes the nearest price and does not block a later movement's"
#[tokio::test]
async fn a_reinvestment_at_no_price_takes_the_nearest_price_and_does_not_block_a_later_movement_s()
{
    let s = setup().await;
    destroy_prices(&s.db).await;
    create_movement_labelled(
        &s.db,
        s.account,
        s.security,
        dec!(1),
        days_ago(1),
        Some("Reinvestment"),
    )
    .await;
    create_movement(&s.db, s.account, s.security, dec!(1), today()).await;

    let cache = cache(&s.db, s.account, false).await;

    assert_eq!(
        s.trade.price,
        price(&cache, s.security, days_ago(1)).unwrap().price
    );
    assert_eq!(
        s.trade.price,
        price(&cache, s.security, today()).unwrap().price
    );
}

/// Sure: test/models/holding/portfolio_cache_test.rb: "an unlabelled trade at no price stays a price, as it might be a split"
#[tokio::test]
async fn an_unlabelled_trade_at_no_price_stays_a_price_as_it_might_be_a_split() {
    let s = setup().await;
    destroy_prices(&s.db).await;
    create_movement_labelled(&s.db, s.account, s.security, dec!(1), days_ago(1), None).await;
    create_movement(&s.db, s.account, s.security, dec!(1), today()).await;

    let cache = cache(&s.db, s.account, false).await;

    assert_eq!(dec!(0), price(&cache, s.security, today()).unwrap().price);
}

/// Sure: test/models/holding/portfolio_cache_test.rb: "an earlier movement takes no price from across a possible split on a day that also has a quote"
#[tokio::test]
async fn an_earlier_movement_takes_no_price_from_across_a_possible_split_on_a_day_that_also_has_a_quote()
 {
    let s = setup().await;
    destroy_prices(&s.db).await;
    create_movement(&s.db, s.account, s.security, dec!(1), days_ago(4)).await;
    create_movement_labelled(
        &s.db,
        s.account,
        s.security,
        dec!(1),
        days_ago(3),
        Some("Other"),
    )
    .await;
    create_price(&s.db, s.security, days_ago(3), dec!(100), "USD").await;

    let cache = cache(&s.db, s.account, false).await;

    assert_eq!(
        dec!(0),
        price(&cache, s.security, days_ago(4)).unwrap().price,
        "the quote may be in the shares after the split"
    );
}

/// Sure: test/models/holding/portfolio_cache_test.rb: "an earlier movement takes the quote across a possible split when the split is recorded"
#[tokio::test]
async fn an_earlier_movement_takes_the_quote_across_a_possible_split_when_the_split_is_recorded() {
    let s = setup().await;
    destroy_prices(&s.db).await;
    create_movement(&s.db, s.account, s.security, dec!(1), days_ago(4)).await;
    create_movement_labelled(
        &s.db,
        s.account,
        s.security,
        dec!(1),
        days_ago(3),
        Some("Other"),
    )
    .await;
    create_price(&s.db, s.security, days_ago(3), dec!(100), "USD").await;
    create_split(&s.db, s.security, days_ago(3), 2, 1).await;

    let cache = cache(&s.db, s.account, false).await;

    assert_eq!(
        dec!(200),
        price(&cache, s.security, days_ago(4)).unwrap().price,
        "the quote is in the shares after the recorded split"
    );
}

/// Sure: test/models/holding/portfolio_cache_test.rb: "a price filled in for a movement on an earlier sync is worked out again from the prices known now"
/// On an earlier sync the movement's day took the next price, the only one
/// known then, and its calculated holding kept that price. A quote from
/// before it has arrived since.
#[tokio::test]
async fn a_price_filled_in_for_a_movement_on_an_earlier_sync_is_worked_out_again_from_the_prices_known_now()
 {
    let s = setup().await;
    destroy_prices(&s.db).await;
    create_movement(&s.db, s.account, s.security, dec!(10), days_ago(3)).await;
    create_holding(
        &s.db,
        s.account,
        s.security,
        days_ago(3),
        dec!(10),
        s.trade.price,
        s.trade.price * dec!(10),
        "USD",
        None,
    )
    .await;
    create_price(&s.db, s.security, days_ago(4), dec!(90), "USD").await;

    let cache = cache(&s.db, s.account, true).await;

    assert_eq!(
        dec!(90),
        price(&cache, s.security, days_ago(3)).unwrap().price
    );
}

/// Sure: test/models/holding/portfolio_cache_test.rb: "a later movement takes the quote from before a recorded split, not the zero of the trade booking it"
#[tokio::test]
async fn a_later_movement_takes_the_quote_from_before_a_recorded_split_not_the_zero_of_the_trade_booking_it()
 {
    let s = setup().await;
    destroy_prices(&s.db).await;
    destroy_entries(&s.db).await;
    create_price(&s.db, s.security, days_ago(4), dec!(100), "USD").await;
    create_movement_labelled(
        &s.db,
        s.account,
        s.security,
        dec!(1),
        days_ago(3),
        Some("Other"),
    )
    .await;
    create_split(&s.db, s.security, days_ago(3), 2, 1).await;
    create_movement(&s.db, s.account, s.security, dec!(1), days_ago(1)).await;

    let cache = cache(&s.db, s.account, false).await;

    assert_eq!(
        dec!(50),
        price(&cache, s.security, days_ago(1)).unwrap().price,
        "carried across the recorded split"
    );
}

/// Sure: test/models/holding/portfolio_cache_test.rb: "an earlier movement takes the provider's price on a recorded split's day, though the trade booking the split outranks it"
#[tokio::test]
async fn an_earlier_movement_takes_the_provider_s_price_on_a_recorded_split_s_day_though_the_trade_booking_the_split_outranks_it()
 {
    let s = setup().await;
    destroy_prices(&s.db).await;
    destroy_entries(&s.db).await;
    create_movement(&s.db, s.account, s.security, dec!(1), days_ago(4)).await;
    create_movement_labelled(
        &s.db,
        s.account,
        s.security,
        dec!(1),
        days_ago(3),
        Some("Other"),
    )
    .await;
    create_split(&s.db, s.security, days_ago(3), 2, 1).await;
    let link = provider_link(&s.db, s.family, s.account).await;
    provider_holding(
        &s.db,
        s.account,
        s.security,
        link,
        days_ago(3),
        dec!(100),
        "USD",
    )
    .await;

    let cache = cache(&s.db, s.account, true).await;

    assert_eq!(
        dec!(200),
        price(&cache, s.security, days_ago(4)).unwrap().price,
        "the provider's post-split price, carried back across the recorded split"
    );
}

/// Sure: test/models/holding/portfolio_cache_test.rb: "an earlier movement takes a priced trade on a recorded split's day, though the trade booking the split wins their tie"
#[tokio::test]
async fn an_earlier_movement_takes_a_priced_trade_on_a_recorded_split_s_day_though_the_trade_booking_the_split_wins_their_tie()
 {
    let s = setup().await;
    destroy_prices(&s.db).await;
    destroy_entries(&s.db).await;
    create_movement(&s.db, s.account, s.security, dec!(1), days_ago(4)).await;
    create_movement_labelled(
        &s.db,
        s.account,
        s.security,
        dec!(1),
        days_ago(3),
        Some("Other"),
    )
    .await;
    create_trade(
        &s.db,
        s.account,
        s.security,
        dec!(-1),
        days_ago(3),
        dec!(100),
    )
    .await;
    create_split(&s.db, s.security, days_ago(3), 2, 1).await;

    let cache = cache(&s.db, s.account, false).await;

    assert_eq!(
        dec!(200),
        price(&cache, s.security, days_ago(4)).unwrap().price,
        "the sale's post-split price, carried back across the recorded split"
    );
}

/// Sure: test/models/holding/portfolio_cache_test.rb: "a movement takes a quote over a later calculated holding priced on an earlier sync"
/// A calculated row is what an earlier sync derived from the prices known
/// then; a quote that arrived since must be able to replace it.
#[tokio::test]
async fn a_movement_takes_a_quote_over_a_later_calculated_holding_priced_on_an_earlier_sync() {
    let s = setup().await;
    destroy_prices(&s.db).await;
    destroy_entries(&s.db).await;
    create_holding(
        &s.db,
        s.account,
        s.security,
        days_ago(2),
        dec!(1),
        dec!(80),
        dec!(80),
        "USD",
        None,
    )
    .await;
    create_price(&s.db, s.security, days_ago(3), dec!(90), "USD").await;
    create_movement(&s.db, s.account, s.security, dec!(10), days_ago(1)).await;

    let cache = cache(&s.db, s.account, true).await;

    assert_eq!(
        dec!(90),
        price(&cache, s.security, days_ago(1)).unwrap().price
    );
}

/// Sure: test/models/holding/portfolio_cache_test.rb: "a movement takes the provider's snapshot over a calculated row on the same day"
/// Before the materializer cleans up, a calculated row can share a day with
/// the provider's snapshot in another currency; both rank the same.
#[tokio::test]
async fn a_movement_takes_the_provider_s_snapshot_over_a_calculated_row_on_the_same_day() {
    let s = setup().await;
    destroy_prices(&s.db).await;
    destroy_entries(&s.db).await;
    create_holding(
        &s.db,
        s.account,
        s.security,
        days_ago(2),
        dec!(1),
        dec!(80),
        dec!(80),
        "USD",
        None,
    )
    .await;
    let link = provider_link(&s.db, s.family, s.account).await;
    provider_holding(
        &s.db,
        s.account,
        s.security,
        link,
        days_ago(2),
        dec!(120),
        "CAD",
    )
    .await;
    create_rate(&s.db, "CAD", "USD", days_ago(1), dec!(0.5)).await;
    create_movement(&s.db, s.account, s.security, dec!(10), days_ago(1)).await;

    let cache = cache(&s.db, s.account, true).await;

    assert_eq!(
        dec!(60),
        price(&cache, s.security, days_ago(1)).unwrap().price,
        "the provider's 120 CAD, not the calculated 80 USD"
    );
}

/// Sure: test/models/holding/portfolio_cache_test.rb: "a calculated row passed over on a movement's day still answers a lookup for holding prices, at the day's price"
/// The reverse calculator prices today from holdings alone.
#[tokio::test]
async fn a_calculated_row_passed_over_on_a_movement_s_day_still_answers_a_lookup_for_holding_prices_at_the_day_s_price()
 {
    let s = setup().await;
    destroy_prices(&s.db).await;
    destroy_entries(&s.db).await;
    create_holding(
        &s.db,
        s.account,
        s.security,
        today(),
        dec!(10),
        dec!(210),
        dec!(2100),
        "USD",
        None,
    )
    .await;
    create_price(&s.db, s.security, days_ago(1), dec!(90), "USD").await;
    create_movement(&s.db, s.account, s.security, dec!(10), today()).await;

    let cache = cache(&s.db, s.account, true).await;

    assert_eq!(
        dec!(90),
        price_from(&cache, s.security, today(), "holding")
            .unwrap()
            .price,
        "today's price worked out again, not the row's 210"
    );
}

/// Sure: test/models/holding/portfolio_cache_test.rb: "a calculated row at no price passed over on a movement's day still answers a lookup for holding prices, at the day's price"
#[tokio::test]
async fn a_calculated_row_at_no_price_passed_over_on_a_movement_s_day_still_answers_a_lookup_for_holding_prices_at_the_day_s_price()
 {
    let s = setup().await;
    destroy_prices(&s.db).await;
    destroy_entries(&s.db).await;
    create_holding(
        &s.db,
        s.account,
        s.security,
        today(),
        dec!(10),
        dec!(0),
        dec!(0),
        "USD",
        None,
    )
    .await;
    create_price(&s.db, s.security, days_ago(1), dec!(90), "USD").await;
    create_movement(&s.db, s.account, s.security, dec!(10), today()).await;

    let cache = cache(&s.db, s.account, true).await;

    assert_eq!(
        dec!(90),
        price_from(&cache, s.security, today(), "holding")
            .unwrap()
            .price
    );
}

/// Sure: test/models/holding/portfolio_cache_test.rb: "calculated rows after a movement priced again on a later sync give way to its new price"
/// Each day after a movement up to the next price seen is filled in from the
/// movement's price; once a later sync prices the movement differently, those
/// rows are as out of date as the movement day's own.
#[tokio::test]
async fn calculated_rows_after_a_movement_priced_again_on_a_later_sync_give_way_to_its_new_price() {
    let s = setup().await;
    destroy_prices(&s.db).await;
    destroy_entries(&s.db).await;
    create_movement(&s.db, s.account, s.security, dec!(10), days_ago(3)).await;
    for n in [3, 2, 1, 0] {
        create_holding(
            &s.db,
            s.account,
            s.security,
            days_ago(n),
            dec!(10),
            dec!(80),
            dec!(800),
            "USD",
            None,
        )
        .await;
    }
    create_price(&s.db, s.security, days_ago(4), dec!(90), "USD").await;

    let cache = cache(&s.db, s.account, true).await;

    assert_eq!(
        dec!(90),
        price(&cache, s.security, days_ago(3)).unwrap().price
    );
    assert!(
        price(&cache, s.security, days_ago(2)).is_none(),
        "the earlier sync's 80 gives way, so the movement's price carries forward"
    );
    assert_eq!(
        dec!(90),
        price_from(&cache, s.security, today(), "holding")
            .unwrap()
            .price,
        "today's holding price is the movement's new one"
    );
}

/// Sure: test/models/holding/portfolio_cache_test.rb: "today's holding price carried from a movement priced again follows a split in between"
#[tokio::test]
async fn today_s_holding_price_carried_from_a_movement_priced_again_follows_a_split_in_between() {
    let s = setup().await;
    destroy_prices(&s.db).await;
    destroy_entries(&s.db).await;
    create_movement(&s.db, s.account, s.security, dec!(10), days_ago(3)).await;
    create_split(&s.db, s.security, days_ago(1), 2, 1).await;
    create_holding(
        &s.db,
        s.account,
        s.security,
        today(),
        dec!(20),
        dec!(40),
        dec!(800),
        "USD",
        None,
    )
    .await;
    create_price(&s.db, s.security, days_ago(4), dec!(90), "USD").await;

    let cache = cache(&s.db, s.account, true).await;

    assert_eq!(
        dec!(45),
        price_from(&cache, s.security, today(), "holding")
            .unwrap()
            .price,
        "the movement's 90, halved by the split"
    );
}

/// Sure: test/models/holding/portfolio_cache_test.rb: "the price carried past a movement starts again from the next price seen"
#[tokio::test]
async fn the_price_carried_past_a_movement_starts_again_from_the_next_price_seen() {
    let s = setup().await;
    destroy_prices(&s.db).await;
    destroy_entries(&s.db).await;
    create_movement(&s.db, s.account, s.security, dec!(10), days_ago(3)).await;
    create_trade(
        &s.db,
        s.account,
        s.security,
        dec!(1),
        days_ago(1),
        dec!(100),
    )
    .await;
    create_holding(
        &s.db,
        s.account,
        s.security,
        days_ago(2),
        dec!(10),
        dec!(80),
        dec!(800),
        "USD",
        None,
    )
    .await;
    create_holding(
        &s.db,
        s.account,
        s.security,
        today(),
        dec!(11),
        dec!(100),
        dec!(1100),
        "USD",
        None,
    )
    .await;
    create_price(&s.db, s.security, days_ago(4), dec!(90), "USD").await;

    let cache = cache(&s.db, s.account, true).await;

    assert!(
        price(&cache, s.security, days_ago(2)).is_none(),
        "between the movement and the sale: gives way"
    );
    assert_eq!(
        dec!(100),
        price_from(&cache, s.security, today(), "holding")
            .unwrap()
            .price,
        "today's holding price carries the sale's"
    );
}

/// Sure: test/models/holding/portfolio_cache_test.rb: "today's calculated row after a movement gives way to a quote for today"
/// A quote for today can arrive between two runs on the same day.
#[tokio::test]
async fn today_s_calculated_row_after_a_movement_gives_way_to_a_quote_for_today() {
    let s = setup().await;
    destroy_prices(&s.db).await;
    destroy_entries(&s.db).await;
    create_movement(&s.db, s.account, s.security, dec!(10), days_ago(3)).await;
    for n in [2, 1, 0] {
        create_holding(
            &s.db,
            s.account,
            s.security,
            days_ago(n),
            dec!(10),
            dec!(80),
            dec!(800),
            "USD",
            None,
        )
        .await;
    }
    create_price(&s.db, s.security, days_ago(4), dec!(80), "USD").await;
    create_price(&s.db, s.security, today(), dec!(95), "USD").await;

    let cache = cache(&s.db, s.account, true).await;

    assert_eq!(
        dec!(95),
        price_from(&cache, s.security, today(), "holding")
            .unwrap()
            .price
    );
}

/// Sure: test/models/holding/portfolio_cache_test.rb: "calculated rows after a quote that arrived since give way to it"
/// The first sync priced the movement from a later snapshot; a quote dated
/// between the two arrived since.
#[tokio::test]
async fn calculated_rows_after_a_quote_that_arrived_since_give_way_to_it() {
    let s = setup().await;
    destroy_prices(&s.db).await;
    destroy_entries(&s.db).await;
    create_movement(&s.db, s.account, s.security, dec!(10), days_ago(4)).await;
    create_holding(
        &s.db,
        s.account,
        s.security,
        days_ago(2),
        dec!(10),
        dec!(80),
        dec!(800),
        "USD",
        None,
    )
    .await;
    let link = provider_link(&s.db, s.family, s.account).await;
    provider_holding(
        &s.db,
        s.account,
        s.security,
        link,
        days_ago(1),
        dec!(80),
        "USD",
    )
    .await;
    create_price(&s.db, s.security, days_ago(3), dec!(90), "USD").await;

    let cache = cache(&s.db, s.account, true).await;

    assert_eq!(
        dec!(90),
        price(&cache, s.security, days_ago(4)).unwrap().price
    );
    assert!(
        price(&cache, s.security, days_ago(2)).is_none(),
        "the earlier sync's 80 gives way, so the 90 carries forward"
    );
}

/// Sure: test/models/holding/portfolio_cache_test.rb: "a provider row with no units is not a price"
#[tokio::test]
async fn a_provider_row_with_no_units_is_not_a_price() {
    let s = setup().await;
    destroy_prices(&s.db).await;
    destroy_entries(&s.db).await;
    create_price(&s.db, s.security, days_ago(5), dec!(90), "USD").await;
    let link = provider_link(&s.db, s.family, s.account).await;
    create_holding(
        &s.db,
        s.account,
        s.security,
        days_ago(2),
        dec!(0),
        dec!(0),
        dec!(0),
        "USD",
        Some(link),
    )
    .await;
    create_movement(&s.db, s.account, s.security, dec!(10), days_ago(1)).await;

    let cache = cache(&s.db, s.account, true).await;

    assert_eq!(
        dec!(90),
        price(&cache, s.security, days_ago(1)).unwrap().price,
        "the stored 90, not the closure marker's 0"
    );
}

/// Sure: test/models/holding/portfolio_cache_test.rb: "a calculated row at no price still answers a lookup for holding prices, at the day's price or else its own"
/// No movement that day: the row is passed over only for being at no price.
#[tokio::test]
async fn a_calculated_row_at_no_price_still_answers_a_lookup_for_holding_prices_at_the_day_s_price_or_else_its_own()
 {
    let s = setup().await;
    destroy_prices(&s.db).await;
    destroy_entries(&s.db).await;
    create_trade(&s.db, s.account, s.security, dec!(1), days_ago(3), dec!(50)).await;
    create_holding(
        &s.db,
        s.account,
        s.security,
        today(),
        dec!(1),
        dec!(0),
        dec!(0),
        "USD",
        None,
    )
    .await;
    create_holding(
        &s.db,
        s.account,
        s.security,
        days_ago(1),
        dec!(1),
        dec!(0),
        dec!(0),
        "USD",
        None,
    )
    .await;
    create_price(&s.db, s.security, today(), dec!(70), "USD").await;

    let cache = cache(&s.db, s.account, true).await;

    assert_eq!(
        dec!(70),
        price_from(&cache, s.security, today(), "holding")
            .unwrap()
            .price,
        "the day's price"
    );
    assert_eq!(
        dec!(0),
        price_from(&cache, s.security, days_ago(1), "holding")
            .unwrap()
            .price,
        "no other price that day: the row's own, as before"
    );
}

/// Sure: test/models/holding/portfolio_cache_test.rb: "an earlier movement takes the quote on a day with a sale at no price"
/// A sale or an exchange at no price leaves the shares as they were.
#[tokio::test]
async fn an_earlier_movement_takes_the_quote_on_a_day_with_a_sale_at_no_price() {
    let s = setup().await;
    destroy_prices(&s.db).await;
    create_movement(&s.db, s.account, s.security, dec!(1), days_ago(4)).await;
    create_movement_labelled(
        &s.db,
        s.account,
        s.security,
        dec!(-1),
        days_ago(3),
        Some("Sell"),
    )
    .await;
    create_price(&s.db, s.security, days_ago(3), dec!(100), "USD").await;

    let cache = cache(&s.db, s.account, false).await;

    assert_eq!(
        dec!(100),
        price(&cache, s.security, days_ago(4)).unwrap().price
    );
}

/// Sure: test/models/holding/portfolio_cache_test.rb: "an earlier movement takes the quote on a day with an exchange at no price"
#[tokio::test]
async fn an_earlier_movement_takes_the_quote_on_a_day_with_an_exchange_at_no_price() {
    let s = setup().await;
    destroy_prices(&s.db).await;
    create_movement(&s.db, s.account, s.security, dec!(1), days_ago(4)).await;
    create_movement_labelled(
        &s.db,
        s.account,
        s.security,
        dec!(-1),
        days_ago(3),
        Some("Exchange"),
    )
    .await;
    create_price(&s.db, s.security, days_ago(3), dec!(100), "USD").await;

    let cache = cache(&s.db, s.account, false).await;

    assert_eq!(
        dec!(100),
        price(&cache, s.security, days_ago(4)).unwrap().price
    );
}

/// Sure: test/models/holding/portfolio_cache_test.rb: "a future price is scaled back across a split before it, even one not yet in effect"
#[tokio::test]
async fn a_future_price_is_scaled_back_across_a_split_before_it_even_one_not_yet_in_effect() {
    let s = setup().await;
    let security = create_security(&s.db, "FSPL", "Future Split", "TEST").await;
    create_movement(&s.db, s.account, security, dec!(1), today()).await;
    create_trade(
        &s.db,
        s.account,
        security,
        dec!(1),
        days_from_now(2),
        dec!(50),
    )
    .await;
    create_split(&s.db, security, days_from_now(1), 2, 1).await;

    let cache = cache(&s.db, s.account, false).await;

    assert_eq!(dec!(100), price(&cache, security, today()).unwrap().price);
}

/// Sure: test/models/holding/portfolio_cache_test.rb: "converts historical prices using the requested date exchange rate"
#[tokio::test]
async fn converts_historical_prices_using_the_requested_date_exchange_rate() {
    let s = setup().await;
    let account = create_account(&s.db, s.family, "CHF Brokerage", "CHF", 10000).await;
    let holding_date = days_ago(2);

    create_rate(&s.db, "USD", "CHF", holding_date, dec!(0.80)).await;
    create_rate(&s.db, "USD", "CHF", today(), dec!(0.95)).await;

    create_holding(
        &s.db,
        account,
        s.security,
        holding_date,
        dec!(1),
        dec!(100),
        dec!(100),
        "USD",
        None,
    )
    .await;

    create_price(&s.db, s.security, holding_date, dec!(100), "USD").await;

    let cache = cache(&s.db, account, true).await;
    let converted_price = price(&cache, s.security, holding_date).unwrap();

    assert_eq!(dec!(80.0), converted_price.price);
    assert_eq!("CHF", converted_price.currency);
}

/// Sure: test/models/holding/portfolio_cache_test.rb: "a price converted after an earlier miss is no longer marked at 1:1"
/// (the cache reads stored rates once, so the miss and the later hit are two caches)
#[tokio::test]
async fn a_price_converted_after_an_earlier_miss_is_no_longer_marked_at_1_1() {
    let s = setup().await;
    let date = days_ago(1);
    create_price(&s.db, s.security, date, dec!(100), "EUR").await;
    destroy_rates(&s.db).await;

    let missing = cache(&s.db, s.account, false).await;
    assert_eq!(dec!(100), price(&missing, s.security, date).unwrap().price);
    assert!(missing.price_at_parity(s.security, date, None));

    create_rate(&s.db, "EUR", "USD", date, dec!(1.1)).await;
    let found = cache(&s.db, s.account, false).await;
    assert_eq!(dec!(110), price(&found, s.security, date).unwrap().price);
    assert!(!found.price_at_parity(s.security, date, None));
}
