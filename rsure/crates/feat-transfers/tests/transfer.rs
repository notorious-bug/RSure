//! Port of Sure's `test/models/transfer_test.rb`.
//!
//! Not ported: the two `confirm!` tests about recurring detection (`IdentifyRecurringTransactionsJob`,
//! WS-23).

// `TestDb` derefs to `Db`; sqlx's generic executors need the `Db` itself.
#![allow(clippy::explicit_auto_deref)]

mod common;

use chrono::NaiveDate;
use common::*;
use feat_transfers::creator::Creator;
use feat_transfers::model::{self, TransferError};
use kernel::db::Db;
use kernel::models::{Transfer, TransferStatus};
use rust_decimal::Decimal;
use uuid::Uuid;

/// The error key of Sure's first validation message (`errors.full_messages.first`).
fn first_error(error: &TransferError) -> (String, Option<i64>) {
    match error {
        TransferError::Invalid(errors) => errors.first().cloned().expect("an error key"),
        other => panic!("expected validation errors, got {other:?}"),
    }
}

fn is_taken(error: &TransferError) -> bool {
    matches!(error, TransferError::Taken)
}

/// Creates a transfer between two new legs (`Transfer.create!` with the given legs).
async fn try_transfer(
    db: &Db,
    outflow_account: Uuid,
    outflow_amount: i64,
    outflow_date: NaiveDate,
    inflow_account: Uuid,
    inflow_amount: i64,
    inflow_date: NaiveDate,
) -> Result<Transfer, TransferError> {
    let outflow = leg(
        db,
        outflow_account,
        Decimal::from(outflow_amount),
        outflow_date,
        "standard",
    )
    .await;
    let inflow = leg(
        db,
        inflow_account,
        Decimal::from(inflow_amount),
        inflow_date,
        "standard",
    )
    .await;
    let mut tx = db.begin().await?;
    let transfer = model::create(
        &mut tx,
        inflow,
        outflow,
        TransferStatus::Pending,
        Decimal::from(outflow_amount.abs()),
    )
    .await?;
    tx.commit().await?;
    Ok(transfer)
}

async fn idempotency_key_of(db: &Db, transaction_id: Uuid) -> Option<String> {
    sqlx::query_scalar("SELECT idempotency_key FROM entries WHERE entryable_id = $1")
        .bind(transaction_id)
        .fetch_one(db)
        .await
        .expect("entry found")
}

#[tokio::test]
async fn transfer_destroyed_if_either_transaction_is_destroyed() {
    let db = fixture_db().await;
    let before = (
        count(&*db, "transfers").await,
        count(&*db, "transactions").await,
        count(&*db, "entries").await,
    );

    destroy_entry_of(&*db, label("transfer_out")).await;

    assert_eq!(count(&*db, "transfers").await, before.0 - 1);
    assert_eq!(count(&*db, "transactions").await, before.1 - 1);
    assert_eq!(count(&*db, "entries").await, before.2 - 1);
}

#[tokio::test]
async fn deleting_one_leg_gives_the_other_leg_back_the_standard_kind() {
    let db = fixture_db().await;
    let pair = pending_transfer(&*db, label("depository"), label("credit_card")).await;
    confirm(&*db, pair.transfer).await.unwrap();
    assert_eq!(kind_of(&*db, pair.outflow).await, "cc_payment");
    let transfers_before = count(&*db, "transfers").await;

    destroy_entry_of(&*db, pair.inflow).await;

    assert_eq!(count(&*db, "transfers").await, transfers_before - 1);
    assert_eq!(kind_of(&*db, pair.outflow).await, "standard");
}

#[tokio::test]
async fn deleting_a_leg_of_a_pending_transfer_leaves_the_other_legs_kind_alone() {
    let db = fixture_db().await;
    let pair = pending_transfer(&*db, label("depository"), label("credit_card")).await;
    set_kind(&*db, pair.inflow, "one_time").await;

    destroy_entry_of(&*db, pair.outflow).await;

    assert_eq!(kind_of(&*db, pair.inflow).await, "one_time");
}

