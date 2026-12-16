//! Port of Sure's test/models/holding_lot_disposal_test.rb.
//!
//! Ported here: the tests that drive only the lot book under fifo or average, which need no
//! database. The other tests run the materializer, the calculators, the trade models or the
//! Trade lot-choice rules; they are listed in the worker report as PENDING-MATERIALIZER rather
//! than stubbed.
//!
//! The last section is not from Sure. It covers `store_disposals` and `readable_by_sale`, which
//! Sure's tests reach only through the materializer and the trade's realized gain.

mod common;

use chrono::NaiveDate;
use common::*;
use feat_investments::engine::holding_lots::{self, DisposalRow, SaleRef};
use feat_investments::engine::lot_book::{CostBasisMethod, LotBook};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use uuid::Uuid;

/// A stable id for a named source entry or sale in these tests.
fn sid(key: &str) -> Uuid {
    Uuid::new_v5(&Uuid::NAMESPACE_OID, key.as_bytes())
}

/// Sure: test/models/holding_lot_disposal_test.rb: "under fifo the book consumes the oldest lot first and records what each sale took"
#[test]
fn under_fifo_the_book_consumes_the_oldest_lot_first_and_records_what_each_sale_took() {
    let mut book = LotBook::new(CostBasisMethod::Fifo);
    book.apply(
        Some(dec!(12)),
        Some(dec!(60)),
        Some(sid("first")),
        None,
        None,
    );
    book.apply(
        Some(dec!(20)),
        Some(dec!(40)),
        Some(sid("second")),
        None,
        None,
    );

    book.apply(
        Some(dec!(25)),
        Some(dec!(-70)),
        Some(sid("sale")),
        None,
        None,
    );

    assert_eq!(
        book.disposals()
            .map(|d| (d.sale_id, d.lot_source_id, d.qty, d.unit_cost))
            .collect::<Vec<_>>(),
        vec![
            (sid("sale"), Some(sid("first")), dec!(60), Some(dec!(12))),
            (sid("sale"), Some(sid("second")), dec!(10), Some(dec!(20))),
        ]
    );
    assert_eq!(
        book.lots()
            .iter()
            .map(|lot| (lot.source_id, lot.qty))
            .collect::<Vec<_>>(),
        vec![(Some(sid("second")), dec!(30))]
    );
    assert_eq!(book.average_cost(), Some(dec!(20)));
}

/// Sure: test/models/holding_lot_disposal_test.rb: "under fifo a sale beyond the open lots records the excess at an unknown cost"
#[test]
fn under_fifo_a_sale_beyond_the_open_lots_records_the_excess_at_an_unknown_cost() {
    let mut book = LotBook::new(CostBasisMethod::Fifo);
    book.apply(Some(dec!(12)), Some(dec!(5)), Some(sid("buy")), None, None);

    book.apply(None, Some(dec!(-8)), Some(sid("sale")), None, None);

    assert_eq!(
        book.disposals()
            .map(|d| (d.lot_source_id, d.qty, d.unit_cost))
            .collect::<Vec<_>>(),
        vec![
            (Some(sid("buy")), dec!(5), Some(dec!(12))),
            (None, dec!(3), None),
        ]
    );
    assert_eq!(book.open_qty(), dec!(0));
}

/// Sure: test/models/holding_lot_disposal_test.rb: "under fifo a purchase covers a transfer out's shortfall before a later sale's"
#[test]
fn under_fifo_a_purchase_covers_a_transfer_out_s_shortfall_before_a_later_sale_s() {
    let mut book = LotBook::new(CostBasisMethod::Fifo);
    book.apply(None, Some(dec!(-4)), None, None, None);
    book.apply(None, Some(dec!(-6)), Some(sid("sale")), None, None);

    book.apply(
        Some(dec!(20)),
        Some(dec!(5)),
        Some(sid("cover")),
        None,
        None,
    );

    assert_eq!(
        book.disposals()
            .map(|d| (d.lot_source_id, d.qty, d.unit_cost))
            .collect::<Vec<_>>(),
        vec![
            (None, dec!(5), None),
            (Some(sid("cover")), dec!(1), Some(dec!(20))),
        ]
    );
}

