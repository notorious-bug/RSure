//! Port of Sure's `test/models/budget/search_test.rb` and `test/models/budget_category/search_test.rb`.
//!
//! Names that collide between the two files carry a `budget_` / `budget_category_` prefix.
//!
//! Port note: "date filters work on a scope that already joins budgets" has no equivalent for
//! id-scopes (there is no joined relation to pass in), so it runs the same filter on the same
//! scope of ids.

mod common;

use chrono::{Days, NaiveDate};
use common::{World, dec, label, world_of};
use feat_budgets::search::{BudgetCategorySearch, BudgetSearch};
use kernel::models::{Budget as BudgetRow, BudgetCategory as BudgetCategoryRow};
use uuid::Uuid;

fn d(year: i32, month: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(year, month, day).unwrap()
}

async fn insert_budget(w: &World, start: NaiveDate, end: NaiveDate) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO budgets (family_id, start_date, end_date, currency, created_at, updated_at) \
         VALUES ($1, $2, $3, 'USD', now(), now()) RETURNING id",
    )
    .bind(w.family_id)
    .bind(start)
    .bind(end)
    .fetch_one(&*w.db)
    .await
    .unwrap()
}

async fn insert_line(w: &World, budget: Uuid, category: Uuid, budgeted: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO budget_categories (budget_id, category_id, budgeted_spending, currency, \
           rollover_enabled, created_at, updated_at) \
         VALUES ($1, $2, $3, 'USD', false, now(), now()) RETURNING id",
    )
    .bind(budget)
    .bind(category)
    .bind(dec(budgeted))
    .fetch_one(&*w.db)
    .await
    .unwrap()
}

/// Ids of the rows, sorted, so the comparison does not depend on the order of the result.
fn ids<T: Ids>(rows: &[T]) -> Vec<Uuid> {
    sorted(rows.iter().map(Ids::row_id).collect())
}

fn sorted(mut ids: Vec<Uuid>) -> Vec<Uuid> {
    ids.sort();
    ids
}

/// The budget a `budget_categories` row belongs to.
async fn budget_of(w: &World, line: Uuid) -> Uuid {
    sqlx::query_scalar("SELECT budget_id FROM budget_categories WHERE id = $1")
        .bind(line)
        .fetch_one(&*w.db)
        .await
        .unwrap()
}

trait Ids {
    fn row_id(&self) -> Uuid;
}

impl Ids for BudgetRow {
    fn row_id(&self) -> Uuid {
        self.id
    }
}

impl Ids for BudgetCategoryRow {
    fn row_id(&self) -> Uuid {
        self.id
    }
}

struct BudgetFixture {
    w: World,
    march: BudgetRow,
    april: BudgetRow,
    scope: Vec<Uuid>,
}

async fn budget_fixture() -> BudgetFixture {
    let w = world_of("dylan_family").await;
    let march_id = insert_budget(&w, d(2024, 3, 1), d(2024, 3, 31)).await;
    let april_id = insert_budget(&w, d(2024, 4, 1), d(2024, 4, 30)).await;
    let march = fetch_budget(&w, march_id).await;
    let april = fetch_budget(&w, april_id).await;
    let scope = vec![march_id, april_id];
    BudgetFixture {
        w,
        march,
        april,
        scope,
    }
}

async fn fetch_budget(w: &World, id: Uuid) -> BudgetRow {
    sqlx::query_as("SELECT * FROM budgets WHERE id = $1")
        .bind(id)
        .fetch_one(&*w.db)
        .await
        .unwrap()
}

impl BudgetFixture {
    async fn search(
        &self,
        start_date: Option<NaiveDate>,
        end_date: Option<NaiveDate>,
    ) -> Vec<BudgetRow> {
        BudgetSearch {
            start_date,
            end_date,
            ..BudgetSearch::new(self.scope.clone())
        }
        .budgets_scope(&self.w)
        .await
        .unwrap()
    }
}

/// Sure: test/models/budget/search_test.rb: "with no filters returns the scope it is given"
#[tokio::test]
async fn budget_with_no_filters_returns_the_scope_it_is_given() {
    let f = budget_fixture().await;
    let found = BudgetSearch::new(f.scope.clone())
        .budgets_scope(&f.w)
        .await
        .unwrap();
    assert_eq!(
        sorted(vec![f.april.id, f.march.id]),
        sorted(found.iter().map(Ids::row_id).collect())
    );
}

/// Sure: test/models/budget/search_test.rb: "start_date keeps budgets starting on or after it"
#[tokio::test]
async fn start_date_keeps_budgets_starting_on_or_after_it() {
    let f = budget_fixture().await;
    assert_eq!(
        ids(&f.search(Some(f.april.start_date), None).await),
        vec![f.april.id]
    );
    assert_eq!(
        ids(&f
            .search(Some(f.march.start_date + Days::new(1)), None)
            .await),
        vec![f.april.id]
    );
}

/// Sure: test/models/budget/search_test.rb: "end_date keeps budgets ending on or before it"
#[tokio::test]
async fn end_date_keeps_budgets_ending_on_or_before_it() {
    let f = budget_fixture().await;
    assert_eq!(
        ids(&f.search(None, Some(f.march.end_date)).await),
        vec![f.march.id]
    );
    assert_eq!(
        ids(&f.search(None, Some(f.april.end_date - Days::new(1))).await),
        vec![f.march.id]
    );
}

