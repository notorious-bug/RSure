//! Port of Sure's test/models/holding_lot_test.rb.
//!
//! Ported here: the tests that drive only the lot book (`LotBook`), which need no database. The
//! other tests of that file run the materializer, the calculators or the trade models, and are
//! listed in the worker report as PENDING-MATERIALIZER rather than stubbed.
//!
//! The last section is not from Sure. It covers the row persistence in `holding_lots` (`store_lots`,
//! `move_lots`, the manual-cost checks), which Sure's tests reach only through the materializer and
//! the remap models.

mod common;

use chrono::NaiveDateTime;
use common::*;
use feat_investments::engine::holding_lots::{
    self, LotRow, ManualCostError, check_manual_total_cost, manual_total_cost_precision,
};
use feat_investments::engine::lot_book::{CostBasisMethod, LotBook, OPENING_RESIDUAL_BOUND};
use feat_investments::engine::split::Ratio;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use uuid::Uuid;

fn two_thirds_up() -> Decimal {
    dec!(0.666666666666666667)
}

fn two_thirds_last() -> Decimal {
    dec!(0.666666666666666666)
}

/// The source id a named source entry gets in these tests.
fn sid(key: &str) -> Option<Uuid> {
    Some(Uuid::new_v5(&Uuid::NAMESPACE_OID, key.as_bytes()))
}

fn ratio(numerator: i64, denominator: i64) -> Ratio {
    Ratio::new(numerator, denominator).expect("non-zero denominator")
}

fn qtys(book: &LotBook) -> Vec<Decimal> {
    book.lots().iter().map(|lot| lot.qty).collect()
}

/// Sure: test/models/holding_lot_test.rb: "a sale with nothing held, then a transfer-in, keeps the book's lots equal to the position"
#[test]
fn a_sale_with_nothing_held_then_a_transfer_in_keeps_the_book_s_lots_equal_to_the_position() {
    let mut book = LotBook::new(CostBasisMethod::Average);

    book.apply(None, Some(dec!(-5)), None, None, None);
    book.add_unknown(Some(dec!(5)), sid("transfer"), None);

    assert_eq!(
        book.open_qty(),
        dec!(0),
        "the transfer fills the 5 already sold"
    );

    book.apply(Some(dec!(10)), Some(dec!(10)), sid("buy"), None, None);

    assert_eq!(book.open_qty(), dec!(10));
    assert_eq!(
        book.ledger()
            .map(|lot| (lot.source_id, lot.qty))
            .collect::<Vec<_>>(),
        vec![(sid("transfer"), dec!(0)), (sid("buy"), dec!(10))]
    );
}

/// Sure: test/models/holding_lot_test.rb: "a split restates the shortfall with the position"
#[test]
fn a_split_restates_the_shortfall_with_the_position() {
    let mut book = LotBook::new(CostBasisMethod::Average);
    book.apply(None, Some(dec!(-6)), None, None, None);
    book.split(ratio(2, 1));

    book.add_unknown(Some(dec!(12)), sid("transfer"), None);

    assert_eq!(
        book.open_qty(),
        dec!(0),
        "12 post-split units were already sold"
    );
}

/// Sure: test/models/holding_lot_test.rb: "a pro-rata rounding residual lands on the last open lot of the book"
#[test]
fn a_pro_rata_rounding_residual_lands_on_the_last_open_lot_of_the_book() {
    let mut book = LotBook::new(CostBasisMethod::Average);
    for id in ["a", "b", "c"] {
        book.apply(Some(dec!(10)), Some(dec!(1)), sid(id), None, None);
    }

    book.apply(None, Some(dec!(-1)), None, None, None);

    assert_eq!(
        qtys(&book),
        vec![two_thirds_up(), two_thirds_up(), two_thirds_last()]
    );
}

/// Sure: test/models/holding_lot_test.rb: "the opening lot does not absorb a residual above the bound"
#[test]
fn the_opening_lot_does_not_absorb_a_residual_above_the_bound() {
    let mut book = LotBook::new(CostBasisMethod::Average);
    book.add_unknown(Some(dec!(10)), None, None);
    book.apply(Some(dec!(10)), Some(dec!(2)), sid("buy"), None, None);

    book.settle_opening(dec!(12.000001), OPENING_RESIDUAL_BOUND);
    assert_eq!(qtys(&book), vec![dec!(10), dec!(2)], "above the bound");

    book.settle_opening(dec!(12.000000000001), OPENING_RESIDUAL_BOUND);
    assert_eq!(
        qtys(&book),
        vec![dec!(10.000000000001), dec!(2)],
        "at the bound"
    );
}

