//! Port of Sure's `test/models/transfer/pending_match_test.rb`.

// `TestDb` derefs to `Db`; sqlx's generic executors need the `Db` itself.
#![allow(clippy::explicit_auto_deref)]

mod common;

use common::*;
use feat_transfers::model;
use feat_transfers::pending_match::PendingMatch;
use kernel::db::Db;
use kernel::models::TransferStatus;
use rust_decimal::Decimal;
use uuid::Uuid;

struct Setup {
    pair: Pair,
    depository: Uuid,
    credit_card: Uuid,
    everything: Vec<Uuid>,
}

async fn setup(db: &Db) -> Setup {
    let depository = label("depository");
    let credit_card = label("credit_card");
    let outflow = leg(db, depository, Decimal::from(320), today(), "standard").await;
    let inflow = leg(
        db,
        credit_card,
        Decimal::from(-320),
        today() - chrono::Duration::days(1),
        "standard",
    )
    .await;
    let mut tx = db.begin().await.unwrap();
    let transfer = model::create(
        &mut tx,
        inflow,
        outflow,
        TransferStatus::Pending,
        Decimal::from(320),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    Setup {
        pair: Pair {
            transfer: transfer.id,
            inflow,
            outflow,
        },
        depository,
        credit_card,
        everything: vec![depository, credit_card],
    }
}

#[tokio::test]
async fn each_legs_counterpart_is_the_other_leg_and_its_account() {
    let db = fixture_db().await;
    let s = setup(&db).await;

    let from_outflow = PendingMatch::new(
        view(&db, s.pair.transfer).await,
        s.pair.outflow,
        &s.everything,
    )
    .unwrap();
    let from_inflow = PendingMatch::new(
        view(&db, s.pair.transfer).await,
        s.pair.inflow,
        &s.everything,
    )
    .unwrap();

    assert_eq!(
        from_outflow.counterpart_entry().unwrap().entryable_id,
        Some(s.pair.inflow)
    );
    assert_eq!(
        from_outflow.counterpart_account().unwrap().id,
        s.credit_card
    );
    assert_eq!(
        from_inflow.counterpart_entry().unwrap().entryable_id,
        Some(s.pair.outflow)
    );
    assert_eq!(from_inflow.counterpart_account().unwrap().id, s.depository);
    assert_eq!(from_outflow.transfer().transfer.id, s.pair.transfer);
}

#[tokio::test]
async fn the_counterpart_is_shown_and_the_transfer_linked_only_to_a_viewer_who_can_see_the_other_account()
 {
    let db = fixture_db().await;
    let s = setup(&db).await;

    let seen = PendingMatch::new(
        view(&db, s.pair.transfer).await,
        s.pair.outflow,
        &s.everything,
    )
    .unwrap();
    let hidden = PendingMatch::new(
        view(&db, s.pair.transfer).await,
        s.pair.outflow,
        &[s.depository],
    )
    .unwrap();

    assert!(seen.counterpart_visible());
    assert!(seen.links_to_transfer());
    assert!(!hidden.counterpart_visible());
    assert!(!hidden.links_to_transfer());
}

#[tokio::test]
async fn a_leg_that_is_already_a_transfer_row_gets_no_second_link_to_the_transfer() {
    let db = fixture_db().await;
    let s = setup(&db).await;
    set_kind(&db, s.pair.outflow, "funds_movement").await;

    let matched = PendingMatch::new(
        view(&db, s.pair.transfer).await,
        s.pair.outflow,
        &s.everything,
    )
    .unwrap();

    assert!(matched.counterpart_visible());
    assert!(!matched.links_to_transfer());
}
