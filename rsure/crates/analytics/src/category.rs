//! The categories an income statement reports on: the family's own, plus the two synthetic
//! ones (`Category.uncategorized`, `Category.other_investments`) that hold what has no category.

use kernel::db::Db;
use sqlx::FromRow;
use uuid::Uuid;

pub const UNCATEGORIZED_FILTER_VALUE: &str = "__uncategorized__";
pub const UNCATEGORIZED_COLOR: &str = "#737373";
pub const OTHER_INVESTMENTS_COLOR: &str = "#e99537";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CategoryKind {
    Persisted,
    Uncategorized,
    OtherInvestments,
}

/// A category as the statements see it. Synthetic categories have no id.
#[derive(Debug, Clone, PartialEq)]
pub struct Category {
    pub id: Option<Uuid>,
    pub kind: CategoryKind,
    pub name: String,
    pub color: String,
    pub lucide_icon: String,
    pub parent_id: Option<Uuid>,
    /// Whether `parent_id` points at a category that exists; an orphan is not a subcategory.
    parent_present: bool,
}

#[derive(FromRow)]
struct CategoryRow {
    id: Uuid,
    name: String,
    color: String,
    lucide_icon: String,
    parent_id: Option<Uuid>,
    parent_present: bool,
}

impl Category {
    pub fn uncategorized() -> Self {
        Self {
            id: None,
            kind: CategoryKind::Uncategorized,
            name: kernel::i18n::t("models.category.uncategorized"),
            color: UNCATEGORIZED_COLOR.to_string(),
            lucide_icon: "circle-dashed".to_string(),
            parent_id: None,
            parent_present: false,
        }
    }

    pub fn other_investments() -> Self {
        Self {
            id: None,
            kind: CategoryKind::OtherInvestments,
            name: kernel::i18n::t("models.category.other_investments"),
            color: OTHER_INVESTMENTS_COLOR.to_string(),
            lucide_icon: "trending-up".to_string(),
            parent_id: None,
            parent_present: false,
        }
    }

    /// The family's categories in `id` order of the table scan Sure uses (`family.categories`).
    pub async fn for_family(db: &Db, family_id: Uuid) -> sqlx::Result<Vec<Category>> {
        let rows: Vec<CategoryRow> = sqlx::query_as(
            "SELECT c.id, c.name, c.color, c.lucide_icon, c.parent_id, p.id IS NOT NULL AS parent_present \
             FROM categories c LEFT JOIN categories p ON p.id = c.parent_id \
             WHERE c.family_id = $1 ORDER BY c.name, c.id",
        )
        .bind(family_id)
        .fetch_all(db)
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| Category {
                id: Some(row.id),
                kind: CategoryKind::Persisted,
                name: row.name,
                color: row.color,
                lucide_icon: row.lucide_icon,
                parent_id: row.parent_id,
                parent_present: row.parent_present,
            })
            .collect())
    }

    pub fn is_uncategorized(&self) -> bool {
        self.kind == CategoryKind::Uncategorized
    }

    pub fn is_other_investments(&self) -> bool {
        self.kind == CategoryKind::OtherInvestments
    }

    pub fn is_synthetic(&self) -> bool {
        self.kind != CategoryKind::Persisted
    }

    /// `Category#subcategory?`: has a parent that exists.
    pub fn is_subcategory(&self) -> bool {
        self.parent_id.is_some() && self.parent_present
    }

    /// `Category#filter_value`: the name, or the sentinel for the synthetic Uncategorized.
    pub fn filter_value(&self) -> String {
        if self.is_uncategorized() {
            UNCATEGORIZED_FILTER_VALUE.to_string()
        } else {
            self.name.clone()
        }
    }
}
