//! Port of Sure's `test/models/income_statement/sankey_test.rb`.

#[path = "support/cashflow.rs"]
mod cashflow;
mod support;

use analytics::income_statement::sankey;
use cashflow::*;
use kernel::test_support::identify;
use serde_json::Value;
use support::{World, today, txn, world};
use uuid::Uuid;

struct Fixture {
    w: World,
    account: Uuid,
    parent: Uuid,
    child: Uuid,
    month: chrono::NaiveDate,
}

async fn setup() -> Fixture {
    let w = world().await;
    let account = w.account("Checking", "Depository", "USD", 0).await;
    let parent = w.category("Shopping", None).await;
    let child = w.category("Rebates", Some(parent)).await;
    Fixture {
        w,
        account,
        parent,
        child,
        month: date(2024, 2, 1),
    }
}

impl Fixture {
    /// `transaction(amount, category)` on the checking account in the test month.
    async fn transaction(&self, amount: &str, category: Option<Uuid>) {
        let mut spec = txn(self.account, 0).amount(amount).date(self.month);
        if let Some(category) = category {
            spec = spec.category(category);
        }
        self.w.transaction(spec).await;
    }

    async fn graph(&self) -> Value {
        let statement = make_statement(&self.w, today()).await;
        let result = sankey::build(&statement, &month_period(self.month))
            .await
            .expect("sankey");
        serde_json::to_value(result).expect("json")
    }
}

/// `assert_balanced`: the cash flow node balances, and every node's value is its larger side.
fn assert_balanced(json: &Value) {
    if let Some(center) = node_index(json, "cash_flow_node") {
        assert_eq!(link_sum(json, center, true), link_sum(json, center, false));
    }
    for (index, node) in json["nodes"].as_array().expect("nodes").iter().enumerate() {
        let incoming = link_sum(json, index, true);
        let outgoing = link_sum(json, index, false);
        let value = dec_of(&node["value"]);
        assert!(value > rust_decimal::Decimal::ZERO, "{} value", node["id"]);
        assert_eq!(
            value,
            incoming.max(outgoing),
            "{} must match its links' capacity",
            node["id"]
        );
    }
}

#[tokio::test]
async fn opposite_direction_children_are_not_double_counted_in_parent_totals() {
    let f = setup().await;
    f.transaction("100", Some(f.parent)).await;
    f.transaction("-30", Some(f.child)).await;
    let result = f.graph().await;

    assert_eq!(result["spending"], "100.0");
    assert_eq!(result["income"], "30.0");
    assert_eq!(result["net_savings"], "-70.0");
    assert_eq!(
        node(&result, &format!("expense_{}", f.parent)).unwrap()["value"],
        "100.0"
    );
    assert_eq!(
        node(&result, &format!("income_{}", f.parent)).unwrap()["value"],
        "30.0"
    );
    assert_eq!(
        node(&result, &format!("income_sub_{}", f.child)).unwrap()["filter_value"],
        "Rebates"
    );
    assert_eq!(node(&result, "deficit_node").unwrap()["value"], "70.0");
    assert_balanced(&result);
}

#[tokio::test]
async fn zero_net_parent_retains_both_directions_and_same_category_refunds_net_once() {
    let f = setup().await;
    f.transaction("150", Some(f.parent)).await;
    f.transaction("-50", Some(f.parent)).await;
    f.transaction("-100", Some(f.child)).await;
    let result = f.graph().await;

    assert_eq!(result["income"], "100.0");
    assert_eq!(result["spending"], "100.0");
    assert_eq!(result["net_savings"], "0.0");
    assert_balanced(&result);
}

#[tokio::test]
async fn same_direction_children_share_parent_capacity_without_duplicating_totals() {
    let f = setup().await;
    f.transaction("10", Some(f.parent)).await;
    f.transaction("20", Some(f.child)).await;
    let result = f.graph().await;

    assert_eq!(result["spending"], "30.0");
    assert_eq!(
        node(&result, &format!("expense_{}", f.parent)).unwrap()["value"],
        "30.0"
    );
    assert_eq!(
        node(&result, &format!("expense_sub_{}", f.child)).unwrap()["value"],
        "20.0"
    );
    assert_balanced(&result);
}

#[tokio::test]
async fn decimal_netting_retains_sub_cent_precision_beyond_floating_point_accuracy() {
    let f = setup().await;
    f.transaction("900719925474.1234", Some(f.parent)).await;
    f.transaction("-900719925474.1233", Some(f.parent)).await;
    f.transaction("0.2", Some(f.child)).await;
    let result = f.graph().await;

    assert_eq!(result["spending"], "0.2001");
    assert_eq!(
        node(&result, &format!("expense_{}", f.parent)).unwrap()["value"],
        "0.2001"
    );
    assert_eq!(
        node(&result, &format!("expense_sub_{}", f.child)).unwrap()["value"],
        "0.2"
    );
    assert_eq!(node(&result, "deficit_node").unwrap()["value"], "0.2001");
    assert_balanced(&result);
}

