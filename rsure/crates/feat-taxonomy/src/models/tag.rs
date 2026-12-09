//! Tags (Sure's `Tag`): validation, replacement on delete and the synthetic "Untagged" filter.

use std::collections::HashSet;

use kernel::db::Db;
use kernel::models::Tag;
use uuid::Uuid;

use super::Result;

/// The palette Sure offers for tags.
pub const COLORS: [&str; 10] = [
    "#e99537", "#4da568", "#6471eb", "#db5a54", "#df4e92", "#c44fe9", "#eb5429", "#61c9ea",
    "#805dee", "#6ad28a",
];
pub const UNCATEGORIZED_COLOR: &str = "#737373";
pub const UNTAGGED_NAME_KEY: &str = "models.tag.untagged";

/// Stable, non-localized filter value for the synthetic "Untagged" option. A real tag can never
/// be named this.
pub const UNTAGGED_FILTER_VALUE: &str = "__untagged__";

/// The attributes a tag form submits. `color: None` keeps the stored color on update and takes the
/// database default on create.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TagForm<'a> {
    pub name: &'a str,
    pub color: Option<&'a str>,
}

/// The translated name of the synthetic "Untagged" tag, in the current locale.
pub fn untagged_name() -> String {
    todo!()
}

/// The value a filter submits for the synthetic "Untagged" tag.
pub fn untagged_filter_value() -> &'static str {
    UNTAGGED_FILTER_VALUE
}

/// The value a filter submits for a real tag: its name.
pub fn filter_value(tag: &Tag) -> &str {
    todo!()
}

/// The family's tags, ordered by name.
pub async fn list(db: &Db, family_id: Uuid) -> Result<Vec<Tag>> {
    todo!()
}

/// Creates a tag.
pub async fn create(db: &Db, family_id: Uuid, form: TagForm<'_>) -> Result<Tag> {
    todo!()
}

/// Updates a tag.
pub async fn update(db: &Db, family_id: Uuid, id: Uuid, form: TagForm<'_>) -> Result<Tag> {
    todo!()
}

/// Deletes a tag and its taggings.
pub async fn destroy(db: &Db, family_id: Uuid, id: Uuid) -> Result<()> {
    todo!()
}

/// Moves the taggings of a tag to `replacement` (or drops them) and deletes the tag. A transaction
/// that already carries the replacement is not tagged twice.
pub async fn replace_and_destroy(
    db: &Db,
    family_id: Uuid,
    id: Uuid,
    replacement: Option<Uuid>,
) -> Result<()> {
    todo!()
}

/// The given tags that at least one of the family's transactions carries.
pub async fn ids_with_transactions(
    db: &Db,
    family_id: Uuid,
    tag_ids: &[Uuid],
) -> Result<HashSet<Uuid>> {
    todo!()
}
