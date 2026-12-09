//! Port of Sure's `test/models/category_test.rb`.
//!
//! The Rails `entries_cache_version` is the entries count and timestamp plus the categories
//! version. The entries half belongs to the entries feature, so the tests that assert on it here
//! assert on `categories_version`, the half this crate owns.

mod common;

use common::*;
use feat_taxonomy::models::category::{self, CategoryForm, UNCATEGORIZED_FILTER_VALUE};
use feat_taxonomy::models::{TaxonomyError, ValidationError};
use kernel::models::Category;
use uuid::Uuid;

fn form<'a>(name: &'a str, color: &'a str, parent_id: Option<Uuid>) -> CategoryForm<'a> {
    CategoryForm {
        name,
        color,
        lucide_icon: "folder",
        parent_id,
    }
}

async fn fetch(db: &kernel::db::Db, family_id: Uuid, id: Uuid) -> Category {
    Category::find(db, family_id, id)
        .await
        .expect("query")
        .expect("category exists")
}

async fn create_in(
    db: &kernel::db::Db,
    family_id: Uuid,
    name: &str,
    parent_id: Option<Uuid>,
) -> Category {
    category::create(db, family_id, form(name, "#000000", parent_id))
        .await
        .expect("category created")
}

async fn category_count(db: &kernel::db::Db, family_id: Uuid) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM categories WHERE family_id = $1")
        .bind(family_id)
        .fetch_one(db)
        .await
        .expect("count")
}

fn invalid_messages(error: &TaxonomyError) -> Vec<String> {
    error.full_messages()
}

#[tokio::test]
async fn replacing_and_destroying() {
    let db = fixture_db().await;
    let family = dylan_family();
    let food = label("food_and_drink");
    let income = label("income");
    let transaction = label("one");
    assert_eq!(transaction_category(&db, transaction).await, Some(food));

    category::replace_and_destroy(&db, family, food, Some(income))
        .await
        .expect("replaced");

    assert_eq!(transaction_category(&db, transaction).await, Some(income));
}

#[tokio::test]
async fn replacing_with_nil_should_nullify_the_category() {
    let db = fixture_db().await;
    let family = dylan_family();
    let transaction = label("one");

    category::replace_and_destroy(&db, family, label("food_and_drink"), None)
        .await
        .expect("replaced");

    assert_eq!(transaction_category(&db, transaction).await, None);
}

#[tokio::test]
async fn replacing_and_destroying_invalidates_entries_cache_version() {
    let db = fixture_db().await;
    let family = dylan_family();
    let before = category::categories_version(&db, family)
        .await
        .expect("version");

    category::replace_and_destroy(&db, family, label("food_and_drink"), Some(label("income")))
        .await
        .expect("replaced");

    assert_ne!(
        before,
        category::categories_version(&db, family)
            .await
            .expect("version")
    );
}

#[tokio::test]
async fn replacing_with_nil_invalidates_entries_cache_version() {
    let db = fixture_db().await;
    let family = dylan_family();
    let before = category::categories_version(&db, family)
        .await
        .expect("version");

    category::replace_and_destroy(&db, family, label("food_and_drink"), None)
        .await
        .expect("replaced");

    assert_ne!(
        before,
        category::categories_version(&db, family)
            .await
            .expect("version")
    );
}

#[tokio::test]
async fn destroy_nullifies_transaction_categories_and_bumps_entries_cache_version() {
    let db = fixture_db().await;
    let family = dylan_family();
    let transaction = label("one");
    let before = category::categories_version(&db, family)
        .await
        .expect("version");

    category::destroy(&db, family, label("food_and_drink"))
        .await
        .expect("destroyed");

    assert_eq!(transaction_category(&db, transaction).await, None);
    assert_ne!(
        before,
        category::categories_version(&db, family)
            .await
            .expect("version")
    );
}

#[tokio::test]
async fn destroying_parent_category_preserves_subcategory_transaction_assignments() {
    let db = fixture_db().await;
    let family = dylan_family();
    let parent = create_in(&db, family, "Parent With Child Transactions", None).await;
    let subcategory = create_in(&db, family, "Child With Transactions", Some(parent.id)).await;
    let transaction =
        insert_transaction(&db, label("depository"), Some(subcategory.id), None).await;
    let before = category_count(&db, family).await;

    category::destroy(&db, family, parent.id)
        .await
        .expect("destroyed");

    assert_eq!(category_count(&db, family).await, before - 1);
    assert_eq!(fetch(&db, family, subcategory.id).await.parent_id, None);
    assert_eq!(
        transaction_category(&db, transaction).await,
        Some(subcategory.id)
    );
}

#[tokio::test]
async fn invalid_parent_id_does_not_raise_during_validation() {
    let db = fixture_db().await;
    let family = dylan_family();

    let error = category::create(
        &db,
        family,
        CategoryForm {
            name: "Orphan Subcategory",
            color: "#000000",
            lucide_icon: "folder",
            parent_id: Some(Uuid::new_v4()),
        },
    )
    .await
    .expect_err("an unknown parent is invalid");

    assert!(matches!(&error, TaxonomyError::Invalid(errors)
        if errors.contains(&ValidationError::new("parent", "is invalid"))));
}

