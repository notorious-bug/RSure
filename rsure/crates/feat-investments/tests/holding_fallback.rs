//! Port of test/models/holding_test.rb: the average-cost fallback's sells, transfers, opening shares
//! and splits. Each test keeps Sure's setup, values and assertions, in Sure's order.

mod common;
mod holding_support;

use common::*;
use feat_investments::holding::{Holding, preload_avg_costs};
use holding_support::*;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;

#[tokio::test]
async fn the_investment_statement_uses_replayed_cost_for_an_unpriced_basis() {
    let s = setup().await;
    let holding = opening_shares_holding(&s, 8).await;
    let scope = analytics::scope::FamilyScope::load(&s.db, s.family, today())
        .await
        .unwrap();
    let statement = feat_investments::holding::investment_statement((*s.db).clone(), scope);
    let positions = statement.current_holdings().await.unwrap();
    let position = positions
        .iter()
        .find(|position| position.holding.id == holding.row.id)
        .unwrap();
    assert_eq!(position.avg_cost(), Some(dec!(150)));
}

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

/// A brokerage of the empty family, as `families(:empty).accounts.create!(... Investment.new)`.
async fn parity_account(db: &kernel::db::Db, name: &str) -> uuid::Uuid {
    create_account(db, empty_family(), name, "USD", 0).await
}

/// A security priced at 120 on each of the last `days` days and today.
async fn flat_priced_security(db: &kernel::db::Db, ticker: &str, days: i64) -> uuid::Uuid {
    let prices: Vec<_> = (0..=days).map(|d| (days_ago(d), dec!(120))).collect();
    create_priced_security(db, ticker, &prices).await
}

/// `Holding::Materializer.new(account, strategy: :forward).materialize_holdings`, then the account's
/// holdings of `security` from `from` on, oldest first, as `(id, stored cost basis)`.
async fn materialized_holdings(
    db: &kernel::db::Db,
    account: uuid::Uuid,
    security: uuid::Uuid,
    from: Option<chrono::NaiveDate>,
) -> Vec<(uuid::Uuid, Option<Decimal>)> {
    feat_investments::engine::materializer::materialize_holdings(
        db,
        account,
        feat_investments::engine::materializer::Strategy::Forward,
        today(),
        None,
    )
    .await
    .unwrap();
    sqlx::query_as(
        "SELECT id, cost_basis FROM holdings WHERE account_id = $1 AND security_id = $2 \
         AND ($3::date IS NULL OR date >= $3) ORDER BY date",
    )
    .bind(account)
    .bind(security)
    .bind(from)
    .fetch_all(db)
    .await
    .unwrap()
}

/// `holding.send(:calculate_avg_cost)&.amount`: the fallback, reached by clearing the stored basis
/// so that `avg_cost` has nothing to answer from.
async fn fallback_avg_cost(db: &kernel::db::Db, id: uuid::Uuid) -> Option<Decimal> {
    sqlx::query("UPDATE holdings SET cost_basis = NULL WHERE id = $1")
        .bind(id)
        .execute(db)
        .await
        .unwrap();
    find(db, id)
        .await
        .avg_cost(db)
        .await
        .unwrap()
        .map(|money| money.amount())
}

/// Sure: test/models/holding_test.rb: "the fallback agrees with the forward calculator"
#[tokio::test]
async fn the_fallback_agrees_with_the_forward_calculator() {
    let db = fixture_db().await;
    let account = parity_account(&db, "Parity Brokerage").await;
    let security = flat_priced_security(&db, "PRTY", 12).await;

    trade_in(&db, account, security, 10, days_ago(12), "100", "USD", "10").await;
    trade(&db, account, security, -4, days_ago(10), "130").await;
    let transfer_in = trade(&db, account, security, 3, days_ago(9), "90").await;
    set_trade_label(&db, transfer_in.entry_id, "Transfer").await;
    trade(&db, account, security, -9, days_ago(8), "140").await;
    trade_in(&db, account, security, 8, days_ago(7), "110", "USD", "4").await;
    create_split(&db, security, days_ago(6), 3, 2).await;
    let transfer_out = trade(&db, account, security, -3, days_ago(5), "75").await;
    set_trade_label(&db, transfer_out.entry_id, "Transfer").await;
    trade(&db, account, security, 6, days_ago(3), "80").await;

    let holdings = materialized_holdings(&db, account, security, Some(days_ago(7))).await;

    assert!(!holdings.is_empty());
    for (id, stored) in holdings {
        assert!(
            stored.is_some(),
            "every compared day needs a calculated basis"
        );
        assert_eq!(stored, fallback_avg_cost(&db, id).await, "holding {id}");
    }
}

