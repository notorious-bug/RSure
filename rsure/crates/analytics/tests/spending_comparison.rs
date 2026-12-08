//! Port of Sure's `test/models/income_statement/spending_comparison_test.rb`.

#[path = "support/cashflow.rs"]
mod cashflow;
mod support;

use analytics::income_statement::spending_comparison::{self, Row, SpendingComparison};
use cashflow::*;
use chrono::{Datelike, Days, Months, NaiveDate};
use kernel::period::Period;
use rust_decimal::Decimal;
use support::{World, today, txn, world};
use uuid::Uuid;

struct Fixture {
    w: World,
    account: Uuid,
    salary: Uuid,
    food: Uuid,
    groceries: Uuid,
    travel: Uuid,
    period: Period,
    baseline_start: NaiveDate,
}

async fn setup() -> Fixture {
    let w = world().await;
    let account = w.account("Checking", "Depository", "USD", 5000).await;
    let salary = w.category("Salary", None).await;
    let food = w.category("Food", None).await;
    let groceries = w.category("Groceries", Some(food)).await;
    let travel = w.category("Travel", None).await;
    let period = period(date(2026, 9, 1), date(2026, 9, 30));
    let baseline_start = date(2026, 9, 1)
        .checked_sub_months(Months::new(12))
        .unwrap();
    Fixture {
        w,
        account,
        salary,
        food,
        groceries,
        travel,
        period,
        baseline_start,
    }
}

fn plus_months(date: NaiveDate, months: u32) -> NaiveDate {
    date.checked_add_months(Months::new(months)).unwrap()
}

fn plus_days(date: NaiveDate, days: u64) -> NaiveDate {
    date.checked_add_days(Days::new(days)).unwrap()
}

/// `comparison(history_start:, as_of:)` over the September period.
async fn compare(f: &Fixture, history_start: NaiveDate, as_of: NaiveDate) -> SpendingComparison {
    compare_period(f, &f.period, history_start, as_of).await
}

async fn compare_period(
    f: &Fixture,
    period: &Period,
    history_start: NaiveDate,
    as_of: NaiveDate,
) -> SpendingComparison {
    // The statement's "today" is the comparison's as_of, so no test transaction is scheduled.
    let statement = make_statement(&f.w, as_of).await;
    SpendingComparison::load(&statement, period, Some(history_start), as_of, None)
        .await
        .expect("spending comparison")
}

/// `comparison` with the Sure defaults: history from the period's start, as of 15 October 2026.
async fn comparison(f: &Fixture) -> SpendingComparison {
    compare(f, f.period.start_date(), date(2026, 10, 15)).await
}

fn row_of(result: &SpendingComparison, category: Uuid) -> &Row {
    result
        .rows
        .iter()
        .find(|row| row.category.id == Some(category))
        .expect("a row for the category")
}

fn approx(actual: Decimal, expected: Decimal, tolerance: Decimal) {
    assert!(
        (actual - expected).abs() <= tolerance,
        "expected {expected} within {tolerance} of {actual}"
    );
}

fn normal_for(baseline_total: i64, period_days: i64, baseline_days: i64) -> Decimal {
    Decimal::from(baseline_total) * Decimal::from(period_days) / Decimal::from(baseline_days)
}

#[tokio::test]
async fn history_starts_at_the_first_transaction_that_counts_not_an_excluded_one_or_a_valuation() {
    let f = setup().await;
    let food = f.food;
    let a = f.account;
    f.w.transaction(txn(a, 40).date(date(2024, 1, 10)).category(food).excluded())
        .await;
    opening_anchor(&f.w, a, date(2023, 6, 1), 5000).await;
    f.w.transaction(txn(a, 25).date(date(2026, 3, 2)).category(food))
        .await;

    let statement = make_statement(&f.w, today()).await;
    assert_eq!(
        spending_comparison::history_start(&statement)
            .await
            .unwrap(),
        Some(date(2026, 3, 2))
    );
}