#[tokio::test]
async fn a_spending_only_period_has_an_explicit_deficit_through_cash_flow_to_expenses() {
    let f = setup().await;
    f.transaction("160", Some(f.parent)).await;
    let result = f.graph().await;

    assert_eq!(result["income"], "0.0");
    assert_eq!(result["spending"], "160.0");
    assert_eq!(result["net_savings"], "-160.0");
    let mut links: Vec<(String, String, String)> = result["links"]
        .as_array()
        .unwrap()
        .iter()
        .map(|link| {
            let nodes = result["nodes"].as_array().unwrap();
            (
                nodes[link["source"].as_u64().unwrap() as usize]["id"]
                    .as_str()
                    .unwrap()
                    .to_string(),
                nodes[link["target"].as_u64().unwrap() as usize]["id"]
                    .as_str()
                    .unwrap()
                    .to_string(),
                link["value"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    links.sort();
    let mut expected = vec![
        (
            "cash_flow_node".to_string(),
            format!("expense_{}", f.parent),
            "160.0".to_string(),
        ),
        (
            "deficit_node".to_string(),
            "cash_flow_node".to_string(),
            "160.0".to_string(),
        ),
    ];
    expected.sort();
    assert_eq!(links, expected);
    assert_balanced(&result);
}

#[tokio::test]
async fn preserves_fx_precision_reporting_eligibility_and_surplus() {
    let f = setup().await;
    let eur = f.w.account("EUR", "Depository", "EUR", 0).await;
    f.w.exchange_rate(f.month, "EUR", "USD", "1.2345").await;
    f.w.transaction(txn(eur, 10).currency("EUR").date(f.month).category(f.child))
        .await;
    f.transaction("-100", Some(f.parent)).await;
    f.w.transaction(txn(f.account, 900).date(f.month).excluded())
        .await;
    f.w.transaction(txn(f.account, 800).date(f.month).kind("cc_payment"))
        .await;
    f.w.transaction(txn(f.account, 700).date(f.month).extra(serde_json::json!({
        "simplefin": { "pending": true }
    })))
    .await;
    f.w.transaction(txn(identify("depository"), 600).date(f.month))
        .await;
    let result = f.graph().await;

    assert_eq!(result["spending"], "12.345");
    assert_eq!(node(&result, "surplus_node").unwrap()["value"], "87.655");
    assert_balanced(&result);
}

#[tokio::test]
async fn empty_graph_and_uncategorized_identifiers_are_deterministic() {
    let f = setup().await;
    let empty = f.graph().await;
    assert_eq!(empty["nodes"], serde_json::json!([]));
    assert_eq!(empty["links"], serde_json::json!([]));

    f.transaction("10", None).await;
    let result = f.graph().await;
    assert_eq!(
        node(&result, "expense_uncategorized").unwrap()["value"],
        "10.0"
    );
    assert_eq!(f.graph().await, result);
}

#[tokio::test]
async fn investment_contributions_get_their_own_invested_node_when_they_are_not_spending() {
    let f = setup().await;
    set_investment_contributions_as_spending(&f.w, false).await;
    let salary = f.w.category("Salary", None).await;
    f.transaction("-1000", Some(salary)).await;
    f.transaction("300", Some(f.parent)).await;
    f.w.transaction(
        txn(f.account, 500)
            .date(f.month)
            .kind("investment_contribution"),
    )
    .await;
    let result = f.graph().await;

    assert_eq!(result["income"], "1000.0");
    assert_eq!(result["spending"], "300.0");
    assert_eq!(result["invested"], "500.0");
    assert_eq!(result["net_savings"], "700.0");
    let invested = node(&result, "invested_node").unwrap();
    assert_eq!(invested["kind"], "invested");
    assert_eq!(invested["value"], "500.0");
    assert_eq!(node(&result, "surplus_node").unwrap()["value"], "200.0");
    assert_balanced(&result);
}

#[tokio::test]
async fn investment_contributions_stay_in_spending_by_default() {
    let f = setup().await;
    let salary = f.w.category("Salary", None).await;
    f.transaction("-1000", Some(salary)).await;
    f.w.transaction(
        txn(f.account, 500)
            .date(f.month)
            .kind("investment_contribution"),
    )
    .await;
    let result = f.graph().await;

    assert_eq!(result["spending"], "500.0");
    assert_eq!(result["invested"], "0.0");
    assert!(node(&result, "invested_node").is_none());
    assert_balanced(&result);
}
