//! Port of Sure's `test/models/income_statement/expense_category_filter_test.rb`.

#[path = "support/stats.rs"]
mod stats_support;
mod support;

use analytics::income_statement::IncomeStatement;
use analytics::income_statement::expense_category_filter::{CategoryFilter, ExpenseCategoryFilter};
use analytics::scope::FamilyScope;
use kernel::period::Period;
use stats_support::*;
use support::*;
use uuid::Uuid;

struct Setup {
    w: World,
    food: Uuid,
    groceries: Uuid,
    dining: Uuid,
    rent: Uuid,
    unused: Uuid,
    period: Period,
}

/// The filter's periods are in June 2026. This suite's clock is fixed in March, so the family's
/// `today` is moved past them; otherwise the June entries would still be scheduled.
async fn statement_after_june(w: &World) -> IncomeStatement {
    let mut family = FamilyScope::load(w, w.family_id, today()).await.unwrap();
    family.today = ymd(2026, 7, 1);
    IncomeStatement::new(db_of(w), family, None)
}

async fn setup() -> Setup {
    let w = world().await;
    let checking = w.account("Checking", "Depository", "USD", 5000).await;
    let food = w.category("Food", None).await;
    let groceries = w.category("Groceries", Some(food)).await;
    let dining = w.category("Dining", Some(food)).await;
    let rent = w.category("Rent", None).await;
    let unused = w.category("Unused", None).await;

    w.transaction(txn(checking, 40).category(groceries).date(ymd(2026, 6, 10)))
        .await;
    w.transaction(txn(checking, 900).category(rent).date(ymd(2026, 6, 1)))
        .await;
    w.transaction(txn(checking, 5).date(ymd(2026, 6, 2))).await;

    Setup {
        w,
        food,
        groceries,
        dining,
        rent,
        unused,
        period: period(ymd(2026, 6, 1), ymd(2026, 6, 30)),
    }
}

async fn build_filter(
    s: &Setup,
    category_ids: Option<Vec<CategoryFilter>>,
) -> ExpenseCategoryFilter {
    let statement = statement_after_june(&s.w).await;
    ExpenseCategoryFilter::new(&statement, std::slice::from_ref(&s.period), category_ids)
        .await
        .unwrap()
}

fn values(filter: &ExpenseCategoryFilter) -> Vec<CategoryFilter> {
    filter.options.iter().map(|option| option.value).collect()
}

fn checked_values(filter: &ExpenseCategoryFilter) -> Vec<CategoryFilter> {
    filter
        .options
        .iter()
        .filter(|option| option.checked)
        .map(|option| option.value)
        .collect()
}

#[tokio::test]
async fn offers_every_group_with_spending_whole_uncategorized_first_all_checked_when_nothing_is_picked()
 {
    let s = setup().await;
    let filter = build_filter(&s, None).await;

    assert_eq!(
        values(&filter),
        vec![
            CategoryFilter::Uncategorized,
            CategoryFilter::Category(s.food),
            CategoryFilter::Category(s.dining),
            CategoryFilter::Category(s.groceries),
            CategoryFilter::Category(s.rent),
        ]
    );
    assert!(filter.options.iter().all(|option| option.checked));
    assert!(filter.options.iter().all(|option| option.live));
    assert_eq!(filter.category_ids, None);
}

#[tokio::test]
async fn a_selection_covering_every_option_resolves_to_unfiltered() {
    let s = setup().await;
    let filter = build_filter(
        &s,
        Some(vec![
            CategoryFilter::Uncategorized,
            CategoryFilter::Category(s.food),
            CategoryFilter::Category(s.rent),
        ]),
    )
    .await;

    assert!(filter.options.iter().all(|option| option.checked));
    assert_eq!(filter.category_ids, None);
}

#[tokio::test]
async fn a_subcategory_alone_leaves_its_parent_and_siblings_unchecked() {
    let s = setup().await;
    let filter = build_filter(&s, Some(vec![CategoryFilter::Category(s.groceries)])).await;

    assert_eq!(
        checked_values(&filter),
        vec![CategoryFilter::Category(s.groceries)]
    );
    assert_eq!(
        filter.category_ids,
        Some(vec![CategoryFilter::Category(s.groceries)])
    );
}

#[tokio::test]
async fn a_picked_category_with_no_spending_is_listed_not_live_and_keeps_the_filter() {
    let s = setup().await;
    let filter = build_filter(&s, Some(vec![CategoryFilter::Category(s.unused)])).await;

    let unused = filter
        .options
        .iter()
        .find(|option| option.value == CategoryFilter::Category(s.unused))
        .unwrap();
    assert!(unused.checked);
    assert!(!unused.live);
    assert_eq!(
        filter.category_ids,
        Some(vec![CategoryFilter::Category(s.unused)])
    );
}

#[tokio::test]
async fn selected_count_counts_a_parent_as_its_subcategories_so_narrowing_a_group_lowers_it() {
    let s = setup().await;

    // Food (both subcategories) + Rent.
    let all = build_filter(
        &s,
        Some(vec![
            CategoryFilter::Category(s.food),
            CategoryFilter::Category(s.groceries),
            CategoryFilter::Category(s.dining),
            CategoryFilter::Category(s.rent),
        ]),
    )
    .await;
    assert_eq!(all.selected_count(), 3);

    // One subcategory unchecked, which unchecks Food too.
    let narrowed = build_filter(
        &s,
        Some(vec![
            CategoryFilter::Category(s.groceries),
            CategoryFilter::Category(s.rent),
        ]),
    )
    .await;
    assert_eq!(narrowed.selected_count(), 2);

    let uncategorized = build_filter(&s, Some(vec![CategoryFilter::Uncategorized])).await;
    assert_eq!(uncategorized.selected_count(), 1);
}
