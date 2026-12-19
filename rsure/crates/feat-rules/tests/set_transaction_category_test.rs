//! `Rule::ActionExecutor::SetTransactionCategoryTest`.

mod common;

use common::*;
use feat_rules::executors::executor_for;

#[tokio::test]
async fn options_groups_subcategories_immediately_after_their_parent() {
    let db = fixture_db().await;
    let executor = executor_for("set_transaction_category").expect("executor");

    let options = executor
        .options(&db, dylan_family())
        .await
        .expect("options")
        .expect("a select");

    let position = |label: &str| options.iter().position(|(_, id)| *id == label_id(label));
    let parent = position("food_and_drink").expect("parent listed");
    let child = position("subcategory").expect("child listed");
    assert_eq!(child, parent + 1);
}

#[tokio::test]
async fn options_does_not_indent_subcategory_labels_so_value_display_does_not_show_the_arrow() {
    let db = fixture_db().await;
    let executor = executor_for("set_transaction_category").expect("executor");
    let options = executor
        .options(&db, dylan_family())
        .await
        .expect("options")
        .expect("a select");

    let label = options
        .iter()
        .find(|(_, id)| *id == label_id("subcategory"))
        .map(|(label, _)| label.as_str());

    assert_eq!(label, Some("Restaurants"));
}

fn label_id(name: &str) -> String {
    label(name).to_string()
}
