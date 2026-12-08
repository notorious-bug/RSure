//! Port of Sure's `test/models/income_statement/cash_flow_test.rb`.
//!
//! Skipped: "reads account and exchange rate freshness once for the complete report". It stubs
//! `Rails.cache` and counts the `MAX(updated_at)` statements that build its cache keys. Report
//! caching is out of scope for RSure, so there is no such query to count.

#[path = "support/cashflow.rs"]
mod cashflow;
mod support;

use analytics::income_statement::cash_flow::{CashFlow, CashFlowError};
use cashflow::*;
use kernel::test_support::identify;
use serde_json::Value;
use support::{World, today, txn, world};
use uuid::Uuid;

struct Fixture {
    w: World,
    account: Uuid,
    month: chrono::NaiveDate,
}

async fn setup() -> Fixture {
    let w = world().await;
    let account = w.account("Checking", "Depository", "USD", 5000).await;
    Fixture {
        w,
        account,
        month: date(2024, 2, 1),
    }
}

/// `CashFlow.new(IncomeStatement.new(@family), month:, as_of:).as_json`.
async fn summary_result(
    w: &World,
    month: chrono::NaiveDate,
    as_of: chrono::NaiveDate,
) -> Result<Value, CashFlowError> {
    let statement = make_statement(w, today()).await;
    let cash_flow = CashFlow::new(&statement, month, as_of, "UTC", false)?;
    Ok(serde_json::to_value(cash_flow.build().await?).expect("json"))
}

async fn summary(w: &World, month: chrono::NaiveDate, as_of: chrono::NaiveDate) -> Value {
    summary_result(w, month, as_of).await.expect("summary")
}

#[tokio::test]
async fn uses_server_reporting_rules_and_exact_decimal_amounts() {
    let f = setup().await;
    let w = &f.w;
    let a = f.account;
    let month = f.month;
    w.transaction(txn(a, -1000).date(month)).await;
    w.transaction(txn(a, 0).amount("12.345").date(month)).await;
    w.transaction(txn(a, -20).date(month).kind("loan_payment"))
        .await;
    w.transaction(txn(a, 900).date(month).kind("cc_payment"))
        .await;
    w.transaction(txn(a, 800).date(month).excluded()).await;
    w.transaction(txn(a, 700).date(month).extra(serde_json::json!({
        "simplefin": { "pending": true }
    })))
    .await;
    let result = summary(w, month, date(2024, 3, 5)).await;

    assert_eq!(result["income"], "1000.0");
    assert_eq!(result["spending"], "32.345");
    assert_eq!(result["net_savings"], "967.655");
    assert_eq!(result["spending_comparison"]["current_total"], "32.345");
    assert_eq!(result["savings_rate"], "96.7655");
}

#[tokio::test]
async fn fills_every_day_and_compares_current_month_to_the_same_elapsed_day() {
    let f = setup().await;
    let a = f.account;
    f.w.transaction(txn(a, 10).date(date(2024, 1, 10))).await;
    f.w.transaction(txn(a, 90).date(date(2024, 1, 31))).await;
    let result = summary(&f.w, f.month, date(2024, 2, 15)).await;
    let comparison = &result["spending_comparison"];

    assert_eq!(comparison["current"].as_array().unwrap().len(), 15);
    assert_eq!(comparison["previous"].as_array().unwrap().len(), 31);
    assert_eq!(comparison["comparison_total"], "10.0");
    assert_eq!(
        comparison["previous"].as_array().unwrap().last().unwrap()["amount"],
        "100.0"
    );
    assert_eq!(comparison["comparison_end_date"], "2024-01-15");
}

#[tokio::test]
async fn historical_leap_month_retains_full_previous_month_and_null_rate_without_income() {
    let f = setup().await;
    let result = summary(&f.w, f.month, date(2024, 3, 5)).await;

    assert!(result["savings_rate"].is_null());
    assert_eq!(
        result["spending_comparison"]["current"]
            .as_array()
            .unwrap()
            .len(),
        29
    );
    assert_eq!(
        result["spending_comparison"]["previous"]
            .as_array()
            .unwrap()
            .len(),
        31
    );
    assert_eq!(
        result["spending_comparison"]["comparison_end_date"],
        "2024-01-31"
    );
}

#[tokio::test]
async fn rejects_future_and_nonfirst_month() {
    let f = setup().await;
    let future = summary_result(&f.w, date(2025, 1, 1), date(2024, 3, 5)).await;
    assert!(matches!(future, Err(CashFlowError::InvalidMonth)));
    let nonfirst = summary_result(&f.w, date(2024, 2, 2), date(2024, 3, 5)).await;
    assert!(matches!(nonfirst, Err(CashFlowError::InvalidMonth)));
}

#[tokio::test]
async fn does_not_include_another_family() {
    let f = setup().await;
    f.w.transaction(txn(identify("depository"), 100).date(f.month))
        .await;
    let result = summary(&f.w, f.month, date(2024, 3, 5)).await;
    assert_eq!(result["spending"], "0.0");
}

#[tokio::test]
async fn reports_fx_converted_values_without_rounding_to_currency_minor_units() {
    let f = setup().await;
    let eur = f.w.account("EUR", "Depository", "EUR", 0).await;
    f.w.exchange_rate(f.month, "EUR", "USD", "1.2345").await;
    f.w.transaction(txn(eur, 10).currency("EUR").date(f.month))
        .await;
    let result = summary(&f.w, f.month, date(2024, 3, 5)).await;

    assert_eq!(result["spending"], "12.345");
    assert_eq!(result["spending_comparison"]["current_total"], "12.345");
}

#[tokio::test]
async fn savings_rate_may_be_negative_and_currency_remains_attached() {
    let f = setup().await;
    set_family_currency(&f.w, "JPY").await;
    set_account_currency(&f.w, f.account, "JPY").await;
    f.w.transaction(txn(f.account, -100).currency("JPY").date(f.month))
        .await;
    f.w.transaction(txn(f.account, 150).currency("JPY").date(f.month))
        .await;
    let result = summary(&f.w, f.month, date(2024, 3, 5)).await;

    assert_eq!(result["currency"], "JPY");
    assert_eq!(result["savings_rate"], "-50.0");
}
