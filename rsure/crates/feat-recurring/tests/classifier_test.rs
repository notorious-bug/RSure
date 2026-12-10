//! Port of Sure's `test/models/recurring_transaction/classifier_test.rb`.

mod common;
#[path = "common/t2_small.rs"]
mod t2;

use common::{fixture_db, label};
use feat_recurring::engine::classifier::{ClusterEntry, classify};
use kernel::db::Db;
use kernel::models::{Account, BillType};
use uuid::Uuid;

struct Accounts {
    depository: Account,
    credit_card: Account,
}

async fn accounts(db: &Db) -> Accounts {
    Accounts {
        depository: t2::account(db, label("depository")).await,
        credit_card: t2::account(db, label("credit_card")).await,
    }
}

/// Sure's `entries_of`: one cluster entry per amount, with the given categories.
fn entries_of(specs: &[(&str, Option<Uuid>)]) -> Vec<ClusterEntry> {
    specs
        .iter()
        .map(|(amount, category_id)| ClusterEntry {
            amount: t2::dec(amount),
            category_id: *category_id,
        })
        .collect()
}

/// Amounts without categories, as the Sure test helper builds them.
fn flat(amounts: &[&str]) -> Vec<ClusterEntry> {
    let specs: Vec<(&str, Option<Uuid>)> = amounts.iter().map(|amount| (*amount, None)).collect();
    entries_of(&specs)
}

#[tokio::test]
async fn known_services_classify_as_subscriptions_with_autopay_on() {
    let db = fixture_db().await;
    let accounts = accounts(&db).await;

    let result = classify(
        "Netflix.com",
        &flat(&["15.99", "15.99"]),
        Some(&accounts.depository),
    );

    assert_eq!(result.bill_type, BillType::Subscription);
    assert!(result.autopay);
}

#[tokio::test]
async fn utility_and_telecom_wording_classifies_as_a_bill_even_when_flat() {
    let db = fixture_db().await;
    let accounts = accounts(&db).await;

    let result = classify(
        "XFINITY INTERNET",
        &flat(&["89.99", "89.99"]),
        Some(&accounts.credit_card),
    );

    assert_eq!(result.bill_type, BillType::Bill);
    assert!(!result.autopay);
}

#[tokio::test]
async fn explicit_autopay_wording_on_a_bill_overrides_the_needs_action_default() {
    let db = fixture_db().await;
    let accounts = accounts(&db).await;

    let result = classify(
        "XFINITY INTERNET AUTOPAY",
        &flat(&["89.99", "89.99"]),
        Some(&accounts.credit_card),
    );

    assert_eq!(result.bill_type, BillType::Bill);
    assert!(
        result.autopay,
        "the descriptor says autopay, so trust it over the bill_type default"
    );
}

#[tokio::test]
async fn autodraft_and_auto_debit_wording_also_read_as_autopay() {
    let db = fixture_db().await;
    let accounts = accounts(&db).await;

    let autodraft = classify(
        "WATSON PROPERTY AUTODRAFT",
        &flat(&["537.50", "537.50"]),
        Some(&accounts.depository),
    );
    assert!(autodraft.autopay);

    let auto_debit = classify(
        "STATE FARM AUTO-DEBIT PREM",
        &flat(&["140", "140"]),
        Some(&accounts.depository),
    );
    assert!(auto_debit.autopay);
}

#[tokio::test]
async fn spaced_auto_pay_wording_stays_ambiguous_with_an_automobile_payment() {
    let db = fixture_db().await;
    let accounts = accounts(&db).await;

    let result = classify(
        "TOYOTA FINANCIAL AUTO PAY",
        &flat(&["412", "412"]),
        Some(&accounts.depository),
    );

    assert_eq!(result.bill_type, BillType::Bill);
    assert!(!result.autopay);
}

#[tokio::test]
async fn ach_and_billpay_descriptors_are_push_payments_not_subscriptions() {
    let db = fixture_db().await;
    let accounts = accounts(&db).await;

    let result = classify(
        "WATSON PROPERTY WEB PMT",
        &flat(&["537.50", "537.50"]),
        Some(&accounts.depository),
    );

    assert_eq!(result.bill_type, BillType::Bill);
}

#[tokio::test]
async fn a_flat_modest_card_charge_with_no_name_signal_reads_as_a_subscription() {
    let db = fixture_db().await;
    let accounts = accounts(&db).await;

    let result = classify(
        "SOMEOBSCURESERVICE",
        &flat(&["9.99", "9.99"]),
        Some(&accounts.credit_card),
    );

    assert_eq!(result.bill_type, BillType::Subscription);
}

#[tokio::test]
async fn varying_amounts_break_the_card_charge_heuristic() {
    let db = fixture_db().await;
    let accounts = accounts(&db).await;

    let result = classify(
        "SOMEOBSCURESERVICE",
        &flat(&["42.17", "39.80"]),
        Some(&accounts.credit_card),
    );

    assert_eq!(result.bill_type, BillType::Bill);
}

#[tokio::test]
async fn interest_charges_never_read_as_subscriptions_someone_chose() {
    let db = fixture_db().await;
    let accounts = accounts(&db).await;

    let result = classify(
        "Interest Charge",
        &flat(&["2.14", "2.14"]),
        Some(&accounts.credit_card),
    );

    assert_eq!(result.bill_type, BillType::Bill);
}

#[tokio::test]
async fn the_series_inherits_the_clusters_most_common_category() {
    let db = fixture_db().await;
    let accounts = accounts(&db).await;
    let food = label("food_and_drink");
    let tagged = entries_of(&[("12", Some(food)), ("12", Some(food)), ("12", None)]);

    let result = classify("MYSTERY BOX", &tagged, Some(&accounts.depository));

    assert_eq!(result.category_id, Some(food));
}

#[tokio::test]
#[ignore = "needs the identifier (engine::identifier), which is outside this port; Sure: detection creates classified suggestions"]
async fn detection_creates_classified_suggestions() {}

// A substring test let "max" claim Maxwell Plumbing and "gas" claim a gastropub, and a false
// subscription match also set autopay, which hides the row from the needs-action list.
#[test]
fn short_keywords_only_match_whole_words() {
    let result = classify("Maxwell Plumbing", &flat(&["45"]), None);

    assert_eq!(result.bill_type, BillType::Bill, "Maxwell is not HBO Max");
}

#[test]
fn the_real_service_names_still_match() {
    let result = classify("HBO MAX SUBSCRIPTION", &flat(&["15.99"]), None);

    assert_eq!(result.bill_type, BillType::Subscription);
}

// The word-boundary fix silently disabled the stems: utilit never matches UTILITIES. Starred stems
// accept a suffix without regaining the anywhere-in-the-word looseness the boundary fix removed.
#[test]
fn keyword_stems_still_reach_their_inflections() {
    let utilities = classify("AUSTIN UTILITIES", &flat(&["120"]), None);
    assert_eq!(utilities.bill_type, BillType::Bill);
    assert!(!utilities.autopay, "a utility is not autopay by default");

    let insurer = classify("STATE FARM INSUR PREM", &flat(&["140"]), None);
    assert_eq!(insurer.bill_type, BillType::Bill);
}
