//! Port of test/models/holding_test.rb: the average-cost fallback's sells, transfers, opening shares
//! and splits. Each test keeps Sure's setup, values and assertions, in Sure's order.

mod common;
mod holding_support;

use common::*;
use feat_investments::holding::{Holding, preload_avg_costs};
use holding_support::*;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;

/// `opening_shares_holding(qty:)` of holding_test.rb: buy 10, move 5 in, sell 15, rebuy 8 at 150.
/// A holding of `qty` today, with no basis.
async fn opening_shares_holding(s: &Setup, qty: i64) -> Holding {
    let security = create_priced_security(&s.db, "OPEN", &[(today(), dec!(160))]).await;
    trade(&s.db, s.account, security, 10, days_ago(12), "100").await;
    let transfer_in = trade(&s.db, s.account, security, 5, days_ago(9), "120").await;
    set_trade_label(&s.db, transfer_in.entry_id, "Transfer").await;
    trade(&s.db, s.account, security, -15, days_ago(6), "130").await;
    trade(&s.db, s.account, security, 8, days_ago(3), "150").await;

    let qty = Decimal::from(qty);
    find(
        &s.db,
        insert_holding(
            &s.db,
            &HoldingSpec::new(
                s.account,
                security,
                today(),
                qty,
                dec!(160),
                qty * dec!(160),
                "USD",
            ),
        )
        .await,
    )
    .await
}

/// Sure: test/models/holding_test.rb: "the fallback relieves a full sell, so a rebuy starts a clean basis"
#[tokio::test]
async fn the_fallback_relieves_a_full_sell_so_a_rebuy_starts_a_clean_basis() {
    // The fallback answers for a holding with no stored basis, so it has to give
    // the figure the holding calculators would store (#3566): the same tracker,
    // relieving sells, splitting, and releasing a transfer once the position closes.
    let mut s = setup().await;
    trade(
        &s.db,
        s.account,
        s.amzn.row.security_id,
        10,
        days_ago(10),
        "100",
    )
    .await;
    trade(
        &s.db,
        s.account,
        s.amzn.row.security_id,
        -10,
        days_ago(5),
        "150",
    )
    .await;
    trade(
        &s.db,
        s.account,
        s.amzn.row.security_id,
        10,
        days_ago(1),
        "200",
    )
    .await;

    assert_eq!(Some(usd("200")), s.amzn.avg_cost(&s.db).await.unwrap());
}

/// Sure: test/models/holding_test.rb: "the fallback relieves a partial sell at the running average"
#[tokio::test]
async fn the_fallback_relieves_a_partial_sell_at_the_running_average() {
    let mut s = setup().await;
    trade(
        &s.db,
        s.account,
        s.amzn.row.security_id,
        10,
        days_ago(10),
        "100",
    )
    .await;
    trade(
        &s.db,
        s.account,
        s.amzn.row.security_id,
        -5,
        days_ago(5),
        "150",
    )
    .await;
    trade(
        &s.db,
        s.account,
        s.amzn.row.security_id,
        5,
        days_ago(1),
        "200",
    )
    .await;

    // 5 left at 100, plus 5 at 200: 1,500 for 10 units
    assert_eq!(Some(usd("150")), s.amzn.avg_cost(&s.db).await.unwrap());
}

/// Sure: test/models/holding_test.rb: "a transfer in stops making the fallback unknown once the position is closed"
#[tokio::test]
async fn a_transfer_in_stops_making_the_fallback_unknown_once_the_position_is_closed() {
    let mut s = setup().await;
    let transfer_in = trade(
        &s.db,
        s.account,
        s.amzn.row.security_id,
        10,
        days_ago(10),
        "100",
    )
    .await;
    set_trade_label(&s.db, transfer_in.entry_id, "Transfer").await;
    trade(
        &s.db,
        s.account,
        s.amzn.row.security_id,
        -10,
        days_ago(5),
        "150",
    )
    .await;

    trade(
        &s.db,
        s.account,
        s.amzn.row.security_id,
        10,
        days_ago(1),
        "200",
    )
    .await;
    // The 10 these trades hold, so no opening shares keep the transferred
    // units in the position (see the opening-shares tests below)
    update(&mut s.amzn, &s.db, |h| {
        h.qty = dec!(10);
        h.amount = dec!(2160);
    })
    .await;

    assert_eq!(Some(usd("200")), s.amzn.avg_cost(&s.db).await.unwrap());
}

