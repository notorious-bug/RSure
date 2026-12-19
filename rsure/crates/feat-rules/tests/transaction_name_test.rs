//! `Rule::ConditionFilter::TransactionNameTest`: Plaid names carry the bank's description after a
//! separator, so `=` and `!=` match a Plaid row on the merchant half too, and nothing else changes.

mod common;

use common::*;
use serde_json::json;
use uuid::Uuid;

async fn setup() -> (kernel::test_support::TestDb, Uuid) {
    let db = fixture_db().await;
    let account = insert_account(&db, empty_family(), "Rule test").await;
    (db, account)
}

async fn plaid(db: &kernel::db::Db, account: Uuid, name: &str, original: Option<&str>) {
    let mut tx = Tx::named(name);
    tx.source = Some("plaid");
    tx.extra = original.map(|text| json!({ "plaid": { "original_description": text } }));
    create_tx(db, account, tx).await;
}

async fn manual(db: &kernel::db::Db, account: Uuid, name: &str) {
    create_transaction(db, account, name).await;
}

async fn matching(db: &kernel::db::Db, account: Uuid, operator: &str, value: &str) -> Vec<String> {
    matching_names(
        db,
        empty_family(),
        account,
        vec![condition("transaction_name", operator, Some(value))],
    )
    .await
}

#[tokio::test]
async fn an_exact_rule_still_matches_the_plaid_row_whose_name_grew_a_description() {
    let (db, account) = setup().await;
    plaid(
        &db,
        account,
        "Target - TARGET 00023 SAN MATEO CA",
        Some("TARGET 00023 SAN MATEO CA"),
    )
    .await;

    assert_eq!(
        matching(&db, account, "=", "Target").await,
        vec!["Target - TARGET 00023 SAN MATEO CA"]
    );
}

#[tokio::test]
async fn an_exact_rule_still_matches_a_plaid_row_that_kept_its_short_name() {
    let (db, account) = setup().await;
    plaid(&db, account, "Target", None).await;

    assert_eq!(matching(&db, account, "=", "Target").await, vec!["Target"]);
}

#[tokio::test]
async fn an_exact_rule_does_not_match_a_manual_row_that_merely_contains_the_value() {
    let (db, account) = setup().await;
    manual(&db, account, "Rent insurance").await;
    manual(&db, account, "Rent").await;

    assert_eq!(matching(&db, account, "=", "Rent").await, vec!["Rent"]);
}

#[tokio::test]
async fn an_exact_rule_does_not_match_a_non_plaid_row_that_looks_combined() {
    let (db, account) = setup().await;
    manual(&db, account, "Rent - APARTMENT 4B").await;

    assert!(matching(&db, account, "=", "Rent").await.is_empty());
}

#[tokio::test]
async fn an_exact_rule_does_not_match_a_plaid_row_whose_own_description_has_a_dash() {
    let (db, account) = setup().await;
    plaid(
        &db,
        account,
        "ACH - PAYROLL DEPOSIT ACME CORP",
        Some("ACH - PAYROLL DEPOSIT ACME CORP"),
    )
    .await;

    assert!(matching(&db, account, "=", "ACH").await.is_empty());
}

#[tokio::test]
async fn a_not_equal_rule_still_returns_a_plaid_row_whose_own_description_has_a_dash() {
    let (db, account) = setup().await;
    plaid(
        &db,
        account,
        "ACH - PAYROLL DEPOSIT ACME CORP",
        Some("ACH - PAYROLL DEPOSIT ACME CORP"),
    )
    .await;

    assert_eq!(
        matching(&db, account, "!=", "ACH").await,
        vec!["ACH - PAYROLL DEPOSIT ACME CORP"]
    );
}

#[tokio::test]
async fn an_exact_rule_stays_case_sensitive() {
    let (db, account) = setup().await;
    plaid(
        &db,
        account,
        "Target - TARGET 00023 SAN MATEO CA",
        Some("TARGET 00023 SAN MATEO CA"),
    )
    .await;

    assert!(matching(&db, account, "=", "target").await.is_empty());
}

#[tokio::test]
async fn a_not_equal_rule_excludes_the_plaid_row_whose_name_grew_a_description() {
    let (db, account) = setup().await;
    plaid(
        &db,
        account,
        "Target - TARGET 00023 SAN MATEO CA",
        Some("TARGET 00023 SAN MATEO CA"),
    )
    .await;
    plaid(
        &db,
        account,
        "Costco - COSTCO WHSE 0112",
        Some("COSTCO WHSE 0112"),
    )
    .await;

    assert_eq!(
        matching(&db, account, "!=", "Target").await,
        vec!["Costco - COSTCO WHSE 0112"]
    );
}

#[tokio::test]
async fn a_not_equal_rule_still_returns_manual_rows() {
    let (db, account) = setup().await;
    manual(&db, account, "Rent insurance").await;
    manual(&db, account, "Target - APARTMENT 4B").await;

    let matched = matching(&db, account, "!=", "Target").await;

    assert!(matched.contains(&"Rent insurance".to_string()));
    assert!(matched.contains(&"Target - APARTMENT 4B".to_string()));
}

#[tokio::test]
async fn substring_operators_are_untouched() {
    let (db, account) = setup().await;
    plaid(
        &db,
        account,
        "Target - TARGET 00023 SAN MATEO CA",
        Some("TARGET 00023 SAN MATEO CA"),
    )
    .await;
    manual(&db, account, "Rent insurance").await;

    assert_eq!(
        matching(&db, account, "like", "insurance").await,
        vec!["Rent insurance"]
    );
    assert!(matching(&db, account, "like", "Costco").await.is_empty());
}

#[tokio::test]
async fn wildcards_in_the_value_are_escaped() {
    let (db, account) = setup().await;
    plaid(
        &db,
        account,
        "Discount - 50% OFF EVERYTHING",
        Some("50% OFF EVERYTHING"),
    )
    .await;

    assert!(matching(&db, account, "=", "%").await.is_empty());
}
