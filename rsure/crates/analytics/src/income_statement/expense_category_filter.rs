//! Port of `IncomeStatement::ExpenseCategoryFilter`: the category filter over the daily expense
//! series. It lists the groups (a top-level category and its subcategories) with spending, plus
//! any group with a picked category, and says which options are checked and which are live.

use std::collections::HashMap;

use kernel::db::Db;
use uuid::Uuid;

use super::IncomeStatement;
use crate::category::Category;
use kernel::period::Period;

/// A value of a category selection: a category, or the uncategorized spending (which has no id).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CategoryFilter {
    Category(Uuid),
    Uncategorized,
}

impl CategoryFilter {
    /// The selection value of a row's `category_id`: `None` is uncategorized spending.
    pub fn from_category_id(category_id: Option<Uuid>) -> Self {
        match category_id {
            Some(id) => Self::Category(id),
            None => Self::Uncategorized,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct FilterOption {
    pub category: Category,
    pub value: CategoryFilter,
    pub checked: bool,
    pub live: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ExpenseCategoryFilter {
    pub options: Vec<FilterOption>,
    /// `None` when every option is checked and live: the series then draws exactly the
    /// unfiltered one.
    pub category_ids: Option<Vec<CategoryFilter>>,
}

impl ExpenseCategoryFilter {
    /// `category_ids: None` means nothing was picked.
    pub async fn new(
        income: &IncomeStatement,
        periods: &[Period],
        category_ids: Option<Vec<CategoryFilter>>,
    ) -> sqlx::Result<Self> {
        let options = build_options(income, periods, category_ids.as_deref()).await?;
        let everything_on = options.iter().all(|option| option.checked && option.live);
        Ok(Self {
            options,
            category_ids: if everything_on { None } else { category_ids },
        })
    }

    /// How many categories the selection covers, counted where spending is filed: a category with
    /// subcategories counts as its subcategories, not as itself as well.
    pub fn selected_count(&self) -> usize {
        let parent_ids: Vec<Uuid> = self
            .options
            .iter()
            .filter_map(|option| option.category.parent_id)
            .collect();
        self.options
            .iter()
            .filter(|option| {
                option.checked
                    && !option
                        .category
                        .id
                        .is_some_and(|id| parent_ids.contains(&id))
            })
            .count()
    }
}

/// The group a persisted category belongs to: its parent, or itself when it has none.
fn group_of(category: &Category) -> Option<Uuid> {
    category.parent_id.or(category.id)
}

async fn build_options(
    income: &IncomeStatement,
    periods: &[Period],
    category_ids: Option<&[CategoryFilter]>,
) -> sqlx::Result<Vec<FilterOption>> {
    let mut used: Vec<Option<Uuid>> = Vec::new();
    for period in periods {
        for category_id in income.daily_expense_category_ids(period).await? {
            if !used.contains(&category_id) {
                used.push(category_id);
            }
        }
    }
    let selected: &[CategoryFilter] = category_ids.unwrap_or(&[]);

    let mut categories = family_categories_by_hierarchy(income.db(), income.family().id).await?;
    let live_groups: Vec<Uuid> = categories
        .iter()
        .filter(|category| used.contains(&category.id))
        .filter_map(group_of)
        .collect();
    let picked_groups: Vec<Uuid> = categories
        .iter()
        .filter(|category| {
            category
                .id
                .is_some_and(|id| selected.contains(&CategoryFilter::Category(id)))
        })
        .filter_map(group_of)
        .collect();
    let shown_groups: Vec<Uuid> = live_groups
        .iter()
        .chain(picked_groups.iter())
        .copied()
        .collect();
    categories.retain(|category| group_of(category).is_some_and(|g| shown_groups.contains(&g)));

    let uncategorized_listed =
        used.contains(&None) || selected.contains(&CategoryFilter::Uncategorized);
    if uncategorized_listed {
        categories.insert(0, Category::uncategorized());
    }

    Ok(categories
        .iter()
        .map(|category| {
            let value = match category.id {
                Some(id) => CategoryFilter::Category(id),
                None => CategoryFilter::Uncategorized,
            };
            let parent_picked = category
                .parent_id
                .is_some_and(|parent| selected.contains(&CategoryFilter::Category(parent)));
            let live = match category.id {
                Some(_) => group_of(category).is_some_and(|g| live_groups.contains(&g)),
                None => used.contains(&None),
            };
            FilterOption {
                category: category.clone(),
                value,
                checked: category_ids.is_none() || selected.contains(&value) || parent_picked,
                live,
            }
        })
        .collect())
}

/// `family.categories.alphabetically_by_hierarchy`: each top-level category followed by its
/// subcategories, ordered by name. The order is read from the database so its collation matches.
async fn family_categories_by_hierarchy(db: &Db, family_id: Uuid) -> sqlx::Result<Vec<Category>> {
    let order: Vec<Uuid> = sqlx::query_scalar(
        "SELECT c.id FROM categories c LEFT JOIN categories p ON p.id = c.parent_id \
         WHERE c.family_id = $1 \
         ORDER BY COALESCE(p.name, c.name), p.name IS NOT NULL, c.name, c.id",
    )
    .bind(family_id)
    .fetch_all(db)
    .await?;

    let mut by_id: HashMap<Uuid, Category> = Category::for_family(db, family_id)
        .await?
        .into_iter()
        .filter_map(|category| category.id.map(|id| (id, category)))
        .collect();
    Ok(order
        .into_iter()
        .filter_map(|id| by_id.remove(&id))
        .collect())
}