#[tokio::test]
async fn spending_is_net_of_refunds_and_spending_on_the_parent_gets_its_own_row() {
    let f = setup().await;
    let a = f.account;
    f.w.transaction(txn(a, 300).date(date(2026, 9, 5)).category(f.groceries))
        .await;
    f.w.transaction(txn(a, -100).date(date(2026, 9, 9)).category(f.groceries))
        .await;
    f.w.transaction(txn(a, 50).date(date(2026, 9, 12)).category(f.food))
        .await;
    f.w.transaction(txn(a, -2000).date(date(2026, 9, 15)).category(f.salary))
        .await;

    let result = comparison(&f).await;
    let food = row_of(&result, f.food);

    assert_eq!(food.total, Decimal::from(250));
    let mut subcategories: Vec<(String, Decimal)> = food
        .subcategories
        .iter()
        .map(|sub| (sub.category.name.clone(), sub.total))
        .collect();
    subcategories.sort();
    assert_eq!(
        subcategories,
        vec![
            ("Food".to_string(), Decimal::from(50)),
            ("Groceries".to_string(), Decimal::from(200)),
        ]
    );
    assert!(
        !result
            .rows
            .iter()
            .any(|row| row.category.id == Some(f.salary)),
        "income categories are not spending"
    );
}

#[tokio::test]
async fn as_json_gives_decimal_strings_filter_values_and_the_parents_own_spending() {
    let f = setup().await;
    let a = f.account;
    for i in 0..12 {
        let on = plus_days(plus_months(f.baseline_start, i), 3);
        f.w.transaction(txn(a, 100).date(on).category(f.groceries))
            .await;
    }
    f.w.transaction(txn(a, 150).date(date(2026, 9, 5)).category(f.groceries))
        .await;
    f.w.transaction(txn(a, 50).date(date(2026, 9, 12)).category(f.food))
        .await;

    let result = compare(&f, f.baseline_start, date(2026, 10, 15)).await;
    let json = serde_json::to_value(result.as_json()).unwrap();
    let food = json["categories"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == f.food.to_string())
        .unwrap();

    assert_eq!(json["currency"], "USD");
    assert_eq!(
        json["period"],
        serde_json::json!({ "start_date": "2026-09-01", "end_date": "2026-09-30" })
    );
    assert_eq!(json["comparable"], true);
    assert_eq!(food["total"], "200.0");
    assert_eq!(food["filter_value"], "Food");
    let normal = normal_for(1200, 30, 365);
    approx(dec_of(&food["normal"]), normal, Decimal::new(1, 12));
    let ratio = (Decimal::from(200) - normal) / normal;
    assert_eq!(dec_of(&food["ratio"]), kernel::money::round(ratio, 4));
    assert_eq!(json["in_progress"], false);
    let subcategories: Vec<(String, String, bool)> = food["subcategories"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| {
            (
                s["id"].as_str().unwrap().to_string(),
                s["total"].as_str().unwrap().to_string(),
                s["direct"].as_bool().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        subcategories,
        vec![
            (f.groceries.to_string(), "150.0".to_string(), false),
            (f.food.to_string(), "50.0".to_string(), true),
        ]
    );
}

#[tokio::test]
async fn as_json_without_history_has_no_normal() {
    let f = setup().await;
    f.w.transaction(txn(f.account, 80).date(date(2026, 9, 5)))
        .await;

    let result = comparison(&f).await;
    let json = serde_json::to_value(result.as_json()).unwrap();
    let categories = json["categories"].as_array().unwrap();

    assert_eq!(categories.len(), 1);
    let uncategorized = &categories[0];
    assert_eq!(json["comparable"], false);
    assert!(json["baseline_period"].is_null());
    assert!(json["normal_total"].is_null());
    assert!(uncategorized["normal"].is_null());
    assert_eq!(uncategorized["filter_value"], "__uncategorized__");
}

#[tokio::test]
async fn an_unfinished_period_compares_with_the_same_days_of_earlier_months() {
    let f = setup().await;
    let a = f.account;
    // 10 a day for the year before September, and on pace by 10 September.
    let mut day = date(2025, 9, 1);
    while day <= date(2026, 8, 31) {
        if day.day() <= 30 {
            f.w.transaction(txn(a, 10).date(day).category(f.travel))
                .await;
        }
        day = plus_days(day, 1);
    }
    for d in 1..=10 {
        f.w.transaction(txn(a, 10).date(date(2026, 9, d)).category(f.travel))
            .await;
    }

    let result = compare(&f, f.baseline_start, date(2026, 9, 10)).await;
    let travel = row_of(&result, f.travel);

    assert!(result.in_progress());
    assert_eq!(result.period.end_date(), date(2026, 9, 10));
    assert_eq!(travel.total, Decimal::from(100));
    approx(
        travel.ratio().unwrap_or_default(),
        Decimal::ZERO,
        Decimal::new(1, 2),
    );
}

#[tokio::test]
async fn an_unfinished_quarter_compares_only_with_days_before_it() {
    let f = setup().await;
    let a = f.account;
    let quarter = period(date(2026, 10, 1), date(2026, 12, 31));
    // 10 a day for the year before the quarter, 30 a day in it: three times normal.
    let mut day = date(2025, 10, 1);
    while day < date(2026, 10, 1) {
        f.w.transaction(txn(a, 10).date(day).category(f.travel))
            .await;
        day = plus_days(day, 1);
    }
    let mut day = date(2026, 10, 1);
    while day <= date(2026, 12, 20) {
        f.w.transaction(txn(a, 30).date(day).category(f.travel))
            .await;
        day = plus_days(day, 1);
    }

    let result = compare_period(&f, &quarter, date(2025, 10, 1), date(2026, 12, 20)).await;

    approx(
        row_of(&result, f.travel).ratio().unwrap_or_default(),
        Decimal::from(2),
        Decimal::new(1, 2),
    );
}

#[tokio::test]
async fn a_bill_paid_on_the_1st_reads_as_normal_early_in_the_month() {
    let f = setup().await;
    let a = f.account;
    for i in 0..12 {
        f.w.transaction(
            txn(a, 1000)
                .date(plus_months(date(2025, 9, 1), i))
                .category(f.travel),
        )
        .await;
    }
    f.w.transaction(txn(a, 1000).date(date(2026, 9, 1)).category(f.travel))
        .await;

    let result = compare(&f, f.baseline_start, date(2026, 9, 5)).await;
    let travel = row_of(&result, f.travel);

    approx(
        travel.normal.unwrap_or_default(),
        Decimal::from(1000),
        Decimal::new(1, 2),
    );
    approx(
        travel.ratio().unwrap_or_default(),
        Decimal::ZERO,
        Decimal::new(1, 4),
    );
}

#[tokio::test]
async fn history_starts_after_early_transfers_and_pending_transactions() {
    let f = setup().await;
    let a = f.account;
    f.w.transaction(txn(a, 40).date(date(2024, 1, 10)).kind("funds_movement"))
        .await;
    f.w.transaction(
        txn(a, 40)
            .date(date(2024, 2, 10))
            .category(f.food)
            .extra(serde_json::json!({ "simplefin": { "pending": true } })),
    )
    .await;
    f.w.transaction(txn(a, 25).date(date(2026, 3, 2)).category(f.food))
        .await;

    let statement = make_statement(&f.w, today()).await;
    assert_eq!(
        spending_comparison::history_start(&statement)
            .await
            .unwrap(),
        Some(date(2026, 3, 2))
    );
}

#[tokio::test]
async fn history_skips_early_investment_contributions_when_investing_isnt_spending() {
    let f = setup().await;
    let a = f.account;
    f.w.transaction(
        txn(a, 500)
            .date(date(2024, 1, 10))
            .kind("investment_contribution"),
    )
    .await;
    f.w.transaction(txn(a, 25).date(date(2026, 3, 2)).category(f.food))
        .await;

    let statement = make_statement(&f.w, today()).await;
    assert_eq!(
        spending_comparison::history_start(&statement)
            .await
            .unwrap(),
        Some(date(2024, 1, 10))
    );

    set_investment_contributions_as_spending(&f.w, false).await;
    // A statement built after the update, as `IncomeStatement.new(@family.reload)` is.
    let statement = make_statement(&f.w, today()).await;
    assert_eq!(
        spending_comparison::history_start(&statement)
            .await
            .unwrap(),
        Some(date(2026, 3, 2))
    );
}

#[tokio::test]
async fn changes_list_the_parents_that_moved_by_at_least_1_most_increased_first() {
    let f = setup().await;
    let a = f.account;
    for i in 0..12 {
        let on = plus_days(plus_months(f.baseline_start, i), 3);
        f.w.transaction(txn(a, 100).date(on).category(f.food)).await;
        f.w.transaction(txn(a, 100).date(on).category(f.travel))
            .await;
    }
    f.w.transaction(txn(a, 300).date(date(2026, 9, 5)).category(f.food))
        .await;

    let result = compare(&f, f.baseline_start, date(2026, 10, 15)).await;
    let changes = result.changes();

    let ids: Vec<Option<Uuid>> = changes.iter().map(|row| row.category.id).collect();
    assert_eq!(ids, vec![Some(f.food), Some(f.travel)]);
    assert!(changes.first().unwrap().change().unwrap() > Decimal::ZERO);
    assert!(changes.last().unwrap().change().unwrap() < Decimal::ZERO);
}

#[tokio::test]
async fn normal_is_the_year_before_the_period_scaled_to_the_periods_length() {
    let f = setup().await;
    let a = f.account;
    for i in 0..12 {
        let on = plus_days(plus_months(f.baseline_start, i), 3);
        f.w.transaction(txn(a, 100).date(on).category(f.groceries))
            .await;
    }
    f.w.transaction(txn(a, 300).date(date(2026, 9, 5)).category(f.groceries))
        .await;

    let result = compare(&f, f.baseline_start, date(2026, 10, 15)).await;
    let food = row_of(&result, f.food);
    let expected_normal = normal_for(1200, 30, 365);

    approx(
        food.normal.unwrap_or_default(),
        expected_normal,
        Decimal::new(1, 2),
    );
    approx(
        food.change().unwrap_or_default(),
        Decimal::from(300) - expected_normal,
        Decimal::new(1, 2),
    );
    approx(
        food.ratio().unwrap_or_default(),
        (Decimal::from(300) - expected_normal) / expected_normal,
        Decimal::new(1, 4),
    );
    assert_eq!(
        result.baseline_period.as_ref().unwrap().start_date(),
        date(2025, 9, 1)
    );
}

#[tokio::test]
async fn a_short_history_shortens_the_baseline_instead_of_diluting_normal() {
    let f = setup().await;
    let a = f.account;
    for i in 0..3 {
        f.w.transaction(
            txn(a, 90)
                .date(plus_months(date(2026, 6, 10), i))
                .category(f.travel),
        )
        .await;
    }
    f.w.transaction(txn(a, 90).date(date(2026, 9, 10)).category(f.travel))
        .await;

    let result = compare(&f, date(2026, 6, 1), date(2026, 10, 15)).await;
    let travel = row_of(&result, f.travel);

    assert_eq!(
        result.baseline_period.as_ref().unwrap().start_date(),
        date(2026, 6, 1)
    );
    approx(
        travel.normal.unwrap_or_default(),
        Decimal::from(270) * Decimal::from(30) / Decimal::from(92),
        Decimal::new(1, 2),
    );
}

#[tokio::test]
async fn without_enough_earlier_history_there_is_no_normal() {
    let f = setup().await;
    f.w.transaction(
        txn(f.account, 300)
            .date(date(2026, 9, 5))
            .category(f.groceries),
    )
    .await;

    let result = compare(&f, date(2026, 8, 20), date(2026, 10, 15)).await;
    let first = result.rows.first().unwrap();

    assert!(!result.comparable());
    assert!(first.normal.is_none());
    assert!(first.ratio().is_none());
    assert!(result.normal_total().is_none());
}

#[tokio::test]
async fn a_category_with_spending_only_in_the_baseline_shows_as_spending_nothing_now() {
    let f = setup().await;
    let a = f.account;
    f.w.transaction(txn(a, 600).date(date(2026, 3, 1)).category(f.travel))
        .await;
    f.w.transaction(txn(a, 300).date(date(2026, 9, 5)).category(f.groceries))
        .await;

    let result = compare(&f, f.baseline_start, date(2026, 10, 15)).await;
    let travel = row_of(&result, f.travel);

    assert_eq!(travel.total, Decimal::ZERO);
    assert!(travel.normal.unwrap_or_default() > Decimal::ZERO);
    assert!(travel.change().unwrap_or_default() < Decimal::ZERO);
}

#[tokio::test]
async fn a_subcategory_refunded_below_zero_doesnt_make_the_others_overstate_the_parent() {
    let f = setup().await;
    let a = f.account;
    let bakery = f.w.category("Bakery", Some(f.food)).await;
    f.w.transaction(txn(a, 100).date(date(2026, 9, 5)).category(f.groceries))
        .await;
    f.w.transaction(txn(a, -60).date(date(2026, 9, 6)).category(bakery))
        .await;

    let result = comparison(&f).await;
    let food = row_of(&result, f.food);

    assert_eq!(food.total, Decimal::from(40));
    let subs: Vec<(Option<Uuid>, Decimal)> = food
        .subcategories
        .iter()
        .map(|sub| (sub.category.id, sub.total))
        .collect();
    assert_eq!(subs, vec![(Some(f.food), Decimal::from(40))]);
}

#[tokio::test]
async fn uncategorized_spending_is_its_own_row() {
    let f = setup().await;
    f.w.transaction(txn(f.account, 40).date(date(2026, 9, 5)))
        .await;

    let result = comparison(&f).await;

    assert!(
        result
            .rows
            .iter()
            .any(|row| row.category.is_uncategorized() && row.total == Decimal::from(40))
    );
}
