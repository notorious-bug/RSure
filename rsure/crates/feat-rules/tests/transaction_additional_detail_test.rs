//! `Rule::ConditionFilter::TransactionAdditionalDetailTest`.

mod common;

use common::*;
use serde_json::{Value, json};
use uuid::Uuid;

async fn setup() -> (kernel::test_support::TestDb, Uuid) {
    let db = fixture_db().await;
    let account = insert_account(&db, empty_family(), "Additional detail").await;
    (db, account)
}

async fn with_extra(db: &kernel::db::Db, account: Uuid, name: &str, extra: Value) {
    let mut tx = Tx::named(name);
    tx.extra = Some(extra);
    create_tx(db, account, tx).await;
}

async fn matching(db: &kernel::db::Db, account: Uuid, operator: &str, value: &str) -> Vec<String> {
    matching_names(
        db,
        empty_family(),
        account,
        vec![condition(
            "transaction_additional_detail",
            operator,
            Some(value),
        )],
    )
    .await
}

#[tokio::test]
async fn matches_a_transaction_whose_named_field_equals_the_value() {
    let (db, account) = setup().await;
    with_extra(
        &db,
        account,
        "Hit",
        json!({ "plaid": { "check_number": "1042" } }),
    )
    .await;

    assert_eq!(
        matching(&db, account, "=", "check_number=1042").await,
        vec!["Hit"]
    );
}

#[tokio::test]
async fn does_not_match_the_value_appearing_in_a_different_field() {
    let (db, account) = setup().await;
    with_extra(
        &db,
        account,
        "Miss",
        json!({ "plaid": { "reference": "1042" } }),
    )
    .await;

    assert!(
        matching(&db, account, "=", "check_number=1042")
            .await
            .is_empty()
    );
}

#[tokio::test]
async fn does_not_match_a_transaction_lacking_the_field_entirely() {
    let (db, account) = setup().await;
    with_extra(&db, account, "Bare", json!({})).await;

    assert!(
        matching(&db, account, "=", "check_number=1042")
            .await
            .is_empty()
    );
}

#[tokio::test]
async fn finds_the_field_whatever_provider_namespace_it_sits_under() {
    let (db, account) = setup().await;
    with_extra(
        &db,
        account,
        "Other provider",
        json!({ "simplefin": { "check_number": "1042" } }),
    )
    .await;

    assert_eq!(
        matching(&db, account, "=", "check_number=1042").await,
        vec!["Other provider"]
    );
}

#[tokio::test]
async fn matches_on_field_presence_when_no_value_is_given() {
    let (db, account) = setup().await;
    with_extra(
        &db,
        account,
        "Has it",
        json!({ "plaid": { "check_number": "1042" } }),
    )
    .await;
    with_extra(
        &db,
        account,
        "Lacks it",
        json!({ "plaid": { "reference": "x" } }),
    )
    .await;

    assert_eq!(
        matching(&db, account, "=", "check_number").await,
        vec!["Has it"]
    );
}

#[tokio::test]
async fn equality_does_not_match_a_value_that_merely_contains_the_target() {
    let (db, account) = setup().await;
    with_extra(
        &db,
        account,
        "Longer",
        json!({ "plaid": { "check_number": "10420" } }),
    )
    .await;

    assert!(
        matching(&db, account, "=", "check_number=1042")
            .await
            .is_empty()
    );
}

#[tokio::test]
async fn the_contains_operator_matches_a_partial_value() {
    let (db, account) = setup().await;
    with_extra(
        &db,
        account,
        "Longer",
        json!({ "plaid": { "check_number": "10420" } }),
    )
    .await;

    assert_eq!(
        matching(&db, account, "like", "check_number=1042").await,
        vec!["Longer"]
    );
}

#[tokio::test]
async fn a_value_containing_the_separator_is_kept_whole() {
    let (db, account) = setup().await;
    with_extra(
        &db,
        account,
        "Equation",
        json!({ "plaid": { "memo": "a=b" } }),
    )
    .await;

    assert_eq!(
        matching(&db, account, "=", "memo=a=b").await,
        vec!["Equation"]
    );
}

#[tokio::test]
async fn wildcards_in_the_value_are_escaped() {
    let (db, account) = setup().await;
    with_extra(&db, account, "Plain", json!({ "plaid": { "memo": "abc" } })).await;

    assert!(matching(&db, account, "like", "memo=a%c").await.is_empty());
}
