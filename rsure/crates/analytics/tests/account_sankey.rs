//! Port of Sure's `test/models/income_statement/account_sankey_test.rb`.

#[path = "support/cashflow.rs"]
mod cashflow;
mod support;

use analytics::income_statement::{account_sankey, sankey};
use cashflow::*;
use rust_decimal::Decimal;
use serde_json::Value;
use support::{World, today, txn, world};
use uuid::Uuid;

struct Fixture {
    w: World,
    checking: Uuid,
    card: Uuid,
    salary: Uuid,
    shopping: Uuid,
    groceries: Uuid,
    month: chrono::NaiveDate,
}

async fn setup() -> Fixture {
    let w = world().await;
    let checking = w.account("Checking", "Depository", "USD", 0).await;
    let card = w.account("Card", "CreditCard", "USD", 0).await;
    let salary = w.category("Salary", None).await;
    let shopping = w.category("Shopping", None).await;
    let groceries = w.category("Groceries", Some(shopping)).await;
    Fixture {
        w,
        checking,
        card,
        salary,
        shopping,
        groceries,
        month: date(2024, 2, 1),
    }
}

impl Fixture {
    /// `transaction(account, amount, category)` in the test month.
    async fn transaction(&self, account: Uuid, amount: &str, category: Uuid) {
        self.w
            .transaction(
                txn(account, 0)
                    .amount(amount)
                    .category(category)
                    .date(self.month),
            )
            .await;
    }

    async fn graph(&self) -> Value {
        self.graph_for(self.month).await
    }

    async fn graph_for(&self, month: chrono::NaiveDate) -> Value {
        let statement = make_statement(&self.w, today()).await;
        let result = account_sankey::build(&statement, &month_period(month))
            .await
            .expect("account sankey");
        serde_json::to_value(result).expect("json")
    }

    /// `create_transfer` on a date relative to the test month.
    async fn transfer(
        &self,
        from: Uuid,
        to: Uuid,
        amount: i64,
        date: chrono::NaiveDate,
    ) -> TransferLegs {
        create_transfer(&self.w, from, to, amount, date).await
    }
}

/// `assert_balanced`: every node's value is its larger side, and an account balances.
fn assert_balanced(json: &Value) {
    for (index, node) in json["nodes"].as_array().expect("nodes").iter().enumerate() {
        let incoming = link_sum(json, index, true);
        let outgoing = link_sum(json, index, false);
        let value = dec_of(&node["value"]);
        assert!(value > Decimal::ZERO, "{} value", node["id"]);
        assert!(
            dec_of(&node["percentage"]) <= Decimal::from(100),
            "{} percentage",
            node["id"]
        );
        if node["kind"] == "account" {
            assert_eq!(incoming, outgoing, "{} must balance", node["id"]);
        }
        assert_eq!(
            value,
            incoming.max(outgoing),
            "{} must match its links' capacity",
            node["id"]
        );
    }
}

#[tokio::test]
async fn flows_run_from_income_categories_through_each_account_to_expense_categories() {
    let f = setup().await;
    f.transaction(f.checking, "-1000", f.salary).await;
    f.transaction(f.checking, "300", f.shopping).await;
    f.transaction(f.card, "200", f.groceries).await;
    let result = f.graph().await;

    assert_eq!(result["basis"], "net_by_account");
    assert_eq!(result["income"], "1000.0");
    assert_eq!(result["spending"], "500.0");
    assert_eq!(result["net_savings"], "500.0");
    assert!(node(&result, "cash_flow_node").is_none());
    assert_eq!(
        node(&result, &format!("account_{}", f.checking)).unwrap()["kind"],
        "account"
    );
    assert_link(
        &result,
        &format!("income_{}", f.salary),
        &format!("account_{}", f.checking),
        "1000.0",
    );
    assert_link(
        &result,
        &format!("account_{}", f.checking),
        &format!("expense_{}", f.shopping),
        "300.0",
    );
    assert_link(
        &result,
        &format!("account_{}", f.card),
        &format!("expense_{}", f.shopping),
        "200.0",
    );
    assert_eq!(
        node(&result, &format!("expense_{}", f.shopping)).unwrap()["value"],
        "500.0",
        "one category node across accounts"
    );
    assert_link(
        &result,
        &format!("expense_{}", f.shopping),
        &format!("expense_sub_{}", f.groceries),
        "200.0",
    );
    assert_eq!(
        node(&result, &format!("expense_sub_{}", f.groceries)).unwrap()["filter_value"],
        "Groceries"
    );
    assert_balanced(&result);
}

