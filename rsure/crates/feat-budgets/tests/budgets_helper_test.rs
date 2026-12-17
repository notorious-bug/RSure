//! Port of Sure's `BudgetsHelperTest` (`test/helpers/budgets_helper_test.rb`): the on-track and
//! over-budget sections of the categories wizard, and the budget-level over-budget check.
//!
//! All four tests are ported. Sure's fixtures (`families(:dylan_family)`, `budgets(:one)`) are
//! used as they are; the fourth test builds a new family, as Sure does.
mod common;

use chrono::{Datelike, NaiveDate, Utc};
use common::{World, family_info, label, today, txn, world_of};
use feat_budgets::budget::Budget;
use feat_budgets::helper::{budget_categories_view_state, budget_has_over_budget};
use kernel::db::Db;
use rust_decimal::Decimal;
use uuid::Uuid;

/// `Category.create! name:, parent:, color:, lucide_icon:, family:`, with a unique name.
async fn category(w: &World, name: &str, parent: Option<Uuid>, color: &str) -> Uuid {
    let name = format!("{name} {}", Uuid::new_v4());
    sqlx::query_scalar(
        "INSERT INTO categories (family_id, name, color, lucide_icon, parent_id, created_at, updated_at) \
         VALUES ($1, $2, $3, 'utensils', $4, now(), now()) RETURNING id",
    )
    .bind(w.family_id)
    .bind(name)
    .bind(color)
    .bind(parent)
    .fetch_one(&*w.db)
    .await
    .unwrap()
}

/// `BudgetCategory.create! budget:, category:, budgeted_spending:, currency: "USD"`.
async fn line(db: &Db, budget: Uuid, category: Uuid, budgeted: i64) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO budget_categories (budget_id, category_id, budgeted_spending, currency, created_at, updated_at) \
         VALUES ($1, $2, $3, 'USD', now(), now()) RETURNING id",
    )
    .bind(budget)
    .bind(category)
    .bind(Decimal::from(budgeted))
    .fetch_one(db)
    .await
    .unwrap()
}

/// `budgets(:one)` loaded as the family's budget of the current month.
async fn load(w: &World, budget: Uuid) -> Budget {
    let family = family_info(w).await;
    Budget::load(&w.db, &family, budget).await.unwrap()
}

/// Sure: test/helpers/budgets_helper_test.rb: "hides inheriting subcategory with no budget and no spending from on-track section"
#[tokio::test]
async fn hides_inheriting_subcategory_with_no_budget_and_no_spending_from_on_track_section() {
    let w = world_of("dylan_family").await;
    let budget = label("one");
    let parent = category(&w, "Helper Parent", None, "#4da568").await;
    let child = category(&w, "Helper Child", Some(parent), "#6172F3").await;
    let parent_line = line(&w, budget, parent, 200).await;
    line(&w, budget, child, 0).await;

    let loaded = load(&w, budget).await;
    let state = budget_categories_view_state(&loaded);
    let group = state
        .on_track_groups
        .iter()
        .find(|g| g.budget_category.id == parent_line)
        .expect("parent group is on track");

    assert!(group.budget_subcategories.is_empty());
}

/// Sure: test/helpers/budgets_helper_test.rb: "shows inheriting subcategory in on-track section when it has spending"
#[tokio::test]
async fn shows_inheriting_subcategory_in_on_track_section_when_it_has_spending() {
    let w = world_of("dylan_family").await;
    let budget = label("one");
    let parent = category(&w, "Helper Parent", None, "#4da568").await;
    let child = category(&w, "Helper Child", Some(parent), "#6172F3").await;
    line(&w, budget, parent, 200).await;
    line(&w, budget, child, 0).await;
    w.transaction(txn(label("depository"), 25).category(child))
        .await;

    let loaded = load(&w, budget).await;
    let state = budget_categories_view_state(&loaded);
    let group = state
        .on_track_groups
        .iter()
        .find(|g| g.budget_category.category_id == Some(parent))
        .expect("parent group is on track");

    assert!(
        group
            .budget_subcategories
            .iter()
            .any(|sub| sub.category_id == Some(child))
    );
}

/// Sure: test/helpers/budgets_helper_test.rb: "keeps group when only subcategory is over budget"
#[tokio::test]
async fn keeps_group_when_only_subcategory_is_over_budget() {
    let w = world_of("dylan_family").await;
    let budget = label("one");
    let parent = category(&w, "Helper Group Parent", None, "#22c55e").await;
    let child = category(&w, "Helper Group Child", Some(parent), "#6172F3").await;
    line(&w, budget, parent, 300).await;
    line(&w, budget, child, 50).await;
    w.transaction(txn(label("depository"), 100).category(child))
        .await;

    let loaded = load(&w, budget).await;
    let state = budget_categories_view_state(&loaded);
    let group = state
        .over_budget_groups
        .iter()
        .find(|g| g.budget_category.category_id == Some(parent))
        .expect("parent group is over budget");

    assert!(!group.budget_category.any_over_budget());
    let subs: Vec<Option<Uuid>> = group
        .budget_subcategories
        .iter()
        .map(|sub| sub.category_id)
        .collect();
    assert_eq!(subs, vec![Some(child)]);
    assert!(group.budget_subcategories[0].any_over_budget());
}

/// Sure: test/helpers/budgets_helper_test.rb: "budget has over budget when uncategorized spending exceeds its allocation"
#[tokio::test]
async fn budget_has_over_budget_when_uncategorized_spending_exceeds_its_allocation() {
    // `Family.create!(name: "Helper Budget Repro", currency: "USD")`
    let mut w = world_of("empty").await;
    w.family_id = sqlx::query_scalar(
        "INSERT INTO families (name, currency, created_at, updated_at) \
         VALUES ('Helper Budget Repro', 'USD', now(), now()) RETURNING id",
    )
    .fetch_one(&*w.db)
    .await
    .unwrap();
    let account = w.account("Checking", "Depository", "USD", 0).await;
    let category = w.category("Helper Groceries", None).await;
    let start = NaiveDate::from_ymd_opt(Utc::now().year(), Utc::now().month(), 1).unwrap();
    let end = start
        .checked_add_months(chrono::Months::new(1))
        .unwrap()
        .pred_opt()
        .unwrap();
    let budget: Uuid = sqlx::query_scalar(
        "INSERT INTO budgets (family_id, start_date, end_date, currency, budgeted_spending, created_at, updated_at) \
         VALUES ($1, $2, $3, 'USD', 100, now(), now()) RETURNING id",
    )
    .bind(w.family_id)
    .bind(start)
    .bind(end)
    .fetch_one(&*w.db)
    .await
    .unwrap();
    line(&w, budget, category, 100).await;
    w.transaction(txn(account, 125).date(today())).await;

    let loaded = load(&w, budget).await;
    assert!(budget_has_over_budget(&loaded));
}
