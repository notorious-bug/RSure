//! Port of test/models/holding_test.rb: `Holding.preload_avg_costs` and the cost a preloaded holding
//! answers with, its lots, and when a preloaded answer is dropped. Each test keeps Sure's setup,
//! values and assertions, in Sure's order.

mod common;
mod holding_support;

use common::*;
use feat_investments::holding::{Holding, preload_avg_costs};
use holding_support::*;
use kernel::money::Money;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use uuid::Uuid;

/// Sure: test/models/holding_test.rb: "the batched average cost matches the per-holding one"
#[tokio::test]
async fn the_batched_average_cost_matches_the_per_holding_one() {
    // Each case pins the figure #avg_cost gives on its own, then checks the batch
    // hands the holding that same figure and that reading it afterwards runs no
    // query, so the answer is the preload's and not the per-holding fallback's.
    let s = setup().await;
    let sweep = create_priced_security(&s.db, "SWP", &[(today(), dec!(10))]).await;
    let plain = create_priced_security(&s.db, "PLN", &[(today(), dec!(10))]).await;
    let unrated = create_priced_security(&s.db, "CADX", &[(today(), dec!(10))]).await;
    let sweep_holding = holding_at_price(&s.db, s.account, sweep, today(), 5).await;
    let plain_holding = holding_at_price(&s.db, s.account, plain, today(), 5).await;
    let unrated_holding = holding_at_price(&s.db, s.account, unrated, today(), 5).await;

    // fee: (10 * 212 + 10 + 15 * 216 + 5) / 25
    trade_in(
        &s.db,
        s.account,
        s.amzn.row.security_id,
        10,
        days_ago(1),
        "212.00",
        "USD",
        "10",
    )
    .await;
    trade_in(
        &s.db,
        s.account,
        s.amzn.row.security_id,
        15,
        today(),
        "216.00",
        "USD",
        "5",
    )
    .await;
    // a foreign purchase converted at the rate it carries: 10 * 128 CAD at 1.25
    let own_rate = trade_in(
        &s.db,
        s.account,
        s.nvda.row.security_id,
        10,
        days_ago(1),
        "128.00",
        "CAD",
        "0",
    )
    .await;
    set_trade_exchange_rate(&s.db, own_rate.entry_id, dec!(1.25)).await;
    // a foreign purchase with no rate anywhere
    trade_in(&s.db, s.account, unrated, 5, today(), "10", "CAD", "0").await;
    // a sweep is an internal movement, so the position has no knowable cost
    let sweep_in = trade(&s.db, s.account, sweep, 5, today(), "10").await;
    set_trade_label(&s.db, sweep_in.entry_id, "Sweep In").await;
    trade(&s.db, s.account, plain, 5, today(), "8").await;
    // neither a sale nor a trade dated after the holding enters the average
    trade(
        &s.db,
        s.account,
        s.amzn.row.security_id,
        -5,
        today(),
        "300.00",
    )
    .await;
    trade(&s.db, s.account, plain, 5, days_from_now(1), "999").await;

    // a second account in another currency: its USD purchase converts into EUR
    // at the exchange-rate table's rate, 4 * 10 USD at 0.9
    let euro_account = create_account(&s.db, s.family, "Euro Brokerage", "EUR", 0).await;
    let euro_security = create_priced_security(&s.db, "EURB", &[(today(), dec!(10))]).await;
    let euro_holding = find(
        &s.db,
        insert_holding(
            &s.db,
            &HoldingSpec::new(
                euro_account,
                euro_security,
                today(),
                dec!(4),
                dec!(9),
                dec!(36),
                "EUR",
            ),
        )
        .await,
    )
    .await;
    create_rate(&s.db, "USD", "EUR", today(), dec!(0.9)).await;
    trade_in(
        &s.db,
        euro_account,
        euro_security,
        4,
        today(),
        "10",
        "USD",
        "0",
    )
    .await;

    let expected: Vec<(Uuid, Option<Money>, &str)> = vec![
        (s.amzn.row.id, Some(usd("215")), "AMZN"),
        (s.nvda.row.id, Some(usd("160")), "NVDA"),
        (unrated_holding, None, "CADX"),
        (sweep_holding, None, "SWP"),
        (plain_holding, Some(usd("8")), "PLN"),
        (euro_holding.row.id, Some(money("9", "EUR")), "EURB"),
    ];
    for (id, value, ticker) in &expected {
        let mut holding = find(&s.db, *id).await;
        assert_eq!(
            value.clone(),
            holding.avg_cost(&s.db).await.unwrap(),
            "{ticker}"
        );
    }

    let mut batch = Vec::new();
    for (id, _, _) in &expected {
        batch.push(find(&s.db, *id).await);
    }
    preload_avg_costs(&s.db, &mut batch).await.unwrap();

    for (holding, (id, value, ticker)) in batch.iter_mut().zip(&expected) {
        assert_eq!(holding.row.id, *id);
        // uncached: the per-holding reads above put the fallback's SQL in the
        // query cache, which capture_sql_queries does not count.
        let (answer, statements) = queries(holding.avg_cost(&s.db)).await;
        assert_eq!(value.clone(), answer.unwrap(), "{ticker}");
        assert!(
            statements.is_empty(),
            "{ticker} read its cost after the preload"
        );
    }
}