#[tokio::test]
async fn an_account_taking_in_more_than_it_spends_feeds_surplus_one_spending_more_is_fed_by_deficit()
 {
    let f = setup().await;
    f.transaction(f.checking, "-1000", f.salary).await;
    f.transaction(f.checking, "100", f.shopping).await;
    f.transaction(f.card, "250", f.shopping).await;
    let result = f.graph().await;

    assert_link(
        &result,
        &format!("account_{}", f.checking),
        "surplus_node",
        "900.0",
    );
    assert_link(
        &result,
        "deficit_node",
        &format!("account_{}", f.card),
        "250.0",
    );
    assert_eq!(node(&result, "surplus_node").unwrap()["value"], "900.0");
    assert_eq!(node(&result, "deficit_node").unwrap()["value"], "250.0");
    assert_balanced(&result);
}

#[tokio::test]
async fn a_card_paid_off_from_a_surplus_account_is_drawn_as_a_flow_between_the_accounts() {
    let f = setup().await;
    f.transaction(f.checking, "-1000", f.salary).await;
    f.transaction(f.card, "250", f.shopping).await;
    f.transfer(f.checking, f.card, 250, f.month + chrono::Days::new(5))
        .await;
    let result = f.graph().await;

    assert_link(
        &result,
        &format!("account_{}", f.checking),
        &format!("account_{}", f.card),
        "250.0",
    );
    assert_link(
        &result,
        &format!("account_{}", f.checking),
        "surplus_node",
        "750.0",
    );
    assert!(node(&result, "deficit_node").is_none());
    assert_eq!(result["net_savings"], "750.0");
    assert_balanced(&result);
}

#[tokio::test]
async fn only_the_transferred_part_of_a_shortfall_is_drawn_the_rest_still_comes_from_deficit() {
    let f = setup().await;
    f.transaction(f.checking, "-1000", f.salary).await;
    f.transaction(f.card, "250", f.shopping).await;
    f.transfer(f.checking, f.card, 100, f.month + chrono::Days::new(5))
        .await;
    let result = f.graph().await;

    assert_link(
        &result,
        &format!("account_{}", f.checking),
        &format!("account_{}", f.card),
        "100.0",
    );
    assert_link(
        &result,
        "deficit_node",
        &format!("account_{}", f.card),
        "150.0",
    );
    assert_link(
        &result,
        &format!("account_{}", f.checking),
        "surplus_node",
        "900.0",
    );
    assert_balanced(&result);
}

#[tokio::test]
async fn transfers_are_netted_per_pair_and_capped_at_the_shortfall() {
    let f = setup().await;
    f.transaction(f.checking, "-1000", f.salary).await;
    f.transaction(f.card, "250", f.shopping).await;
    f.transfer(f.checking, f.card, 400, f.month + chrono::Days::new(5))
        .await;
    f.transfer(f.card, f.checking, 50, f.month + chrono::Days::new(6))
        .await;
    f.transfer(f.checking, f.card, 999, f.month - chrono::Days::new(10))
        .await;
    let result = f.graph().await;

    assert_link(
        &result,
        &format!("account_{}", f.checking),
        &format!("account_{}", f.card),
        "250.0",
    );
    assert!(node(&result, "deficit_node").is_none());
    assert_link(
        &result,
        &format!("account_{}", f.checking),
        "surplus_node",
        "750.0",
    );
    assert_balanced(&result);
}

#[tokio::test]
async fn a_transfer_counts_when_either_leg_is_in_the_period_and_not_when_a_leg_is_excluded() {
    let f = setup().await;
    f.transaction(f.checking, "-1000", f.salary).await;
    f.transaction(f.card, "250", f.shopping).await;
    let straddling = f
        .transfer(f.checking, f.card, 100, f.month - chrono::Days::new(2))
        .await;
    set_entry_date(
        &f.w,
        straddling.inflow_entry,
        f.month + chrono::Days::new(1),
    )
    .await;
    let excluded = f
        .transfer(f.checking, f.card, 60, f.month + chrono::Days::new(5))
        .await;
    set_entry_excluded(&f.w, excluded.inflow_entry, true).await;
    let result = f.graph().await;

    assert_link(
        &result,
        &format!("account_{}", f.checking),
        &format!("account_{}", f.card),
        "100.0",
    );
    assert_link(
        &result,
        "deficit_node",
        &format!("account_{}", f.card),
        "150.0",
    );
    assert_balanced(&result);
}

