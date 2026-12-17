//! Port of Sure's `test/views/budgets/budget_donut_view_test.rb`, class `BudgetDonutViewTest`.

mod common;
#[allow(dead_code)]
mod web_support;

use feat_budgets::budget::{Budget, beginning_of_month};
use feat_budgets::family::FamilyInfo;
use feat_budgets::web::budgets::donut::budget_donut;
use kernel::test_support::TestDb;
use rust_decimal::Decimal;
use uuid::Uuid;
use web_support::{
    fixture_db, insert_account, insert_budget, insert_budget_category, insert_transaction,
};

use common::{dec, today};

/// A fresh family with a checking account, one category line of 100 and a 125 spend with no
/// category, the way Sure's test builds it with `Family.create!` and friends. Returns the family
/// and the budget ids.
async fn family_with_uncategorized_spend(db: &TestDb) -> (Uuid, Uuid) {
    let family: Uuid = sqlx::query_scalar(
        "INSERT INTO families (name, currency, created_at, updated_at) \
         VALUES ('Budget Donut View Repro', 'USD', now(), now()) RETURNING id",
    )
    .fetch_one(&**db)
    .await
    .expect("family inserted");
    let account = insert_account(db, family, "Checking").await;
    let category: Uuid = sqlx::query_scalar(
        "INSERT INTO categories (family_id, name, color, lucide_icon, created_at, updated_at) \
         VALUES ($1, 'Groceries donut view', '#407706', 'shopping-bag', now(), now()) RETURNING id",
    )
    .bind(family)
    .fetch_one(&**db)
    .await
    .expect("category inserted");

    let budget = insert_budget(db, family, beginning_of_month(today())).await;
    sqlx::query("UPDATE budgets SET budgeted_spending = 100 WHERE id = $1")
        .bind(budget)
        .execute(&**db)
        .await
        .expect("budget updated");
    insert_budget_category(db, budget, category, dec("100")).await;

    let transaction = insert_transaction(db, account, None, None).await;
    sqlx::query(
        "INSERT INTO entries (account_id, name, date, amount, currency, excluded, entryable_type, entryable_id, \
         created_at, updated_at) \
         VALUES ($1, 'Uncategorized hover spending', $2, $3, 'USD', false, 'Transaction', $4, now(), now())",
    )
    .bind(account)
    .bind(today())
    .bind(Decimal::from(125))
    .bind(transaction)
    .execute(&**db)
    .await
    .expect("entry inserted");

    (family, budget)
}

#[tokio::test]
/// Sure: test/views/budgets/budget_donut_view_test.rb: "renders hover content for uncategorized donut segment"
async fn renders_hover_content_for_uncategorized_donut_segment() {
    let db = fixture_db().await;
    let (family, budget_id) = family_with_uncategorized_spend(&db).await;
    let family_info = FamilyInfo::load(&db, family, today())
        .await
        .expect("family info");
    let budget = Budget::load(&db, &family_info, budget_id)
        .await
        .expect("budget loaded");

    let uncategorized = budget.uncategorized_view();
    let html = budget_donut(&budget, true).0;

    assert!(
        html.contains(&format!("segment_{}", uncategorized.id)),
        "the uncategorized segment id"
    );
    assert!(
        html.contains(&uncategorized.category.display_name()),
        "the uncategorized display name"
    );
}
