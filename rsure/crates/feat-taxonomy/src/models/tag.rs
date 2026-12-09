//! Tags (Sure's `Tag`): validation, replacement on delete and the synthetic "Untagged" filter.

use std::collections::HashSet;

use kernel::db::Db;
use kernel::i18n;
use kernel::models::Tag;
use sqlx::PgConnection;
use uuid::Uuid;

use super::category;
use super::{FAMILY_TRANSACTION_IDS_SQL, Result, TaxonomyError, ValidationError, is_hex_color};

/// The palette Sure offers for tags.
pub const COLORS: [&str; 10] = category::COLORS;

pub const UNTAGGED_NAME_KEY: &str = "models.tag.untagged";

/// Stable, non-localized filter value for the synthetic "Untagged" option. A real tag can never
/// be named this.
pub const UNTAGGED_FILTER_VALUE: &str = "__untagged__";

/// The color a new tag takes when its form gives none (the database default).
const DEFAULT_COLOR: &str = "#e99537";

/// The attributes a tag form submits. `color: None` keeps the stored color on update and takes the
/// database default on create.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TagForm<'a> {
    pub name: &'a str,
    pub color: Option<&'a str>,
}

/// The translated name of the synthetic "Untagged" tag, in the current locale.
pub fn untagged_name() -> String {
    i18n::t(UNTAGGED_NAME_KEY)
}

/// The value a filter submits for the synthetic "Untagged" tag.
pub fn untagged_filter_value() -> &'static str {
    UNTAGGED_FILTER_VALUE
}

/// The value a filter submits for a real tag: its name.
pub fn filter_value(tag: &Tag) -> &str {
    tag.name.as_deref().unwrap_or(UNTAGGED_FILTER_VALUE)
}

/// The family's tags, ordered by name.
pub async fn list(db: &Db, family_id: Uuid) -> Result<Vec<Tag>> {
    let tags: Vec<Tag> =
        sqlx::query_as("SELECT * FROM tags WHERE family_id = $1 ORDER BY name, id")
            .bind(family_id)
            .fetch_all(db)
            .await?;
    Ok(tags)
}

/// Creates a tag.
pub async fn create(db: &Db, family_id: Uuid, form: TagForm<'_>) -> Result<Tag> {
    let mut tx = db.begin().await?;
    validate(&mut tx, family_id, None, &form).await?;
    let tag: Tag = sqlx::query_as(
        "INSERT INTO tags (family_id, name, color, created_at, updated_at) \
         VALUES ($1, $2, $3, (now() AT TIME ZONE 'utc'), (now() AT TIME ZONE 'utc')) RETURNING *",
    )
    .bind(family_id)
    .bind(form.name)
    .bind(form.color.unwrap_or(DEFAULT_COLOR))
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(tag)
}

/// Updates a tag.
pub async fn update(db: &Db, family_id: Uuid, id: Uuid, form: TagForm<'_>) -> Result<Tag> {
    let mut tx = db.begin().await?;
    validate(&mut tx, family_id, Some(id), &form).await?;
    let tag: Option<Tag> = sqlx::query_as(
        "UPDATE tags SET name = $1, color = COALESCE($2, color), \
         updated_at = (now() AT TIME ZONE 'utc') WHERE id = $3 AND family_id = $4 RETURNING *",
    )
    .bind(form.name)
    .bind(form.color)
    .bind(id)
    .bind(family_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(tag) = tag else {
        return Err(TaxonomyError::NotFound);
    };
    tx.commit().await?;
    Ok(tag)
}

/// Deletes a tag and its taggings.
pub async fn destroy(db: &Db, family_id: Uuid, id: Uuid) -> Result<()> {
    replace_and_destroy(db, family_id, id, None).await
}

/// Moves the taggings of a tag to `replacement` (or drops them) and deletes the tag. A transaction
/// that already carries the replacement is not tagged twice.
pub async fn replace_and_destroy(
    db: &Db,
    family_id: Uuid,
    id: Uuid,
    replacement: Option<Uuid>,
) -> Result<()> {
    if replacement == Some(id) {
        return Err(TaxonomyError::Rejected(
            "Replacement tag cannot be the same as the tag being destroyed".into(),
        ));
    }
    let mut tx = db.begin().await?;
    if !owned(&mut tx, family_id, id).await? {
        return Err(TaxonomyError::NotFound);
    }
    if let Some(replacement) = replacement {
        if !owned(&mut tx, family_id, replacement).await? {
            return Err(TaxonomyError::NotFound);
        }
        // A row whose transaction already carries the replacement stays where it is: moving it
        // would tag the same object twice. The unique index folds a missing taggable type to '',
        // so the comparison does too.
        sqlx::query(
            "UPDATE taggings SET tag_id = $1 WHERE tag_id = $2 AND NOT EXISTS (\
             SELECT 1 FROM taggings carried WHERE carried.tag_id = $1 \
             AND COALESCE(carried.taggable_type, '') = COALESCE(taggings.taggable_type, '') \
             AND carried.taggable_id = taggings.taggable_id)",
        )
        .bind(replacement)
        .bind(id)
        .execute(&mut *tx)
        .await?;
        sqlx::query("UPDATE properties SET cost_tag_id = $1 WHERE cost_tag_id = $2")
            .bind(replacement)
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }
    sqlx::query("DELETE FROM taggings WHERE tag_id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM tags WHERE id = $1 AND family_id = $2")
        .bind(id)
        .bind(family_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

/// The given tags that at least one of the family's transactions carries.
pub async fn ids_with_transactions(
    db: &Db,
    family_id: Uuid,
    tag_ids: &[Uuid],
) -> Result<HashSet<Uuid>> {
    if tag_ids.is_empty() {
        return Ok(HashSet::new());
    }
    let sql = format!(
        "SELECT DISTINCT tg.tag_id FROM taggings tg \
         WHERE tg.tag_id = ANY($2) AND tg.taggable_type = 'Transaction' \
         AND tg.taggable_id IN ({FAMILY_TRANSACTION_IDS_SQL})"
    );
    let ids: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(family_id)
        .bind(tag_ids.to_vec())
        .fetch_all(db)
        .await?;
    Ok(ids.into_iter().collect())
}

async fn owned(conn: &mut PgConnection, family_id: Uuid, id: Uuid) -> Result<bool> {
    Ok(
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM tags WHERE id = $1 AND family_id = $2)")
            .bind(id)
            .bind(family_id)
            .fetch_one(conn)
            .await?,
    )
}

async fn validate(
    conn: &mut PgConnection,
    family_id: Uuid,
    id: Option<Uuid>,
    form: &TagForm<'_>,
) -> Result<()> {
    let mut errors = Vec::new();
    if form.name.trim().is_empty() {
        errors.push(ValidationError::new("name", "can't be blank"));
    }
    if form.name == UNTAGGED_FILTER_VALUE {
        errors.push(ValidationError::new("name", "is reserved"));
    }
    let name_taken: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM tags WHERE family_id = $1 AND name = $2 \
         AND id IS DISTINCT FROM $3)",
    )
    .bind(family_id)
    .bind(form.name)
    .bind(id)
    .fetch_one(&mut *conn)
    .await?;
    if name_taken {
        errors.push(ValidationError::new("name", "has already been taken"));
    }
    if form.color.is_some_and(|color| !is_hex_color(color)) {
        errors.push(ValidationError::new("color", "is invalid"));
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(TaxonomyError::Invalid(errors))
    }
}
