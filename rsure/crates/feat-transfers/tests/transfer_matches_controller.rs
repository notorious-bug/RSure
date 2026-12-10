//! Port of Sure's `test/controllers/transfer_matches_controller_test.rb`.
//!
//! Skipped:
//! - "new only offers candidates from accounts the user can write to" and "destroy is refused on an
//!   account the user may only read": account shares and `writable_by` are out of scope (single user).
//! - "matching an outflow to a new inflow on a pledged account resolves the pledge" and "matching an
//!   inflow to a new outflow leaves the inflow account's pledge open": GoalPledge is out of scope.
//!
//! Partly ported: the logo assertions of "new shows account logos ..." and "new shows the transaction
//! being matched with its account logo" wait for Brand Fetch logos, which the Rust crates do not have
//! yet; the rest of those tests runs.

mod common_d;

use axum::http::{Method, StatusCode};
use chrono::Duration;
use common_d::*;
use kernel::test_support::capture_sql;
use rust_decimal::Decimal;

fn new_path(entry: Uuid) -> String {
    format!("/transactions/{entry}/transfer_match/new")
}

fn match_path(entry: Uuid) -> String {
    format!("/transactions/{entry}/transfer_match")
}

/// `transactions/_transfer_match` for a pending auto match, as a transaction row shows it.
#[tokio::test]
async fn transfer_match_partial_snapshot() {
    let app = SignedIn::admin().await;
    let db = &app.db;
    let outflow = standard(db, label("depository"), 500, today()).await;
    let inflow = standard(db, label("credit_card"), -500, today()).await;
    let transfer = pending_transfer(
        db,
        inflow.transaction,
        outflow.transaction,
        Decimal::from(500),
    )
    .await;
    assert_eq!(transfer_status(db, transfer).await, "pending");

    let partial = feat_transfers::transfer_match_partial::TransactionTransferMatch {
        transaction_id: outflow.transaction,
    };
    let html = partial
        .render(db, dylan_family())
        .await
        .expect("partial renders");

    insta::assert_snapshot!(redact_volatile(&html.0));
}

#[tokio::test]
async fn new_preloads_account_logo_dependencies_for_every_select_option() {
    let app = SignedIn::admin().await;
    let db = &app.db;
    let outflow = create_transaction(
        db,
        label("depository"),
        Decimal::new(12345, 2),
        today(),
        "Transaction",
        "standard",
    )
    .await;
    let (response, few) = capture_sql(app.get(&new_path(outflow.entry))).await;
    assert_eq!(status(&response), StatusCode::OK);

    for i in 0..3 {
        let account = new_account(db, &format!("Logo account {i}")).await;
        standard(db, account, -123, today()).await;
    }
    let (response, more) = capture_sql(app.get(&new_path(outflow.entry))).await;

    // Batched loads keep the query count flat as options are added; a lookup per account would not.
    assert_eq!(status(&response), StatusCode::OK);
    assert_eq!(few.len(), more.len());
}

#[tokio::test]
async fn new_preselects_an_unrejected_candidate_over_a_closer_rejected_one() {
    let app = SignedIn::admin().await;
    let db = &app.db;
    let outflow = create_transaction(
        db,
        label("depository"),
        Decimal::new(12345, 2),
        today(),
        "Transaction",
        "standard",
    )
    .await;
    let rejected = create_transaction(
        db,
        label("investment"),
        Decimal::new(-12345, 2),
        today(),
        "Rejected inflow",
        "standard",
    )
    .await;
    let open = create_transaction(
        db,
        label("credit_card"),
        Decimal::new(-12345, 2),
        today() - Duration::days(1),
        "Open inflow",
        "standard",
    )
    .await;
    reject_pair(db, rejected.transaction, outflow.transaction).await;

    let html = body(app.get(&new_path(outflow.entry)).await).await;

    assert_eq!(
        count_in(
            &html,
            &format!("[role=option][data-value='{}']", rejected.entry)
        ),
        1
    );
    assert_eq!(
        attr_in(
            &html,
            "input[type=hidden][name='transfer_match[matched_entry_id]']",
            "value"
        ),
        Some(open.entry.to_string())
    );
}

#[tokio::test]
async fn new_shows_account_logos_and_preselects_the_closest_candidate_and_first_account() {
    let app = SignedIn::admin().await;
    let db = &app.db;
    let outflow = standard(db, label("depository"), 100, today()).await;
    let inflow = standard(db, label("investment"), -100, today()).await;

    let html = body(app.get(&new_path(outflow.entry)).await).await;

    assert_eq!(
        attr_in(
            &html,
            "input[type=hidden][name='transfer_match[matched_entry_id]']",
            "value"
        ),
        Some(inflow.entry.to_string())
    );
    let target = attr_in(
        &html,
        "input[type=hidden][name='transfer_match[target_account_id]']",
        "value",
    );
    assert!(target.is_some_and(|value| !value.is_empty()));
}