#[tokio::test]
async fn a_parent_must_belong_to_the_same_family() {
    let db = fixture_db().await;
    let foreign_parent = create_in(&db, empty_family(), "Foreign Parent", None).await;

    let error = category::create(
        &db,
        dylan_family(),
        form("Cross Family Child", "#000000", Some(foreign_parent.id)),
    )
    .await
    .expect_err("a foreign parent is invalid");

    assert!(invalid_messages(&error).contains(&"Parent is invalid".to_string()));
}

#[tokio::test]
async fn a_parent_from_the_same_family_is_accepted() {
    let db = fixture_db().await;
    let family = dylan_family();
    let parent = fetch(&db, family, label("food_and_drink")).await;

    let category = create_in(&db, family, "Same Family Child", Some(parent.id)).await;

    assert_eq!(category.parent_id, Some(parent.id));
    assert_eq!(
        category.color, parent.color,
        "subcategories inherit their parent's color"
    );
}

#[tokio::test]
async fn changing_a_parents_color_updates_its_subcategories() {
    let db = fixture_db().await;
    let family = dylan_family();
    let parent = fetch(&db, family, label("food_and_drink")).await;
    let subcategory = create_in(&db, family, "Color Child", Some(parent.id)).await;
    let previous_updated_at = subcategory.updated_at;

    category::update(
        &db,
        family,
        parent.id,
        CategoryForm {
            name: &parent.name,
            color: "#123456",
            lucide_icon: &parent.lucide_icon,
            parent_id: None,
        },
    )
    .await
    .expect("updated");

    let subcategory = fetch(&db, family, subcategory.id).await;
    assert_eq!(subcategory.color, "#123456");
    assert!(subcategory.updated_at > previous_updated_at);
}

#[tokio::test]
async fn subcategory_can_only_be_one_level_deep() {
    let db = fixture_db().await;
    let family = dylan_family();

    let error = category::create(
        &db,
        family,
        form("Invalid category", "#000000", Some(label("subcategory"))),
    )
    .await
    .expect_err("a third level is invalid");

    assert_eq!(
        error.to_string(),
        "Validation failed: Parent can't have more than 2 levels of subcategories"
    );
}

#[tokio::test]
async fn all_investment_contributions_names_returns_all_locale_variants() {
    kernel::i18n::ensure_loaded();

    let names = category::all_investment_contributions_names();

    assert!(names.contains(&"Investment Contributions".to_string())); // English
    assert!(names.contains(&"Contributions aux investissements".to_string())); // French
    assert!(names.contains(&"Investeringsbijdragen".to_string())); // Dutch
    let mut unique = names.clone();
    unique.dedup();
    assert_eq!(names, unique, "no duplicates");
}

#[tokio::test]
async fn display_name_localizes_default_category_names() {
    let db = fixture_db().await;
    let food = fetch(&db, dylan_family(), label("food_and_drink")).await;

    let (food_name, uncategorized) = kernel::i18n::scope("zh-CN", async {
        (
            category::display_name(&food.name),
            category::display_name(&category::uncategorized_name()),
        )
    })
    .await;

    assert_eq!(food_name, "餐饮");
    assert_eq!(uncategorized, "未分类");
}

#[tokio::test]
async fn display_name_returns_default_category_names_in_english() {
    let db = fixture_db().await;
    let food = fetch(&db, dylan_family(), label("food_and_drink")).await;

    let (food_name, uncategorized) = kernel::i18n::scope("en", async {
        (
            category::display_name(&food.name),
            category::display_name(&category::uncategorized_name()),
        )
    })
    .await;

    assert_eq!(food_name, "Food & Drink");
    assert_eq!(uncategorized, "Uncategorized");
}

#[tokio::test]
async fn rejects_the_reserved_uncategorized_filter_sentinel_as_a_name() {
    let db = fixture_db().await;

    let error = category::create(
        &db,
        dylan_family(),
        form(UNCATEGORIZED_FILTER_VALUE, "#123456", None),
    )
    .await
    .expect_err("the sentinel is reserved");

    assert!(invalid_messages(&error).contains(&"Name is reserved".to_string()));
}

#[tokio::test]
async fn filter_value_returns_the_sentinel_for_the_synthetic_uncategorized_category_and_the_name_for_real_categories()
 {
    let db = fixture_db().await;
    let food = fetch(&db, dylan_family(), label("food_and_drink")).await;

    assert_eq!(UNCATEGORIZED_FILTER_VALUE, "__uncategorized__");
    assert_eq!(category::filter_value(&food), food.name);
}

#[tokio::test]
async fn filter_value_stays_the_sentinel_even_when_read_under_a_different_locale() {
    kernel::i18n::ensure_loaded();

    // The sentinel is a constant, so the locale the uncategorized name was read under cannot
    // change it.
    let _ = kernel::i18n::scope("zh-CN", async { category::uncategorized_name() }).await;

    assert_eq!(UNCATEGORIZED_FILTER_VALUE, "__uncategorized__");
}