/// Sure: test/models/budget/search_test.rb: "start_date and end_date together keep budgets inside the range"
#[tokio::test]
async fn start_date_and_end_date_together_keep_budgets_inside_the_range() {
    let f = budget_fixture().await;
    assert_eq!(
        ids(&f
            .search(Some(f.march.start_date), Some(f.march.end_date))
            .await),
        vec![f.march.id]
    );
    assert!(
        f.search(Some(f.april.start_date), Some(f.march.end_date))
            .await
            .is_empty()
    );
}

/// Sure: test/models/budget/search_test.rb: "never widens the scope it is given"
#[tokio::test]
async fn budget_never_widens_the_scope_it_is_given() {
    let f = budget_fixture().await;
    let found = BudgetSearch {
        start_date: Some(d(2000, 1, 1)),
        ..BudgetSearch::new(vec![f.march.id])
    }
    .budgets_scope(&f.w)
    .await
    .unwrap();
    assert_eq!(ids(&found), vec![f.march.id]);
}

struct BudgetCategoryFixture {
    w: World,
    food: Uuid,
    march_food: Uuid,
    march_other: Uuid,
    april_food: Uuid,
    scope: Vec<Uuid>,
}

async fn budget_category_fixture() -> BudgetCategoryFixture {
    let w = world_of("dylan_family").await;
    let food = label("food_and_drink");
    let other_category = w.category("Search test category", None).await;

    let march = insert_budget(&w, d(2024, 3, 1), d(2024, 3, 31)).await;
    let april = insert_budget(&w, d(2024, 4, 1), d(2024, 4, 30)).await;
    let march_food = insert_line(&w, march, food, "100").await;
    let march_other = insert_line(&w, march, other_category, "100").await;
    let april_food = insert_line(&w, april, food, "100").await;

    let scope = vec![march_food, march_other, april_food];
    BudgetCategoryFixture {
        w,
        food,
        march_food,
        march_other,
        april_food,
        scope,
    }
}

impl BudgetCategoryFixture {
    async fn search(
        &self,
        budget_id: Option<Uuid>,
        category_id: Option<Uuid>,
        start_date: Option<NaiveDate>,
        end_date: Option<NaiveDate>,
    ) -> Vec<BudgetCategoryRow> {
        BudgetCategorySearch {
            budget_id,
            category_id,
            start_date,
            end_date,
            ..BudgetCategorySearch::new(self.scope.clone())
        }
        .budget_categories_scope(&self.w)
        .await
        .unwrap()
    }
}

/// Sure: test/models/budget_category/search_test.rb: "with no filters returns the scope it is given"
#[tokio::test]
async fn budget_category_with_no_filters_returns_the_scope_it_is_given() {
    let f = budget_category_fixture().await;
    let found = BudgetCategorySearch::new(f.scope.clone())
        .budget_categories_scope(&f.w)
        .await
        .unwrap();
    assert_eq!(
        sorted(vec![f.march_food, f.march_other, f.april_food]),
        ids(&found)
    );
}

/// Sure: test/models/budget_category/search_test.rb: "budget_id keeps the categories of that budget"
#[tokio::test]
async fn budget_id_keeps_the_categories_of_that_budget() {
    let f = budget_category_fixture().await;
    let march = budget_of(&f.w, f.march_food).await;
    assert_eq!(
        sorted(vec![f.march_food, f.march_other]),
        ids(&f.search(Some(march), None, None, None).await)
    );
}

/// Sure: test/models/budget_category/search_test.rb: "category_id keeps the rows for that category"
#[tokio::test]
async fn category_id_keeps_the_rows_for_that_category() {
    let f = budget_category_fixture().await;
    assert_eq!(
        sorted(vec![f.march_food, f.april_food]),
        ids(&f.search(None, Some(f.food), None, None).await)
    );
}

/// Sure: test/models/budget_category/search_test.rb: "start_date and end_date filter on the budget's dates"
#[tokio::test]
async fn start_date_and_end_date_filter_on_the_budget_s_dates() {
    let f = budget_category_fixture().await;
    assert_eq!(
        sorted(vec![f.april_food]),
        ids(&f.search(None, None, Some(d(2024, 4, 1)), None).await)
    );
    assert_eq!(
        sorted(vec![f.march_food, f.march_other]),
        ids(&f.search(None, None, None, Some(d(2024, 3, 31))).await)
    );
    assert_eq!(
        sorted(vec![f.march_food]),
        ids(&f
            .search(
                Some(budget_of(&f.w, f.march_food).await),
                Some(f.food),
                Some(d(2024, 3, 1)),
                Some(d(2024, 4, 29)),
            )
            .await)
    );
}

/// Sure: test/models/budget_category/search_test.rb: "date filters work on a scope that already joins budgets"
/// (no joined scope exists for id-scopes: the same date filter runs on the same scope of ids).
#[tokio::test]
async fn date_filters_work_on_a_scope_that_already_joins_budgets() {
    let f = budget_category_fixture().await;
    assert_eq!(
        sorted(vec![f.april_food]),
        ids(&f.search(None, None, Some(d(2024, 4, 1)), None).await)
    );
}

/// Sure: test/models/budget_category/search_test.rb: "never widens the scope it is given"
#[tokio::test]
async fn budget_category_never_widens_the_scope_it_is_given() {
    let f = budget_category_fixture().await;
    let found = BudgetCategorySearch {
        category_id: Some(f.food),
        ..BudgetCategorySearch::new(vec![f.march_other])
    }
    .budget_categories_scope(&f.w)
    .await
    .unwrap();
    assert!(found.is_empty());
}