#[tokio::test]
async fn new_shows_the_transaction_being_matched_with_its_account_logo() {
    let app = SignedIn::admin().await;
    let db = &app.db;
    let inflow = standard(db, label("credit_card"), -100, today()).await;

    let html = body(app.get(&new_path(inflow.entry)).await).await;

    assert!(count_in(&html, "button[disabled][data-select-target=button]") >= 1);
    assert_eq!(
        count_in(&html, "select[name='transfer_match[entry_id]']"),
        0
    );
}

#[tokio::test]
async fn matches_existing_transaction_and_creates_transfer() {
    let app = SignedIn::admin().await;
    let db = &app.db;
    let inflow = standard(db, label("depository"), 100, today()).await;
    let outflow = standard(db, label("investment"), -100, today()).await;
    let transfers = count(db, "transfers").await;

    let response = app
        .send(
            Method::POST,
            &match_path(inflow.entry),
            &form(&[
                ("transfer_match[method]", "existing"),
                (
                    "transfer_match[matched_entry_id]",
                    &outflow.entry.to_string(),
                ),
            ]),
        )
        .await;

    assert_eq!(count(db, "transfers").await, transfers + 1);
    assert_eq!(status(&response), StatusCode::FOUND);
    assert_eq!(location(&response), "/transactions");
    assert!(
        sets_flash(&response),
        "the notice 'Transfer created' is flashed"
    );
}

#[tokio::test]
async fn creates_transfer_for_target_account() {
    let app = SignedIn::admin().await;
    let db = &app.db;
    let inflow = standard(db, label("depository"), 100, today()).await;
    let transfers = count(db, "transfers").await;
    let entries = count(db, "entries").await;
    let transactions = count(db, "transactions").await;

    let response = app
        .send(
            Method::POST,
            &match_path(inflow.entry),
            &form(&[
                ("transfer_match[method]", "new"),
                (
                    "transfer_match[target_account_id]",
                    &label("investment").to_string(),
                ),
            ]),
        )
        .await;

    assert_eq!(count(db, "transfers").await, transfers + 1);
    assert_eq!(count(db, "entries").await, entries + 1);
    assert_eq!(count(db, "transactions").await, transactions + 1);
    assert_eq!(status(&response), StatusCode::FOUND);
    assert_eq!(location(&response), "/transactions");
    assert!(sets_flash(&response));
}

#[tokio::test]
async fn new_transfer_entry_is_protected_from_provider_sync() {
    let app = SignedIn::admin().await;
    let db = &app.db;
    let outflow = standard(db, label("depository"), 100, today()).await;

    app.send(
        Method::POST,
        &match_path(outflow.entry),
        &form(&[
            ("transfer_match[method]", "new"),
            (
                "transfer_match[target_account_id]",
                &label("investment").to_string(),
            ),
        ]),
    )
    .await;

    let transfer = transfer_of(db, outflow.transaction)
        .await
        .expect("transfer created");
    let inflow = inflow_of(db, transfer).await;
    assert!(
        entry_user_modified(db, inflow).await,
        "the new entry is marked user_modified to protect it from provider sync"
    );
}

#[tokio::test]
async fn assigns_investment_contribution_kind_and_category_for_investment_destination() {
    let app = SignedIn::admin().await;
    let db = &app.db;
    let outflow = standard(db, label("depository"), 100, today()).await;

    app.send(
        Method::POST,
        &match_path(outflow.entry),
        &form(&[
            ("transfer_match[method]", "new"),
            (
                "transfer_match[target_account_id]",
                &label("investment").to_string(),
            ),
        ]),
    )
    .await;

    assert_eq!(
        kind_of(db, outflow.transaction).await,
        "investment_contribution"
    );
    let category = investment_category(db, dylan_family()).await;
    assert_eq!(category_of(db, outflow.transaction).await, Some(category));
}

#[tokio::test]
async fn destroy_dismisses_the_transfer_hint_by_rejecting_its_pairs() {
    let app = SignedIn::admin().await;
    let db = &app.db;
    let outflow = standard(db, label("depository"), 500, today()).await;
    let inflow = standard(db, label("credit_card"), -500, today()).await;
    let rejections = count(db, "rejected_transfers").await;

    let response = app
        .send_with(
            Method::DELETE,
            &match_path(outflow.entry),
            "",
            &[("accept", "text/vnd.turbo-stream.html")],
        )
        .await;

    assert_eq!(count(db, "rejected_transfers").await, rejections + 1);
    assert_eq!(status(&response), StatusCode::OK);
    let html = body(response).await;
    assert!(html.contains(&format!(
        "<turbo-stream action=\"remove\" target=\"transfer_hint_{}\">",
        outflow.transaction
    )));
    assert!(rejection_exists(db, inflow.transaction, outflow.transaction).await);
}
