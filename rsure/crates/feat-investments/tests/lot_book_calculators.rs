//! Port of the calculator tests in test/models/holding/lot_book_test.rb: the two that run the
//! calculators and not the materializer. `Holding::LotBook` is the calculators' book; the lots
//! they hold are read back from the calculation's result, and `PartitionProbe` is the observer
//! hook on the forward calculator.

mod common;

use chrono::NaiveDate;
use common::*;
use feat_investments::engine::cost_book::load_inputs;
use feat_investments::engine::forward_calculator::ForwardCalculator;
use feat_investments::engine::lot_book::{CostBasisMethod, LotBook};
use feat_investments::engine::portfolio_snapshot::PortfolioSnapshot;
use feat_investments::engine::reverse_calculator;
use kernel::db::Db;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use uuid::Uuid;

/// `Date.new(2024, 6, day)`: the calculators run with `today` as 2024-06-10.
fn d(day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(2024, 6, day).unwrap()
}

/// `Date.current` in these tests: `travel_to Time.zone.local(2024, 6, 10, 12)`.
fn today() -> NaiveDate {
    d(10)
}

/// `families(:empty).accounts.create!(name: "Lots", balance: 20000, currency: "USD")`.
async fn setup_account(db: &Db) -> Uuid {
    create_account(db, empty_family(), "Lots", "USD", 20000).await
}

/// `Security.create!` with a price of `price` on each of June 1st to 10th.
async fn priced_security(db: &Db, ticker: &str, price: Decimal) -> Uuid {
    let security = create_ticker(db, ticker, ticker).await;
    for day in 1..=10 {
        create_price(db, security, d(day), price, "USD").await;
    }
    security
}

/// `trade(security, qty, price, day, label:)`: the entry's id, labelled when asked.
async fn trade(
    db: &Db,
    account: Uuid,
    security: Uuid,
    qty: Decimal,
    price: Decimal,
    day: u32,
    label: Option<&str>,
) -> Uuid {
    let entry = create_trade_fx(db, account, security, qty, d(day), price, "USD", dec!(0)).await;
    if let Some(label) = label {
        set_trade_label(db, entry.entry_id, label).await;
    }
    entry.entry_id
}

/// A lot as the reverse test compares it: source, acquisition day, quantity, unit cost.
type LotRow = (Option<Uuid>, Option<NaiveDate>, Decimal, Option<Decimal>);

/// `Holding::ReverseCalculator` over `PortfolioSnapshot.new(@account)`, as of June 10th.
async fn reverse_result(
    db: &Db,
    account: Uuid,
) -> feat_investments::engine::cost_book::CalculationResult {
    let snapshot = PortfolioSnapshot::load(db, account).await.unwrap();
    reverse_calculator::calculate(db, account, today(), None, &snapshot)
        .await
        .unwrap()
}

/// Sure: test/models/holding/lot_book_test.rb: "the reverse calculator books a lot per acquisition, a transfer-in included"
#[tokio::test]
async fn the_reverse_calculator_books_a_lot_per_acquisition_a_transfer_in_included() {
    let db = fixture_db().await;
    let account = setup_account(&db).await;
    // build_reverse_fixture: a provider-only position, one with units held before its first
    // imported trade, and a gapped import whose trades net to more than the provider reports.
    let provider_only = priced_security(&db, "LOTE", dec!(30)).await;
    let opening = priced_security(&db, "LOTF", dec!(30)).await;
    let gapped = priced_security(&db, "LOTG", dec!(30)).await;
    trade(&db, account, opening, dec!(10), dec!(100), 3, None).await;
    trade(&db, account, opening, dec!(-4), dec!(30), 5, None).await;
    trade(&db, account, opening, dec!(2), dec!(110), 7, None).await;
    let transfer = trade(&db, account, gapped, dec!(5), dec!(30), 2, Some("Transfer")).await;
    let buy = trade(&db, account, gapped, dec!(5), dec!(150), 4, None).await;
    // seed_provider_rows
    let provider = provider_link(&db, empty_family(), account).await;
    for (security, qty) in [
        (provider_only, dec!(10)),
        (opening, dec!(10)),
        (gapped, dec!(3)),
    ] {
        create_holding(
            &db,
            account,
            security,
            d(10),
            qty,
            dec!(30),
            qty * dec!(30),
            "USD",
            Some(provider),
        )
        .await;
    }

    let result = reverse_result(&db, account).await;

    let lots: Vec<LotRow> = result.lots_by_security[&gapped]
        .iter()
        .map(|lot| (lot.source_id, lot.acquired_on, lot.qty, lot.unit_cost))
        .collect();
    assert_eq!(
        vec![
            (Some(transfer), Some(d(2)), dec!(5), None),
            (Some(buy), Some(d(4)), dec!(5), Some(dec!(150))),
        ],
        lots
    );
}

