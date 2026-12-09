//! Port of Sure's `test/models/category/search_test.rb`.
//!
//! Skipped: "never widens the scope it is given". Sure composes the filter onto a caller's
//! relation; `search` takes a family id, so there is no caller scope to widen.

mod common;

use common::*;
use feat_taxonomy::models::category_search::{self, CategorySearch};
use uuid::Uuid;

async fn ids(search: CategorySearch) -> Vec<Uuid> {
    let db = fixture_db().await;
    let mut ids: Vec<Uuid> = category_search::search(&db, dylan_family(), search)
        .await
        .expect("searched")
        .iter()
        .map(|category| category.id)
        .collect();
    ids.sort();
    ids
}

#[tokio::test]
async fn returns_the_whole_scope_when_no_filter_is_set() {
    let db = fixture_db().await;
    let mut all: Vec<Uuid> = kernel::models::Category::for_family(&db, dylan_family())
        .await
        .expect("listed")
        .iter()
        .map(|category| category.id)
        .collect();
    all.sort();

    assert_eq!(all, ids(CategorySearch::default()).await);
}

#[tokio::test]
async fn roots_only_keeps_categories_without_a_parent() {
    let results = ids(CategorySearch {
        roots_only: true,
        parent_id: None,
    })
    .await;

    assert!(results.contains(&label("food_and_drink")));
    assert!(!results.contains(&label("subcategory")));
}

#[tokio::test]
async fn roots_only_false_is_the_same_as_no_filter() {
    assert_eq!(
        ids(CategorySearch::default()).await,
        ids(CategorySearch {
            roots_only: false,
            parent_id: None,
        })
        .await
    );
}

#[tokio::test]
async fn parent_id_keeps_the_subcategories_of_that_parent() {
    let results = ids(CategorySearch {
        roots_only: false,
        parent_id: Some(label("food_and_drink")),
    })
    .await;

    assert_eq!(results, vec![label("subcategory")]);
}
