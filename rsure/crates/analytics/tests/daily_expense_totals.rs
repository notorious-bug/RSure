//! Port of Sure's `test/models/income_statement/daily_expense_totals_test.rb`.

#[path = "support/stats.rs"]
mod stats_support;
mod support;

use std::collections::HashMap;

use analytics::income_statement::daily_expense_totals::DailyExpenseTotals;
use analytics::scope::{FamilyScope, TransactionScope};
use chrono::NaiveDate;
use rust_decimal::Decimal;
use stats_support::*;
use support::*;
use uuid::Uuid;

struct Setup {
    w: World,
    checking: Uuid,
}

async fn setup() -> Setup {
    let w = world().await;
    let checking = w.account("Checking", "Depository", "USD", 5000).await;
    Setup { w, checking }
}

fn nine_days_period() -> kernel::period::Period {
    period(days_ago(9), today())
}

async fn daily_series(
    s: &Setup,
) -> Vec<analytics::income_statement::daily_expense_totals::DailyTotal> {
    statement(&s.w)
        .await
        .daily_expense_series(&nine_days_period(), None)
        .await
        .unwrap()
}

fn by_date(
    rows: &[analytics::income_statement::daily_expense_totals::DailyTotal],
) -> HashMap<NaiveDate, Decimal> {
    rows.iter().map(|row| (row.date, row.total)).collect()
}

#[tokio::test]
async fn groups_expense_totals_by_day() {
    let s = setup().await;
    s.w.transaction(txn(s.checking, 100).date(days_ago(2)))
        .await;
    s.w.transaction(txn(s.checking, 50).date(days_ago(2))).await;
    s.w.transaction(txn(s.checking, 25)).await;

    let series = daily_series(&s).await;
    let totals = by_date(&series);

    assert_eq!(series.len(), 2);
    assert_eq!(totals[&days_ago(2)], n(150));
    assert_eq!(totals[&today()], n(25));
}

#[tokio::test]
async fn excludes_income_budget_excluded_kinds_and_pending_transactions() {
    let s = setup().await;
    s.w.transaction(txn(s.checking, -500)).await; // income
    s.w.transaction(txn(s.checking, 40).kind("funds_movement"))
        .await;
    s.w.transaction(txn(s.checking, 30).kind("cc_payment"))
        .await;
    s.w.transaction(
        txn(s.checking, 20).extra(serde_json::json!({ "simplefin": { "pending": true } })),
    )
    .await;
    s.w.transaction(txn(s.checking, 10)).await;

    let series = daily_series(&s).await;

    assert_eq!(series.len(), 1);
    assert_eq!(series[0].total, n(10));
}

#[tokio::test]
async fn excludes_entries_marked_as_excluded() {
    let s = setup().await;
    s.w.transaction(txn(s.checking, 100).excluded()).await;
    s.w.transaction(txn(s.checking, 10)).await;

    assert_eq!(daily_series(&s).await[0].total, n(10));
}

#[tokio::test]
async fn counts_loan_payments_and_investment_contributions_as_expenses() {
    let s = setup().await;
    s.w.transaction(txn(s.checking, -200).kind("loan_payment"))
        .await;
    s.w.transaction(txn(s.checking, -300).kind("investment_contribution"))
        .await;

    assert_eq!(daily_series(&s).await[0].total, n(500));
}

#[tokio::test]
async fn converts_foreign_currency_amounts_at_the_days_exchange_rate() {
    let s = setup().await;
    let eur = s.w.account("EUR Checking", "Depository", "EUR", 1000).await;
    s.w.exchange_rate(today(), "EUR", "USD", "2").await;
    s.w.transaction(txn(eur, 100).currency("EUR")).await;

    assert_eq!(daily_series(&s).await[0].total, n(200));
}

#[tokio::test]
async fn uses_the_latest_earlier_rate_when_the_days_rate_is_missing() {
    let s = setup().await;
    let eur = s.w.account("EUR Checking", "Depository", "EUR", 1000).await;
    s.w.exchange_rate(days_ago(30), "EUR", "USD", "2").await;
    s.w.transaction(txn(eur, 100).currency("EUR")).await;

    assert_eq!(daily_series(&s).await[0].total, n(200));
}

// Counted at 1 it read as 100 (#3640).
#[tokio::test]
async fn leaves_out_an_expense_in_a_currency_with_no_rate_at_all() {
    let s = setup().await;
    let eur = s.w.account("EUR Checking", "Depository", "EUR", 1000).await;
    s.w.transaction(txn(eur, 100).currency("EUR")).await;
    s.w.transaction(txn(s.checking, 10)).await;

    assert_eq!(daily_series(&s).await[0].total, n(10));
}

#[tokio::test]
async fn returns_days_in_chronological_order() {
    let s = setup().await;
    s.w.transaction(txn(s.checking, 10)).await;
    s.w.transaction(txn(s.checking, 20).date(days_ago(3))).await;

    let dates: Vec<NaiveDate> = daily_series(&s).await.iter().map(|row| row.date).collect();
    assert_eq!(dates, vec![days_ago(3), today()]);
}

#[tokio::test]
async fn splits_each_days_expense_total_by_category_when_asked() {
    let s = setup().await;
    let food = s.w.category("Food", None).await;
    s.w.transaction(txn(s.checking, 100).category(food)).await;
    s.w.transaction(txn(s.checking, 50).category(food)).await;
    s.w.transaction(txn(s.checking, 25)).await;
    s.w.transaction(txn(s.checking, -500).category(food)).await; // income

    let db = db_of(&s.w);
    let family: FamilyScope = FamilyScope::load(&s.w, s.w.family_id, today())
        .await
        .unwrap();
    let period = nine_days_period();
    let scope = TransactionScope::family(s.w.family_id)
        .visible()
        .excluding_pending()
        .in_period(period.start_date(), period.end_date());
    let rows = DailyExpenseTotals::new(&family, scope, None)
        .call_by_category(&db)
        .await
        .unwrap();

    let by_category: HashMap<Option<Uuid>, Decimal> = rows
        .iter()
        .map(|row| (row.category_id, row.total))
        .collect();
    assert_eq!(
        by_category,
        HashMap::from([(Some(food), n(150)), (None, n(25))])
    );
    assert_eq!(total_of_category(&rows), total_of(&daily_series(&s).await));
}

fn total_of_category(
    rows: &[analytics::income_statement::daily_expense_totals::CategoryDailyTotal],
) -> Decimal {
    rows.iter().map(|row| row.total).sum()
}