#[tokio::test]
async fn a_transfer_out_of_an_account_in_deficit_is_not_drawn() {
    let f = setup().await;
    f.transaction(f.checking, "-1000", f.salary).await;
    f.transaction(f.card, "250", f.shopping).await;
    f.transfer(f.card, f.checking, 250, f.month + chrono::Days::new(5))
        .await;
    let result = f.graph().await;

    let account_to_account: Vec<&Value> = result["links"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|link| {
            let nodes = result["nodes"].as_array().unwrap();
            nodes[link["source"].as_u64().unwrap() as usize]["kind"] == "account"
                && nodes[link["target"].as_u64().unwrap() as usize]["kind"] == "account"
        })
        .collect();
    assert!(account_to_account.is_empty());
    assert_link(
        &result,
        "deficit_node",
        &format!("account_{}", f.card),
        "250.0",
    );
    assert_balanced(&result);
}

#[tokio::test]
async fn money_invested_leaves_each_account_for_invested_when_investing_is_not_spending() {
    let f = setup().await;
    set_investment_contributions_as_spending(&f.w, false).await;
    f.transaction(f.checking, "-1000", f.salary).await;
    f.transaction(f.checking, "200", f.shopping).await;
    f.w.transaction(
        txn(f.checking, 300)
            .date(f.month)
            .kind("investment_contribution"),
    )
    .await;
    let result = f.graph().await;

    assert_eq!(result["invested"], "300.0");
    assert_link(
        &result,
        &format!("account_{}", f.checking),
        "invested_node",
        "300.0",
    );
    assert_link(
        &result,
        &format!("account_{}", f.checking),
        "surplus_node",
        "500.0",
    );
    assert_balanced(&result);
}

#[tokio::test]
async fn money_invested_comes_out_of_an_accounts_surplus_before_it_can_fund_another_account() {
    let f = setup().await;
    set_investment_contributions_as_spending(&f.w, false).await;
    f.transaction(f.checking, "-1000", f.salary).await;
    f.transaction(f.card, "250", f.shopping).await;
    f.w.transaction(
        txn(f.checking, 900)
            .date(f.month)
            .kind("investment_contribution"),
    )
    .await;
    f.transfer(f.checking, f.card, 250, f.month + chrono::Days::new(5))
        .await;
    let result = f.graph().await;

    assert_link(
        &result,
        &format!("account_{}", f.checking),
        "invested_node",
        "900.0",
    );
    assert_link(
        &result,
        &format!("account_{}", f.checking),
        &format!("account_{}", f.card),
        "100.0",
    );
    assert_link(
        &result,
        "deficit_node",
        &format!("account_{}", f.card),
        "150.0",
    );
    assert!(node(&result, "surplus_node").is_none());
    assert_balanced(&result);
}

#[tokio::test]
async fn accounts_without_income_or_spending_are_left_out_and_an_empty_period_is_empty() {
    let f = setup().await;
    f.transaction(f.checking, "50", f.shopping).await;
    let result = f.graph().await;
    assert!(node(&result, &format!("account_{}", f.card)).is_none());

    let empty = f.graph_for(date(2023, 1, 1)).await;
    assert_eq!(empty["nodes"], serde_json::json!([]));
    assert_eq!(empty["links"], serde_json::json!([]));
}

#[tokio::test]
async fn a_categorys_per_account_netting_matches_the_category_view() {
    let f = setup().await;
    f.transaction(f.checking, "120", f.shopping).await;
    f.transaction(f.checking, "-20", f.shopping).await;
    let result = f.graph().await;

    let statement = make_statement(&f.w, today()).await;
    let by_category = serde_json::to_value(
        sankey::build(&statement, &month_period(f.month))
            .await
            .expect("sankey"),
    )
    .expect("json");

    assert_eq!(by_category["spending"], result["spending"]);
    assert_eq!(
        node(&by_category, &format!("expense_{}", f.shopping)).unwrap()["value"],
        node(&result, &format!("expense_{}", f.shopping)).unwrap()["value"]
    );
}
