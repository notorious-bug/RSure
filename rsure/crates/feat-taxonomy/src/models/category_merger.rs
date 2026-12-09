//! Merging categories into one (Sure's `Category::Merger`).

use kernel::db::Db;
use uuid::Uuid;

use super::Result;

/// Moves the transactions, budget rows and subcategories of each source into `target_id`, then
/// deletes the sources. Returns how many sources were merged; sources equal to the target are
/// skipped.
pub async fn merge(db: &Db, family_id: Uuid, target_id: Uuid, source_ids: &[Uuid]) -> Result<usize> {
    todo!()
}