/// Sure: test/models/holding_lot_test.rb: "the residual target is read as a decimal, as the other book entries are"
///
/// Sure passes the target as a string and reads it with `to_d`. A Rust target is a `Decimal` by
/// type, so the test keeps the same value and assertion with the target given as a `Decimal`.
#[test]
fn the_residual_target_is_read_as_a_decimal_as_the_other_book_entries_are() {
    let mut book = LotBook::new(CostBasisMethod::Average);
    book.add_unknown(Some(dec!(12)), None, None);

    book.settle_opening(dec!(12.000000000001), OPENING_RESIDUAL_BOUND);
    assert_eq!(qtys(&book), vec![dec!(12.000000000001)]);
}

/// Sure: test/models/holding_lot_test.rb: "the residual never takes a lot to nothing"
#[test]
fn the_residual_never_takes_a_lot_to_nothing() {
    let mut book = LotBook::new(CostBasisMethod::Average);
    book.add_unknown(Some(dec!(0.0000000000001)), None, None);

    book.settle_opening(dec!(0), OPENING_RESIDUAL_BOUND);

    assert_eq!(qtys(&book), vec![dec!(0.0000000000001)]);
}

// --- Rust-only: row persistence (not Sure tests) -----------------------------------------------

fn derived_row(security: Uuid, entry: Uuid, qty: Decimal, unit_cost: Option<Decimal>) -> LotRow {
    LotRow {
        security_id: security,
        source_entry_id: Some(entry),
        origin_security_id: None,
        acquired_on: Some(days_ago(5)),
        qty,
        unit_cost,
        currency: "USD".into(),
        clamped: false,
    }
}

fn opening_row(security: Uuid, qty: Decimal, unit_cost: Option<Decimal>) -> LotRow {
    LotRow {
        security_id: security,
        source_entry_id: None,
        origin_security_id: Some(security),
        acquired_on: None,
        qty,
        unit_cost,
        currency: "USD".into(),
        clamped: false,
    }
}

async fn lot_qty(db: &kernel::db::Db, id: Uuid) -> Decimal {
    sqlx::query_scalar("SELECT qty FROM holding_lots WHERE id = $1")
        .bind(id)
        .fetch_one(db)
        .await
        .unwrap()
}

async fn lot_id_for_entry(db: &kernel::db::Db, entry: Uuid) -> Uuid {
    sqlx::query_scalar("SELECT id FROM holding_lots WHERE source_entry_id = $1")
        .bind(entry)
        .fetch_one(db)
        .await
        .unwrap()
}

async fn lot_id_of_security(db: &kernel::db::Db, account: Uuid, security: Uuid) -> Uuid {
    sqlx::query_scalar("SELECT id FROM holding_lots WHERE account_id = $1 AND security_id = $2")
        .bind(account)
        .bind(security)
        .fetch_one(db)
        .await
        .unwrap()
}

async fn lot_count(db: &kernel::db::Db, account: Uuid) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM holding_lots WHERE account_id = $1")
        .bind(account)
        .fetch_one(db)
        .await
        .unwrap()
}

