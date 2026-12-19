//! Ported from Sure's `test/controllers/pages_controller_test.rb`: the cash flow Sankey and the
//! donut's currency symbol. Names follow the Ruby tests.

mod dashboard_support;
mod settings_support;

use dashboard_support::*;
use kernel::test_support::identify;
use scraper::Html;
use serde_json::Value;

fn sankey(html: &str) -> Value {
    chart_data(html, "data-sankey-chart-data-value")
}

fn node<'a>(data: &'a Value, id: &str) -> Option<&'a Value> {
    data["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|node| node["id"] == id)
}

fn flow_sum(data: &Value, end: &str, index: usize) -> f64 {
    let nodes = data["nodes"].as_array().unwrap();
    data["links"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|link| {
            let at = &link[end];
            at.as_u64().map(|i| i as usize) == Some(index)
                || at.as_str().is_some_and(|id| nodes[index]["id"] == id)
        })
        .map(|link| link["value"].as_f64().unwrap())
        .sum()
}

async fn set_contributions_as_spending(session: &DashboardSession, on: bool) {
    sqlx::query("UPDATE families SET investment_contributions_as_spending = $2 WHERE id = $1")
        .bind(identify("dylan_family"))
        .bind(on)
        .execute(&*session.db)
        .await
        .unwrap();
}

#[tokio::test]
async fn dashboard_renders_sankey_chart_zoom_controls_and_stable_node_ids() {
    let session = DashboardSession::signed_in().await;
    let account = session.checking("Sankey Zoom Checking").await;
    let shopping = session.category("Shopping", None).await;
    let groceries = session.category("Groceries", Some(shopping)).await;
    let today = kernel::period::today_in("UTC");
    session
        .transaction_in(account, today, 100, Some(shopping))
        .await;
    session
        .transaction_in(account, today, 50, Some(groceries))
        .await;

    let html = session.page("/").await;

    let document = Html::parse_document(&html);
    assert_eq!(
        2,
        select(
            &document,
            "[data-sankey-chart-target='zoomOutButton'][hidden]"
        )
        .len()
    );
    let data = sankey(&html);
    assert!(node(&data, "cash_flow_node").is_some());
    assert!(
        data["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|node| node["id"].as_str().unwrap().starts_with("expense_"))
    );
}

#[tokio::test]
async fn dashboard_donut_separates_a_letter_currency_symbol_from_the_amount() {
    let session = DashboardSession::signed_in().await;
    sqlx::query("UPDATE families SET currency = 'RON' WHERE id = $1")
        .bind(identify("dylan_family"))
        .execute(&*session.db)
        .await
        .unwrap();
    let account = session.checking("RON account").await;
    sqlx::query("UPDATE accounts SET currency = 'RON' WHERE id = $1")
        .bind(account)
        .execute(&*session.db)
        .await
        .unwrap();
    let category = session.category("Shopping", None).await;
    session
        .transaction_of_kind(
            account,
            kernel::period::today_in("UTC"),
            1235,
            Some(category),
            "standard",
            "RON",
        )
        .await;

    let html = session.page("/").await;

    let document = Html::parse_document(&html);
    let amounts = select(
        &document,
        &format!("#segment_{category} [data-donut-chart-target='amount']"),
    );
    assert!(!amounts.is_empty());
    assert!(
        text(amounts[0]).starts_with("Lei\u{a0}1,235"),
        "{}",
        text(amounts[0])
    );
}

#[tokio::test]
async fn dashboard_sankey_shows_investment_contributions_as_invested_when_they_are_not_spending() {
    let session = DashboardSession::signed_in().await;
    set_contributions_as_spending(&session, false).await;
    let account = session.checking("Sankey Invested Checking").await;
    let shopping = session.category("Shopping", None).await;
    let salary = session.category("Salary", None).await;
    let today = kernel::period::today_in("UTC");
    session
        .transaction_in(account, today, -1000, Some(salary))
        .await;
    session
        .transaction_in(account, today, 100, Some(shopping))
        .await;
    session
        .transaction_of_kind(account, today, 400, None, "investment_contribution", "USD")
        .await;

    let data = sankey(&session.page("/").await);

    let invested = node(&data, "invested_node").expect("invested node");
    assert!(invested["value"].as_f64().unwrap() >= 400.0);
    assert_eq!("Invested", invested["name"]);
    assert!(data["nodes"].as_array().unwrap().iter().all(|node| {
        !(node["id"].as_str().unwrap().starts_with("expense_") && node["value"] == 400.0)
    }));
}

#[tokio::test]
async fn dashboard_sankey_balances_a_deficit_when_outflows_exceed_income() {
    let session = DashboardSession::signed_in().await;
    set_contributions_as_spending(&session, false).await;
    let account = session.checking("Sankey Deficit Checking").await;
    let shopping = session.category("Shopping", None).await;
    let salary = session.category("Salary", None).await;
    let today = kernel::period::today_in("UTC");
    session
        .transaction_in(account, today, -1000, Some(salary))
        .await;
    session
        .transaction_in(account, today, 700, Some(shopping))
        .await;
    session
        .transaction_of_kind(account, today, 500, None, "investment_contribution", "USD")
        .await;

    let data = sankey(&session.page("/").await);

    assert!(node(&data, "surplus_node").is_none());
    let deficit = node(&data, "deficit_node").expect("deficit node");
    assert_eq!("Deficit", deficit["name"]);
    let nodes = data["nodes"].as_array().unwrap();
    let center = nodes
        .iter()
        .position(|n| n["id"] == "cash_flow_node")
        .unwrap();
    let inflow = flow_sum(&data, "target", center);
    let outflow = flow_sum(&data, "source", center);
    assert!((outflow - inflow).abs() < 0.01, "{outflow} vs {inflow}");
    assert!(deficit["value"].as_f64().unwrap() >= 200.0);
}

#[tokio::test]
async fn dashboard_sankey_nodes_carry_a_stable_filter_value_including_opposite_direction_subcategories()
 {
    let session = DashboardSession::signed_in().await;
    let account = session.checking("Sankey Filter Checking").await;
    let shopping = session.category("Shopping", None).await;
    let rebate = session.category("Rebate Program", Some(shopping)).await;
    let today = kernel::period::today_in("UTC");
    // The parent nets as an expense; the subcategory nets as income (more refunded than spent),
    // which routes it into its own standalone node.
    session
        .transaction_in(account, today, 100, Some(shopping))
        .await;
    session
        .transaction_in(account, today, -30, Some(rebate))
        .await;

    let data = sankey(&session.page("/").await);

    let opposite = data["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|node| node["id"].as_str().unwrap().starts_with("income_sub_"))
        .expect("an opposite-direction subcategory node");
    assert_eq!("Rebate Program", opposite["filter_value"]);
    let parent = node(&data, &format!("expense_{shopping}")).expect("parent node");
    assert_eq!("Shopping", parent["filter_value"]);
}
