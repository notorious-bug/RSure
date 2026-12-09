//! Ports of the stats tests in Sure's `test/models/income_statement_test.rb`: the family and
//! category median and average, the daily series narrowed by category, and the category ids
//! it offers. Totals tests are ported separately.

#[path = "support/stats.rs"]
mod stats_support;
mod support;

use std::collections::HashSet;

use analytics::income_statement::IncomeStatement;
use analytics::income_statement::category_stats::CategoryStats;
use analytics::income_statement::expense_category_filter::CategoryFilter;
use analytics::income_statement::family_stats::{FamilyStats, Interval};
use analytics::scope::FamilyScope;
use stats_support::*;
use support::*;
use uuid::Uuid;

async fn series_total(
    statement: &analytics::income_statement::IncomeStatement,
    category_ids: Option<&[CategoryFilter]>,
) -> rust_decimal::Decimal {
    let rows = statement
        .daily_expense_series(&last_30_days(), category_ids)
        .await
        .unwrap();
    total_of(&rows)
}

#[tokio::test]
async fn daily_series_narrows_to_categories_a_parent_covering_its_subcategories() {
    let w = world().await;
    let l = ledger(&w).await;
    let rent = w.category("Rent", None).await;
    w.transaction(txn(l.checking, 50).category(l.food)).await;
    w.transaction(txn(l.checking, 700).category(rent)).await;
    w.transaction(txn(l.checking, 15)).await;
    let s = statement(&w).await;

    assert_eq!(
        series_total(&s, Some(&[CategoryFilter::Category(l.food)])).await,
        n(50 + 200 + 300 + 400)
    );
    assert_eq!(
        series_total(&s, Some(&[CategoryFilter::Category(l.groceries)])).await,
        n(200 + 300 + 400)
    );
    assert_eq!(
        series_total(&s, Some(&[CategoryFilter::Uncategorized])).await,
        n(15)
    );
    assert_eq!(
        series_total(
            &s,
            Some(&[
                CategoryFilter::Category(rent),
                CategoryFilter::Uncategorized
            ])
        )
        .await,
        n(700 + 15)
    );
    assert_eq!(
        series_total(
            &s,
            Some(&[
                CategoryFilter::Category(l.food),
                CategoryFilter::Category(rent),
                CategoryFilter::Uncategorized
            ])
        )
        .await,
        series_total(&s, None).await
    );
}

#[tokio::test]
async fn daily_expense_category_ids_list_the_categories_with_spending_nil_for_uncategorized() {
    let w = world().await;
    let l = ledger(&w).await;
    w.transaction(txn(l.checking, 15)).await;
    let s = statement(&w).await;

    let ids = s.daily_expense_category_ids(&last_30_days()).await.unwrap();

    // The income category's only transaction is income, and Food has spending only through
    // its subcategory.
    let expected: HashSet<Option<Uuid>> = [Some(l.groceries), None].into_iter().collect();
    assert_eq!(ids.into_iter().collect::<HashSet<_>>(), expected);
}

// Ported without Sure's cache assertions: the Mocha expectation that one `DailyExpenseTotals`
// query serves every selection, and the `Rails.cache` it relies on, are out of scope. The
// selections' values and the category ids are checked against the database instead.
#[tokio::test]
async fn category_filtered_daily_series_share_one_cached_query_per_period_whatever_the_selection() {
    let w = world().await;
    let l = ledger(&w).await;
    w.transaction(txn(l.checking, 15)).await;
    let s = statement(&w).await;

    assert_eq!(
        series_total(&s, Some(&[CategoryFilter::Category(l.food)])).await,
        n(900)
    );
    assert_eq!(
        series_total(&s, Some(&[CategoryFilter::Uncategorized])).await,
        n(15)
    );
    let ids: HashSet<Option<Uuid>> = s
        .daily_expense_category_ids(&last_30_days())
        .await
        .unwrap()
        .into_iter()
        .collect();
    assert_eq!(ids, [Some(l.groceries), None].into_iter().collect());
}

#[tokio::test]
async fn calculates_median_expense_correctly_with_known_dataset() {
    let w = world().await;
    let l = ledger(&w).await;
    clear_entries(&w).await;
    for amount in [100, 200, 300, 400, 500] {
        w.transaction(txn(l.checking, amount).category(l.groceries))
            .await;
    }

    // All in one month: the monthly total is 1500.
    let s = statement(&w).await;
    assert_eq!(
        s.median_expense(Interval::Month, None).await.unwrap(),
        n(1500)
    );
}

