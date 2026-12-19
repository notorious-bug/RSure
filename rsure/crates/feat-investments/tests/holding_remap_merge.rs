//! Port of the remap merge tests of test/models/holding_test.rb: how a merge writes the quantity,
//! price and cost basis of the surviving row, how a lock travels with it, and that a remap writes
//! only the columns it owns. The lock-ordering and rollback tests of Sure assert on Rails' SQL
//! log and on stubbed writes; row locks here are `FOR UPDATE` loads inside the caller's
//! transaction.

mod common;
mod holding_support;

use common::*;
use holding_support::*;
use kernel::db::Db;
use kernel::models::Holding as Row;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use uuid::Uuid;

/// `holding.update_columns(...)`: `set` is the SQL assignment list.
async fn update_columns(db: &Db, id: Uuid, set: &str) {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE holdings SET {set} WHERE id = $1"
    )))
    .bind(id)
    .execute(db)
    .await
    .unwrap();
}

async fn row(db: &Db, id: Uuid) -> Row {
    find(db, id).await.row
}

/// A priced security and an empty holding of it on `amzn`'s date: the merge target.
async fn target(
    s: &Setup,
    ticker: &str,
    qty: Decimal,
    price: Decimal,
    amount: Decimal,
) -> (Uuid, Uuid) {
    let security = create_priced_security(&s.db, ticker, &[(today(), dec!(100.00))]).await;
    let id = insert_holding(
        &s.db,
        &HoldingSpec::new(
            s.account,
            security,
            s.amzn.row.date,
            qty,
            price,
            amount,
            "USD",
        ),
    )
    .await;
    (security, id)
}

fn lock_columns(row: &Row) -> (Option<Decimal>, Option<Decimal>) {
    (row.cost_basis_locked_qty, row.cost_basis_locked_unit_cost)
}

/// "remap_security! merges a holding into a negative target without raising (collision)"
#[tokio::test]
async fn a_merge_into_a_negative_target_keeps_the_arithmetic() {
    let mut s = setup().await;
    let (security, id) = target(&s, "GOOGNEG", dec!(0), dec!(100.0), dec!(0.0)).await;
    update_columns(&s.db, id, "qty = -22, amount = -4000.0").await;
    let before = holdings_count_all(&s.db, s.account).await;

    s.amzn.remap_security(&s.db, security).await.unwrap();

    assert_eq!(before - 1, holdings_count_all(&s.db, s.account).await);
    let merged = row(&s.db, id).await;
    // -22 + the moved row's 15, and -4000 + its 3240: both still negative.
    assert_eq!(dec!(-7), merged.qty);
    assert_eq!(dec!(-760), merged.amount);
    assert!((merged.price - dec!(108.5714)).abs() < dec!(0.0001));
    assert!(merged.security_locked);
}

async fn holdings_count_all(db: &Db, account: Uuid) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM holdings WHERE account_id = $1")
        .bind(account)
        .fetch_one(db)
        .await
        .unwrap()
}

/// "remap_security! gives a merged row that nets to zero a zero price"
#[tokio::test]
async fn a_merge_that_nets_to_zero_gets_a_zero_price() {
    let mut s = setup().await;
    let (security, id) = target(&s, "GOOGZERO", dec!(0), dec!(100.0), dec!(0.0)).await;
    update_columns(
        &s.db,
        id,
        &format!("qty = -{}, amount = -{}", s.amzn.row.qty, s.amzn.row.amount),
    )
    .await;

    s.amzn.remap_security(&s.db, security).await.unwrap();

    let merged = row(&s.db, id).await;
    assert_eq!(
        (dec!(0), dec!(0), dec!(0)),
        (merged.qty, merged.amount, merged.price)
    );
}

