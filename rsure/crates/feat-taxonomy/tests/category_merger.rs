//! Port of Sure's `test/models/category/merger_test.rb`.
//!
//! The second test asserts on `categories_version`, the categories half of Rails'
//! `entries_cache_version` (see `category.rs`).

mod common;

use chrono::NaiveDate;
use common::*;
use feat_taxonomy::models::category::{self, CategoryForm};
use feat_taxonomy::models::category_merger;
use kernel::db::Db;
use kernel::models::Category;
use rust_decimal::Decimal;
use uuid::Uuid;

async fn create_category(
    db: &Db,
    family_id: Uuid,
    name: &str,
    parent_id: Option<Uuid>,
) -> Category {
    category::create(
        db,
        family_id,
        CategoryForm {
            name,
            color: "#000000",
            lucide_icon: "shapes",
            parent_id,
        },
    )
    .await
    .expect("category created")
}

#[derive(Clone, Copy, PartialEq, Debug)]
struct OtherFamilyRows {
    target: Uuid,
    source: Uuid,
    child: Uuid,
    transaction: Uuid,
    budget_category: Uuid,
}

/// What the merge must leave alone in the other family.
async fn other_family_snapshot(
    db: &Db,
    other_family: Uuid,
    rows: OtherFamilyRows,
) -> (bool, bool, Option<Uuid>, Option<Uuid>, Decimal) {
    (
        row_exists(db, "categories", rows.target).await,
        row_exists(db, "categories", rows.source).await,
        Category::find(db, other_family, rows.child)
            .await
            .expect("query")
            .expect("child exists")
            .parent_id,
        transaction_category(db, rows.transaction).await,
        budget_category_spending(db, rows.budget_category).await,
    )
}

fn next_month() -> NaiveDate {
    NaiveDate::from_ymd_opt(2027, 1, 1).expect("a valid date")
}

#[tokio::test]
async fn merge_only_reassigns_and_deletes_categories_inside_the_current_family() {
    let db = fixture_db().await;
    let family = dylan_family();
    let other_family = empty_family();

    let target = create_category(&db, family, "Cross Family Merge Target", None).await;
    let source = create_category(&db, family, "Cross Family Merge Source", None).await;
    let source_child =
        create_category(&db, family, "Cross Family Merge Child", Some(source.id)).await;
    let transaction = insert_transaction(&db, label("depository"), Some(source.id), None).await;
    let budget = insert_budget(&db, family, next_month()).await;
    let target_budget_category =
        insert_budget_category(&db, budget, target.id, Decimal::from(8)).await;
    let source_budget_category =
        insert_budget_category(&db, budget, source.id, Decimal::from(12)).await;

    let other_target = create_category(&db, other_family, &target.name, None).await;
    let other_source = create_category(&db, other_family, &source.name, None).await;
    let other_child =
        create_category(&db, other_family, &source_child.name, Some(other_source.id)).await;
    let other_account = insert_account(&db, other_family, "Other Checking").await;
    let other_transaction =
        insert_transaction(&db, other_account, Some(other_source.id), None).await;
    let other_budget = insert_budget(&db, other_family, next_month()).await;
    let other_source_budget_category =
        insert_budget_category(&db, other_budget, other_source.id, Decimal::from(30)).await;

    let other = OtherFamilyRows {
        target: other_target.id,
        source: other_source.id,
        child: other_child.id,
        transaction: other_transaction,
        budget_category: other_source_budget_category,
    };
    let before = other_family_snapshot(&db, other_family, other).await;

    let merged = category_merger::merge(&db, family, target.id, &[source.id])
        .await
        .expect("merged");

    assert_eq!(merged, 1);
    assert_eq!(
        other_family_snapshot(&db, other_family, other).await,
        before
    );
    assert_eq!(
        transaction_category(&db, transaction).await,
        Some(target.id)
    );
    assert_eq!(
        Category::find(&db, family, source_child.id)
            .await
            .expect("query")
            .expect("child exists")
            .parent_id,
        Some(target.id)
    );
    assert_eq!(
        budget_category_spending(&db, target_budget_category).await,
        Decimal::from(20)
    );
    assert!(!row_exists(&db, "budget_categories", source_budget_category).await);
    assert!(!row_exists(&db, "categories", source.id).await);
}

#[tokio::test]
async fn merging_categories_invalidates_entries_cache_version() {
    let db = fixture_db().await;
    let family = dylan_family();

    let target = create_category(&db, family, "Cache Merge Target", None).await;
    let source = create_category(&db, family, "Cache Merge Source", None).await;
    let transaction = insert_transaction(&db, label("depository"), Some(source.id), None).await;
    let before = category::categories_version(&db, family)
        .await
        .expect("version");

    category_merger::merge(&db, family, target.id, &[source.id])
        .await
        .expect("merged");

    assert_eq!(
        transaction_category(&db, transaction).await,
        Some(target.id)
    );
    assert_ne!(
        before,
        category::categories_version(&db, family)
            .await
            .expect("version")
    );
}
