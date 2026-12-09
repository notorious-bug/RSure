//! Port of Sure's `test/models/family/category_cache_version_test.rb`, for the categories version.
//!
//! Skipped: "entry and category versions read each table once". It counts the SQL that Rails'
//! `entries_version` and `entries_cache_version` issue, and those belong to the entries feature.
//! The entries half of the cache version is not in this crate.

mod common;

use chrono::Duration;
use common::*;
use feat_taxonomy::models::category::{self, CategoryForm};
use kernel::db::Db;
use kernel::models::Category;
use uuid::Uuid;

async fn create_category(db: &Db, family_id: Uuid, name: &str, color: &str) -> Category {
    category::create(
        db,
        family_id,
        CategoryForm {
            name,
            color,
            lucide_icon: "tag",
            parent_id: None,
        },
    )
    .await
    .expect("category created")
}

async fn set_updated_at(db: &Db, id: Uuid, at: chrono::NaiveDateTime) {
    sqlx::query("UPDATE categories SET updated_at = $1 WHERE id = $2")
        .bind(at)
        .bind(id)
        .execute(db)
        .await
        .expect("updated_at set");
}

#[tokio::test]
async fn categories_version_changes_when_a_category_below_the_maximum_timestamp_is_deleted() {
    let db = fixture_db().await;
    let family = dylan_family();
    let older = create_category(&db, family, "Older cache category", "#0d9488").await;
    let newest = create_category(&db, family, "Newest cache category", "#0d9488").await;
    let base = common::now();
    set_updated_at(&db, older.id, base - Duration::days(2)).await;
    set_updated_at(&db, newest.id, base + Duration::hours(1)).await;
    let before = category::categories_version(&db, family)
        .await
        .expect("version");

    category::destroy(&db, family, older.id)
        .await
        .expect("destroyed");

    assert_eq!(
        Category::find(&db, family, newest.id)
            .await
            .expect("query")
            .expect("newest exists")
            .updated_at,
        base + Duration::hours(1)
    );
    assert_ne!(
        before,
        category::categories_version(&db, family)
            .await
            .expect("version")
    );
}

#[tokio::test]
async fn categories_version_changes_for_category_metadata_updates_within_one_second() {
    let db = fixture_db().await;
    let family = dylan_family();
    let category = create_category(&db, family, "Category metadata cache", "#0d9488").await;
    let before = category::categories_version(&db, family)
        .await
        .expect("version");

    category::update(
        &db,
        family,
        category.id,
        CategoryForm {
            name: &category.name,
            color: "#4da568",
            lucide_icon: &category.lucide_icon,
            parent_id: None,
        },
    )
    .await
    .expect("updated");

    assert_ne!(
        before,
        category::categories_version(&db, family)
            .await
            .expect("version")
    );
}

#[tokio::test]
async fn another_familys_category_changes_do_not_change_the_categories_version() {
    let db = fixture_db().await;
    let family = dylan_family();
    let before = category::categories_version(&db, family)
        .await
        .expect("version");

    let unrelated =
        create_category(&db, empty_family(), "Unrelated cache category", "#0d9488").await;
    assert_eq!(
        before,
        category::categories_version(&db, family)
            .await
            .expect("version")
    );

    category::update(
        &db,
        empty_family(),
        unrelated.id,
        CategoryForm {
            name: &unrelated.name,
            color: "#4da568",
            lucide_icon: &unrelated.lucide_icon,
            parent_id: None,
        },
    )
    .await
    .expect("updated");
    assert_eq!(
        before,
        category::categories_version(&db, family)
            .await
            .expect("version")
    );

    category::destroy(&db, empty_family(), unrelated.id)
        .await
        .expect("destroyed");
    assert_eq!(
        before,
        category::categories_version(&db, family)
            .await
            .expect("version")
    );
}