/// "remap_security! keeps the target's price when a merge nets to opposite signs"
#[tokio::test]
async fn a_merge_that_nets_to_opposite_signs_keeps_the_target_s_price() {
    let mut s = setup().await;
    let security = create_priced_security(&s.db, "GOOGOPP", &[(today(), dec!(136.3636))]).await;
    let id = insert_holding(
        &s.db,
        &HoldingSpec::new(
            s.account,
            security,
            s.amzn.row.date,
            dec!(0),
            dec!(136.3636),
            dec!(0.0),
            "USD",
        ),
    )
    .await;
    update_columns(&s.db, id, "qty = -22, amount = -3000.0").await;

    s.amzn.remap_security(&s.db, security).await.unwrap();

    let merged = row(&s.db, id).await;
    // -22 + the moved row's 15, and -3000 + its 3240.
    assert_eq!(
        (dec!(-7), dec!(240), dec!(136.3636)),
        (merged.qty, merged.amount, merged.price)
    );
}

/// "remap_security! keeps the target's price when a merge nets to a positive qty and negative amount"
#[tokio::test]
async fn a_merge_that_nets_to_a_positive_qty_and_negative_amount_keeps_the_target_s_price() {
    let mut s = setup().await;
    let security = create_priced_security(&s.db, "GOOGOPQ", &[(today(), dec!(4.5))]).await;
    let id = insert_holding(
        &s.db,
        &HoldingSpec::new(
            s.account,
            security,
            s.amzn.row.date,
            dec!(22),
            dec!(4.5),
            dec!(99.0),
            "USD",
        ),
    )
    .await;
    update_columns(&s.db, s.amzn.row.id, "qty = -15, amount = -3240.0").await;

    s.amzn.remap_security(&s.db, security).await.unwrap();

    let merged = row(&s.db, id).await;
    assert_eq!(
        (dec!(7), dec!(-3141), dec!(4.5)),
        (merged.qty, merged.amount, merged.price)
    );
}

/// "remap_security! moves a negative-amount holding onto another security (no collision)"
#[tokio::test]
async fn a_negative_holding_moves_without_a_collision() {
    let s = setup().await;
    let a = create_priced_security(&s.db, "AAAX", &[(days_ago(1), dec!(50.00))]).await;
    let b = create_priced_security(&s.db, "BBX", &[(today(), dec!(144.90))]).await;
    insert_holding(
        &s.db,
        &HoldingSpec::new(
            s.account,
            a,
            days_ago(1),
            dec!(22),
            dec!(50.00),
            dec!(1100.0),
            "USD",
        ),
    )
    .await;
    let neg = insert_holding(
        &s.db,
        &HoldingSpec::new(
            s.account,
            b,
            today(),
            dec!(22),
            dec!(144.905),
            dec!(3187.91),
            "USD",
        ),
    )
    .await;
    update_columns(&s.db, neg, "qty = -22, amount = -3187.80").await;

    let mut neg = find(&s.db, neg).await;
    neg.remap_security(&s.db, a).await.unwrap();

    let moved = row(&s.db, neg.row.id).await;
    assert_eq!(a, moved.security_id);
    assert_eq!((dec!(-22), dec!(-3187.80)), (moved.qty, moved.amount));
    assert!(moved.security_locked);
    assert_eq!(Some(b), moved.provider_security_id);
}

/// "remap_security! keeps the held side's cost basis when merging a negative holding into a positive one"
#[tokio::test]
async fn a_negative_holding_adds_no_cost_to_a_merge() {
    let mut s = setup().await;
    let security = create_priced_security(&s.db, "GOOGCBN", &[(today(), dec!(100.0))]).await;
    let id = insert_holding(
        &s.db,
        &HoldingSpec::new(
            s.account,
            security,
            s.amzn.row.date,
            dec!(5),
            dec!(100.0),
            dec!(500.0),
            "USD",
        )
        .cost_basis(dec!(100.0), "calculated"),
    )
    .await;
    update_columns(
        &s.db,
        s.amzn.row.id,
        "qty = -2, amount = -432.0, cost_basis = 3000.0",
    )
    .await;

    s.amzn.remap_security(&s.db, security).await.unwrap();

    let merged = row(&s.db, id).await;
    assert_eq!((dec!(3), Some(dec!(100))), (merged.qty, merged.cost_basis));
}