#[tokio::test]
async fn median_avg_expense_ignore_scheduled_future_dated_entries() {
    let w = world().await;
    let l = ledger(&w).await;
    clear_entries(&w).await;
    w.transaction(txn(l.checking, 100).category(l.groceries))
        .await;
    w.transaction(txn(l.checking, 300).category(l.groceries))
        .await;

    let baseline = statement(&w).await;
    let baseline_median = baseline
        .median_expense(Interval::Month, None)
        .await
        .unwrap();
    let baseline_avg = baseline.avg_expense(Interval::Month, None).await.unwrap();

    // A scheduled bill next month would otherwise open a partial-month bucket.
    w.transaction(
        txn(l.checking, 999_999)
            .category(l.groceries)
            .date(months_after(today(), 1)),
    )
    .await;

    let with_scheduled = statement(&w).await;
    assert_eq!(
        with_scheduled
            .median_expense(Interval::Month, None)
            .await
            .unwrap(),
        baseline_median
    );
    assert_eq!(
        with_scheduled
            .avg_expense(Interval::Month, None)
            .await
            .unwrap(),
        baseline_avg
    );
}

#[tokio::test]
async fn calculates_median_income_correctly_with_known_dataset() {
    let w = world().await;
    let l = ledger(&w).await;
    clear_entries(&w).await;
    for amount in [-200, -300, -400, -500, -600] {
        w.transaction(txn(l.checking, amount).category(l.income))
            .await;
    }

    // All in one month: the monthly income is 2000.
    let s = statement(&w).await;
    assert_eq!(s.median_income(Interval::Month).await.unwrap(), n(2000));
}

#[tokio::test]
async fn calculates_average_expense_correctly_with_known_dataset() {
    let w = world().await;
    let l = ledger(&w).await;
    clear_entries(&w).await;
    for amount in [100, 200, 300] {
        w.transaction(txn(l.checking, amount).category(l.groceries))
            .await;
    }

    let s = statement(&w).await;
    assert_eq!(s.avg_expense(Interval::Month, None).await.unwrap(), n(600));
}

#[tokio::test]
async fn a_month_with_nothing_convertible_is_skipped_by_the_average_and_median() {
    let w = world().await;
    let l = ledger(&w).await;
    clear_entries(&w).await;
    let krw = w.account("KRW Checking", "Depository", "KRW", 0).await;

    w.transaction(
        txn(l.checking, 100)
            .category(l.groceries)
            .date(this_month()),
    )
    .await;
    w.transaction(
        txn(krw, 130_000)
            .currency("KRW")
            .category(l.groceries)
            .date(months_before(this_month(), 1)),
    )
    .await;

    let s = statement(&w).await;
    assert_eq!(s.avg_expense(Interval::Month, None).await.unwrap(), n(100));
    assert_eq!(
        s.median_expense(Interval::Month, None).await.unwrap(),
        n(100)
    );
    assert_eq!(
        s.avg_expense(Interval::Month, Some(l.groceries))
            .await
            .unwrap(),
        n(100)
    );
}

#[tokio::test]
async fn a_month_with_nothing_convertible_between_measurable_months_is_left_out_of_the_category_average()
 {
    let w = world().await;
    let l = ledger(&w).await;
    clear_entries(&w).await;
    let krw = w.account("KRW Checking", "Depository", "KRW", 0).await;

    w.transaction(
        txn(l.checking, 100)
            .category(l.groceries)
            .date(months_before(this_month(), 2)),
    )
    .await;
    w.transaction(
        txn(krw, 130_000)
            .currency("KRW")
            .category(l.groceries)
            .date(months_before(this_month(), 1)),
    )
    .await;
    w.transaction(
        txn(l.checking, 100)
            .category(l.groceries)
            .date(this_month()),
    )
    .await;

    let s = statement(&w).await;
    assert_eq!(
        s.avg_expense(Interval::Month, Some(l.groceries))
            .await
            .unwrap(),
        n(100)
    );
    assert_eq!(
        s.median_expense(Interval::Month, Some(l.groceries))
            .await
            .unwrap(),
        n(100)
    );
}

#[tokio::test]
async fn calculates_category_specific_median_expense() {
    let w = world().await;
    let l = ledger(&w).await;
    clear_entries(&w).await;
    let other_food = w.category("Restaurants", Some(l.food)).await;

    for amount in [100, 300, 500] {
        w.transaction(txn(l.checking, amount).category(l.groceries))
            .await;
    }
    for amount in [50, 150] {
        w.transaction(txn(l.checking, amount).category(other_food))
            .await;
    }

    let s = statement(&w).await;
    assert_eq!(
        s.median_expense(Interval::Month, Some(l.groceries))
            .await
            .unwrap(),
        n(900)
    );
    assert_eq!(
        s.median_expense(Interval::Month, Some(other_food))
            .await
            .unwrap(),
        n(200)
    );
}

