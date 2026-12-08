//! Port of the DailyExpenseTotals, FamilyStats and CategoryStats tests of Sure's
//! `test/models/income_statement/scoped_transactions_query_equivalence_test.rb`: each refactored
//! query must return what its pre-refactor implementation returned, over the same data and the
//! same option matrix. The Totals test and its legacy oracle are ported with the totals.

#[path = "support/legacy_stats.rs"]
mod legacy_stats;
#[path = "support/stats.rs"]
mod stats_support;
mod support;

use analytics::income_statement::category_stats::CategoryStats;
use analytics::income_statement::daily_expense_totals::DailyExpenseTotals;
use analytics::income_statement::family_stats::{FamilyStats, Interval};
use analytics::scope::{FamilyScope, TransactionScope};
use chrono::NaiveDate;
use legacy_stats::{legacy_category_stats, legacy_daily_expense_totals, legacy_family_stats};
use rust_decimal::Decimal;
use stats_support::*;
use support::*;
use uuid::Uuid;

type CategoryRow = (Option<Uuid>, String, Option<Decimal>, Option<Decimal>);

struct Setup {
    w: World,
    checking: Uuid,
    savings: Uuid,
}

/// Unscoped, scoped to a subset of accounts, and scoped to nothing.
fn account_id_options(s: &Setup) -> Vec<Option<Vec<Uuid>>> {
    vec![None, Some(vec![s.checking, s.savings]), Some(Vec::new())]
}

fn statement_period() -> kernel::period::Period {
    period(days_ago(45), today())
}

/// The production scope both implementations read: `family.transactions.visible.excluding_pending
/// .in_period(@period)`.
fn transactions_scope(family: &FamilyScope) -> TransactionScope {
    let period = statement_period();
    TransactionScope::family(family.id)
        .visible()
        .excluding_pending()
        .in_period(period.start_date(), period.end_date())
}

async fn setup() -> Setup {
    let w = world().await;
    let checking = w.account("Checking", "Depository", "USD", 5000).await;
    let savings = w.account("Savings", "Depository", "USD", 1000).await;
    let eur = w.account("EUR Checking", "Depository", "EUR", 1000).await;
    let retirement = w.account("401k", "Investment", "USD", 10000).await;
    set_investment_subtype(&w, retirement, "401k").await;
    let unreported = w.account("Off the books", "Depository", "USD", 100).await;
    exclude_from_reports(&w, unreported).await;

    let food = w.category("Food", None).await;
    let groceries = w.category("Groceries", Some(food)).await;

    // Spread across two calendar months (and weeks) so interval grouping varies.
    w.transaction(txn(checking, 100).category(food).date(days_ago(40)))
        .await;
    w.transaction(txn(checking, 50).category(groceries).date(days_ago(5)))
        .await;
    w.transaction(txn(checking, -500).date(days_ago(5))).await; // income
    w.transaction(txn(checking, -200).kind("loan_payment").date(days_ago(5)))
        .await;
    w.transaction(
        txn(checking, -300)
            .kind("investment_contribution")
            .date(days_ago(5)),
    )
    .await;
    w.transaction(txn(checking, 30).kind("funds_movement").date(days_ago(5)))
        .await;
    w.transaction(txn(checking, 25).excluded().date(days_ago(5)))
        .await;
    w.transaction(txn(checking, 60).label("Transfer").date(days_ago(5)))
        .await;
    w.transaction(
        txn(checking, 20)
            .extra(serde_json::json!({ "simplefin": { "pending": true } }))
            .date(days_ago(5)),
    )
    .await;

    w.transaction(txn(savings, 75).date(days_ago(10))).await;

    w.exchange_rate(days_ago(5), "EUR", "USD", "2").await;
    w.transaction(txn(eur, 40).currency("EUR").date(days_ago(5)))
        .await;
    // Its own rate, so the legacy copy (no rate: 1) and the current rule (no rate that day: the
    // nearest stored one) convert it the same way.
    w.exchange_rate(days_ago(10), "EUR", "USD", "1.5").await;
    w.transaction(txn(eur, 10).currency("EUR").date(days_ago(10)))
        .await;

    w.transaction(txn(retirement, 300).date(days_ago(5))).await; // tax-advantaged, excluded
    w.transaction(txn(unreported, 45).date(days_ago(5))).await; // exclude_from_reports, excluded

    Setup {
        w,
        checking,
        savings,
    }
}