/// Sure: test/models/holding_lot_disposal_test.rb: "under average the book records no disposals"
#[test]
fn under_average_the_book_records_no_disposals() {
    let mut book = LotBook::new(CostBasisMethod::Average);
    book.apply(
        Some(dec!(12)),
        Some(dec!(60)),
        Some(sid("first")),
        None,
        None,
    );
    book.apply(
        Some(dec!(20)),
        Some(dec!(40)),
        Some(sid("second")),
        None,
        None,
    );

    book.apply(
        Some(dec!(25)),
        Some(dec!(-40)),
        Some(sid("sale")),
        None,
        None,
    );

    assert_eq!(book.disposals().count(), 0);
    assert_eq!(book.average_cost(), Some(dec!(15.2)));
}

/// Sure: test/models/holding_lot_disposal_test.rb: "under fifo a consumed transfer-in lot no longer makes the cost unknown"
#[test]
fn under_fifo_a_consumed_transfer_in_lot_no_longer_makes_the_cost_unknown() {
    let mut fifo = LotBook::new(CostBasisMethod::Fifo);
    fifo.add_unknown(Some(dec!(10)), Some(sid("transfer")), None);
    fifo.apply(Some(dec!(12)), Some(dec!(10)), Some(sid("buy")), None, None);
    assert!(fifo.unknown_cost());

    fifo.apply(
        Some(dec!(30)),
        Some(dec!(-10)),
        Some(sid("sale")),
        None,
        None,
    );

    assert!(!fifo.unknown_cost());
    assert_eq!(fifo.average_cost(), Some(dec!(12)));
}

/// Sure: test/models/holding_lot_disposal_test.rb: "under fifo a sale naming a lot consumes it first, then the oldest"
#[test]
fn under_fifo_a_sale_naming_a_lot_consumes_it_first_then_the_oldest() {
    let mut book = LotBook::new(CostBasisMethod::Fifo);
    book.apply(
        Some(dec!(12)),
        Some(dec!(60)),
        Some(sid("first")),
        None,
        None,
    );
    book.apply(
        Some(dec!(20)),
        Some(dec!(40)),
        Some(sid("second")),
        None,
        None,
    );

    book.apply(
        Some(dec!(25)),
        Some(dec!(-70)),
        Some(sid("sale")),
        None,
        Some(sid("second")),
    );

    assert_eq!(
        book.disposals()
            .map(|d| (d.lot_source_id, d.qty, d.unit_cost))
            .collect::<Vec<_>>(),
        vec![
            (Some(sid("second")), dec!(40), Some(dec!(20))),
            (Some(sid("first")), dec!(30), Some(dec!(12))),
        ]
    );
    assert_eq!(
        book.lots()
            .iter()
            .map(|lot| (lot.source_id, lot.qty))
            .collect::<Vec<_>>(),
        vec![(Some(sid("first")), dec!(30))]
    );
}

/// Sure: test/models/holding_lot_disposal_test.rb: "what is left of a named lot keeps its place, so the next sale still takes the oldest"
#[test]
fn what_is_left_of_a_named_lot_keeps_its_place_so_the_next_sale_still_takes_the_oldest() {
    let mut book = LotBook::new(CostBasisMethod::Fifo);
    book.apply(
        Some(dec!(12)),
        Some(dec!(60)),
        Some(sid("first")),
        None,
        None,
    );
    book.apply(
        Some(dec!(20)),
        Some(dec!(40)),
        Some(sid("second")),
        None,
        None,
    );
    book.apply(
        Some(dec!(25)),
        Some(dec!(-10)),
        Some(sid("named")),
        None,
        Some(sid("second")),
    );

    book.apply(
        Some(dec!(25)),
        Some(dec!(-10)),
        Some(sid("unnamed")),
        None,
        None,
    );

    assert_eq!(
        book.disposals()
            .map(|d| (d.sale_id, d.lot_source_id))
            .collect::<Vec<_>>(),
        vec![
            (sid("named"), Some(sid("second"))),
            (sid("unnamed"), Some(sid("first"))),
        ]
    );
    assert_eq!(
        book.lots()
            .iter()
            .map(|lot| (lot.source_id, lot.qty))
            .collect::<Vec<_>>(),
        vec![
            (Some(sid("first")), dec!(50)),
            (Some(sid("second")), dec!(30)),
        ]
    );
}