#[tokio::test]
async fn calculates_category_specific_average_expense() {
    let w = world().await;
    let l = ledger(&w).await;
    clear_entries(&w).await;
    for amount in [100, 200, 300] {
        w.transaction(txn(l.checking, amount).category(l.groceries))
            .await;
    }

    let s = statement(&w).await;
    assert_eq!(
        s.avg_expense(Interval::Month, Some(l.groceries))
            .await
            .unwrap(),
        n(600)
    );
}

#[tokio::test]
async fn category_average_counts_months_without_spending_as_zero() {
    let w = world().await;
    let l = ledger(&w).await;
    clear_entries(&w).await;
    let first_month = months_before(this_month(), 4);
    let other_food = w.category("Restaurants", Some(l.food)).await;

    // Groceries spends 300 once in four months; restaurants spends every month.
    w.transaction(txn(l.checking, 300).category(l.groceries).date(first_month))
        .await;
    for i in 0..4 {
        w.transaction(
            txn(l.checking, 50)
                .category(other_food)
                .date(months_after(first_month, i)),
        )
        .await;
    }

    let s = statement(&w).await;
    assert_eq!(
        s.avg_expense(Interval::Month, Some(l.groceries))
            .await
            .unwrap(),
        n(75)
    );
    // The median stays the typical month with spending, so the budget hint is not 0.
    assert_eq!(
        s.median_expense(Interval::Month, Some(l.groceries))
            .await
            .unwrap(),
        n(300)
    );
    assert_eq!(
        s.avg_expense(Interval::Month, Some(other_food))
            .await
            .unwrap(),
        n(50)
    );
}

#[tokio::test]
async fn category_average_starts_at_the_categorys_first_month_not_the_familys() {
    let w = world().await;
    let l = ledger(&w).await;
    clear_entries(&w).await;

    // Years of income history, one mistyped 1997 entry, and a new category.
    w.transaction(txn(l.checking, -5).category(l.income).date(ymd(1997, 5, 1)))
        .await;
    for i in 1..=24 {
        w.transaction(
            txn(l.checking, -3000)
                .category(l.income)
                .date(months_before(this_month(), i)),
        )
        .await;
    }
    for i in 1..=2 {
        w.transaction(
            txn(l.checking, 1000)
                .category(l.groceries)
                .date(months_before(this_month(), i)),
        )
        .await;
    }

    let s = statement(&w).await;
    assert_eq!(
        s.avg_expense(Interval::Month, Some(l.groceries))
            .await
            .unwrap(),
        n(1000)
    );
}

#[tokio::test]
async fn category_average_does_not_count_the_unfinished_current_month_until_it_has_spending() {
    let w = world().await;
    let l = ledger(&w).await;
    clear_entries(&w).await;

    for i in 1..=3 {
        w.transaction(
            txn(l.checking, 100)
                .category(l.groceries)
                .date(months_before(this_month(), i)),
        )
        .await;
    }
    w.transaction(txn(l.checking, -3000).category(l.income).date(this_month()))
        .await;

    let s = statement(&w).await;
    assert_eq!(
        s.avg_expense(Interval::Month, Some(l.groceries))
            .await
            .unwrap(),
        n(100)
    );
}