/// Sure: test/models/holding_test.rb: "the fallback stays unknown while transferred-in units are held"
#[tokio::test]
async fn the_fallback_stays_unknown_while_transferred_in_units_are_held() {
    let mut s = setup().await;
    let transfer_in = trade(
        &s.db,
        s.account,
        s.amzn.row.security_id,
        10,
        days_ago(10),
        "100",
    )
    .await;
    set_trade_label(&s.db, transfer_in.entry_id, "Transfer").await;
    trade(
        &s.db,
        s.account,
        s.amzn.row.security_id,
        -5,
        days_ago(5),
        "150",
    )
    .await;
    trade(
        &s.db,
        s.account,
        s.amzn.row.security_id,
        10,
        days_ago(1),
        "200",
    )
    .await;

    assert_eq!(None, s.amzn.avg_cost(&s.db).await.unwrap());
}

/// Sure: test/models/holding_test.rb: "avg_cost stays unknown while opening shares keep transferred units in the position"
#[tokio::test]
async fn avg_cost_stays_unknown_while_opening_shares_keep_transferred_units_in_the_position() {
    // A reverse-synced account can hold shares from before its first imported
    // trade. Holding 10 where the trades net to 8 leaves two opening shares, so
    // the -15 sale never empties the position and the transferred units may
    // still be among those held: Holding::ReverseCalculator stores no basis for
    // this history, and the fallback must not invent the rebuy's 150.
    let s = setup().await;
    let mut holding = opening_shares_holding(&s, 10).await;

    assert_eq!(None, holding.avg_cost(&s.db).await.unwrap());
}

/// Sure: test/models/holding_test.rb: "avg_cost is known again after a real close when the history explains the whole position"
#[tokio::test]
async fn avg_cost_is_known_again_after_a_real_close_when_the_history_explains_the_whole_position() {
    // The same trades with a holding of 8: the history explains the whole
    // position, so the sale does empty it, the transfer is released and the
    // rebuy is the cost.
    let s = setup().await;
    let mut holding = opening_shares_holding(&s, 8).await;

    assert_eq!(Some(usd("150")), holding.avg_cost(&s.db).await.unwrap());
}

/// Sure: test/models/holding_test.rb: "a sale from opening shares leaves no shortfall for the next buy"
#[tokio::test]
async fn a_sale_from_opening_shares_leaves_no_shortfall_for_the_next_buy() {
    // Holding 10 where the trades net to 0 leaves ten opening shares. Selling
    // five of them relieves units the book holds, as the calculators book the
    // opening position as a lot, so the rebuy joins the average rather than
    // covering a shortfall and leaving nothing priced: 200, not unknown.
    let s = setup().await;
    let security = create_priced_security(&s.db, "OPNS", &[(today(), dec!(210))]).await;
    trade(&s.db, s.account, security, -5, days_ago(5), "150").await;
    trade(&s.db, s.account, security, 5, days_ago(2), "200").await;
    let holding_id = insert_holding(
        &s.db,
        &HoldingSpec::new(
            s.account,
            security,
            today(),
            dec!(10),
            dec!(210),
            dec!(2100),
            "USD",
        ),
    )
    .await;
    let mut holding = find(&s.db, holding_id).await;

    let mut batch = vec![find(&s.db, holding_id).await];
    preload_avg_costs(&s.db, &mut batch).await.unwrap();

    assert_eq!(Some(usd("200")), holding.avg_cost(&s.db).await.unwrap());
    assert_eq!(Some(usd("200")), batch[0].avg_cost(&s.db).await.unwrap());
}

/// Sure: test/models/holding_test.rb: "avg_cost walks the opening position back through a split"
#[tokio::test]
async fn avg_cost_walks_the_opening_position_back_through_a_split() {
    // The walk back to the opening position has to undo the split as well as the
    // trades: 10 bought and 5 moved in become 30 on a 2-for-1 split, and selling
    // all 30 closes the position. Subtracting the trades from the 8 held without
    // halving the 30 would leave 15 phantom opening shares that never sell, and
    // the transfer would keep the rebuy's cost unknown.
    let s = setup().await;
    let security = create_priced_security(&s.db, "SPLT", &[(today(), dec!(160))]).await;
    trade(&s.db, s.account, security, 10, days_ago(12), "100").await;
    let transfer_in = trade(&s.db, s.account, security, 5, days_ago(9), "120").await;
    set_trade_label(&s.db, transfer_in.entry_id, "Transfer").await;
    create_split(&s.db, security, days_ago(7), 2, 1).await;
    trade(&s.db, s.account, security, -30, days_ago(6), "65").await;
    trade(&s.db, s.account, security, 8, days_ago(3), "150").await;
    let mut holding = find(
        &s.db,
        insert_holding(
            &s.db,
            &HoldingSpec::new(
                s.account,
                security,
                today(),
                dec!(8),
                dec!(160),
                dec!(1280),
                "USD",
            ),
        )
        .await,
    )
    .await;

    assert_eq!(Some(usd("150")), holding.avg_cost(&s.db).await.unwrap());
}

