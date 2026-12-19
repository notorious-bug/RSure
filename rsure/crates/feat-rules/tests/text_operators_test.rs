//! `Rule::ConditionFilter::TextOperatorsTest`.

mod common;

use common::*;
use feat_rules::filters::filter_for;

async fn setup() -> (kernel::test_support::TestDb, uuid::Uuid) {
    let db = fixture_db().await;
    let account = insert_account(&db, empty_family(), "Operators test").await;
    (db, account)
}

async fn names(
    db: &kernel::db::Db,
    account: uuid::Uuid,
    condition_type: &str,
    operator: &str,
    value: &str,
) -> Vec<String> {
    matching_names(
        db,
        empty_family(),
        account,
        vec![condition(condition_type, operator, Some(value))],
    )
    .await
}

#[tokio::test]
async fn starts_with_matches_the_prefix_and_not_a_mid_string_occurrence() {
    let (db, account) = setup().await;
    create_transaction(&db, account, "Uber Eats order").await;
    create_transaction(&db, account, "Not Uber Eats").await;

    let matched = names(&db, account, "transaction_name", "starts_with", "uber").await;

    assert_eq!(matched, vec!["Uber Eats order"]);
}

#[tokio::test]
async fn ends_with_matches_the_suffix_and_not_a_mid_string_occurrence() {
    let (db, account) = setup().await;
    create_transaction(&db, account, "Monthly Netflix").await;
    create_transaction(&db, account, "Netflix monthly").await;

    let matched = names(&db, account, "transaction_name", "ends_with", "netflix").await;

    assert_eq!(matched, vec!["Monthly Netflix"]);
}

#[tokio::test]
async fn starts_with_and_ends_with_treat_like_wildcards_in_the_value_literally() {
    let (db, account) = setup().await;
    create_transaction(&db, account, "50% off store").await;
    create_transaction(&db, account, "500 off store").await;
    assert_eq!(
        names(&db, account, "transaction_name", "starts_with", "50%").await,
        vec!["50% off store"]
    );

    create_transaction(&db, account, "shop_1").await;
    create_transaction(&db, account, "shopX1").await;
    assert_eq!(
        names(&db, account, "transaction_name", "ends_with", "p_1").await,
        vec!["shop_1"]
    );
}

#[tokio::test]
async fn starts_with_ignores_the_whitespace_the_stored_name_collected() {
    let (db, account) = setup().await;
    create_transaction(&db, account, "  Coffee   Shop").await;

    let matched = names(
        &db,
        account,
        "transaction_name",
        "starts_with",
        "Coffee Shop",
    )
    .await;

    assert_eq!(matched, vec!["  Coffee   Shop"]);
}

#[tokio::test]
async fn starts_with_and_ends_with_also_work_on_notes() {
    let (db, account) = setup().await;
    let mut tx = Tx::named("Plain");
    tx.notes = Some("Reimbursable trip");
    create_tx(&db, account, tx).await;

    assert_eq!(
        names(&db, account, "transaction_notes", "starts_with", "reimb").await,
        vec!["Plain"]
    );
    assert_eq!(
        names(&db, account, "transaction_notes", "ends_with", "TRIP").await,
        vec!["Plain"]
    );
    assert!(
        names(&db, account, "transaction_notes", "ends_with", "reimb")
            .await
            .is_empty()
    );
}

#[tokio::test]
async fn matches_regex_matches_case_insensitively_and_anchors_are_honoured() {
    let (db, account) = setup().await;
    create_transaction(&db, account, "AMZN Mktp US*2K4").await;
    create_transaction(&db, account, "Not AMZN Mktp").await;

    let matched = names(
        &db,
        account,
        "transaction_name",
        "matches_regex",
        r"^amzn\s+mktp",
    )
    .await;

    assert_eq!(matched, vec!["AMZN Mktp US*2K4"]);
}

#[tokio::test]
async fn matches_regex_compares_the_pattern_and_the_name_without_whitespace_normalisation() {
    let (db, account) = setup().await;
    create_transaction(&db, account, "A  B").await;

    assert_eq!(
        names(&db, account, "transaction_name", "matches_regex", "A  B").await,
        vec!["A  B"]
    );
    assert!(
        names(&db, account, "transaction_name", "matches_regex", "A B")
            .await
            .is_empty()
    );
    assert_eq!(
        names(&db, account, "transaction_name", "like", "A B").await,
        vec!["A  B"],
        "contains still ignores the difference"
    );
}

#[tokio::test]
async fn the_transaction_name_and_notes_filters_offer_regex_details_and_number_filters_do_not() {
    for key in ["transaction_name", "transaction_notes"] {
        let offered: Vec<&str> = filter_for(key)
            .operators()
            .iter()
            .map(|(_, op)| *op)
            .collect();
        assert!(offered.contains(&"matches_regex"), "{key}");
        assert!(
            offered.contains(&"starts_with") && offered.contains(&"ends_with"),
            "{key}"
        );
    }
    let details: Vec<&str> = filter_for("transaction_details")
        .operators()
        .iter()
        .map(|(_, op)| *op)
        .collect();
    assert_eq!(details, vec!["like", "=", "is_null"]);
    let amount: Vec<&str> = filter_for("transaction_amount")
        .operators()
        .iter()
        .map(|(_, op)| *op)
        .collect();
    assert!(!amount.contains(&"starts_with"));
}