/// Sure: test/models/holding_test.rb: "the fallback agrees with the forward calculator for trades in another currency"
#[tokio::test]
async fn the_fallback_agrees_with_the_forward_calculator_for_trades_in_another_currency() {
    // The two paths convert differently: the fallback joins the rate stored for the trade's exact
    // date, the calculators go through Money#exchange_to. With a rate on every trade date those
    // must give the same figure.
    let db = fixture_db().await;
    let account = parity_account(&db, "FX Parity Brokerage").await;
    let security = flat_priced_security(&db, "FXPT", 12).await;

    for (days, rate) in [
        (12, dec!(0.70)),
        (10, dec!(0.72)),
        (8, dec!(0.75)),
        (5, dec!(0.74)),
        (3, dec!(0.73)),
        (2, dec!(0.71)),
    ] {
        create_rate(&db, "CAD", "USD", days_ago(days), rate).await;
    }

    trade_in(&db, account, security, 10, days_ago(12), "100", "CAD", "10").await;
    trade_in(&db, account, security, -4, days_ago(10), "130", "CAD", "0").await;
    trade_in(&db, account, security, 6, days_ago(8), "110", "CAD", "4").await;
    create_split(&db, security, days_ago(6), 3, 2).await;
    // A rate the trade carries itself comes before the table's 0.74
    let own_rate = trade_in(&db, account, security, 4, days_ago(5), "90", "CAD", "0").await;
    set_trade_exchange_rate(&db, own_rate.entry_id, dec!(0.8)).await;
    trade(&db, account, security, 3, days_ago(4), "85").await;
    trade_in(&db, account, security, -10, days_ago(3), "140", "CAD", "0").await;
    trade_in(&db, account, security, 5, days_ago(2), "100", "CAD", "5").await;

    let holdings = materialized_holdings(&db, account, security, None).await;

    assert_eq!(13, holdings.len());
    // (100 + 10 / 10) CAD at 0.70: the first day's basis is converted to USD
    assert_eq!(Some(dec!(70.7)), holdings[0].1);
    for (id, stored) in holdings {
        assert!(
            stored.is_some(),
            "every compared day needs a calculated basis"
        );
        assert_eq!(stored, fallback_avg_cost(&db, id).await, "holding {id}");
    }
}

/// Sure: test/models/holding_test.rb: "the fallback reports unknown where the calculator uses an earlier rate (#2012)"
#[tokio::test]
async fn the_fallback_reports_unknown_where_the_calculator_uses_an_earlier_rate_2012() {
    // Known divergence: with no rate stored for a foreign trade's own date, the calculator falls
    // back to the nearest earlier rate and stores a basis, while the fallback's exact-date join
    // finds no rate and reports the cost as unknown. This pins both answers.
    let db = fixture_db().await;
    let account = parity_account(&db, "FX Gap Brokerage").await;
    let security = flat_priced_security(&db, "FXGP", 5).await;

    create_rate(&db, "CAD", "USD", days_ago(5), dec!(0.70)).await;
    trade_in(&db, account, security, 10, days_ago(3), "100", "CAD", "0").await;

    let holdings = materialized_holdings(&db, account, security, Some(days_ago(3))).await;
    let (id, stored) = holdings[0];

    assert_eq!(Some(dec!(70)), stored);
    assert_eq!(None, fallback_avg_cost(&db, id).await);
}
