//! Taggings (Sure's `Tagging`): one tag on one taggable, unique per tag and taggable.

use kernel::db::Db;
use kernel::models::Tagging;
use uuid::Uuid;

/// Applies `tag_id` to a taggable. Fails with a unique violation (`23505`) when the taggable
/// already carries the tag.
pub async fn create(
    db: &Db,
    tag_id: Uuid,
    taggable_type: &str,
    taggable_id: Uuid,
) -> sqlx::Result<Tagging> {
    todo!()
}
