//! Port of the fifo lot-currency tests of test/models/holding_test.rb: a provider can report a fifo
//! holding in another currency than its lots, and each lot converts at the rate stored for the day
//! it was acquired. The tests that count Rails' SQL statements are covered by the batch reading
//! its rates in one query (`lot_rates`).

mod common;
mod holding_support;

use common::*;
use feat_investments::holding::preload_avg_costs;
use holding_support::*;
use kernel::db::Db;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use uuid::Uuid;

/// `fifo_franc_holding`: a fifo position reported in CHF, today, of one lot per
/// (currency, qty, unit cost, days ago acquired).
async fn fifo_franc_holding(
    db: &Db,
    account: Uuid,
    lots: &[(&str, i64, i64, Option<i64>)],
    ticker: &str,
) -> Uuid {
    set_cost_basis_method(db, account, "fifo").await;
    let security = create_priced_security(db, ticker, &[(today(), dec!(30))]).await;
    for (currency, qty, unit_cost, days) in lots {
        let day = days_ago(days.unwrap_or(3));
        let buy = create_trade(
            db,
            account,
            security,
            Decimal::from(*qty),
            day,
            Decimal::from(*unit_cost),
        )
        .await;
        insert_lot(
            db,
            &LotSpec {
                source_entry: Some(buy.entry_id),
                unit_cost: Some(Decimal::from(*unit_cost)),
                acquired_on: Some(day),
                ..LotSpec::new(account, security, Decimal::from(*qty), currency)
            },
        )
        .await;
    }
    let qty: i64 = lots.iter().map(|lot| lot.1).sum();
    insert_holding(
        db,
        &HoldingSpec::new(
            account,
            security,
            today(),
            Decimal::from(qty),
            dec!(30),
            Decimal::from(qty * 30),
            "CHF",
        ),
    )
    .await
}

/// The holding's fifo figure on its own and from a batch.
async fn fifo_costs(db: &Db, id: Uuid) -> [Option<(Decimal, String)>; 2] {
    let mut batched = vec![find(db, id).await];
    preload_avg_costs(db, &mut batched).await.unwrap();
    let pair = |money: Option<kernel::money::Money>| {
        money.map(|m| (m.amount(), m.currency().iso_code.to_string()))
    };
    let alone = find(db, id).await.avg_cost(db).await.unwrap();
    let from_batch = batched[0].avg_cost(db).await.unwrap();
    [pair(alone), pair(from_batch)]
}

async fn rate(db: &Db, from: &str, to: &str, days: i64, rate: Decimal) {
    create_rate(db, from, to, days_ago(days), rate).await;
}

/// Sure: "a fifo holding in another currency than its lots converts each at its acquisition-date rate"
#[tokio::test]
async fn a_fifo_holding_in_another_currency_than_its_lots_converts_at_the_acquisition_date_rate() {
    let s = setup().await;
    let holding = fifo_franc_holding(&s.db, s.account, &[("USD", 10, 20, None)], "FIFOX").await;

    assert_eq!(
        [None, None],
        fifo_costs(&s.db, holding).await,
        "no USD to CHF rate"
    );

    rate(&s.db, "USD", "CHF", 3, dec!(0.9)).await;
    rate(&s.db, "USD", "CHF", 0, dec!(0.5)).await;

    let expected = Some((dec!(18), "CHF".to_string()));
    assert_eq!(
        [expected.clone(), expected],
        fifo_costs(&s.db, holding).await
    );
}

/// Sure: "a fifo lot with no rate stored for its acquisition day is unknown, whatever the neighbouring days hold"
#[tokio::test]
async fn a_fifo_lot_with_no_rate_for_its_acquisition_day_is_unknown() {
    let s = setup().await;
    let holding = fifo_franc_holding(&s.db, s.account, &[("USD", 10, 20, None)], "FIFOX").await;
    rate(&s.db, "USD", "CHF", 4, dec!(0.9)).await;
    rate(&s.db, "USD", "CHF", 2, dec!(0.8)).await;

    assert_eq!([None, None], fifo_costs(&s.db, holding).await);
}

/// Sure: "fifo lots in two currencies each convert at their own rate, and are unknown while one has none"
#[tokio::test]
async fn fifo_lots_in_two_currencies_each_convert_at_their_own_rate() {
    let s = setup().await;
    let holding = fifo_franc_holding(
        &s.db,
        s.account,
        &[("USD", 10, 20, None), ("EUR", 10, 30, None)],
        "FIFOX",
    )
    .await;
    rate(&s.db, "USD", "CHF", 3, dec!(0.9)).await;

    assert_eq!(
        [None, None],
        fifo_costs(&s.db, holding).await,
        "no EUR to CHF rate"
    );

    rate(&s.db, "EUR", "CHF", 3, dec!(1.2)).await;

    // (10 x 20 x 0.9 + 10 x 30 x 1.2) / 20
    let expected = Some((dec!(27), "CHF".to_string()));
    assert_eq!(
        [expected.clone(), expected],
        fifo_costs(&s.db, holding).await
    );
}

/// Sure: "a fifo batch looks each rate up once per currency pair and acquisition date", by result:
/// three holdings with the same lot each read the one stored rate.
#[tokio::test]
async fn a_fifo_batch_converts_each_holding_at_the_one_stored_rate() {
    let s = setup().await;
    let mut ids = Vec::new();
    for i in 0..3 {
        ids.push(
            fifo_franc_holding(
                &s.db,
                s.account,
                &[("USD", 10, 20, None)],
                &format!("FIFC{i}"),
            )
            .await,
        );
    }
    rate(&s.db, "USD", "CHF", 3, dec!(0.9)).await;

    let mut batch = Vec::new();
    for id in &ids {
        batch.push(find(&s.db, *id).await);
    }
    preload_avg_costs(&s.db, &mut batch).await.unwrap();
    for holding in &mut batch {
        let cost = holding.avg_cost(&s.db).await.unwrap().unwrap();
        assert_eq!(
            (dec!(18), "CHF"),
            (cost.amount(), &*cost.currency().iso_code.to_string())
        );
    }
}

/// Sure: "lots in the holding's currency need no rate"
#[tokio::test]
async fn fifo_lots_in_the_holding_s_currency_need_no_rate() {
    let s = setup().await;
    let holding = fifo_franc_holding(&s.db, s.account, &[("CHF", 10, 20, None)], "FIFDC").await;

    let expected = Some((dec!(20), "CHF".to_string()));
    assert_eq!(
        [expected.clone(), expected],
        fifo_costs(&s.db, holding).await
    );
}
