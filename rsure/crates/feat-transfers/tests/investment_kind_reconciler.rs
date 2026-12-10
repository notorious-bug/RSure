//! Port of Sure's `test/models/transfer/investment_kind_reconciler_test.rb`.
//!
//! Not ported: "repairs a legacy pair imported without a kind hint", which builds the legs with
//! `Account::ProviderImportAdapter` (provider sync, out of scope).

// `TestDb` derefs to `Db`; sqlx's generic executors need the `Db` itself.
#![allow(clippy::explicit_auto_deref)]

mod common;

use std::collections::BTreeMap;

use chrono::{Duration, Utc};
use common::*;
use feat_transfers::model;
use feat_transfers::reconciler::InvestmentKindReconciler;
use kernel::db::Db;
use kernel::models::TransferStatus;
use rust_decimal::Decimal;
use uuid::Uuid;

/// Sure's `create_transfer` helper: a confirmed transfer with the given leg kinds.
async fn create_transfer(
    db: &Db,
    from: Uuid,
    to: Uuid,
    outflow_kind: &str,
    inflow_kind: &str,
) -> Pair {
    let outflow = leg(db, from, Decimal::from(100), today(), outflow_kind).await;
    let inflow = leg(db, to, Decimal::from(-100), today(), inflow_kind).await;
    let mut tx = db.begin().await.unwrap();
    let transfer = model::create(
        &mut tx,
        inflow,
        outflow,
        TransferStatus::Confirmed,
        Decimal::from(100),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    Pair {
        transfer: transfer.id,
        inflow,
        outflow,
    }
}

fn changed(entries: &[(&str, u64)]) -> BTreeMap<String, u64> {
    entries
        .iter()
        .map(|(key, count)| ((*key).to_string(), *count))
        .collect()
}

async fn investment_category(db: &Db) -> Uuid {
    let mut tx = db.begin().await.unwrap();
    let category = model::investment_contributions_category(&mut tx, dylan_family())
        .await
        .unwrap();
    tx.commit().await.unwrap();
    category.id
}

#[tokio::test]
async fn repairs_a_legacy_investment_to_investment_outflow_still_marked_as_a_contribution() {
    let db = fixture_db().await;
    let pair = create_transfer(
        &db,
        label("crypto"),
        label("investment"),
        "investment_contribution",
        "funds_movement",
    )
    .await;

    let result = InvestmentKindReconciler::new(false).run(&db).await.unwrap();

    assert_eq!(kind_of(&db, pair.outflow).await, "funds_movement");
    assert_eq!(kind_of(&db, pair.inflow).await, "funds_movement");
    assert_eq!(
        result.changed,
        changed(&[("investment_contribution->funds_movement", 1)])
    );
}

#[tokio::test]
async fn drops_the_investment_contributions_category_of_a_leg_it_makes_a_plain_transfer() {
    let db = fixture_db().await;
    let category = investment_category(&db).await;
    let pair = create_transfer(
        &db,
        label("crypto"),
        label("investment"),
        "investment_contribution",
        "funds_movement",
    )
    .await;
    set_category(&db, pair.outflow, Some(category)).await;
    let locked_pair = create_transfer(
        &db,
        label("crypto"),
        label("investment"),
        "investment_contribution",
        "funds_movement",
    )
    .await;
    set_category(&db, locked_pair.outflow, Some(category)).await;
    lock_attr(&db, locked_pair.outflow, "category_id").await;

    InvestmentKindReconciler::new(false).run(&db).await.unwrap();

    assert_eq!(category_of(&db, pair.outflow).await, None);
    assert_eq!(kind_of(&db, locked_pair.outflow).await, "funds_movement");
    assert_eq!(category_of(&db, locked_pair.outflow).await, Some(category));
}

#[tokio::test]
async fn repairs_a_matched_brokerage_inflow_an_earlier_sync_turned_back_into_a_contribution() {
    let db = fixture_db().await;
    let pair = create_transfer(
        &db,
        label("depository"),
        label("investment"),
        "investment_contribution",
        "investment_contribution",
    )
    .await;

    InvestmentKindReconciler::new(false).run(&db).await.unwrap();

    assert_eq!(kind_of(&db, pair.inflow).await, "funds_movement");
    assert_eq!(kind_of(&db, pair.outflow).await, "investment_contribution");
}

#[tokio::test]
async fn keeps_kinds_the_user_chose_excluded_entries_and_locked_kinds() {
    let db = fixture_db().await;
    let one_time = create_transfer(
        &db,
        label("crypto"),
        label("investment"),
        "one_time",
        "funds_movement",
    )
    .await;
    let excluded = create_transfer(
        &db,
        label("crypto"),
        label("investment"),
        "investment_contribution",
        "funds_movement",
    )
    .await;
    set_excluded(&db, excluded.outflow, true).await;
    let locked_pair = create_transfer(
        &db,
        label("crypto"),
        label("investment"),
        "investment_contribution",
        "funds_movement",
    )
    .await;
    lock_attr(&db, locked_pair.outflow, "kind").await;

    InvestmentKindReconciler::new(false).run(&db).await.unwrap();

    assert_eq!(kind_of(&db, one_time.outflow).await, "one_time");
    assert_eq!(
        kind_of(&db, excluded.outflow).await,
        "investment_contribution"
    );
    assert_eq!(
        kind_of(&db, locked_pair.outflow).await,
        "investment_contribution"
    );
}

#[tokio::test]
async fn leaves_transfers_into_other_account_types_alone() {
    let db = fixture_db().await;
    let loan = create_transfer(
        &db,
        label("depository"),
        label("loan"),
        "loan_payment",
        "loan_payment",
    )
    .await;

    let result = InvestmentKindReconciler::new(false).run(&db).await.unwrap();

    assert_eq!(kind_of(&db, loan.inflow).await, "loan_payment");
    assert_eq!(result.checked, 0);
}

#[tokio::test]
async fn is_idempotent_and_touches_the_entry_so_caches_expire() {
    let db = fixture_db().await;
    let pair = create_transfer(
        &db,
        label("crypto"),
        label("investment"),
        "investment_contribution",
        "funds_movement",
    )
    .await;
    set_entry_updated_at(
        &db,
        pair.outflow,
        Utc::now().naive_utc() - Duration::days(1),
    )
    .await;

    InvestmentKindReconciler::new(false).run(&db).await.unwrap();
    assert!(
        entry_updated_at(&db, pair.outflow).await > Utc::now().naive_utc() - Duration::minutes(1)
    );

    let second = InvestmentKindReconciler::new(false).run(&db).await.unwrap();
    assert!(second.changed.is_empty());
}

#[tokio::test]
async fn dry_run_reports_without_writing() {
    let db = fixture_db().await;
    let pair = create_transfer(
        &db,
        label("crypto"),
        label("investment"),
        "investment_contribution",
        "funds_movement",
    )
    .await;

    let result = InvestmentKindReconciler::new(true).run(&db).await.unwrap();

    assert_eq!(
        result.changed,
        changed(&[("investment_contribution->funds_movement", 1)])
    );
    assert_eq!(kind_of(&db, pair.outflow).await, "investment_contribution");
}
