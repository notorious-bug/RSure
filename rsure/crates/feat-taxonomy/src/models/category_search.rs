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
    todo!()
}