/// Sure: test/models/holding_test.rb: "the batch replays each holding's trades as its own fallback does"
#[tokio::test]
async fn the_batch_replays_each_holding_s_trades_as_its_own_fallback_does() {
    // The batch replays the trades as #avg_cost does, so a position that was
    // closed and reopened starts its basis again, a split rescales it, and a
    // tiny unit cost survives rounding. The expected column pins #avg_cost
    // itself, so a rule dropped from both paths still fails.
    let s = setup().await;
    let reopened = create_priced_security(&s.db, "REOP", &[(today(), dec!(250))]).await;
    trade(&s.db, s.account, reopened, 10, days_ago(6), "100").await;
    trade(&s.db, s.account, reopened, -10, days_ago(4), "150").await;
    trade(&s.db, s.account, reopened, 10, days_ago(2), "200").await;

    let split = create_priced_security(&s.db, "SPLT", &[(today(), dec!(60))]).await;
    trade(&s.db, s.account, split, 10, days_ago(6), "100").await;
    create_split(&s.db, split, days_ago(3), 2, 1).await;

    let tiny = create_priced_security(&s.db, "TINY", &[(today(), dec!(0.00002))]).await;
    trade(&s.db, s.account, tiny, 10_000_000, days_ago(2), "0.00001").await;

    let cases = [
        (
            holding_at_price(&s.db, s.account, reopened, today(), 10).await,
            dec!(200),
        ),
        (
            holding_at_price(&s.db, s.account, split, today(), 20).await,
            dec!(50),
        ),
        (
            holding_at_price(&s.db, s.account, tiny, today(), 10_000_000).await,
            dec!(0.00001),
        ),
    ];

    let mut own = Vec::new();
    for (id, _) in &cases {
        own.push(
            find(&s.db, *id)
                .await
                .avg_cost(&s.db)
                .await
                .unwrap()
                .map(|m| m.amount()),
        );
    }
    let mut batch = Vec::new();
    for (id, _) in &cases {
        batch.push(find(&s.db, *id).await);
    }
    preload_avg_costs(&s.db, &mut batch).await.unwrap();
    let mut batched = Vec::new();
    for holding in batch.iter_mut() {
        batched.push(holding.avg_cost(&s.db).await.unwrap().map(|m| m.amount()));
    }

    let expected: Vec<Option<Decimal>> = cases.iter().map(|(_, value)| Some(*value)).collect();
    assert_eq!(expected, own, "#avg_cost moved");
    assert_eq!(own, batched, "the batch disagrees with #avg_cost");
}