#[tokio::test]
async fn destroy_resets_the_transfer_kinds_of_a_confirmed_transfer_like_destroy() {
    let db = fixture_db().await;
    let pair = pending_transfer(&*db, label("depository"), label("credit_card")).await;
    confirm(&*db, pair.transfer).await.unwrap();

    destroy(&*db, pair.transfer).await.unwrap();

    assert_eq!(kind_of(&*db, pair.outflow).await, "standard");
    assert_eq!(kind_of(&*db, pair.inflow).await, "standard");
}

#[tokio::test]
async fn destroy_clears_the_idempotency_key_so_a_retried_request_can_create_a_new_transfer() {
    let db = fixture_db().await;
    let idempotency_key = Uuid::new_v4().to_string();
    let creator = Creator {
        idempotency_key: Some(idempotency_key.clone()),
        ..Creator::new(
            dylan_family(),
            label("depository"),
            label("credit_card"),
            today(),
            Decimal::from(100),
        )
    };

    let transfer = creator.create(&*db).await.unwrap();
    let outflow = transfer.outflow.as_ref().expect("outflow").transaction.id;
    let inflow = transfer.inflow.as_ref().expect("inflow").transaction.id;
    destroy(&*db, transfer.transfer.id).await.unwrap();

    assert_eq!(idempotency_key_of(&*db, outflow).await, None);
    assert_eq!(idempotency_key_of(&*db, inflow).await, None);

    // A retry of the original create request must not find a stale entry with this key.
    let before = count(&*db, "transfers").await;
    creator.create(&*db).await.unwrap();
    assert_eq!(count(&*db, "transfers").await, before + 1);
}

#[tokio::test]
async fn transfer_has_different_accounts_opposing_amounts_and_is_within_4_days_of_each_other() {
    let db = fixture_db().await;
    let before = count(&*db, "transfers").await;

    try_transfer(
        &*db,
        label("depository"),
        500,
        today() - chrono::Duration::days(1),
        label("credit_card"),
        -500,
        today(),
    )
    .await
    .unwrap();

    assert_eq!(count(&*db, "transfers").await, before + 1);
}

#[tokio::test]
async fn transfer_cannot_have_2_transactions_from_the_same_account() {
    let db = fixture_db().await;
    let before = count(&*db, "transfers").await;

    let error = try_transfer(
        &*db,
        label("depository"),
        500,
        today(),
        label("depository"),
        -500,
        today() - chrono::Duration::days(1),
    )
    .await
    .unwrap_err();

    assert_eq!(count(&*db, "transfers").await, before);
    assert_eq!(first_error(&error).0, "different_accounts");
}

#[tokio::test]
async fn transfer_transactions_must_have_opposite_amounts() {
    let db = fixture_db().await;
    let before = count(&*db, "transfers").await;

    let error = try_transfer(
        &*db,
        label("depository"),
        500,
        today(),
        label("credit_card"),
        -400,
        today(),
    )
    .await
    .unwrap_err();

    assert_eq!(count(&*db, "transfers").await, before);
    assert_eq!(first_error(&error).0, "opposite_amounts");
}

#[tokio::test]
async fn transfer_dates_must_be_within_4_days_of_each_other() {
    let db = fixture_db().await;
    let before = count(&*db, "transfers").await;

    let error = try_transfer(
        &*db,
        label("depository"),
        500,
        today(),
        label("credit_card"),
        -500,
        today() - chrono::Duration::days(5),
    )
    .await
    .unwrap_err();

    assert_eq!(count(&*db, "transfers").await, before);
    assert_eq!(first_error(&error), ("within_days".to_string(), Some(4)));
}

