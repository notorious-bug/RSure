//! Port of Sure's `test/models/category/group_test.rb`.
//!
//! Skipped: "select_options returns [label, id] pairs usable directly by options_for_select":
//! Rust's `(String, Uuid)` tuples make the pair shape a compile-time fact, so there is nothing
//! left to assert.

mod common;

use common::*;
use feat_taxonomy::models::category;
use kernel::models::Category;

async fn family_categories() -> (kernel::test_support::TestDb, Vec<Category>) {
    let db = fixture_db().await;
    let categories = Category::for_family(&db, dylan_family())
        .await
        .expect("categories listed");
    (db, categories)
}

#[tokio::test]
async fn for_groups_categories_by_parent_root_categories_without_children_get_an_empty_subcategories_array()
 {
    let (db, categories) = family_categories().await;
    let food = Category::find(&db, dylan_family(), label("food_and_drink"))
        .await
        .expect("query")
        .expect("food exists");
    let income = Category::find(&db, dylan_family(), label("income"))
        .await
        .expect("query")
        .expect("income exists");
    let subcategory = Category::find(&db, dylan_family(), label("subcategory"))
        .await
        .expect("query")
        .expect("subcategory exists");

    let groups = category::group(&categories);

    let food_group = groups
        .iter()
        .find(|group| group.category == food)
        .expect("food is a root");
    assert_eq!(food_group.subcategories, vec![subcategory]);

    let income_group = groups
        .iter()
        .find(|group| group.category == income)
        .expect("income is a root");
    assert!(income_group.subcategories.is_empty());
}

#[tokio::test]
async fn for_does_not_include_a_category_as_its_own_root_when_it_is_a_subcategory() {
    let (_db, categories) = family_categories().await;

    let groups = category::group(&categories);

    assert!(
        !groups
            .iter()
            .any(|group| group.category.id == label("subcategory"))
    );
}

#[tokio::test]
async fn select_options_orders_parent_immediately_followed_by_its_children() {
    let (_db, categories) = family_categories().await;

    let options = category::select_options(&categories, true);

    let parent_index = options
        .iter()
        .position(|(_, id)| *id == label("food_and_drink"));
    let child_index = options
        .iter()
        .position(|(_, id)| *id == label("subcategory"));
    assert!(parent_index.is_some());
    assert_eq!(parent_index.map(|index| index + 1), child_index);
}

#[tokio::test]
async fn select_options_indents_subcategory_labels_so_theyre_visually_distinguishable_from_parents()
{
    let (_db, categories) = family_categories().await;

    let options = category::select_options(&categories, true);

    let (parent_label, _) = options
        .iter()
        .find(|(_, id)| *id == label("food_and_drink"))
        .expect("parent option");
    let (child_label, _) = options
        .iter()
        .find(|(_, id)| *id == label("subcategory"))
        .expect("child option");
    assert_eq!(parent_label, "Food & Drink");
    assert_eq!(child_label, "↳ Restaurants");
}

#[tokio::test]
async fn select_options_orders_roots_and_subcategories_alphabetically_regardless_of_input_order() {
    let (_db, categories) = family_categories().await;
    let mut reversed = categories.clone();
    reversed.reverse();

    assert_eq!(
        category::select_options(&reversed, true),
        category::select_options(&categories, true)
    );
}