/// "remap_security! takes the moved row's cost basis when merging a positive holding into a negative one"
#[tokio::test]
async fn a_positive_holding_takes_over_a_negative_target_s_cost_basis() {
    let mut s = setup().await;
    let (security, id) = target(&s, "GOOGCBP", dec!(0), dec!(216.0), dec!(0.0)).await;
    update_columns(&s.db, id, "qty = -2, amount = -432.0, cost_basis = 3000.0").await;
    update_columns(
        &s.db,
        s.amzn.row.id,
        "cost_basis = 216.0, cost_basis_source = 'calculated'",
    )
    .await;

    s.amzn.remap_security(&s.db, security).await.unwrap();

    let merged = row(&s.db, id).await;
    assert_eq!((dec!(13), Some(dec!(216))), (merged.qty, merged.cost_basis));
}

/// "remap_security! keeps the target's cost basis when a merge leaves no units held"
#[tokio::test]
async fn a_merge_that_leaves_no_units_held_keeps_the_target_s_cost_basis() {
    let mut s = setup().await;
    let (security, id) = target(&s, "GOOGCBZ", dec!(0), dec!(216.0), dec!(0.0)).await;
    update_columns(
        &s.db,
        id,
        "qty = -22, amount = -4752.0, cost_basis = 3000.0",
    )
    .await;
    update_columns(&s.db, s.amzn.row.id, "cost_basis = 216.0").await;

    s.amzn.remap_security(&s.db, security).await.unwrap();

    let merged = row(&s.db, id).await;
    assert_eq!(
        (dec!(-7), Some(dec!(3000))),
        (merged.qty, merged.cost_basis)
    );
}

/// "remap_security! merge onto a locked row blends the basis and keeps the lock"
#[tokio::test]
async fn a_merge_onto_a_locked_row_blends_the_basis_and_keeps_the_lock() {
    let mut s = setup().await;
    let (security, id) = target(&s, "GOOGLK1", dec!(5), dec!(100), dec!(500)).await;
    find(&s.db, id)
        .await
        .set_manual_cost_basis(&s.db, dec!(80))
        .await
        .unwrap();
    update_columns(
        &s.db,
        s.amzn.row.id,
        "cost_basis = 40, cost_basis_source = 'calculated'",
    )
    .await;

    s.amzn.remap_security(&s.db, security).await.unwrap();

    let merged = row(&s.db, id).await;
    assert_eq!(dec!(20), merged.qty, "precondition: the rows did not merge");
    assert_eq!(
        Some(dec!(50)),
        merged.cost_basis,
        "the weighted blend (80 x 5 + 40 x 15) / 20"
    );
    assert!(
        merged.cost_basis_locked,
        "the merge dropped the existing row's lock"
    );
    assert_eq!(Some("manual"), merged.cost_basis_source.as_deref());
}

/// "remap_security! merge from a locked moved row blends the basis and keeps the lock"
#[tokio::test]
async fn a_merge_from_a_locked_moved_row_blends_the_basis_and_keeps_the_lock() {
    let mut s = setup().await;
    let (security, id) = target(&s, "GOOGLK2", dec!(15), dec!(100), dec!(1500)).await;
    update_columns(
        &s.db,
        id,
        "cost_basis = 40, cost_basis_source = 'calculated'",
    )
    .await;
    update_columns(&s.db, s.amzn.row.id, "qty = 5, amount = 5 * price").await;
    s.amzn = find(&s.db, s.amzn.row.id).await;
    s.amzn.set_manual_cost_basis(&s.db, dec!(80)).await.unwrap();
    let locked_at = s.amzn.row.cost_basis_locked_at;

    s.amzn.remap_security(&s.db, security).await.unwrap();

    let merged = row(&s.db, id).await;
    assert_eq!(dec!(20), merged.qty, "precondition: the rows did not merge");
    assert_eq!(Some(dec!(50)), merged.cost_basis);
    assert!(
        merged.cost_basis_locked,
        "the moved row's lock was lost in the merge"
    );
    assert_eq!(Some("manual"), merged.cost_basis_source.as_deref());
    assert_eq!(
        (Some(dec!(5)), Some(dec!(80)), locked_at),
        (
            merged.cost_basis_locked_qty,
            merged.cost_basis_locked_unit_cost,
            merged.cost_basis_locked_at
        ),
        "the survivor states the moved lock's units and figure"
    );
}

