//! Category search (Sure's `Category::Search`): the root filter and the subcategory filter.

use kernel::db::Db;
use kernel::models::Category;
use uuid::Uuid;

use super::Result;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CategorySearch {
    pub roots_only: bool,
    pub parent_id: Option<Uuid>,
}

/// The family's categories that match `search`, ordered by name.
pub async fn search(db: &Db, family_id: Uuid, search: CategorySearch) -> Result<Vec<Category>> {
    let categories: Vec<Category> = sqlx::query_as(
        "SELECT * FROM categories WHERE family_id = $1 AND (NOT $2 OR parent_id IS NULL) \
         AND ($3::uuid IS NULL OR parent_id = $3) ORDER BY name, id",
    )
    .bind(family_id)
    .bind(search.roots_only)
    .bind(search.parent_id)
    .fetch_all(db)
    .await?;
    Ok(categories)
}