/// Sorted by the rows' debug text, since GROUP BY does not order its output.
fn normalized<T: std::fmt::Debug>(mut rows: Vec<T>) -> Vec<String> {
    let mut keys: Vec<String> = rows.drain(..).map(|row| format!("{row:?}")).collect();
    keys.sort();
    keys
}

#[tokio::test]
async fn daily_expense_totals_matches_its_pre_refactor_implementation_across_its_option_matrix() {
    let s = setup().await;
    let family = family(&s.w).await;
    let db = db_of(&s.w);
    let scope = transactions_scope(&family);

    for included in account_id_options(&s) {
        let included_ids = included.as_deref();
        let legacy = legacy_daily_expense_totals(&db, &family, &scope, included_ids)
            .await
            .unwrap();
        let refactored = DailyExpenseTotals::new(&family, scope.clone(), included_ids)
            .call(&db)
            .await
            .unwrap();

        let legacy_rows: Vec<(NaiveDate, Decimal)> =
            legacy.into_iter().map(|row| (row.day, row.total)).collect();
        let refactored_rows: Vec<(NaiveDate, Decimal)> = refactored
            .into_iter()
            .map(|row| (row.date, row.total))
            .collect();
        if included.is_none() {
            // Guards against both sides matching by both being empty.
            assert!(!refactored_rows.is_empty());
        }
        assert_eq!(
            normalized(legacy_rows),
            normalized(refactored_rows),
            "DailyExpenseTotals (included_account_ids: {included:?}) returned different rows"
        );
    }
}

#[tokio::test]
async fn family_stats_matches_its_pre_refactor_implementation_across_its_option_matrix() {
    let s = setup().await;
    let family = family(&s.w).await;
    let db = db_of(&s.w);

    for interval in [Interval::Month, Interval::Week] {
        for account_ids in account_id_options(&s) {
            let ids = account_ids.as_deref();
            let legacy = legacy_family_stats(&db, &family, interval, ids)
                .await
                .unwrap();
            let refactored = FamilyStats::new(&family, interval, ids)
                .call(&db)
                .await
                .unwrap();

            let legacy_rows: Vec<(String, Option<Decimal>, Option<Decimal>)> = legacy
                .into_iter()
                .map(|row| (row.classification, row.median, row.avg))
                .collect();
            let refactored_rows: Vec<(String, Option<Decimal>, Option<Decimal>)> = refactored
                .into_iter()
                .map(|row| (row.classification, row.median, row.avg))
                .collect();
            assert_eq!(
                normalized(legacy_rows),
                normalized(refactored_rows),
                "FamilyStats (interval: {interval:?}, account_ids: {account_ids:?}) returned different rows"
            );
        }
    }
}

#[tokio::test]
async fn category_stats_matches_its_pre_refactor_implementation_across_its_option_matrix() {
    let s = setup().await;
    let family = family(&s.w).await;
    let db = db_of(&s.w);

    for interval in [Interval::Month, Interval::Week] {
        for account_ids in account_id_options(&s) {
            let ids = account_ids.as_deref();
            let legacy = legacy_category_stats(&db, &family, interval, ids)
                .await
                .unwrap();
            let refactored = CategoryStats::new(&family, interval, ids)
                .call(&db)
                .await
                .unwrap();

            let legacy_rows: Vec<CategoryRow> = legacy
                .into_iter()
                .map(|row| (row.category_id, row.classification, row.median, row.avg))
                .collect();
            let refactored_rows: Vec<CategoryRow> = refactored
                .into_iter()
                .map(|row| (row.category_id, row.classification, row.median, row.avg))
                .collect();
            assert_eq!(
                normalized(legacy_rows),
                normalized(refactored_rows),
                "CategoryStats (interval: {interval:?}, account_ids: {account_ids:?}) returned different rows"
            );
        }
    }
}