#[tokio::test]
async fn display_name_preserves_custom_category_names() {
    kernel::i18n::ensure_loaded();

    let name =
        kernel::i18n::scope("zh-CN", async { category::display_name("School Supplies") }).await;

    assert_eq!(name, "School Supplies");
}

#[tokio::test]
async fn display_name_with_parent_localizes_default_parent_and_child_names() {
    kernel::i18n::ensure_loaded();

    let name = kernel::i18n::scope("zh-CN", async {
        category::display_name_with_parent("Groceries", Some("Food & Drink"))
    })
    .await;

    assert_eq!(name, "餐饮 > 杂货");
}

#[tokio::test]
async fn display_name_with_parent_preserves_custom_child_names() {
    kernel::i18n::ensure_loaded();

    let name = kernel::i18n::scope("zh-CN", async {
        category::display_name_with_parent("Coffee Beans", Some("Food & Drink"))
    })
    .await;

    assert_eq!(name, "餐饮 > Coffee Beans");
}

#[tokio::test]
async fn should_accept_valid_6_digit_hex_colors() {
    let db = fixture_db().await;

    for color in ["#FFFFFF", "#000000", "#123456", "#ABCDEF", "#abcdef"] {
        category::create(
            &db,
            dylan_family(),
            form(&format!("Category {color}"), color, None),
        )
        .await
        .unwrap_or_else(|error| panic!("{color} should be valid: {error}"));
    }
}

#[tokio::test]
async fn should_reject_invalid_colors() {
    let db = fixture_db().await;

    for color in [
        "invalid", "#123", "#1234567", "#GGGGGG", "red", "ffffff", "#ffff", "",
    ] {
        let error = category::create(
            &db,
            dylan_family(),
            form(&format!("Category {color}"), color, None),
        )
        .await
        .expect_err("invalid color");
        assert!(
            invalid_messages(&error).contains(&"Color is invalid".to_string()),
            "{color} should be invalid: {error}"
        );
    }
}

#[tokio::test]
async fn ids_with_transactions_returns_a_lookup_hash_for_categorized_transactions() {
    let db = fixture_db().await;
    let family = dylan_family();
    let food = label("food_and_drink");
    insert_transaction(&db, label("depository"), Some(food), None).await;

    let lookup = category::ids_with_transactions(&db, family, &[food, Uuid::nil()])
        .await
        .expect("lookup");

    assert!(lookup.contains(&food));
    assert!(!lookup.contains(&Uuid::nil()));
}

#[tokio::test]
async fn alphabetically_by_hierarchy_orders_a_categorys_subcategories_immediately_after_it() {
    let db = fixture_db().await;

    let ordered = category::list_by_hierarchy(&db, dylan_family())
        .await
        .expect("listed");
    let ids: Vec<Uuid> = ordered.iter().map(|category| category.id).collect();

    let parent_index = ids.iter().position(|id| *id == label("food_and_drink"));
    let child_index = ids.iter().position(|id| *id == label("subcategory"));
    assert_eq!(parent_index.map(|index| index + 1), child_index);
}

async fn set_last_used(db: &kernel::db::Db, id: Uuid, days_ago: i64) {
    sqlx::query("UPDATE categories SET last_used_at = (now() AT TIME ZONE 'utc') - make_interval(days => $1) WHERE id = $2")
        .bind(days_ago as i32)
        .bind(id)
        .execute(db)
        .await
        .expect("last_used_at set");
}

#[tokio::test]
async fn recently_used_for_orders_by_last_used_at_most_recent_first() {
    let db = fixture_db().await;
    let family = dylan_family();
    let older = label("income");
    let newer = label("food_and_drink");
    set_last_used(&db, older, 2).await;
    set_last_used(&db, newer, 1).await;

    let recent = category::recently_used_for(&db, family, &[], 4)
        .await
        .expect("listed");

    assert_eq!(
        recent.iter().map(|c| c.id).collect::<Vec<_>>(),
        vec![newer, older]
    );
}

#[tokio::test]
async fn recently_used_for_excludes_categories_with_no_usage_yet() {
    let db = fixture_db().await;
    set_last_used(&db, label("food_and_drink"), 1).await;

    let recent = category::recently_used_for(&db, dylan_family(), &[], 4)
        .await
        .expect("listed");

    assert!(!recent.iter().any(|c| c.id == label("income")));
}

#[tokio::test]
async fn recently_used_for_excludes_given_categories_and_respects_limit() {
    let db = fixture_db().await;
    let a = label("income");
    let b = label("food_and_drink");
    let c = label("subcategory");
    set_last_used(&db, a, 3).await;
    set_last_used(&db, b, 2).await;
    set_last_used(&db, c, 1).await;

    let result = category::recently_used_for(&db, dylan_family(), &[b], 1)
        .await
        .expect("listed");

    assert_eq!(result.iter().map(|c| c.id).collect::<Vec<_>>(), vec![c]);
}