/// Sure: test/models/holding/lot_book_test.rb: "sum of open lot qty equals the trade-driven position on every date"
#[tokio::test]
async fn sum_of_open_lot_qty_equals_the_trade_driven_position_on_every_date() {
    let db = fixture_db().await;
    let account = setup_account(&db).await;
    // build_forward_fixture: four positions on one forward account.
    let parcels = priced_security(&db, "LOTA", dec!(30)).await;
    let transferred = priced_security(&db, "LOTB", dec!(30)).await;
    let negative = priced_security(&db, "LOTC", dec!(30)).await;
    let split = priced_security(&db, "LOTD", dec!(30)).await;

    trade(&db, account, parcels, dec!(60), dec!(12), 2, None).await;
    trade(&db, account, parcels, dec!(40), dec!(20), 4, None).await;
    trade(&db, account, parcels, dec!(-40), dec!(25), 6, None).await;

    trade(
        &db,
        account,
        transferred,
        dec!(5),
        dec!(30),
        2,
        Some("Transfer"),
    )
    .await;
    trade(&db, account, transferred, dec!(10), dec!(10), 3, None).await;
    trade(&db, account, transferred, dec!(-15), dec!(30), 5, None).await;
    trade(&db, account, transferred, dec!(8), dec!(15), 7, None).await;

    trade(&db, account, negative, dec!(-5), dec!(30), 2, None).await;
    trade(
        &db,
        account,
        negative,
        dec!(5),
        dec!(30),
        3,
        Some("Transfer"),
    )
    .await;
    trade(&db, account, negative, dec!(10), dec!(10), 4, None).await;
    trade(&db, account, negative, dec!(-10), dec!(30), 6, None).await;
    trade(&db, account, negative, dec!(10), dec!(20), 8, None).await;

    trade(&db, account, split, dec!(10), dec!(10), 2, None).await;
    trade(&db, account, split, dec!(20), dec!(13.37), 3, None).await;
    create_split(&db, split, d(4), 3, 1).await;
    trade(&db, account, split, dec!(-6), dec!(30), 5, None).await;
    trade(&db, account, split, dec!(-3), dec!(30), 6, None).await;
    create_trade_fx(
        &db,
        account,
        split,
        dec!(1),
        d(7),
        dec!(7.77),
        "USD",
        dec!(1.5),
    )
    .await;

    // PartitionProbe: the four securities, every date, with the open quantity of each.
    let ids = [parcels, transferred, split, negative];
    let inputs = load_inputs(&db, account, today(), false, Some(&ids[..]))
        .await
        .unwrap();
    let mut calculator = ForwardCalculator::new(
        &inputs,
        Some(&ids[..]),
        today(),
        LotBook::new as fn(CostBasisMethod) -> LotBook,
    );
    let mut checks: Vec<(NaiveDate, Uuid, Decimal, Decimal)> = Vec::new();
    calculator.calculate_observed(&mut |date: NaiveDate,
                                        security_id: Uuid,
                                        qty: Decimal,
                                        open_qty: Decimal| {
        if ids.contains(&security_id) {
            checks.push((date, security_id, qty, open_qty));
        }
    });

    assert_eq!(
        (1..=10).count() * 4,
        checks.len(),
        "every date for each of the four positions"
    );
    for (date, security_id, position, open_qty) in &checks {
        assert_eq!(
            (*position).max(dec!(0)),
            *open_qty,
            "{security_id} on {date}"
        );
    }
    assert!(
        checks
            .iter()
            .any(|(date, id, position, _)| *id == negative && *date == d(3) && position.is_zero()),
        "the transfer brings the short position back to zero"
    );
    // Every movement kind is crossed: buy, sell, transfer, split.
    assert!(
        checks
            .iter()
            .any(|(_, id, position, _)| *id == split && *position == dec!(81)),
        "after the 3-for-1 split and the sales"
    );
    assert!(
        checks
            .iter()
            .any(|(_, id, position, _)| *id == transferred && *position == dec!(15)),
        "the transfer lot is counted"
    );
}