/// Sure: test/models/holding_lot_disposal_test.rb: "under average a named lot is ignored"
#[test]
fn under_average_a_named_lot_is_ignored() {
    let mut book = LotBook::new(CostBasisMethod::Average);
    book.apply(
        Some(dec!(12)),
        Some(dec!(60)),
        Some(sid("first")),
        None,
        None,
    );
    book.apply(
        Some(dec!(20)),
        Some(dec!(40)),
        Some(sid("second")),
        None,
        None,
    );

    book.apply(
        Some(dec!(25)),
        Some(dec!(-40)),
        Some(sid("sale")),
        None,
        Some(sid("second")),
    );

    assert_eq!(
        book.lots()
            .iter()
            .map(|lot| (lot.source_id, lot.qty))
            .collect::<Vec<_>>(),
        vec![
            (Some(sid("first")), dec!(36)),
            (Some(sid("second")), dec!(24)),
        ]
    );
    assert_eq!(book.average_cost(), Some(dec!(15.2)));
}

// --- Rust-only: disposal persistence (not Sure tests) ------------------------------------------

fn day(days: i64) -> NaiveDate {
    days_ago(days)
}

/// Rust-only: `store_disposals` replaces only the disposals of the securities it is scoped to.
#[tokio::test]
async fn store_disposals_replaces_the_accounts_disposals_within_the_security_ids() {
    let db = fixture_db().await;
    let account = create_account(&db, empty_family(), "Disposals", "USD", 0).await;
    let first = create_security(&db, "DSPA", "Disposal A", "XNAS").await;
    let second = create_security(&db, "DSPB", "Disposal B", "XNAS").await;
    let buy_a = create_trade(&db, account, first, dec!(10), day(6), dec!(12))
        .await
        .entry_id;
    let sale_a = create_trade(&db, account, first, dec!(-4), day(5), dec!(25))
        .await
        .entry_id;
    let buy_b = create_trade(&db, account, second, dec!(10), day(6), dec!(12))
        .await
        .entry_id;
    let sale_b = create_trade(&db, account, second, dec!(-4), day(5), dec!(25))
        .await
        .entry_id;

    let disposal = |sale: Uuid, lot: Uuid, qty: Decimal| DisposalRow {
        sale_entry_id: sale,
        lot_source_entry_id: Some(lot),
        qty,
        unit_cost: Some(dec!(12)),
        currency: "USD".into(),
    };
    let mut tx = db.begin().await.unwrap();
    holding_lots::store_disposals(
        &mut tx,
        account,
        &[
            disposal(sale_a, buy_a, dec!(4)),
            disposal(sale_b, buy_b, dec!(4)),
        ],
        None,
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let mut tx = db.begin().await.unwrap();
    holding_lots::store_disposals(
        &mut tx,
        account,
        &[disposal(sale_a, buy_a, dec!(2))],
        Some(&[first]),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let rows: Vec<(Uuid, Decimal)> = sqlx::query_as(
        "SELECT sale_entry_id, qty FROM holding_lot_disposals WHERE account_id = $1 ORDER BY qty",
    )
    .bind(account)
    .fetch_all(&*db)
    .await
    .unwrap();
    assert_eq!(rows, vec![(sale_a, dec!(2)), (sale_b, dec!(4))]);
}

/// Rust-only: `readable_by_sale` returns disposals only for fifo sales whose position's lots are in partition.
#[tokio::test]
async fn readable_by_sale_returns_disposals_only_for_fifo_positions_in_partition() {
    let db = fixture_db().await;
    let fifo = create_account(&db, empty_family(), "Fifo", "USD", 0).await;
    sqlx::query("UPDATE accounts SET cost_basis_method = 'fifo' WHERE id = $1")
        .bind(fifo)
        .execute(&*db)
        .await
        .unwrap();
    let average = create_account(&db, empty_family(), "Average", "USD", 0).await;
    let readable = create_security(&db, "RBSA", "Readable A", "XNAS").await;
    let stale = create_security(&db, "RBSB", "Readable B", "XNAS").await;
    let other = create_security(&db, "RBSC", "Readable C", "XNAS").await;

    let buy_r = create_trade(&db, fifo, readable, dec!(10), day(6), dec!(12))
        .await
        .entry_id;
    let sale_r = create_trade(&db, fifo, readable, dec!(-4), day(5), dec!(25))
        .await
        .entry_id;
    let buy_s = create_trade(&db, fifo, stale, dec!(10), day(6), dec!(12))
        .await
        .entry_id;
    let sale_s = create_trade(&db, fifo, stale, dec!(-4), day(5), dec!(25))
        .await
        .entry_id;
    let buy_o = create_trade(&db, average, other, dec!(10), day(6), dec!(12))
        .await
        .entry_id;
    let sale_o = create_trade(&db, average, other, dec!(-4), day(5), dec!(25))
        .await
        .entry_id;

    create_holding(
        &db,
        fifo,
        readable,
        day(1),
        dec!(6),
        dec!(30),
        dec!(180),
        "USD",
        None,
    )
    .await;
    create_holding(
        &db,
        fifo,
        stale,
        day(1),
        dec!(7),
        dec!(30),
        dec!(210),
        "USD",
        None,
    )
    .await;
    create_holding(
        &db,
        average,
        other,
        day(1),
        dec!(6),
        dec!(30),
        dec!(180),
        "USD",
        None,
    )
    .await;

    let lot = |security: Uuid, entry: Uuid, qty: Decimal| holding_lots::LotRow {
        security_id: security,
        source_entry_id: Some(entry),
        origin_security_id: None,
        acquired_on: Some(day(6)),
        qty,
        unit_cost: Some(dec!(12)),
        currency: "USD".into(),
        clamped: false,
    };
    let mut tx = db.begin().await.unwrap();
    holding_lots::store_lots(
        &mut tx,
        fifo,
        &[lot(readable, buy_r, dec!(6)), lot(stale, buy_s, dec!(6))],
        None,
        true,
    )
    .await
    .unwrap();
    holding_lots::store_lots(&mut tx, average, &[lot(other, buy_o, dec!(6))], None, true)
        .await
        .unwrap();
    holding_lots::store_disposals(
        &mut tx,
        fifo,
        &[
            DisposalRow {
                sale_entry_id: sale_r,
                lot_source_entry_id: Some(buy_r),
                qty: dec!(4),
                unit_cost: Some(dec!(12)),
                currency: "USD".into(),
            },
            DisposalRow {
                sale_entry_id: sale_s,
                lot_source_entry_id: Some(buy_s),
                qty: dec!(4),
                unit_cost: Some(dec!(12)),
                currency: "USD".into(),
            },
        ],
        None,
    )
    .await
    .unwrap();
    holding_lots::store_disposals(
        &mut tx,
        average,
        &[DisposalRow {
            sale_entry_id: sale_o,
            lot_source_entry_id: Some(buy_o),
            qty: dec!(4),
            unit_cost: Some(dec!(12)),
            currency: "USD".into(),
        }],
        None,
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let sales = [
        SaleRef {
            sale_entry_id: sale_r,
            account_id: fifo,
            security_id: readable,
            fifo: true,
        },
        SaleRef {
            sale_entry_id: sale_s,
            account_id: fifo,
            security_id: stale,
            fifo: true,
        },
        SaleRef {
            sale_entry_id: sale_o,
            account_id: average,
            security_id: other,
            fifo: false,
        },
    ];
    let found = holding_lots::readable_by_sale(&db, &sales).await.unwrap();

    assert_eq!(found.keys().copied().collect::<Vec<_>>(), vec![sale_r]);
    assert_eq!(
        found[&sale_r]
            .iter()
            .map(|d| (d.lot_source_entry_id, d.qty))
            .collect::<Vec<_>>(),
        vec![(Some(buy_r), dec!(4))]
    );
}
