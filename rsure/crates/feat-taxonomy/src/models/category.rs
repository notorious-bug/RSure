//! Categories (Sure's `Category`): validation, the default set, deletion with reassignment,
//! the family's hierarchy and the names filters show for uncategorized transactions.

use std::collections::HashSet;

use kernel::db::Db;
use kernel::models::Category;
use uuid::Uuid;

use super::Result;

/// The palette Sure offers for categories and merchants.
pub const COLORS: [&str; 10] = [
    "#e99537", "#4da568", "#6471eb", "#db5a54", "#df4e92", "#c44fe9", "#eb5429", "#61c9ea",
    "#805dee", "#6ad28a",
];
pub const UNCATEGORIZED_COLOR: &str = "#737373";
pub const OTHER_INVESTMENTS_COLOR: &str = "#e99537";
pub const TRANSFER_COLOR: &str = "#444CE7";
pub const PAYMENT_COLOR: &str = "#db5a54";
pub const TRADE_COLOR: &str = "#e99537";

/// Stable, non-localized filter value for the synthetic "Uncategorized" option. A real category
/// can never be named this (see the reserved-name validation).
pub const UNCATEGORIZED_FILTER_VALUE: &str = "__uncategorized__";

pub const UNCATEGORIZED_NAME_KEY: &str = "models.category.uncategorized";
pub const INVESTMENT_CONTRIBUTIONS_NAME_KEY: &str = "models.category.investment_contributions";

/// The attributes a category form submits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CategoryForm<'a> {
    pub name: &'a str,
    pub color: &'a str,
    pub lucide_icon: &'a str,
    pub parent_id: Option<Uuid>,
}

/// A root category and its subcategories (Sure's `Category::Group`).
#[derive(Debug, Clone, PartialEq)]
pub struct CategoryNode {
    pub category: Category,
    pub subcategories: Vec<Category>,
}

/// The translated name of the synthetic "Uncategorized" category, in the current locale.
pub fn uncategorized_name() -> String {
    todo!()
}

/// The translated name of the "Investment Contributions" default, in the current locale.
pub fn investment_contributions_name() -> String {
    todo!()
}

/// `investment_contributions_name` in every supported locale, without duplicates.
pub fn all_investment_contributions_names() -> Vec<String> {
    todo!()
}

/// The value a filter submits for a real category: its stored name.
pub fn filter_value(category: &Category) -> &str {
    todo!()
}

/// The name a category shows in the current locale: a default category's translated name, or
/// the stored name for a custom one.
pub fn display_name(name: &str) -> String {
    todo!()
}

/// [`display_name`] in `locale`.
pub fn display_name_in(locale: &str, name: &str) -> String {
    todo!()
}

/// `display_name`, prefixed by the parent's display name for a subcategory.
pub fn display_name_with_parent(name: &str, parent_name: Option<&str>) -> String {
    todo!()
}

/// The Lucide icon Sure suggests for a new category with this name.
pub fn suggested_icon(name: &str) -> &'static str {
    todo!()
}

/// The icons the icon picker offers.
pub fn icon_codes() -> &'static [&'static str] {
    todo!()
}

/// Groups categories under their root categories, both sorted by name (Sure's `Category::Group.for`).
/// A subcategory whose parent is not in `categories` is dropped.
pub fn group(categories: &[Category]) -> Vec<CategoryNode> {
    todo!()
}

/// `(label, id)` pairs for a plain select: each root followed by its subcategories. With
/// `indent`, subcategory labels get an arrow prefix (`Category::Group.select_options`).
pub fn select_options(categories: &[Category], indent: bool) -> Vec<(String, Uuid)> {
    todo!()
}

/// Every category of the family, ordered as Sure's `alphabetically_by_hierarchy`: a parent sorts
/// with its name and its subcategories follow it.
pub async fn list_by_hierarchy(db: &Db, family_id: Uuid) -> Result<Vec<Category>> {
    todo!()
}

/// The family's categories grouped under their roots (`category_tree`).
pub async fn category_tree(db: &Db, family_id: Uuid) -> Result<Vec<CategoryNode>> {
    todo!()
}

/// Up to `limit` categories with a recorded use, most recent first, leaving out `excluding`.
pub async fn recently_used_for(
    db: &Db,
    family_id: Uuid,
    excluding: &[Uuid],
    limit: i64,
) -> Result<Vec<Category>> {
    todo!()
}

/// The given categories that at least one of the family's transactions uses.
pub async fn ids_with_transactions(
    db: &Db,
    family_id: Uuid,
    category_ids: &[Uuid],
) -> Result<HashSet<Uuid>> {
    todo!()
}

/// Changes whenever a category of the family is added, removed or updated. Caches of entry
/// results key on it, since deleting a category can clear a transaction without touching it.
pub async fn categories_version(db: &Db, family_id: Uuid) -> Result<String> {
    todo!()
}

/// Creates a category. A subcategory takes its parent's color.
pub async fn create(db: &Db, family_id: Uuid, form: CategoryForm<'_>) -> Result<Category> {
    todo!()
}

/// Updates a category. Changing its color recolors its subcategories.
pub async fn update(
    db: &Db,
    family_id: Uuid,
    id: Uuid,
    form: CategoryForm<'_>,
) -> Result<Category> {
    todo!()
}

/// Deletes a category, clearing its transactions' category.
pub async fn destroy(db: &Db, family_id: Uuid, id: Uuid) -> Result<()> {
    todo!()
}

/// Moves a category's transactions to `replacement` (or clears them) and deletes the category.
pub async fn replace_and_destroy(
    db: &Db,
    family_id: Uuid,
    id: Uuid,
    replacement: Option<Uuid>,
) -> Result<()> {
    todo!()
}

/// Deletes every category of the family (`destroy_all`).
pub async fn destroy_all(db: &Db, family_id: Uuid) -> Result<()> {
    todo!()
}

/// Creates the default categories the family does not have yet, named in the current locale.
pub async fn bootstrap(db: &Db, family_id: Uuid) -> Result<()> {
    todo!()
}

/// Sets `families.categories_locked`.
pub async fn set_categories_locked(db: &Db, family_id: Uuid, locked: bool) -> Result<()> {
    todo!()
}
