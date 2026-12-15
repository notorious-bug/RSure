//! Port of test/models/holding_test.rb: the tests on Sure's fixture holding `holdings(:one)`, which
//! the trade labels decide, and the weight of a short holding. Each test keeps Sure's setup, values
//! and assertions, in Sure's order.

mod common;
mod holding_support;

use common::*;
use feat_investments::engine::trade_helpers::INTERNAL_MOVEMENT_LABELS;
use feat_investments::holding::Holding;
use holding_support::*;
use kernel::test_support::identify;
use rust_decimal_macros::dec;
use uuid::Uuid;

/// `holdings(:one)` of the fixtures, and its account `investment`.
fn fixture_holding_ids() -> (Uuid, Uuid) {
    (identify("one"), identify("investment"))
}

/// Sure: test/models/holding_test.rb: "an internal movement does not set the cost basis"
#[tokio::test]
async fn an_internal_movement_does_not_set_the_cost_basis() {
    // A coin bought elsewhere at one price and moved in at another was never
    // bought here, so counting the day it arrived as its cost reports a gain of
    // zero on a position that may have doubled.
    let db = fixture_db().await;
    let (holding_id, account) = fixture_holding_ids();
    let mut holding = find(&db, holding_id).await;

    for label in INTERNAL_MOVEMENT_LABELS {
        set_account_trade_labels(&db, account, Some(label)).await;

        assert_eq!(
            None,
            holding.avg_cost(&db).await.unwrap(),
            "a position moved by {label} has no cost basis this app can know"
        );
    }
}

/// Sure: test/models/holding_test.rb: "an unlabelled purchase still sets it"
#[tokio::test]
async fn an_unlabelled_purchase_still_sets_it() {
    // `!=` is NULL for an unlabelled row, so a naive exclusion drops the ordinary
    // purchases that carry no label — which is most of them.
    let db = fixture_db().await;
    let (holding_id, account) = fixture_holding_ids();
    let mut holding = find(&db, holding_id).await;
    set_account_trade_labels(&db, account, None).await;

    assert!(holding.avg_cost(&db).await.unwrap().is_some());
}

/// Sure: test/models/holding_test.rb: "a position mixing a purchase and a transfer has no knowable cost"
#[tokio::test]
async fn a_position_mixing_a_purchase_and_a_transfer_has_no_knowable_cost() {
    // Averaging the purchases alone and applying that to every unit is the same
    // fabrication in a quieter form.
    let db = fixture_db().await;
    let (holding_id, account) = fixture_holding_ids();
    let mut holding = find(&db, holding_id).await;
    set_account_trade_labels(&db, account, Some("Buy")).await;

    insert_trade(
        &db,
        account,
        holding.row.security_id,
        TradeSpec {
            name: "Received 1 unit",
            date: holding.row.date - chrono::Duration::days(1),
            amount: dec!(-100),
            qty: dec!(1),
            price: dec!(100),
            currency: &holding.row.currency,
            label: Some("Transfer"),
        },
    )
    .await;

    assert_eq!(None, holding.avg_cost(&db).await.unwrap());
}

/// Sure: test/models/holding_test.rb: "a cost basis the user set survives a transfer"
#[tokio::test]
async fn a_cost_basis_the_user_set_survives_a_transfer() {
    // A figure the user typed is theirs, not ours to discard: they are saying
    // what the position cost them, which is exactly what the app cannot work
    // out on its own for a transfer.
    let db = fixture_db().await;
    let (holding_id, account) = fixture_holding_ids();
    set_account_trade_labels(&db, account, Some("Transfer")).await;
    update_cost_basis_columns(&db, holding_id, Some(dec!(100)), Some("manual")).await;

    let mut holding = find(&db, holding_id).await;
    holding.reload(&db).await.unwrap();
    assert_eq!(
        Some(dec!(100)),
        holding.avg_cost(&db).await.unwrap().map(|m| m.amount())
    );
}

/// Sure: test/models/holding_test.rb: "a purchase still sets it"
#[tokio::test]
async fn a_purchase_still_sets_it() {
    let db = fixture_db().await;
    let (holding_id, account) = fixture_holding_ids();
    let mut holding = find(&db, holding_id).await;
    set_account_trade_labels(&db, account, Some("Buy")).await;

    assert!(holding.avg_cost(&db).await.unwrap().is_some());
}

/// Sure: test/models/holding_test.rb: "weight stays finite for a short holding when the balance and holdings are not positive"
#[tokio::test]
async fn weight_stays_finite_for_a_short_holding_when_the_balance_and_holdings_are_not_positive() {
    let db = fixture_db().await;
    let account = create_account(&db, empty_family(), "Short only", "USD", 0).await;
    let security = create_ticker(&db, "SHRT", "Short").await;
    let holding_id = insert_holding(
        &db,
        &HoldingSpec::new(account, security, today(), dec!(1), dec!(1), dec!(1), "USD"),
    )
    .await;
    set_holding_columns(
        &db,
        holding_id,
        Some(dec!(-1)),
        Some(dec!(-500)),
        Some(dec!(500)),
        None,
    )
    .await;

    let holding: Holding = find(&db, holding_id).await;
    assert_eq!(Some(dec!(1)), holding.weight(&db).await.unwrap());
}