#[tokio::test]
async fn transfer_must_be_from_the_same_family() {
    let db = fixture_db().await;
    let family1_account = new_account(&*db, empty_family(), "Family 1 Account", "Depository").await;
    let family2_account = new_account(&*db, dylan_family(), "Family 2 Account", "Depository").await;

    let error = try_transfer(
        &*db,
        family1_account,
        500,
        today(),
        family2_account,
        -500,
        today(),
    )
    .await
    .unwrap_err();

    assert_eq!(first_error(&error).0, "same_family");
}

#[tokio::test]
async fn transaction_can_only_belong_to_one_transfer() {
    let db = fixture_db().await;
    let outflow = leg(
        &*db,
        label("depository"),
        Decimal::from(500),
        today(),
        "standard",
    )
    .await;
    let inflow1 = leg(
        &*db,
        label("credit_card"),
        Decimal::from(-500),
        today(),
        "standard",
    )
    .await;
    let inflow2 = leg(
        &*db,
        label("credit_card"),
        Decimal::from(-500),
        today(),
        "standard",
    )
    .await;

    let mut tx = db.begin().await.unwrap();
    model::create(
        &mut tx,
        inflow1,
        outflow,
        TransferStatus::Pending,
        Decimal::from(500),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let mut tx = db.begin().await.unwrap();
    let error = model::create(
        &mut tx,
        inflow2,
        outflow,
        TransferStatus::Pending,
        Decimal::from(500),
    )
    .await
    .unwrap_err();
    assert!(is_taken(&error), "{error:?}");
}

#[tokio::test]
async fn confirm_marks_both_legs_with_the_destination_accounts_transfer_kinds() {
    let db = fixture_db().await;
    let pair = pending_transfer(&*db, label("depository"), label("credit_card")).await;

    let transfer = confirm(&*db, pair.transfer).await.unwrap();

    assert_eq!(transfer.status, TransferStatus::Confirmed);
    assert_eq!(kind_of(&*db, pair.outflow).await, "cc_payment");
    assert_eq!(kind_of(&*db, pair.inflow).await, "funds_movement");
}

#[tokio::test]
async fn confirm_assigns_the_investment_contributions_category_to_an_uncategorized_outflow() {
    let db = fixture_db().await;
    let pair = pending_transfer(&*db, label("depository"), label("investment")).await;

    confirm(&*db, pair.transfer).await.unwrap();

    assert_eq!(kind_of(&*db, pair.outflow).await, "investment_contribution");
    let category = category_of(&*db, pair.outflow).await;
    let expected = investment_category(&*db).await;
    assert_eq!(category, Some(expected));
}

#[tokio::test]
async fn confirm_keeps_an_outflow_category_the_user_already_set() {
    let db = fixture_db().await;
    let pair = pending_transfer(&*db, label("depository"), label("investment")).await;
    set_category(&*db, pair.outflow, Some(label("income"))).await;

    confirm(&*db, pair.transfer).await.unwrap();

    assert_eq!(category_of(&*db, pair.outflow).await, Some(label("income")));
}

#[tokio::test]
async fn confirm_on_a_transfer_removed_in_the_meantime_fails_and_leaves_the_legs_alone() {
    let db = fixture_db().await;
    let pair = pending_transfer(&*db, label("depository"), label("loan")).await;
    destroy(&*db, pair.transfer).await.unwrap();

    let error = confirm(&*db, pair.transfer).await.unwrap_err();

    assert!(matches!(error, TransferError::NotFound), "{error:?}");
    assert_eq!(kind_of(&*db, pair.inflow).await, "standard");
    assert_eq!(kind_of(&*db, pair.outflow).await, "standard");
}

#[tokio::test]
async fn destroy_on_a_copy_loaded_before_a_confirm_resets_the_kinds_the_confirm_set() {
    let db = fixture_db().await;
    let pair = pending_transfer(&*db, label("depository"), label("credit_card")).await;
    // The unlink request loads both legs for its permission check.
    let _stale = view(&*db, pair.transfer).await;
    confirm(&*db, pair.transfer).await.unwrap();

    destroy(&*db, pair.transfer).await.unwrap();

    assert_eq!(kind_of(&*db, pair.inflow).await, "standard");
    assert_eq!(kind_of(&*db, pair.outflow).await, "standard");
}

#[tokio::test]
async fn reject_leaves_the_kind_of_a_pending_transfers_transactions_alone() {
    let db = fixture_db().await;
    let pair = pending_transfer(&*db, label("depository"), label("credit_card")).await;
    set_kind(&*db, pair.outflow, "one_time").await;

    reject(&*db, pair.transfer).await.unwrap();

    assert_eq!(kind_of(&*db, pair.outflow).await, "one_time");
    assert_eq!(kind_of(&*db, pair.inflow).await, "standard");
}

#[tokio::test]
async fn reject_keeps_a_transfer_kind_that_predates_a_pending_match() {
    let db = fixture_db().await;
    let pair = pending_transfer(&*db, label("depository"), label("credit_card")).await;
    set_kind(&*db, pair.outflow, "funds_movement").await;

    reject(&*db, pair.transfer).await.unwrap();

    assert_eq!(kind_of(&*db, pair.outflow).await, "funds_movement");
}

#[tokio::test]
async fn reject_resets_the_transfer_kinds_of_a_confirmed_transfer() {
    let db = fixture_db().await;
    let pair = pending_transfer(&*db, label("depository"), label("credit_card")).await;
    confirm(&*db, pair.transfer).await.unwrap();

    reject(&*db, pair.transfer).await.unwrap();

    assert_eq!(kind_of(&*db, pair.outflow).await, "standard");
    assert_eq!(kind_of(&*db, pair.inflow).await, "standard");
}

#[tokio::test]
async fn update_investment_contribution_turns_a_contribution_into_a_plain_transfer_and_back() {
    let db = fixture_db().await;
    let pair = pending_transfer(&*db, label("depository"), label("investment")).await;
    confirm(&*db, pair.transfer).await.unwrap();
    assert!(view(&*db, pair.transfer).await.investment_contribution());

    assert!(
        update_investment_contribution(&*db, pair.transfer, false)
            .await
            .unwrap()
    );

    assert_eq!(kind_of(&*db, pair.outflow).await, "funds_movement");
    assert_eq!(category_of(&*db, pair.outflow).await, None);
    assert!(locked(&*db, pair.outflow, "kind").await);
    let v = view(&*db, pair.transfer).await;
    assert!(!v.investment_contribution());
    assert!(!v.categorizable());

    assert!(
        update_investment_contribution(&*db, pair.transfer, true)
            .await
            .unwrap()
    );

    assert_eq!(kind_of(&*db, pair.outflow).await, "investment_contribution");
    assert_eq!(
        category_of(&*db, pair.outflow).await,
        Some(investment_category(&*db).await)
    );
    let v = view(&*db, pair.transfer).await;
    assert!(v.investment_contribution());
    assert!(v.categorizable());
}

#[tokio::test]
async fn update_investment_contribution_keeps_a_category_the_user_chose() {
    let db = fixture_db().await;
    let pair = pending_transfer(&*db, label("depository"), label("investment")).await;
    set_category(&*db, pair.outflow, Some(label("food_and_drink"))).await;
    confirm(&*db, pair.transfer).await.unwrap();

    update_investment_contribution(&*db, pair.transfer, false)
        .await
        .unwrap();

    assert_eq!(
        category_of(&*db, pair.outflow).await,
        Some(label("food_and_drink"))
    );
}

#[tokio::test]
async fn update_investment_contribution_leaves_transfers_that_cannot_be_a_contribution_alone() {
    let db = fixture_db().await;
    let payment = pending_transfer(&*db, label("depository"), label("credit_card")).await;
    confirm(&*db, payment.transfer).await.unwrap();
    let pending = pending_transfer(&*db, label("depository"), label("investment")).await;

    assert!(
        !update_investment_contribution(&*db, payment.transfer, false)
            .await
            .unwrap()
    );
    assert!(
        !update_investment_contribution(&*db, pending.transfer, false)
            .await
            .unwrap()
    );

    assert_eq!(kind_of(&*db, payment.outflow).await, "cc_payment");
    assert!(!locked(&*db, payment.outflow, "kind").await);
    assert_eq!(kind_of(&*db, pending.outflow).await, "standard");
}

#[tokio::test]
async fn kind_for_leg_keeps_a_plain_transfer_the_user_chose_over_a_contribution() {
    let db = fixture_db().await;
    let pair = pending_transfer(&*db, label("depository"), label("investment")).await;
    confirm(&*db, pair.transfer).await.unwrap();
    update_investment_contribution(&*db, pair.transfer, false)
        .await
        .unwrap();

    let v = view(&*db, pair.transfer).await;
    assert_eq!(v.kind_for_leg(pair.outflow).to_string(), "funds_movement");
    assert_eq!(v.kind_for_leg(pair.inflow).to_string(), "funds_movement");
}

#[tokio::test]
async fn reject_drops_the_contribution_choice_with_the_transfer() {
    let db = fixture_db().await;
    let pair = pending_transfer(&*db, label("depository"), label("investment")).await;
    confirm(&*db, pair.transfer).await.unwrap();
    update_investment_contribution(&*db, pair.transfer, false)
        .await
        .unwrap();

    reject(&*db, pair.transfer).await.unwrap();

    assert_eq!(kind_of(&*db, pair.outflow).await, "standard");
    assert!(!locked(&*db, pair.outflow, "kind").await);
}

#[tokio::test]
async fn kind_for_account_returns_investment_contribution_for_investment_accounts() {
    let db = fixture_db().await;
    let investment = view_account(&*db, label("investment")).await;
    assert_eq!(
        model::kind_for_account(&investment, None).to_string(),
        "investment_contribution"
    );
}

#[tokio::test]
async fn kind_for_account_returns_investment_contribution_for_crypto_accounts() {
    let db = fixture_db().await;
    let crypto = view_account(&*db, label("crypto")).await;
    assert_eq!(
        model::kind_for_account(&crypto, None).to_string(),
        "investment_contribution"
    );
}

#[tokio::test]
async fn kind_for_account_returns_loan_payment_for_loan_accounts() {
    let db = fixture_db().await;
    let loan = view_account(&*db, label("loan")).await;
    assert_eq!(
        model::kind_for_account(&loan, None).to_string(),
        "loan_payment"
    );
}

#[tokio::test]
async fn kind_for_account_returns_cc_payment_for_credit_card_accounts() {
    let db = fixture_db().await;
    let card = view_account(&*db, label("credit_card")).await;
    assert_eq!(
        model::kind_for_account(&card, None).to_string(),
        "cc_payment"
    );
}

#[tokio::test]
async fn kind_for_account_returns_funds_movement_for_depository_accounts() {
    let db = fixture_db().await;
    let depository = view_account(&*db, label("depository")).await;
    assert_eq!(
        model::kind_for_account(&depository, None).to_string(),
        "funds_movement"
    );
}

#[tokio::test]
async fn kind_for_account_returns_funds_movement_for_investment_to_investment_transfers() {
    let db = fixture_db().await;
    let crypto = view_account(&*db, label("crypto")).await;
    let investment = view_account(&*db, label("investment")).await;
    assert_eq!(
        model::kind_for_account(&crypto, Some(&investment)).to_string(),
        "funds_movement"
    );
    assert_eq!(
        model::kind_for_account(&investment, Some(&crypto)).to_string(),
        "funds_movement"
    );
}

#[tokio::test]
async fn kind_for_account_still_returns_investment_contribution_when_the_source_isnt_an_investment_account()
 {
    let db = fixture_db().await;
    let investment = view_account(&*db, label("investment")).await;
    let depository = view_account(&*db, label("depository")).await;
    assert_eq!(
        model::kind_for_account(&investment, Some(&depository)).to_string(),
        "investment_contribution"
    );
}

#[tokio::test]
async fn categorizable_is_true_for_loan_payment_transfers() {
    let db = fixture_db().await;
    let pair =
        transfer_with_kinds(&*db, "depository", "loan", "loan_payment", "loan_payment").await;
    assert!(view(&*db, pair.transfer).await.categorizable());
}

#[tokio::test]
async fn categorizable_is_true_for_investment_contribution_transfers() {
    let db = fixture_db().await;
    let pair = transfer_with_kinds(
        &*db,
        "depository",
        "investment",
        "investment_contribution",
        "investment_contribution",
    )
    .await;
    assert!(view(&*db, pair.transfer).await.categorizable());
}

#[tokio::test]
async fn categorizable_is_false_for_regular_funds_movement_transfers() {
    let db = fixture_db().await;
    let pair = transfer_with_kinds(
        &*db,
        "depository",
        "connected",
        "funds_movement",
        "funds_movement",
    )
    .await;
    assert!(!view(&*db, pair.transfer).await.categorizable());
}

#[tokio::test]
async fn categorizable_is_false_for_credit_card_payment_transfers() {
    let db = fixture_db().await;
    let pair = transfer_with_kinds(
        &*db,
        "depository",
        "credit_card",
        "cc_payment",
        "cc_payment",
    )
    .await;
    assert!(!view(&*db, pair.transfer).await.categorizable());
}

#[tokio::test]
async fn categorizable_bases_on_destination_account_even_if_the_outflows_kind_is_stale() {
    let db = fixture_db().await;
    // Account::ProviderImportAdapter can reassign an already-matched leg's kind on a later sync
    // without touching its Transfer. A stale "funds_movement" outflow must not change the answer.
    let pair = transfer_with_kinds(
        &*db,
        "depository",
        "investment",
        "investment_contribution",
        "investment_contribution",
    )
    .await;
    set_kind(&*db, pair.outflow, "funds_movement").await;

    assert!(view(&*db, pair.transfer).await.categorizable());
}

#[tokio::test]
async fn categorizable_is_false_without_a_destination_account() {
    let db = fixture_db().await;
    let mut transfer = view(&*db, label("one")).await;
    transfer.inflow = None;

    assert!(!transfer.categorizable());
}

#[tokio::test]
async fn categorizable_matches_how_transfer_creator_classifies_investment_to_investment_transfers()
{
    let db = fixture_db().await;
    let pair = transfer_with_kinds(
        &*db,
        "investment",
        "crypto",
        "funds_movement",
        "funds_movement",
    )
    .await;
    assert!(!view(&*db, pair.transfer).await.categorizable());
}

#[tokio::test]
async fn has_source_fee_returns_true_when_source_fee_present() {
    let db = fixture_db().await;
    let transfer = view(&*db, label("one")).await;
    let from = transfer.from_account().expect("from account").id;
    add_fee(&*db, label("one"), from, Decimal::from(5)).await;

    let transfer = view(&*db, label("one")).await;
    assert!(transfer.has_source_fee());
    assert!(transfer.has_fees());
}

#[tokio::test]
async fn has_destination_fee_returns_true_when_destination_fee_present() {
    let db = fixture_db().await;
    let transfer = view(&*db, label("one")).await;
    let to = transfer.to_account().expect("to account").id;
    add_fee(&*db, label("one"), to, Decimal::from(5)).await;

    let transfer = view(&*db, label("one")).await;
    assert!(transfer.has_destination_fee());
    assert!(transfer.has_fees());
}

#[tokio::test]
async fn has_fees_returns_false_when_no_fees() {
    let db = fixture_db().await;
    assert!(!view(&*db, label("one")).await.has_fees());
}

#[tokio::test]
async fn total_fee_sums_source_and_destination_fees() {
    let db = fixture_db().await;
    let transfer = view(&*db, label("one")).await;
    let from = transfer.from_account().expect("from account").id;
    let to = transfer.to_account().expect("to account").id;
    add_fee(&*db, label("one"), from, Decimal::from(3)).await;
    add_fee(&*db, label("one"), to, Decimal::from(2)).await;

    assert_eq!(view(&*db, label("one")).await.total_fee(), Decimal::from(5));
}

#[tokio::test]
async fn with_edit_lock_raises_removed_for_a_transfer_deleted_meanwhile() {
    let db = fixture_db().await;
    sqlx::query("DELETE FROM transfers WHERE id = $1")
        .bind(label("one"))
        .execute(&*db)
        .await
        .unwrap();

    match model::begin_edit(&*db, label("one")).await {
        Err(TransferError::NotFound) => {}
        Err(other) => panic!("expected NotFound, got {other:?}"),
        Ok(_) => panic!("an edit of a removed transfer must not start"),
    }
}

#[tokio::test]
async fn with_edit_lock_bounds_lock_waits_for_the_rest_of_its_transaction() {
    let db = fixture_db().await;
    let mut tx = model::begin_edit(&*db, label("one")).await.unwrap();

    let inside: String = sqlx::query_scalar("SHOW lock_timeout")
        .fetch_one(&mut *tx)
        .await
        .unwrap();

    assert_eq!(inside, model::EDIT_LOCK_TIMEOUT);
    commit(tx).await;
}

// ---- helpers local to this file ----

async fn investment_category(db: &Db) -> Uuid {
    let mut tx = db.begin().await.unwrap();
    let category = model::investment_contributions_category(&mut tx, dylan_family())
        .await
        .unwrap();
    tx.commit().await.unwrap();
    category.id
}

async fn view_account(db: &Db, id: Uuid) -> kernel::models::Account {
    sqlx::query_as("SELECT * FROM accounts WHERE id = $1")
        .bind(id)
        .fetch_one(db)
        .await
        .expect("account found")
}

/// A transfer whose legs carry the given kinds, built like Sure's `Transfer.create!`. Returns the
/// transfer id.
async fn transfer_with_kinds(
    db: &Db,
    from: &str,
    to: &str,
    outflow_kind: &str,
    inflow_kind: &str,
) -> Pair {
    let outflow = leg(db, label(from), Decimal::from(500), today(), outflow_kind).await;
    let inflow = leg(db, label(to), Decimal::from(-500), today(), inflow_kind).await;
    let mut tx = db.begin().await.unwrap();
    let transfer = model::create(
        &mut tx,
        inflow,
        outflow,
        TransferStatus::Pending,
        Decimal::from(500),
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

// ---------------------------------------------------------------------------------------------
// Principal-only loans: the link decides how the loan's balance replays a payment.

async fn principal_only(db: &Db, loan: Uuid) {
    sqlx::query(
        "UPDATE loans SET principal_only_transfers = TRUE \
          WHERE id = (SELECT accountable_id FROM accounts WHERE id = $1)",
    )
    .bind(loan)
    .execute(db)
    .await
    .expect("the loan opts in");
}

async fn pending_transfer_on(db: &Db, from: Uuid, to: Uuid, date: NaiveDate) -> common::Pair {
    let outflow = leg(db, from, Decimal::from(500), date, "standard").await;
    let inflow = leg(db, to, Decimal::from(-500), date, "standard").await;
    let mut tx = db.begin().await.expect("transaction begins");
    let transfer = model::create(
        &mut tx,
        inflow,
        outflow,
        TransferStatus::Pending,
        Decimal::from(500),
    )
    .await
    .expect("transfer created");
    tx.commit().await.expect("commit");
    common::Pair {
        transfer: transfer.id,
        inflow,
        outflow,
    }
}

async fn sync_count(db: &Db, account: Uuid) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM syncs WHERE syncable_id = $1")
        .bind(account)
        .fetch_one(db)
        .await
        .expect("sync count")
}

async fn latest_window_start(db: &Db, account: Uuid) -> Option<NaiveDate> {
    sqlx::query_scalar(
        "SELECT window_start_date FROM syncs WHERE syncable_id = $1 ORDER BY created_at DESC LIMIT 1",
    )
    .bind(account)
    .fetch_one(db)
    .await
    .expect("a sync")
}

/// Sure: test/models/transfer_test.rb: "removing a principal-only loan payment re-syncs the loan from the payment date"
#[tokio::test]
async fn removing_a_principal_only_loan_payment_re_syncs_the_loan_from_the_payment_date() {
    let db = fixture_db().await;
    let loan = label("loan");
    principal_only(&db, loan).await;
    let on = today() - chrono::Duration::days(5);
    let pair = pending_transfer_on(&db, label("depository"), loan, on).await;
    let before = sync_count(&db, loan).await;

    destroy(&db, pair.transfer).await.unwrap();

    assert_eq!(sync_count(&db, loan).await, before + 1);
    assert!(
        latest_window_start(&db, loan)
            .await
            .is_some_and(|start| start <= on)
    );
}

/// Sure: test/models/transfer_test.rb: "rejecting a principal-only loan payment re-syncs the loan"
#[tokio::test]
async fn rejecting_a_principal_only_loan_payment_re_syncs_the_loan() {
    let db = fixture_db().await;
    let loan = label("loan");
    principal_only(&db, loan).await;
    let on = today() - chrono::Duration::days(5);
    let pair = pending_transfer_on(&db, label("depository"), loan, on).await;
    let before = sync_count(&db, loan).await;

    reject(&db, pair.transfer).await.unwrap();

    assert_eq!(sync_count(&db, loan).await, before + 1);
}

/// Sure: test/models/transfer_test.rb: "removing a loan payment without principal-only transfers syncs neither account"
#[tokio::test]
async fn removing_a_loan_payment_without_principal_only_transfers_syncs_neither_account() {
    let db = fixture_db().await;
    let (loan, depository) = (label("loan"), label("depository"));
    let pair = pending_transfer(&db, depository, loan).await;
    let before = (
        sync_count(&db, loan).await,
        sync_count(&db, depository).await,
    );

    destroy(&db, pair.transfer).await.unwrap();

    assert_eq!(
        (
            sync_count(&db, loan).await,
            sync_count(&db, depository).await
        ),
        before
    );
}

/// Sure: test/models/transfer_test.rb: "removing a transfer between two non-loan accounts syncs neither account"
#[tokio::test]
async fn removing_a_transfer_between_two_non_loan_accounts_syncs_neither_account() {
    let db = fixture_db().await;
    let (depository, card) = (label("depository"), label("credit_card"));
    let pair = pending_transfer(&db, depository, card).await;
    let before = (
        sync_count(&db, depository).await,
        sync_count(&db, card).await,
    );

    destroy(&db, pair.transfer).await.unwrap();

    assert_eq!(
        (
            sync_count(&db, depository).await,
            sync_count(&db, card).await
        ),
        before
    );
}

/// Sure: test/models/transfer_test.rb: "deleting the loan leg of a principal-only loan payment does not sync the deleted entry"
#[tokio::test]
async fn deleting_the_loan_leg_of_a_principal_only_loan_payment_does_not_sync_the_deleted_entry() {
    let db = fixture_db().await;
    let loan = label("loan");
    principal_only(&db, loan).await;
    let pair = pending_transfer(&db, label("depository"), loan).await;
    let transfers = count(&db, "transfers").await;
    let before = sync_count(&db, loan).await;

    destroy_entry_of(&db, pair.inflow).await;

    assert_eq!(count(&db, "transfers").await, transfers - 1);
    assert_eq!(sync_count(&db, loan).await, before);
}