/// Rust-only: a kept key keeps its row, its created_at and a manual cost set on it.
#[tokio::test]
async fn store_lots_keeps_the_row_of_a_kept_key_and_its_manual_cost() {
    let db = fixture_db().await;
    let account = create_account(&db, empty_family(), "Lots", "USD", 0).await;
    let security = create_security(&db, "STRA", "Store A", "XNAS").await;
    let entry = create_trade(&db, account, security, dec!(10), days_ago(5), dec!(12))
        .await
        .entry_id;

    let mut tx = db.begin().await.unwrap();
    holding_lots::store_lots(
        &mut tx,
        account,
        &[derived_row(security, entry, dec!(10), Some(dec!(12)))],
        None,
        true,
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let id = lot_id_for_entry(&db, entry).await;
    let created_before: NaiveDateTime =
        sqlx::query_scalar("SELECT created_at FROM holding_lots WHERE id = $1")
            .bind(id)
            .fetch_one(&*db)
            .await
            .unwrap();
    sqlx::query("UPDATE holding_lots SET manual_total_cost = 100 WHERE id = $1")
        .bind(id)
        .execute(&*db)
        .await
        .unwrap();

    let mut tx = db.begin().await.unwrap();
    holding_lots::store_lots(
        &mut tx,
        account,
        &[derived_row(security, entry, dec!(8), Some(dec!(15)))],
        None,
        true,
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    assert_eq!(
        lot_id_for_entry(&db, entry).await,
        id,
        "the key keeps its row"
    );
    assert_eq!(lot_qty(&db, id).await, dec!(8));
    let (created_after, manual): (NaiveDateTime, Option<Decimal>) =
        sqlx::query_as("SELECT created_at, manual_total_cost FROM holding_lots WHERE id = $1")
            .bind(id)
            .fetch_one(&*db)
            .await
            .unwrap();
    assert_eq!(created_after, created_before);
    assert_eq!(manual, Some(dec!(100)), "the user's cost is not restated");
}

/// Rust-only: rows not given are deleted; openings are left alone when `openings` is false.
#[tokio::test]
async fn store_lots_deletes_rows_not_given_and_keeps_openings_when_asked() {
    let db = fixture_db().await;
    let account = create_account(&db, empty_family(), "Lots", "USD", 0).await;
    let security = create_security(&db, "STRB", "Store B", "XNAS").await;
    let first = create_trade(&db, account, security, dec!(4), days_ago(5), dec!(12))
        .await
        .entry_id;
    let second = create_trade(&db, account, security, dec!(6), days_ago(4), dec!(13))
        .await
        .entry_id;

    let mut tx = db.begin().await.unwrap();
    holding_lots::store_lots(
        &mut tx,
        account,
        &[
            derived_row(security, first, dec!(4), Some(dec!(12))),
            derived_row(security, second, dec!(6), Some(dec!(13))),
            opening_row(security, dec!(2), None),
        ],
        None,
        true,
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let mut tx = db.begin().await.unwrap();
    holding_lots::store_lots(
        &mut tx,
        account,
        &[derived_row(security, second, dec!(6), Some(dec!(13)))],
        None,
        false,
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(
        lot_count(&db, account).await,
        2,
        "the first derived lot is gone, the opening kept"
    );

    let mut tx = db.begin().await.unwrap();
    holding_lots::store_lots(
        &mut tx,
        account,
        &[derived_row(security, second, dec!(6), Some(dec!(13)))],
        None,
        true,
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(
        lot_count(&db, account).await,
        1,
        "openings are replaced when asked"
    );
}

/// Rust-only: with `security_ids`, only those securities' rows are replaced or deleted.
#[tokio::test]
async fn store_lots_scoped_to_security_ids_leaves_other_securities_alone() {
    let db = fixture_db().await;
    let account = create_account(&db, empty_family(), "Lots", "USD", 0).await;
    let kept = create_security(&db, "STRC", "Store C", "XNAS").await;
    let scoped = create_security(&db, "STRD", "Store D", "XNAS").await;
    let kept_entry = create_trade(&db, account, kept, dec!(3), days_ago(5), dec!(12))
        .await
        .entry_id;
    let scoped_entry = create_trade(&db, account, scoped, dec!(3), days_ago(5), dec!(12))
        .await
        .entry_id;

    let mut tx = db.begin().await.unwrap();
    holding_lots::store_lots(
        &mut tx,
        account,
        &[
            derived_row(kept, kept_entry, dec!(3), Some(dec!(12))),
            derived_row(scoped, scoped_entry, dec!(3), Some(dec!(12))),
        ],
        None,
        true,
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let mut tx = db.begin().await.unwrap();
    holding_lots::store_lots(&mut tx, account, &[], Some(&[scoped]), true)
        .await
        .unwrap();
    tx.commit().await.unwrap();

    assert_eq!(lot_count(&db, account).await, 1);
    assert_eq!(
        lot_qty(&db, lot_id_for_entry(&db, kept_entry).await).await,
        dec!(3)
    );
}

/// Rust-only: a re-store moves updated_at only for a lot whose stored columns change.
#[tokio::test]
async fn store_lots_moves_updated_at_only_when_a_lot_changes() {
    let db = fixture_db().await;
    let account = create_account(&db, empty_family(), "Lots", "USD", 0).await;
    let security = create_security(&db, "STRE", "Store E", "XNAS").await;
    let entry = create_trade(&db, account, security, dec!(3), days_ago(5), dec!(12))
        .await
        .entry_id;
    let rows = [derived_row(security, entry, dec!(3), Some(dec!(12)))];
    let mut tx = db.begin().await.unwrap();
    holding_lots::store_lots(&mut tx, account, &rows, None, true)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let id = lot_id_for_entry(&db, entry).await;
    let stale: NaiveDateTime =
        NaiveDateTime::parse_from_str("2000-01-01 00:00:00", "%Y-%m-%d %H:%M:%S").unwrap();
    sqlx::query("UPDATE holding_lots SET updated_at = $2 WHERE id = $1")
        .bind(id)
        .bind(stale)
        .execute(&*db)
        .await
        .unwrap();

    let mut tx = db.begin().await.unwrap();
    holding_lots::store_lots(&mut tx, account, &rows, None, true)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let updated: NaiveDateTime =
        sqlx::query_scalar("SELECT updated_at FROM holding_lots WHERE id = $1")
            .bind(id)
            .fetch_one(&*db)
            .await
            .unwrap();
    assert_eq!(updated, stale, "nothing changed");

    let mut tx = db.begin().await.unwrap();
    holding_lots::store_lots(
        &mut tx,
        account,
        &[derived_row(security, entry, dec!(2), Some(dec!(12)))],
        None,
        true,
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let updated: NaiveDateTime =
        sqlx::query_scalar("SELECT updated_at FROM holding_lots WHERE id = $1")
            .bind(id)
            .fetch_one(&*db)
            .await
            .unwrap();
    assert!(updated > stale, "the quantity changed");
}

/// Rust-only: `in_partition` keeps the pairs whose lots add up to the latest holding's quantity.
#[tokio::test]
async fn in_partition_keeps_only_pairs_whose_lots_add_up_to_the_latest_holding() {
    let db = fixture_db().await;
    let account = create_account(&db, empty_family(), "Lots", "USD", 0).await;
    let agrees = create_security(&db, "PARA", "Part A", "XNAS").await;
    let drifts = create_security(&db, "PARB", "Part B", "XNAS").await;
    create_holding(
        &db,
        account,
        agrees,
        days_ago(3),
        dec!(3),
        dec!(30),
        dec!(90),
        "USD",
        None,
    )
    .await;
    create_holding(
        &db,
        account,
        agrees,
        days_ago(1),
        dec!(10),
        dec!(30),
        dec!(300),
        "USD",
        None,
    )
    .await;
    create_holding(
        &db,
        account,
        drifts,
        days_ago(1),
        dec!(6),
        dec!(30),
        dec!(180),
        "USD",
        None,
    )
    .await;

    let mut tx = db.begin().await.unwrap();
    holding_lots::store_lots(
        &mut tx,
        account,
        &[
            opening_row(agrees, dec!(10), None),
            opening_row(drifts, dec!(5), None),
        ],
        None,
        true,
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let readable = holding_lots::in_partition(&db, &[account], &[agrees, drifts])
        .await
        .unwrap();
    assert_eq!(readable.len(), 1);
    assert!(readable.contains(&(account, agrees)));
}

/// Rust-only: an opening lot moved onto a position with its own keeps its cost only when both agree.
#[tokio::test]
async fn move_lots_merges_an_opening_lot_keeping_its_cost_only_when_both_agree() {
    let db = fixture_db().await;
    let account = create_account(&db, empty_family(), "Lots", "USD", 0).await;
    let moved = create_security(&db, "MVA", "Move A", "XNAS").await;
    let agree = create_security(&db, "MVB", "Move B", "XNAS").await;
    let differ = create_security(&db, "MVC", "Move C", "XNAS").await;
    let second_moved = create_security(&db, "MVF", "Move F", "XNAS").await;
    let mut tx = db.begin().await.unwrap();
    holding_lots::store_lots(
        &mut tx,
        account,
        &[
            opening_row(moved, dec!(4), Some(dec!(25))),
            opening_row(agree, dec!(6), Some(dec!(25))),
            opening_row(second_moved, dec!(4), Some(dec!(25))),
            opening_row(differ, dec!(6), Some(dec!(30))),
        ],
        Some(&[moved, agree, second_moved, differ]),
        true,
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let source = lot_id_of_security(&db, account, moved).await;
    let second_source = lot_id_of_security(&db, account, second_moved).await;

    let mut tx = db.begin().await.unwrap();
    holding_lots::move_lots(&mut tx, &[], &[source], agree)
        .await
        .unwrap();
    holding_lots::move_lots(&mut tx, &[], &[second_source], differ)
        .await
        .unwrap();
    tx.commit().await.unwrap();

    let (qty, cost): (Decimal, Option<Decimal>) = sqlx::query_as(
        "SELECT qty, unit_cost FROM holding_lots WHERE account_id = $1 AND security_id = $2",
    )
    .bind(account)
    .bind(agree)
    .fetch_one(&*db)
    .await
    .unwrap();
    assert_eq!((qty, cost), (dec!(10), Some(dec!(25))));

    let (qty, cost): (Decimal, Option<Decimal>) = sqlx::query_as(
        "SELECT qty, unit_cost FROM holding_lots WHERE account_id = $1 AND security_id = $2",
    )
    .bind(account)
    .bind(differ)
    .fetch_one(&*db)
    .await
    .unwrap();
    assert_eq!((qty, cost), (dec!(10), None), "25 and 30 are not one cost");
}

/// Rust-only: an opening lot with no units is dropped when the target already holds the position.
#[tokio::test]
async fn move_lots_drops_an_opening_lot_with_no_units_when_the_target_exists() {
    let db = fixture_db().await;
    let account = create_account(&db, empty_family(), "Lots", "USD", 0).await;
    let old = create_security(&db, "MVD", "Move D", "XNAS").await;
    let new = create_security(&db, "MVE", "Move E", "XNAS").await;
    let mut tx = db.begin().await.unwrap();
    holding_lots::store_lots(
        &mut tx,
        account,
        &[
            opening_row(old, dec!(0), None),
            opening_row(new, dec!(5), Some(dec!(50))),
        ],
        Some(&[old, new]),
        true,
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let empty: Uuid = sqlx::query_scalar("SELECT id FROM holding_lots WHERE security_id = $1")
        .bind(old)
        .fetch_one(&*db)
        .await
        .unwrap();

    let mut tx = db.begin().await.unwrap();
    holding_lots::move_lots(&mut tx, &[], &[empty], new)
        .await
        .unwrap();
    tx.commit().await.unwrap();

    let (qty, cost): (Decimal, Option<Decimal>) = sqlx::query_as(
        "SELECT qty, unit_cost FROM holding_lots WHERE account_id = $1 AND security_id = $2",
    )
    .bind(account)
    .bind(new)
    .fetch_one(&*db)
    .await
    .unwrap();
    assert_eq!((qty, cost), (dec!(5), Some(dec!(50))));
    assert_eq!(lot_count(&db, account).await, 1, "the empty lot is gone");
}

/// Rust-only: a user-set total is stored when valid, and a negative one is refused.
#[tokio::test]
async fn set_manual_total_cost_stores_a_valid_total_and_refuses_a_negative_one() {
    let db = fixture_db().await;
    let account = create_account(&db, empty_family(), "Lots", "USD", 0).await;
    let security = create_security(&db, "MTCA", "Manual A", "XNAS").await;
    let entry = create_trade(&db, account, security, dec!(10), days_ago(5), dec!(12))
        .await
        .entry_id;
    let mut tx = db.begin().await.unwrap();
    holding_lots::store_lots(
        &mut tx,
        account,
        &[derived_row(security, entry, dec!(10), Some(dec!(12)))],
        None,
        true,
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let id = lot_id_for_entry(&db, entry).await;

    let mut tx = db.begin().await.unwrap();
    holding_lots::set_manual_total_cost(&mut tx, id, dec!(720))
        .await
        .unwrap()
        .unwrap();
    tx.commit().await.unwrap();
    let stored: Option<Decimal> =
        sqlx::query_scalar("SELECT manual_total_cost FROM holding_lots WHERE id = $1")
            .bind(id)
            .fetch_one(&*db)
            .await
            .unwrap();
    assert_eq!(stored, Some(dec!(720)));

    let mut tx = db.begin().await.unwrap();
    let refused = holding_lots::set_manual_total_cost(&mut tx, id, dec!(-1)).await;
    assert!(matches!(refused, Ok(Err(ManualCostError::Negative))));
}

/// Rust-only: the places a saved total is shown to, as the currency's or as many as it needs.
#[test]
fn manual_total_cost_precision_keeps_the_places_the_total_needs() {
    assert_eq!(manual_total_cost_precision(None, "USD"), Some(2));
    assert_eq!(manual_total_cost_precision(Some(dec!(1.5)), "USD"), Some(2));
    assert_eq!(
        manual_total_cost_precision(Some(dec!(1.2345)), "USD"),
        Some(4)
    );
    assert_eq!(
        manual_total_cost_precision(None, "XYZ"),
        None,
        "unknown currency"
    );
}

/// Rust-only: the per-unit limit applies when the trade's quantity is positive, and the total must be in range.
#[test]
fn check_manual_total_cost_bounds_the_total_and_the_unit_cost() {
    let limit = Decimal::from(1_000_000_000_000_000i64);
    assert_eq!(
        check_manual_total_cost(dec!(-1), Some(dec!(10))),
        Err(ManualCostError::Negative)
    );
    assert_eq!(
        check_manual_total_cost(limit, None),
        Err(ManualCostError::TotalTooLarge)
    );
    assert_eq!(
        check_manual_total_cost(Decimal::from(999_999_999_999_999i64), Some(dec!(0.5))),
        Err(ManualCostError::UnitCostTooLarge {
            limit: Decimal::from(500_000_000_000_000i64)
        })
    );
    assert_eq!(check_manual_total_cost(dec!(100), Some(dec!(-3))), Ok(()));
}