/// "remap_security! merge of two locked rows blends both figures and stays locked"
#[tokio::test]
async fn a_merge_of_two_locked_rows_blends_both_figures_and_stays_locked() {
    let mut s = setup().await;
    let (security, id) = target(&s, "GOOGLK3", dec!(5), dec!(100), dec!(500)).await;
    find(&s.db, id)
        .await
        .set_manual_cost_basis(&s.db, dec!(80))
        .await
        .unwrap();
    s.amzn.set_manual_cost_basis(&s.db, dec!(40)).await.unwrap();
    let moved_at = s.amzn.row.cost_basis_locked_at.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;

    s.amzn.remap_security(&s.db, security).await.unwrap();

    let merged = row(&s.db, id).await;
    assert_eq!(Some(dec!(50)), merged.cost_basis);
    assert!(merged.cost_basis_locked);
    assert_eq!(Some("manual"), merged.cost_basis_source.as_deref());
    assert_eq!(
        (Some(dec!(20)), Some(dec!(50))),
        lock_columns(&merged),
        "5 @ 80 and 15 @ 40 as one lock"
    );
    assert!(
        merged.cost_basis_locked_at.unwrap() > moved_at,
        "the new lock is timed at the merge"
    );
}

/// "remap_security! merge of a carried row into an unlocked target stays unlocked with the target's source"
#[tokio::test]
async fn a_carried_row_merged_into_an_unlocked_target_stays_unlocked() {
    let mut s = setup().await;
    let (security, id) = target(&s, "GOOGLK9", dec!(15), dec!(100), dec!(1500)).await;
    update_columns(
        &s.db,
        id,
        "cost_basis = 40, cost_basis_source = 'calculated'",
    )
    .await;
    update_columns(
        &s.db,
        s.amzn.row.id,
        "qty = 5, amount = 5 * price, cost_basis = 80, cost_basis_source = 'manual', \
         cost_basis_locked = true, cost_basis_carried = true, cost_basis_locked_qty = 5, \
         cost_basis_locked_unit_cost = 80, cost_basis_locked_at = now() - interval '1 day'",
    )
    .await;
    s.amzn = find(&s.db, s.amzn.row.id).await;

    s.amzn.remap_security(&s.db, security).await.unwrap();

    let merged = row(&s.db, id).await;
    assert_eq!(Some(dec!(50)), merged.cost_basis);
    assert_eq!(
        (false, false, Some("calculated")),
        (
            merged.cost_basis_locked,
            merged.cost_basis_carried,
            merged.cost_basis_source.as_deref()
        ),
        "a carried copy became the user's own lock"
    );
    assert_eq!(
        (None, None, None),
        (
            merged.cost_basis_locked_qty,
            merged.cost_basis_locked_unit_cost,
            merged.cost_basis_locked_at
        )
    );
}

/// "remap_security! merge into a carried target drops the carried lock"
#[tokio::test]
async fn a_merge_into_a_carried_target_drops_the_carried_lock() {
    let mut s = setup().await;
    let (security, id) = target(&s, "GOOGLK11", dec!(5), dec!(100), dec!(500)).await;
    update_columns(
        &s.db,
        id,
        "cost_basis = 80, cost_basis_source = 'manual', cost_basis_locked = true, \
         cost_basis_carried = true, cost_basis_locked_qty = 5, cost_basis_locked_unit_cost = 80, \
         cost_basis_locked_at = now() - interval '1 day'",
    )
    .await;
    update_columns(
        &s.db,
        s.amzn.row.id,
        "cost_basis = 40, cost_basis_source = 'calculated'",
    )
    .await;

    s.amzn.remap_security(&s.db, security).await.unwrap();

    let merged = row(&s.db, id).await;
    assert_eq!(Some(dec!(50)), merged.cost_basis);
    assert_eq!(
        (false, false),
        (merged.cost_basis_locked, merged.cost_basis_carried)
    );
    assert_eq!(
        (None, None, None),
        (
            merged.cost_basis_locked_qty,
            merged.cost_basis_locked_unit_cost,
            merged.cost_basis_locked_at
        )
    );
}