#[tokio::test]
async fn category_average_covers_at_most_the_last_12_months() {
    let w = world().await;
    let l = ledger(&w).await;
    clear_entries(&w).await;
    let childcare = w.category("Childcare", None).await;
    let old_kids = w.category("Kids (old)", None).await;

    // A mistyped 1997 date, a one-off use 5 years ago, and a merged-in category from 4 years ago.
    w.transaction(
        txn(l.checking, 5)
            .category(l.groceries)
            .date(ymd(1997, 5, 1)),
    )
    .await;
    w.transaction(
        txn(l.checking, 200)
            .category(childcare)
            .date(month_ago_plus_three_days(60)),
    )
    .await;
    w.transaction(
        txn(l.checking, 50)
            .category(old_kids)
            .date(month_ago_plus_three_days(48)),
    )
    .await;
    for i in 1..=6 {
        w.transaction(
            txn(l.checking, 300)
                .category(l.groceries)
                .date(month_ago_plus_three_days(i)),
        )
        .await;
    }
    for i in 1..=3 {
        w.transaction(
            txn(l.checking, 1000)
                .category(childcare)
                .date(month_ago_plus_three_days(i)),
        )
        .await;
    }
    for i in 1..=3 {
        w.transaction(
            txn(l.checking, 1000)
                .category(l.food)
                .date(month_ago_plus_three_days(i)),
        )
        .await;
    }
    replace_and_destroy_category(&w, old_kids, l.food).await;

    let s = statement(&w).await;
    assert_eq!(
        s.avg_expense(Interval::Month, Some(l.groceries))
            .await
            .unwrap(),
        n(150)
    );
    assert_eq!(
        s.avg_expense(Interval::Month, Some(childcare))
            .await
            .unwrap(),
        n(250)
    );
    assert_eq!(
        s.avg_expense(Interval::Month, Some(l.food)).await.unwrap(),
        n(250)
    );
}

#[tokio::test]
async fn category_average_with_current_month_spending_still_covers_at_most_12_months() {
    let w = world().await;
    let l = ledger(&w).await;
    clear_entries(&w).await;
    for i in 1..=12 {
        w.transaction(
            txn(l.checking, 100)
                .category(l.groceries)
                .date(months_before(this_month(), i)),
        )
        .await;
    }
    w.transaction(
        txn(l.checking, 220)
            .category(l.groceries)
            .date(this_month()),
    )
    .await;

    // Months -11 .. -1 and the current month: (11 * 100 + 220) / 12.
    let s = statement(&w).await;
    assert_eq!(
        s.avg_expense(Interval::Month, Some(l.groceries))
            .await
            .unwrap(),
        n(110)
    );
}

#[tokio::test]
async fn a_refund_in_the_current_month_does_not_move_the_categorys_expense_window() {
    let w = world().await;
    let l = ledger(&w).await;
    clear_entries(&w).await;
    for i in 1..=3 {
        w.transaction(
            txn(l.checking, 300)
                .category(l.groceries)
                .date(months_before(this_month(), i)),
        )
        .await;
    }
    w.transaction(
        txn(l.checking, -50)
            .category(l.groceries)
            .date(this_month()),
    )
    .await;

    let s = statement(&w).await;
    assert_eq!(
        s.avg_expense(Interval::Month, Some(l.groceries))
            .await
            .unwrap(),
        n(300)
    );
}

#[tokio::test]
async fn category_average_after_months_without_any_activity_covers_the_12_months_up_to_the_current_one()
 {
    let w = world().await;
    let l = ledger(&w).await;
    clear_entries(&w).await;
    // Spending in months -18 .. -7, nothing in months -6 .. -1, then the current month.
    for i in 0..12 {
        w.transaction(
            txn(l.checking, 100)
                .category(l.groceries)
                .date(months_before(this_month(), i + 7)),
        )
        .await;
    }
    w.transaction(
        txn(l.checking, 100)
            .category(l.groceries)
            .date(this_month()),
    )
    .await;

    // Months -11 .. 0: months -11 .. -7 and the current month have 100.
    let s = statement(&w).await;
    assert_eq!(
        s.avg_expense(Interval::Month, Some(l.groceries))
            .await
            .unwrap(),
        n(50)
    );
}

#[tokio::test]
async fn category_average_covers_the_last_12_periods_for_weekly_intervals() {
    let w = world().await;
    let l = ledger(&w).await;
    clear_entries(&w).await;
    let this_week = beginning_of_week(today());
    for i in 1..=70 {
        w.transaction(
            txn(l.checking, 70)
                .category(l.groceries)
                .date(this_week - chrono::Duration::weeks(i)),
        )
        .await;
    }

    let s = statement(&w).await;
    assert_eq!(
        s.avg_expense(Interval::Week, Some(l.groceries))
            .await
            .unwrap(),
        n(70)
    );
}

#[tokio::test]
async fn weekly_category_average_with_current_week_spending_still_covers_at_most_12_weeks() {
    let w = world().await;
    let l = ledger(&w).await;
    clear_entries(&w).await;
    let this_week = beginning_of_week(today());
    for i in 1..=20 {
        let amount = if i == 12 { 1300 } else { 100 };
        w.transaction(
            txn(l.checking, amount)
                .category(l.groceries)
                .date(this_week - chrono::Duration::weeks(i)),
        )
        .await;
    }
    w.transaction(txn(l.checking, 220).category(l.groceries).date(this_week))
        .await;

    // Weeks -11 .. -1 and the current week; week -12 (1300) is outside the window.
    let s = statement(&w).await;
    assert_eq!(
        s.avg_expense(Interval::Week, Some(l.groceries))
            .await
            .unwrap(),
        n(110)
    );
}