/// Sure: test/models/holding_test.rb: "an outbound transfer is relieved like a sell in the fallback"
#[tokio::test]
async fn an_outbound_transfer_is_relieved_like_a_sell_in_the_fallback() {
    let mut s = setup().await;
    trade(
        &s.db,
        s.account,
        s.amzn.row.security_id,
        10,
        days_ago(10),
        "100",
    )
    .await;
    let transfer_out = trade(
        &s.db,
        s.account,
        s.amzn.row.security_id,
        -10,
        days_ago(5),
        "100",
    )
    .await;
    set_trade_label(&s.db, transfer_out.entry_id, "Transfer").await;
    trade(
        &s.db,
        s.account,
        s.amzn.row.security_id,
        10,
        days_ago(1),
        "200",
    )
    .await;

    assert_eq!(Some(usd("200")), s.amzn.avg_cost(&s.db).await.unwrap());
}

/// Sure: test/models/holding_test.rb: "the fallback applies a stock split at the open of its ex-date"
#[tokio::test]
async fn the_fallback_applies_a_stock_split_at_the_open_of_its_ex_date() {
    let mut s = setup().await;
    trade(
        &s.db,
        s.account,
        s.amzn.row.security_id,
        10,
        days_ago(10),
        "100",
    )
    .await;
    create_split(&s.db, s.amzn.row.security_id, days_ago(5), 2, 1).await;
    trade(
        &s.db,
        s.account,
        s.amzn.row.security_id,
        10,
        days_ago(5),
        "60",
    )
    .await;

    // 1,000 for 20 post-split units, plus 600 for 10: 1,600 for 30, at the
    // four places `cost_basis` is stored at
    assert_eq!(Some(usd("53.3333")), s.amzn.avg_cost(&s.db).await.unwrap());
}

/// Sure: test/models/holding_test.rb: "a buy with no rate stops making the fallback unknown once the position is closed"
#[tokio::test]
async fn a_buy_with_no_rate_stops_making_the_fallback_unknown_once_the_position_is_closed() {
    let mut s = setup().await;
    trade_in(
        &s.db,
        s.account,
        s.amzn.row.security_id,
        10,
        days_ago(10),
        "100",
        "CAD",
        "0",
    )
    .await;
    trade(
        &s.db,
        s.account,
        s.amzn.row.security_id,
        -10,
        days_ago(5),
        "150",
    )
    .await;
    trade(
        &s.db,
        s.account,
        s.amzn.row.security_id,
        10,
        days_ago(1),
        "200",
    )
    .await;

    assert_eq!(Some(usd("200")), s.amzn.avg_cost(&s.db).await.unwrap());
}

/// Sure: test/models/holding_test.rb: "the fallback agrees with the forward calculator"
#[tokio::test]
#[ignore = "PENDING-MATERIALIZER: calls Holding::Materializer (W5, engine/materializer.rs) to store the basis each day"]
async fn the_fallback_agrees_with_the_forward_calculator() {
    todo!("PENDING-MATERIALIZER")
}

/// Sure: test/models/holding_test.rb: "the fallback agrees with the forward calculator for trades in another currency"
#[tokio::test]
#[ignore = "PENDING-MATERIALIZER: calls Holding::Materializer (W5, engine/materializer.rs) to store the basis each day"]
async fn the_fallback_agrees_with_the_forward_calculator_for_trades_in_another_currency() {
    todo!("PENDING-MATERIALIZER")
}

/// Sure: test/models/holding_test.rb: "the fallback reports unknown where the calculator uses an earlier rate (#2012)"
#[tokio::test]
#[ignore = "PENDING-MATERIALIZER: calls Holding::Materializer (W5, engine/materializer.rs) to store the calculator's basis"]
async fn the_fallback_reports_unknown_where_the_calculator_uses_an_earlier_rate_2012() {
    todo!("PENDING-MATERIALIZER")
}