/// "remap_security! merge of a carried row with a locked target keeps only the target's lock"
#[tokio::test]
async fn a_carried_row_merged_with_a_locked_target_keeps_only_the_target_s_lock() {
    let mut s = setup().await;
    let (security, id) = target(&s, "GOOGLK10", dec!(5), dec!(100), dec!(500)).await;
    find(&s.db, id)
        .await
        .set_manual_cost_basis(&s.db, dec!(80))
        .await
        .unwrap();
    update_columns(
        &s.db,
        s.amzn.row.id,
        "cost_basis = 40, cost_basis_source = 'manual', cost_basis_locked = true, \
         cost_basis_carried = true, cost_basis_locked_qty = 15, cost_basis_locked_unit_cost = 40, \
         cost_basis_locked_at = now() + interval '1 minute'",
    )
    .await;
    s.amzn = find(&s.db, s.amzn.row.id).await;

    s.amzn.remap_security(&s.db, security).await.unwrap();

    let merged = row(&s.db, id).await;
    assert_eq!(Some(dec!(50)), merged.cost_basis);
    assert_eq!(
        (true, false, Some("manual")),
        (
            merged.cost_basis_locked,
            merged.cost_basis_carried,
            merged.cost_basis_source.as_deref()
        )
    );
    assert_eq!(
        (Some(dec!(5)), Some(dec!(80))),
        lock_columns(&merged),
        "the carried copy was read as a lock"
    );
    assert!(
        merged.cost_basis_locked_at.unwrap()
            < chrono::Utc::now().naive_utc() + chrono::Duration::seconds(1)
    );
}

/// "remap_security! merge with neither side locked stays unlocked"
#[tokio::test]
async fn a_merge_with_neither_side_locked_stays_unlocked() {
    let mut s = setup().await;
    let (security, id) = target(&s, "GOOGLK4", dec!(5), dec!(100), dec!(500)).await;
    update_columns(
        &s.db,
        id,
        "cost_basis = 100, cost_basis_source = 'calculated'",
    )
    .await;
    update_columns(
        &s.db,
        s.amzn.row.id,
        "qty = 10, amount = 10 * price, cost_basis = 40, cost_basis_source = 'calculated'",
    )
    .await;

    s.amzn.remap_security(&s.db, security).await.unwrap();

    let merged = row(&s.db, id).await;
    assert_eq!(
        Some(dec!(60)),
        merged.cost_basis,
        "(100 x 5 + 40 x 10) / 15"
    );
    assert!(!merged.cost_basis_locked);
    assert_eq!(Some("calculated"), merged.cost_basis_source.as_deref());
}

/// "remap_security! merge with an unknown moved side leaves the basis unknown and unlocked"
#[tokio::test]
async fn a_merge_with_an_unknown_moved_side_leaves_the_basis_unknown_and_unlocked() {
    let mut s = setup().await;
    let (security, id) = target(&s, "GOOGLK5", dec!(5), dec!(100), dec!(500)).await;
    find(&s.db, id)
        .await
        .set_manual_cost_basis(&s.db, dec!(80))
        .await
        .unwrap();
    update_columns(
        &s.db,
        s.amzn.row.id,
        "qty = 10, amount = 10 * price, cost_basis = NULL, cost_basis_source = NULL",
    )
    .await;

    s.amzn.remap_security(&s.db, security).await.unwrap();

    let merged = row(&s.db, id).await;
    assert_eq!(dec!(15), merged.qty, "precondition: the rows did not merge");
    assert_eq!(None, merged.cost_basis);
    assert!(!merged.cost_basis_locked);
    assert_eq!(None, merged.cost_basis_source);
}

