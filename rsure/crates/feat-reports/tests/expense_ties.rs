#[path = "../../analytics/tests/support/mod.rs"]
mod support;

use analytics::{income_statement::IncomeStatement, scope::FamilyScope};
use chrono::NaiveDate;
use feat_reports::report_transactions::{
    BreakdownSort, ReportTransactions, SortDirection, TransactionFilters,
};
use kernel::period::Period;
use support::{txn, world};

#[tokio::test]
async fn family_currency_candidates_precede_foreign_candidates_at_equal_amounts() {
    let world = world().await;
    let date = NaiveDate::from_ymd_opt(2026, 1, 10).unwrap();
    let usd = world.account("Checking", "Depository", "USD", 5000).await;
    let eur = world.account("Paris", "Depository", "EUR", 0).await;
    world.exchange_rate(date, "EUR", "USD", "2").await;
    world
        .transaction(txn(eur, 50).currency("EUR").date(date))
        .await;
    world.transaction(txn(usd, 100).date(date)).await;

    let db = (*world.db).clone();
    let scope = FamilyScope::load(&db, world.family_id, date).await.unwrap();
    let statement = IncomeStatement::new(db, scope, None);
    let period = Period::custom(date, date).unwrap();
    let report = ReportTransactions::load(
        &statement,
        &period,
        &TransactionFilters::default(),
        BreakdownSort::Amount,
        SortDirection::Desc,
        1,
    )
    .await
    .unwrap();
    assert_eq!(report.biggest_expenses.len(), 1);
    assert_eq!(report.biggest_expenses[0].account_id, usd);
}