#[tokio::test]
async fn different_intervals_return_different_statistical_results_with_multi_period_data() {
    let w = world().await;
    let l = ledger(&w).await;
    clear_entries(&w).await;

    // Week 1: 100, 200. Week 2: 400, 600. Week 3: 800.
    w.transaction(
        txn(l.checking, 100)
            .category(l.groceries)
            .date(days_ago(21)),
    )
    .await;
    w.transaction(
        txn(l.checking, 200)
            .category(l.groceries)
            .date(days_ago(21) + chrono::Duration::days(1)),
    )
    .await;
    w.transaction(
        txn(l.checking, 400)
            .category(l.groceries)
            .date(days_ago(14)),
    )
    .await;
    w.transaction(
        txn(l.checking, 600)
            .category(l.groceries)
            .date(days_ago(14) + chrono::Duration::days(1)),
    )
    .await;
    w.transaction(txn(l.checking, 800).category(l.groceries).date(days_ago(7)))
        .await;

    let s = statement(&w).await;
    let month_median = s.median_expense(Interval::Month, None).await.unwrap();
    let week_median = s.median_expense(Interval::Week, None).await.unwrap();

    assert_ne!(month_median, week_median);
    assert!(month_median > rust_decimal::Decimal::ZERO);
    assert!(week_median > rust_decimal::Decimal::ZERO);
}

#[tokio::test]
async fn handles_empty_dataset_gracefully() {
    let w = world().await;
    let family_id = insert_empty_family(&w).await;
    let family = FamilyScope::load(&w, family_id, today()).await.unwrap();
    let s = IncomeStatement::new(db_of(&w), family, None);

    assert_eq!(s.median_expense(Interval::Month, None).await.unwrap(), n(0));
    assert_eq!(s.median_income(Interval::Month).await.unwrap(), n(0));
    assert_eq!(s.avg_expense(Interval::Month, None).await.unwrap(), n(0));
}

#[tokio::test]
async fn handles_category_not_found_gracefully() {
    let w = world().await;
    let _ = ledger(&w).await;
    let s = statement(&w).await;
    let missing = Uuid::from_u128(99_999);

    assert_eq!(
        s.median_expense(Interval::Month, Some(missing))
            .await
            .unwrap(),
        n(0)
    );
    assert_eq!(
        s.avg_expense(Interval::Month, Some(missing)).await.unwrap(),
        n(0)
    );
}

// Sure's helper also checks totals; those are ported with the totals tests.
async fn assert_statement_leaves_out_flagged_expense(flag: &str) {
    let w = world().await;
    let l = ledger(&w).await;
    w.transaction(
        txn(l.checking, 250)
            .category(l.groceries)
            .extra(serde_json::json!({ "plaid": { "pending": flag } })),
    )
    .await;

    let s = statement(&w).await;
    assert_eq!(
        s.median_expense(Interval::Month, None).await.unwrap(),
        n(900)
    );
    assert_eq!(s.avg_expense(Interval::Month, None).await.unwrap(), n(900));
    assert_eq!(
        s.median_expense(Interval::Month, Some(l.groceries))
            .await
            .unwrap(),
        n(900)
    );
}

#[tokio::test]
async fn a_pending_flag_postgresql_cannot_cast_neither_raises_nor_counts() {
    assert_statement_leaves_out_flagged_expense("maybe").await;
}

#[tokio::test]
async fn a_no_pending_flag_is_pending_as_transaction_pending_says() {
    assert_statement_leaves_out_flagged_expense("no").await;
}

#[tokio::test]
async fn empty_account_ids_returns_no_results_for_category_stats() {
    let w = world().await;
    let family = family(&w).await;
    let none: &[Uuid] = &[];
    let rows = CategoryStats::new(&family, Interval::Month, Some(none))
        .call(&db_of(&w))
        .await
        .unwrap();
    assert!(rows.is_empty());
}

#[tokio::test]
async fn empty_account_ids_returns_no_results_for_family_stats() {
    let w = world().await;
    let family = family(&w).await;
    let none: &[Uuid] = &[];
    let rows = FamilyStats::new(&family, Interval::Month, Some(none))
        .call(&db_of(&w))
        .await
        .unwrap();
    assert!(rows.is_empty());
}
