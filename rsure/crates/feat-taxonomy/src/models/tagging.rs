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
    sqlx::query_as(
        "INSERT INTO taggings (tag_id, taggable_type, taggable_id, created_at, updated_at) \
         VALUES ($1, $2, $3, (now() AT TIME ZONE 'utc'), (now() AT TIME ZONE 'utc')) RETURNING *",
    )
    .bind(tag_id)
    .bind(taggable_type)
    .bind(taggable_id)
    .fetch_one(db)
    .await
}