/// Sure: test/models/holding_test.rb: "the batch ignores a numeric rate too large to convert"
#[tokio::test]
async fn the_batch_ignores_a_numeric_rate_too_large_to_convert() {
    // Like the per-holding fallback, a foreign trade's own rate is used only up
    // to 20 integer digits; past that the batch must not overflow the query.
    let s = setup().await;
    let entry = trade_in(
        &s.db,
        s.account,
        s.amzn.row.security_id,
        10,
        days_ago(1),
        "212.00",
        "CAD",
        "0",
    )
    .await;
    set_trade_extra_json(
        &s.db,
        entry.entry_id,
        &format!(r#"{{"exchange_rate": 1{}}}"#, "0".repeat(131071)),
    )
    .await;

    let mut batch = vec![find(&s.db, s.amzn.row.id).await];
    preload_avg_costs(&s.db, &mut batch).await.unwrap();

    assert_eq!(None, batch[0].avg_cost(&s.db).await.unwrap());
}

/// Sure: test/models/holding_test.rb: "the batched average cost reads every holding's trades in one query"
#[tokio::test]
async fn the_batched_average_cost_reads_every_holding_s_trades_in_one_query() {
    // The trades and the splits each come back in one query, however many
    // holdings the batch answers for.
    let s = setup().await;
    let mut batch_sizes = Vec::new();
    for count in [2, 4] {
        let mut holdings = Vec::new();
        for i in 0..count {
            let security =
                create_priced_security(&s.db, &format!("B{count}{i}"), &[(today(), dec!(10))])
                    .await;
            trade(&s.db, s.account, security, 1, today(), "10").await;
            let id = holding_at_price(&s.db, s.account, security, today(), 1).await;
            holdings.push(find(&s.db, id).await);
        }

        let (_, queries) = queries(preload_avg_costs(&s.db, &mut holdings)).await;
        batch_sizes.push((
            trade_queries(&queries),
            split_queries(&queries),
            queries.len(),
        ));
    }

    assert_eq!(batch_sizes[0], batch_sizes[1]);
    assert_eq!((1, 1, 2), batch_sizes[0]);
}

/// Sure: test/models/holding_test.rb: "a saved holding replays its cost again"
#[tokio::test]
async fn a_saved_holding_replays_its_cost_again() {
    // A save replaces the attributes the replayed cost was worked out from.
    let s = setup().await;
    trade(
        &s.db,
        s.account,
        s.amzn.row.security_id,
        10,
        days_ago(3),
        "100",
    )
    .await;
    trade(
        &s.db,
        s.account,
        s.amzn.row.security_id,
        10,
        days_ago(1),
        "300",
    )
    .await;
    let mut holding = find(&s.db, s.amzn.row.id).await;
    assert_eq!(Some(usd("200")), holding.avg_cost(&s.db).await.unwrap());

    update(&mut holding, &s.db, |h| h.date = days_ago(2)).await;

    let mut fresh = find(&s.db, holding.row.id).await;
    assert_eq!(
        fresh.avg_cost(&s.db).await.unwrap(),
        holding.avg_cost(&s.db).await.unwrap()
    );
    assert_eq!(Some(usd("100")), holding.avg_cost(&s.db).await.unwrap());
}

/// Sure: test/models/holding_test.rb: "the batch follows the holding's own lot rules"
#[tokio::test]
async fn the_batch_follows_the_holding_s_own_lot_rules() {
    // The lot rules #calculate_avg_cost applies, which the batch must apply too:
    // a lot the user has costed counts at that cost (an internal movement
    // included), and a clamped position has no cost at all. The expected
    // column pins #avg_cost itself, so a rule dropped from both paths at once
    // still fails.
    let s = setup().await;
    let day = days_ago(1);
    let costed = create_priced_security(&s.db, "LOTC", &[(today(), dec!(100))]).await;
    trade(&s.db, s.account, costed, 5, day, "100").await;
    let moved_in = trade(&s.db, s.account, costed, 5, day, "100").await;
    set_trade_label(&s.db, moved_in.entry_id, "Sweep In").await;
    insert_lot(
        &s.db,
        &LotSpec {
            source_entry: Some(moved_in.entry_id),
            acquired_on: Some(day),
            manual_total_cost: Some(dec!(400)),
            ..LotSpec::new(s.account, costed, dec!(5), "USD")
        },
    )
    .await;

    let clamped = create_priced_security(&s.db, "LOTK", &[(today(), dec!(100))]).await;
    trade(&s.db, s.account, clamped, 10, day, "100").await;
    insert_lot(
        &s.db,
        &LotSpec {
            origin_security: Some(clamped),
            clamped: true,
            ..LotSpec::new(s.account, clamped, dec!(0), "USD")
        },
    )
    .await;

    let costed_id = holding_at_price(&s.db, s.account, costed, today(), 10).await;
    let clamped_id = holding_at_price(&s.db, s.account, clamped, today(), 10).await;
    let expected = [
        (costed_id, Some(dec!(90))), // (5 * 100 + the lot's 400) / 10
        (clamped_id, None),
    ];

    let mut batch = Vec::new();
    for (id, _) in &expected {
        batch.push(find(&s.db, *id).await);
    }
    preload_avg_costs(&s.db, &mut batch).await.unwrap();
    let mut batched = Vec::new();
    for holding in batch.iter_mut() {
        batched.push(holding.avg_cost(&s.db).await.unwrap().map(|m| m.amount()));
    }
    let mut own = Vec::new();
    for (id, _) in &expected {
        own.push(
            find(&s.db, *id)
                .await
                .avg_cost(&s.db)
                .await
                .unwrap()
                .map(|m| m.amount()),
        );
    }

    let expected_values: Vec<Option<Decimal>> = expected.iter().map(|(_, value)| *value).collect();
    assert_eq!(expected_values, own, "#avg_cost moved");
    assert_eq!(own, batched, "the batch disagrees with #avg_cost");
}

/// Sure: test/models/holding_test.rb: "a costed lot keeps its cost through a later split"
#[tokio::test]
async fn a_costed_lot_keeps_its_cost_through_a_later_split() {
    // A lot's cost holds through a later split, as in the calculators: 800 for
    // 10 units is 80 a unit, 40 once a 2-for-1 split doubles them. Ignoring the
    // cost would price them at the buy's 100, 50 after the split, and the
    // costed transfer in would leave the position unknown.
    let s = setup().await;
    let day = days_ago(5);
    let security = create_priced_security(&s.db, "LOTS", &[(today(), dec!(60))]).await;
    let buy = trade(&s.db, s.account, security, 10, day, "100").await;
    insert_lot(
        &s.db,
        &LotSpec {
            source_entry: Some(buy.entry_id),
            acquired_on: Some(day),
            manual_total_cost: Some(dec!(800)),
            ..LotSpec::new(s.account, security, dec!(20), "USD")
        },
    )
    .await;
    let moved_in = trade(&s.db, s.account, security, 10, day, "100").await;
    set_trade_label(&s.db, moved_in.entry_id, "Sweep In").await;
    insert_lot(
        &s.db,
        &LotSpec {
            source_entry: Some(moved_in.entry_id),
            acquired_on: Some(day),
            manual_total_cost: Some(dec!(800)),
            ..LotSpec::new(s.account, security, dec!(20), "USD")
        },
    )
    .await;
    create_split(&s.db, security, days_ago(2), 2, 1).await;
    let holding_id = holding_at_price(&s.db, s.account, security, today(), 40).await;

    let mut batch = vec![find(&s.db, holding_id).await];
    preload_avg_costs(&s.db, &mut batch).await.unwrap();

    assert_eq!(
        Some(usd("40")),
        find(&s.db, holding_id).await.avg_cost(&s.db).await.unwrap()
    );
    assert_eq!(Some(usd("40")), batch[0].avg_cost(&s.db).await.unwrap());
}

/// Sure: test/models/holding_test.rb: "a costed lot in a holding of another currency converts at its acquisition-date rate"
#[tokio::test]
async fn a_costed_lot_in_a_holding_of_another_currency_converts_at_its_acquisition_date_rate() {
    // A lot's cost is in the account's currency; a holding in another currency
    // carries its cost in its own, converted at the rate on the day the lot was
    // acquired, not today's: a basis is what was paid then. 400 USD for 5 units
    // at 0.9 is 72 EUR a unit; today's 0.5 would say 40, and no conversion 80.
    let s = setup().await;
    let day = days_ago(2);
    let security = create_priced_security(&s.db, "LOTF", &[(today(), dec!(100))]).await;
    create_rate(&s.db, "USD", "EUR", day, dec!(0.9)).await;
    create_rate(&s.db, "USD", "EUR", today(), dec!(0.5)).await;
    let buy = trade(&s.db, s.account, security, 5, day, "100").await;
    insert_lot(
        &s.db,
        &LotSpec {
            source_entry: Some(buy.entry_id),
            acquired_on: Some(day),
            manual_total_cost: Some(dec!(400)),
            ..LotSpec::new(s.account, security, dec!(5), "USD")
        },
    )
    .await;
    let holding_id = insert_holding(
        &s.db,
        &HoldingSpec::new(
            s.account,
            security,
            today(),
            dec!(5),
            dec!(100),
            dec!(500),
            "EUR",
        ),
    )
    .await;

    let mut batch = vec![find(&s.db, holding_id).await];
    preload_avg_costs(&s.db, &mut batch).await.unwrap();

    assert_eq!(
        Some(money("72", "EUR")),
        find(&s.db, holding_id).await.avg_cost(&s.db).await.unwrap()
    );
    assert_eq!(
        Some(money("72", "EUR")),
        batch[0].avg_cost(&s.db).await.unwrap()
    );
}

/// Sure: test/models/holding_test.rb: "a costed lot in a holding of another currency with no rate for its day is unknown"
#[tokio::test]
async fn a_costed_lot_in_a_holding_of_another_currency_with_no_rate_for_its_day_is_unknown() {
    // With no rate for the lot's day, its cost in the holding's currency is
    // unknown, so the position's is too, as for a foreign buy with no rate.
    let s = setup().await;
    let day = days_ago(2);
    let security = create_priced_security(&s.db, "LOTN", &[(today(), dec!(100))]).await;
    create_rate(&s.db, "USD", "EUR", today(), dec!(0.5)).await;
    let moved_in = trade(&s.db, s.account, security, 5, day, "100").await;
    set_trade_label(&s.db, moved_in.entry_id, "Sweep In").await;
    insert_lot(
        &s.db,
        &LotSpec {
            source_entry: Some(moved_in.entry_id),
            acquired_on: Some(day),
            manual_total_cost: Some(dec!(400)),
            ..LotSpec::new(s.account, security, dec!(5), "USD")
        },
    )
    .await;
    let holding_id = insert_holding(
        &s.db,
        &HoldingSpec::new(
            s.account,
            security,
            today(),
            dec!(5),
            dec!(100),
            dec!(500),
            "EUR",
        ),
    )
    .await;

    let mut batch = vec![find(&s.db, holding_id).await];
    preload_avg_costs(&s.db, &mut batch).await.unwrap();

    assert_eq!(
        None,
        find(&s.db, holding_id).await.avg_cost(&s.db).await.unwrap()
    );
    assert_eq!(None, batch[0].avg_cost(&s.db).await.unwrap());
}

/// Sure: test/models/holding_test.rb: "the batch answers a fifo holding from its open lots, in a fixed number of queries"
#[tokio::test]
async fn the_batch_answers_a_fifo_holding_from_its_open_lots_in_a_fixed_number_of_queries() {
    let s = setup().await;
    set_cost_basis_method(&s.db, s.account, "fifo").await;

    // The fallback is for a position with no stored cost, as a provider's often is; the
    // materializer stores one, so take it away.
    let queries_for = |count: usize| {
        let s = &s;
        async move {
            let mut ids = Vec::new();
            for i in 0..count {
                let ticker = format!("FIFO{count}{i}");
                let prices: Vec<_> = (0..=3).map(|d| (days_ago(d), dec!(30))).collect();
                let security = create_priced_security(&s.db, &ticker, &prices).await;
                trade(&s.db, s.account, security, 10, days_ago(3), "10").await;
                trade(&s.db, s.account, security, 10, days_ago(2), "20").await;
                trade(&s.db, s.account, security, -10, days_ago(1), "30").await;
                feat_investments::engine::materializer::materialize_holdings(
                    &s.db,
                    s.account,
                    feat_investments::engine::materializer::Strategy::Forward,
                    today(),
                    Some(&[security]),
                )
                .await
                .unwrap();
                let id: Uuid = sqlx::query_scalar(
                    "SELECT id FROM holdings WHERE account_id = $1 AND security_id = $2 \
                     ORDER BY date DESC LIMIT 1",
                )
                .bind(s.account)
                .bind(security)
                .fetch_one(&*s.db)
                .await
                .unwrap();
                sqlx::query("UPDATE holdings SET cost_basis = NULL WHERE id = $1")
                    .bind(id)
                    .execute(&*s.db)
                    .await
                    .unwrap();
                ids.push(id);
            }
            let mut batch = Vec::new();
            for id in &ids {
                batch.push(find(&s.db, *id).await);
            }

            let (result, statements) = queries(preload_avg_costs(&s.db, &mut batch)).await;
            result.unwrap();
            for (holding, id) in batch.iter_mut().zip(&ids) {
                assert_eq!(
                    Some(dec!(20)),
                    holding.avg_cost(&s.db).await.unwrap().map(|m| m.amount()),
                    "the batch's figure for {id}"
                );
                assert_eq!(
                    Some(dec!(20)),
                    find(&s.db, *id)
                        .await
                        .avg_cost(&s.db)
                        .await
                        .unwrap()
                        .map(|m| m.amount()),
                    "#avg_cost for {id}"
                );
            }
            statements.len()
        }
    };

    let one = queries_for(1).await;
    let three = queries_for(3).await;
    assert_eq!(one, three);
}

/// Sure: test/models/holding_test.rb: "the batch answers a fifo holding whose row predates its trades"
#[tokio::test]
async fn the_batch_answers_a_fifo_holding_whose_row_predates_its_trades() {
    // The account decides fifo, not the trades joined up to the holding's date:
    // a provider's row can predate the trade behind lots it already holds.
    let s = setup().await;
    set_cost_basis_method(&s.db, s.account, "fifo").await;
    let security = create_priced_security(&s.db, "FIFOE", &[(today(), dec!(30))]).await;
    let buy = trade(&s.db, s.account, security, 10, today(), "20").await;
    insert_lot(
        &s.db,
        &LotSpec {
            source_entry: Some(buy.entry_id),
            unit_cost: Some(dec!(20)),
            acquired_on: Some(today()),
            ..LotSpec::new(s.account, security, dec!(10), "USD")
        },
    )
    .await;
    let holding_id = insert_holding(
        &s.db,
        &HoldingSpec::new(
            s.account,
            security,
            days_ago(1),
            dec!(10),
            dec!(30),
            dec!(300),
            "USD",
        ),
    )
    .await;

    let mut batch = vec![find(&s.db, holding_id).await];
    preload_avg_costs(&s.db, &mut batch).await.unwrap();

    assert_eq!(
        Some(dec!(20)),
        find(&s.db, holding_id)
            .await
            .avg_cost(&s.db)
            .await
            .unwrap()
            .map(|m| m.amount()),
        "#avg_cost"
    );
    assert_eq!(
        Some(dec!(20)),
        batch[0].avg_cost(&s.db).await.unwrap().map(|m| m.amount()),
        "the batch's figure"
    );
}

/// Sure: test/models/holding_test.rb: "a fifo holding gives no cost just before a sale"
#[tokio::test]
async fn a_fifo_holding_gives_no_cost_just_before_a_sale() {
    let s = setup().await;
    set_cost_basis_method(&s.db, s.account, "fifo").await;
    let security = create_priced_security(&s.db, "FIFOB", &[(today(), dec!(30))]).await;
    trade(&s.db, s.account, security, 10, days_ago(3), "10").await;
    trade(&s.db, s.account, security, 10, days_ago(2), "20").await;
    let sale = trade(&s.db, s.account, security, -10, days_ago(1), "30").await;
    feat_investments::engine::materializer::materialize_holdings(
        &s.db,
        s.account,
        feat_investments::engine::materializer::Strategy::Forward,
        today(),
        None,
    )
    .await
    .unwrap();
    let id: Uuid = sqlx::query_scalar(
        "SELECT id FROM holdings WHERE account_id = $1 AND security_id = $2 \
         ORDER BY date DESC LIMIT 1",
    )
    .bind(s.account)
    .bind(security)
    .fetch_one(&*s.db)
    .await
    .unwrap();
    sqlx::query("UPDATE holdings SET cost_basis = NULL WHERE id = $1")
        .bind(id)
        .execute(&*s.db)
        .await
        .unwrap();
    let mut holding = find(&s.db, id).await;

    assert_eq!(
        Some(dec!(20)),
        holding.avg_cost(&s.db).await.unwrap().map(|m| m.amount()),
        "the open lots answer for the position as it stands"
    );
    assert_eq!(
        None,
        holding.avg_cost_before(&s.db, sale.entry_id).await.unwrap()
    );
}

/// Sure: test/models/holding_test.rb: "the batch leaves a stored cost basis alone and does not query for it"
#[tokio::test]
async fn the_batch_leaves_a_stored_cost_basis_alone_and_does_not_query_for_it() {
    let mut s = setup().await;
    update(&mut s.amzn, &s.db, |h| h.cost_basis = Some(dec!(100))).await;
    trade(
        &s.db,
        s.account,
        s.amzn.row.security_id,
        10,
        today(),
        "212.00",
    )
    .await;

    let amzn = &mut s.amzn;
    let (_, queries) = queries(preload_avg_costs(&s.db, std::slice::from_mut(amzn))).await;

    assert!(queries.is_empty());
    assert_eq!(Some(usd("100")), s.amzn.avg_cost(&s.db).await.unwrap());
}

/// Sure: test/models/holding_test.rb: "a reload drops the preloaded average cost and the trend built on it"
#[tokio::test]
async fn a_reload_drops_the_preloaded_average_cost_and_the_trend_built_on_it() {
    let mut s = setup().await;
    trade(
        &s.db,
        s.account,
        s.amzn.row.security_id,
        15,
        today(),
        "200.00",
    )
    .await;
    preload_avg_costs(&s.db, std::slice::from_mut(&mut s.amzn))
        .await
        .unwrap();
    assert_eq!(Some(usd("200")), s.amzn.avg_cost(&s.db).await.unwrap());
    let trend_before = s.amzn.trend(&s.db).await.unwrap();
    assert!(
        trend_before.is_some(),
        "the trend must be built before the reload, or keeping it would go unseen"
    );

    trade(
        &s.db,
        s.account,
        s.amzn.row.security_id,
        15,
        today(),
        "100.00",
    )
    .await;
    s.amzn.reload(&s.db).await.unwrap();

    assert_eq!(Some(usd("150")), s.amzn.avg_cost(&s.db).await.unwrap());
    assert_ne!(
        trend_before.unwrap().value(),
        s.amzn.trend(&s.db).await.unwrap().unwrap().value()
    );
}

/// Sure: test/models/holding_test.rb: "a preload drops the trend built on the cost it replaces"
#[tokio::test]
async fn a_preload_drops_the_trend_built_on_the_cost_it_replaces() {
    let mut s = setup().await;
    trade(
        &s.db,
        s.account,
        s.amzn.row.security_id,
        15,
        today(),
        "200.00",
    )
    .await;
    assert_eq!(
        Some(usd("3000")),
        s.amzn.trend(&s.db).await.unwrap().map(|t| t.previous()),
        "the trend must be built from the fallback before the preload"
    );

    trade(
        &s.db,
        s.account,
        s.amzn.row.security_id,
        15,
        today(),
        "100.00",
    )
    .await;
    preload_avg_costs(&s.db, std::slice::from_mut(&mut s.amzn))
        .await
        .unwrap();

    assert_eq!(Some(usd("150")), s.amzn.avg_cost(&s.db).await.unwrap());
    assert_eq!(
        Some(usd("2250")),
        s.amzn.trend(&s.db).await.unwrap().map(|t| t.previous())
    );
}

/// Sure: test/models/holding_test.rb: "a reload drops the memoized day change"
#[tokio::test]
async fn a_reload_drops_the_memoized_day_change() {
    let mut s = setup().await;
    assert_eq!(
        Some(usd("3240")),
        s.amzn.day_change(&s.db).await.unwrap().map(|t| t.current())
    );
    update_holding_amount(&s.db, s.amzn.row.id, dec!(4000)).await;

    s.amzn.reload(&s.db).await.unwrap();

    assert_eq!(
        Some(usd("4000")),
        s.amzn.day_change(&s.db).await.unwrap().map(|t| t.current())
    );
}

/// Sure: test/models/holding_test.rb: "the batch leaves unsaved and changed holdings to their own attributes"
#[tokio::test]
async fn the_batch_leaves_unsaved_and_changed_holdings_to_their_own_attributes() {
    // The batch reads the stored rows, so for a holding that is unsaved or has
    // unsaved changes it would answer for another holding -- or for none.
    let mut s = setup().await;
    trade(
        &s.db,
        s.account,
        s.amzn.row.security_id,
        10,
        days_ago(1),
        "200.00",
    )
    .await;
    trade(
        &s.db,
        s.account,
        s.amzn.row.security_id,
        10,
        today(),
        "100.00",
    )
    .await;
    s.amzn.row.date = days_ago(1); // stored as today, where the average is 150
    trade(
        &s.db,
        s.account,
        s.nvda.row.security_id,
        10,
        today(),
        "120.00",
    )
    .await;
    let unsaved = Holding::new_unsaved(
        s.account,
        s.nvda.row.security_id,
        today(),
        dec!(1),
        dec!(124),
        dec!(124),
        "USD",
    );

    let mut batch = vec![s.amzn.clone(), unsaved];
    preload_avg_costs(&s.db, &mut batch).await.unwrap();

    assert_eq!(Some(usd("200")), batch[0].avg_cost(&s.db).await.unwrap());
    assert_eq!(
        Some(dec!(120)),
        batch[1].avg_cost(&s.db).await.unwrap().map(|m| m.amount())
    );
}

/// Sure: test/models/holding_test.rb: "a holding changed after the preload reads its own cost, not the preloaded one"
#[tokio::test]
async fn a_holding_changed_after_the_preload_reads_its_own_cost_not_the_preloaded_one() {
    // A preloaded cost answers for the attributes it was computed from. Once the
    // holding changes, the holding's own attributes decide again.
    let mut s = setup().await;
    trade(
        &s.db,
        s.account,
        s.amzn.row.security_id,
        10,
        days_ago(1),
        "200.00",
    )
    .await;
    trade(
        &s.db,
        s.account,
        s.amzn.row.security_id,
        10,
        today(),
        "100.00",
    )
    .await;
    preload_avg_costs(&s.db, std::slice::from_mut(&mut s.amzn))
        .await
        .unwrap();
    assert_eq!(
        Some(usd("150")),
        s.amzn.avg_cost(&s.db).await.unwrap(),
        "the preload answers for today's date"
    );

    s.amzn.row.date = days_ago(1);

    assert_eq!(Some(usd("200")), s.amzn.avg_cost(&s.db).await.unwrap());
}

/// Sure: test/models/holding_test.rb: "a holding saved after the preload reads its own cost, not the preloaded one"
#[tokio::test]
async fn a_holding_saved_after_the_preload_reads_its_own_cost_not_the_preloaded_one() {
    let mut s = setup().await;
    let earlier = days_ago(400);
    trade(
        &s.db,
        s.account,
        s.amzn.row.security_id,
        10,
        earlier,
        "200.00",
    )
    .await;
    trade(
        &s.db,
        s.account,
        s.amzn.row.security_id,
        10,
        today(),
        "100.00",
    )
    .await;
    preload_avg_costs(&s.db, std::slice::from_mut(&mut s.amzn))
        .await
        .unwrap();
    assert_eq!(
        Some(usd("150")),
        s.amzn.avg_cost(&s.db).await.unwrap(),
        "the preload answers for today's date"
    );
    assert_eq!(
        Some(usd("2250")),
        s.amzn.trend(&s.db).await.unwrap().map(|t| t.previous()),
        "the trend is built on the preloaded cost"
    );

    update(&mut s.amzn, &s.db, |h| h.date = earlier).await;

    assert_eq!(Some(usd("200")), s.amzn.avg_cost(&s.db).await.unwrap());
    assert_eq!(
        Some(usd("3000")),
        s.amzn.trend(&s.db).await.unwrap().map(|t| t.previous())
    );
}