/// "remap_security! merge of an unknown existing row with a locked moved row leaves the basis unknown and unlocked"
#[tokio::test]
async fn a_merge_of_an_unknown_target_with_a_locked_moved_row_leaves_the_basis_unknown() {
    let mut s = setup().await;
    let (security, id) = target(&s, "GOOGLK6", dec!(5), dec!(100), dec!(500)).await;
    update_columns(&s.db, s.amzn.row.id, "qty = 10, amount = 10 * price").await;
    s.amzn = find(&s.db, s.amzn.row.id).await;
    s.amzn.set_manual_cost_basis(&s.db, dec!(40)).await.unwrap();

    s.amzn.remap_security(&s.db, security).await.unwrap();

    let merged = row(&s.db, id).await;
    assert_eq!(None, merged.cost_basis);
    assert!(!merged.cost_basis_locked);
}

/// "remap_security! merge of a locked row into a negative one keeps its figure and its lock"
#[tokio::test]
async fn a_locked_row_merged_into_a_negative_one_keeps_its_figure_and_its_lock() {
    let mut s = setup().await;
    let (security, id) = target(&s, "GOOGLK7", dec!(0), dec!(216.0), dec!(0.0)).await;
    update_columns(&s.db, id, "qty = -2, amount = -432.0").await;
    s.amzn.set_manual_cost_basis(&s.db, dec!(80)).await.unwrap();

    s.amzn.remap_security(&s.db, security).await.unwrap();

    let merged = row(&s.db, id).await;
    assert_eq!((dec!(13), Some(dec!(80))), (merged.qty, merged.cost_basis));
    assert!(
        merged.cost_basis_locked,
        "the moved row's lock was lost in the merge"
    );
    assert_eq!(Some("manual"), merged.cost_basis_source.as_deref());
}

/// "remap_security! merge with an unlocked zero basis on one side leaves the basis unknown"
#[tokio::test]
async fn a_merge_with_an_unlocked_zero_basis_leaves_the_basis_unknown() {
    let mut s = setup().await;
    let (security, id) = target(&s, "GOOGLK9", dec!(5), dec!(100), dec!(500)).await;
    update_columns(
        &s.db,
        id,
        "cost_basis = 100, cost_basis_source = 'calculated'",
    )
    .await;
    update_columns(
        &s.db,
        s.amzn.row.id,
        "qty = 10, amount = 10 * price, cost_basis = 0, cost_basis_source = 'provider'",
    )
    .await;

    s.amzn.remap_security(&s.db, security).await.unwrap();

    let merged = row(&s.db, id).await;
    assert_eq!(
        None, merged.cost_basis,
        "the unknown 10 units were costed at 0"
    );
    assert!(!merged.cost_basis_locked);
}

/// "remap_security! merge into a locked negative row takes the moved row's figure, unlocked"
#[tokio::test]
async fn a_merge_into_a_locked_negative_row_takes_the_moved_row_s_figure_unlocked() {
    let mut s = setup().await;
    let (security, id) = target(&s, "GOOGLKA", dec!(0), dec!(216.0), dec!(0.0)).await;
    update_columns(&s.db, id, "qty = -2, amount = -432.0, cost_basis = 3000.0, cost_basis_source = 'manual', cost_basis_locked = true").await;
    update_columns(
        &s.db,
        s.amzn.row.id,
        "cost_basis = 216.0, cost_basis_source = 'calculated'",
    )
    .await;

    s.amzn.remap_security(&s.db, security).await.unwrap();

    let merged = row(&s.db, id).await;
    assert_eq!(Some(dec!(216)), merged.cost_basis);
    assert!(!merged.cost_basis_locked);
    assert_eq!(Some("calculated"), merged.cost_basis_source.as_deref());
}

