//! Port of the Totals case of `test/models/income_statement/scoped_transactions_query_equivalence_test.rb`:
//! the refactored `IncomeStatement::Totals` must return the rows of its pre-refactor implementation
//! over the same data and option matrix. The other three cases of that file belong to the stats port.

#[path = "support/legacy_totals.rs"]
mod legacy_totals;
mod support;
#[path = "support/totals.rs"]
mod totals_support;

use analytics::income_statement::totals::Totals;
use analytics::scope::{FamilyScope, ScopedQuery, TransactionScope};
use chrono::Duration;
use kernel::period::Period;
use serde_json::json;
use support::*;
use totals_support::*;
use uuid::Uuid;

#[tokio::test]
async fn totals_matches_its_pre_refactor_implementation_across_its_option_matrix() {
    let w = world().await;
    let family = w.family_id;
    let checking = add_account(&w, AccountSpec::new(family, "Checking", "Depository", 5000)).await;
    let savings = add_account(&w, AccountSpec::new(family, "Savings", "Depository", 1000)).await;
    let eur = add_account(
        &w,
        AccountSpec::new(family, "EUR Checking", "Depository", 1000),
    )
    .await;
    let retirement = add_account(
        &w,
        AccountSpec::new(family, "401k", "Investment", 10000).subtype("401k"),
    )
    .await;
    let unreported = add_account(
        &w,
        AccountSpec::new(family, "Off the books", "Depository", 100).excluded_from_reports(),
    )
    .await;
    let food = w.category("Food", None).await;
    let groceries = w.category("Groceries", Some(food)).await;

    let days = |n: i64| today() - Duration::days(n);
    w.transaction(txn(checking, 100).date(days(40)).category(food))
        .await;
    w.transaction(txn(checking, 50).date(days(5)).category(groceries))
        .await;
    w.transaction(txn(checking, -500).date(days(5))).await;
    w.transaction(txn(checking, -200).date(days(5)).kind("loan_payment"))
        .await;
    w.transaction(
        txn(checking, -300)
            .date(days(5))
            .kind("investment_contribution"),
    )
    .await;
    w.transaction(txn(checking, 30).date(days(5)).kind("funds_movement"))
        .await;
    w.transaction(txn(checking, 25).date(days(5)).excluded())
        .await;
    let transfer = w.transaction(txn(checking, 60).date(days(5))).await;
    set_transaction_label(&w, transfer, "Transfer").await;
    let pending = w.transaction(txn(checking, 20).date(days(5))).await;
    set_pending_flag(&w, pending, json!({ "simplefin": { "pending": true } })).await;
    w.transaction(txn(savings, 75).date(days(10))).await;

    w.exchange_rate(days(5), "EUR", "USD", "2").await;
    w.transaction(txn(eur, 40).currency("EUR").date(days(5)))
        .await;
    // Its own rate, so the legacy copy and the current rule convert it the same way.
    w.exchange_rate(days(10), "EUR", "USD", "1.5").await;
    w.transaction(txn(eur, 10).currency("EUR").date(days(10)))
        .await;

    w.transaction(txn(retirement, 300).date(days(5))).await;
    w.transaction(txn(unreported, 45).date(days(5))).await;

    let period = Period::custom(days(45), today()).expect("ordered range");
    let scope = TransactionScope::family(family)
        .visible()
        .excluding_pending()
        .in_period(period.start_date(), period.end_date());
    let statement_scope = FamilyScope::load(&pool(&w), family, today()).await.unwrap();
    let db = pool(&w);

    let account_options: [Option<Vec<Uuid>>; 3] =
        [None, Some(vec![checking, savings]), Some(vec![])];
    for include_trades in [true, false] {
        for included in &account_options {
            let included_ref = included.as_deref();
            let legacy =
                legacy_totals::call(&db, &statement_scope, &scope, include_trades, included_ref)
                    .await
                    .unwrap();
            let query = ScopedQuery {
                family: &statement_scope,
                account_ids: included_ref,
            };
            let totals = Totals::new(query, scope.clone());
            let totals = if include_trades {
                totals
            } else {
                totals.transactions_only()
            };
            let refactored = totals.call(&db).await.unwrap();

            let mut legacy_rows: Vec<String> = legacy
                .iter()
                .map(|r| {
                    format!(
                        "{:?}",
                        (
                            r.parent_category_id,
                            r.category_id,
                            &r.classification,
                            r.total,
                            r.transactions_count,
                            r.is_uncategorized_investment
                        )
                    )
                })
                .collect();
            // any_converted has no legacy counterpart: a NULL total is the legacy NULL.
            let mut refactored_rows: Vec<String> = refactored
                .iter()
                .map(|r| {
                    format!(
                        "{:?}",
                        (
                            r.parent_category_id,
                            r.category_id,
                            &r.classification,
                            r.any_converted.then_some(r.total),
                            r.transactions_count,
                            r.is_uncategorized_investment
                        )
                    )
                })
                .collect();
            legacy_rows.sort();
            refactored_rows.sort();
            assert_eq!(
                legacy_rows, refactored_rows,
                "Totals (include_trades: {include_trades}, included_account_ids: {included:?})"
            );
        }
    }
}