/// "a remap without a collision keeps the moved row's lock"
#[tokio::test]
async fn a_remap_without_a_collision_keeps_the_moved_row_s_lock() {
    let mut s = setup().await;
    let security = create_priced_security(&s.db, "GOOGLK8", &[(today(), dec!(100.00))]).await;
    s.amzn.set_manual_cost_basis(&s.db, dec!(80)).await.unwrap();

    s.amzn.remap_security(&s.db, security).await.unwrap();

    assert_eq!(security, s.amzn.row.security_id);
    assert_eq!(Some(dec!(80)), s.amzn.row.cost_basis);
    assert!(s.amzn.row.cost_basis_locked);
}

/// "reset_security_to_provider! moves a negative-qty holding back without raising"
#[tokio::test]
async fn a_negative_qty_holding_resets_without_raising() {
    let mut s = setup().await;
    let old_security = s.amzn.row.security_id;
    let security = create_priced_security(&s.db, "GOOGRST", &[(today(), dec!(100.0))]).await;
    s.amzn.remap_security(&s.db, security).await.unwrap();
    assert_eq!(security, s.amzn.row.security_id);
    update_columns(&s.db, s.amzn.row.id, "qty = -22, amount = -3187.80").await;

    s.amzn.reset_security_to_provider(&s.db).await.unwrap();

    assert_eq!(old_security, s.amzn.row.security_id);
    assert!(!s.amzn.row.security_locked);
    assert_eq!(None, s.amzn.row.provider_security_id);
}

async fn age_holdings(db: &Db, account: Uuid) {
    sqlx::query("UPDATE holdings SET updated_at = now() - interval '2 days' WHERE account_id = $1")
        .bind(account)
        .execute(db)
        .await
        .unwrap();
}

async fn holdings_of(db: &Db, account: Uuid, security: Uuid) -> Vec<Row> {
    sqlx::query_as("SELECT * FROM holdings WHERE account_id = $1 AND security_id = $2")
        .bind(account)
        .bind(security)
        .fetch_all(db)
        .await
        .unwrap()
}

/// "remap_security! bumps updated_at on a moved holding"
#[tokio::test]
async fn a_remap_bumps_updated_at_on_the_moved_holdings() {
    let mut s = setup().await;
    let security = create_priced_security(&s.db, "GOOGTS", &[(today(), dec!(100.0))]).await;
    age_holdings(&s.db, s.account).await;
    let before = row(&s.db, s.amzn.row.id).await.updated_at;

    s.amzn.remap_security(&s.db, security).await.unwrap();

    let moved = holdings_of(&s.db, s.account, security).await;
    assert_eq!(2, moved.len());
    assert!(moved.iter().all(|h| h.updated_at > before));
}

/// "remap_security! bumps updated_at on the row it merges into"
#[tokio::test]
async fn a_remap_bumps_updated_at_on_the_row_it_merges_into() {
    let mut s = setup().await;
    let (security, target_id) = target(&s, "GOOGTM", dec!(1), dec!(100.0), dec!(100.0)).await;
    age_holdings(&s.db, s.account).await;
    let before = row(&s.db, target_id).await.updated_at;

    s.amzn.remap_security(&s.db, security).await.unwrap();

    assert!(row(&s.db, target_id).await.updated_at > before);
}

/// "reset_security_to_provider! bumps updated_at on the holdings it moves back"
#[tokio::test]
async fn a_reset_bumps_updated_at_on_the_holdings_it_moves_back() {
    let mut s = setup().await;
    let old_security = s.amzn.row.security_id;
    let security = create_priced_security(&s.db, "GOOGTR", &[(today(), dec!(100.0))]).await;
    s.amzn.remap_security(&s.db, security).await.unwrap();
    age_holdings(&s.db, s.account).await;
    let before = row(&s.db, s.amzn.row.id).await.updated_at;

    s.amzn.reset_security_to_provider(&s.db).await.unwrap();

    let reset = holdings_of(&s.db, s.account, old_security).await;
    assert_eq!(2, reset.len());
    assert!(reset.iter().all(|h| h.updated_at > before));
}
