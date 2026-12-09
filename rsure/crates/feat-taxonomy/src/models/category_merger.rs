//! Merging categories into one (Sure's `Category::Merger`).

use std::collections::HashSet;

use kernel::db::Db;
use kernel::models::{BudgetCategory, Category};
use sqlx::PgConnection;
use uuid::Uuid;

use super::category::{delete_category, reassign_transactions};
use super::unique_sources;
use super::{Result, TaxonomyError};

/// Moves the transactions, budget rows and subcategories of each source into `target_id`, then
/// deletes the sources. Returns how many sources were merged; sources equal to the target are
/// skipped.
pub async fn merge(
    db: &Db,
    family_id: Uuid,
    target_id: Uuid,
    source_ids: &[Uuid],
) -> Result<usize> {
    let mut tx = db.begin().await?;
    let target = family_category(&mut tx, family_id, target_id)
        .await?
        .ok_or_else(|| {
            TaxonomyError::Rejected("Target category does not belong to this family".into())
        })?;
    let mut sources = Vec::new();
    for &source_id in unique_sources(source_ids, target.id).iter() {
        let source = family_category(&mut tx, family_id, source_id)
            .await?
            .ok_or_else(|| {
                TaxonomyError::Rejected("Source category does not belong to this family".into())
            })?;
        sources.push(source);
    }
    if sources.is_empty() {
        return Ok(0);
    }
    validate_hierarchy(&mut tx, family_id, &target, &sources).await?;
    validate_reparenting(&mut tx, family_id, &target, &sources).await?;

    for source in &sources {
        reassign_transactions(&mut tx, source.id, Some(target.id)).await?;
        merge_budget_categories(&mut tx, family_id, source.id, target.id).await?;
        sqlx::query(
            "UPDATE categories SET parent_id = $1 WHERE family_id = $2 AND parent_id = $3 AND id <> $1",
        )
        .bind(target.id)
        .bind(family_id)
        .bind(source.id)
        .execute(&mut *tx)
        .await?;
        delete_category(&mut tx, source.id).await?;
    }
    tx.commit().await?;
    Ok(sources.len())
}

async fn family_category(
    conn: &mut PgConnection,
    family_id: Uuid,
    id: Uuid,
) -> Result<Option<Category>> {
    Ok(
        sqlx::query_as("SELECT * FROM categories WHERE id = $1 AND family_id = $2")
            .bind(id)
            .bind(family_id)
            .fetch_optional(conn)
            .await?,
    )
}

/// A parent cannot be merged into one of its own subcategories.
async fn validate_hierarchy(
    conn: &mut PgConnection,
    family_id: Uuid,
    target: &Category,
    sources: &[Category],
) -> Result<()> {
    let mut ancestor_ids = HashSet::new();
    let mut current = target.clone();
    while let Some(parent_id) = current.parent_id {
        if !ancestor_ids.insert(parent_id) {
            break;
        }
        match family_category(conn, family_id, parent_id).await? {
            Some(parent) => current = parent,
            None => break,
        }
    }
    if sources
        .iter()
        .any(|source| ancestor_ids.contains(&source.id))
    {
        return Err(TaxonomyError::Rejected(
            "A parent category cannot be merged into its own subcategory".into(),
        ));
    }
    Ok(())
}

/// A subcategory cannot take the subcategories of a merged category.
async fn validate_reparenting(
    conn: &mut PgConnection,
    family_id: Uuid,
    target: &Category,
    sources: &[Category],
) -> Result<()> {
    if target.parent_id.is_none() {
        return Ok(());
    }
    for source in sources {
        let has_children: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM categories WHERE family_id = $1 AND parent_id = $2)",
        )
        .bind(family_id)
        .bind(source.id)
        .fetch_one(&mut *conn)
        .await?;
        if has_children {
            return Err(TaxonomyError::Rejected(
                "Cannot merge a category with subcategories into a subcategory".into(),
            ));
        }
    }
    Ok(())
}

/// Adds each budget row of `source` to the row of `target` in the same budget, or moves it when
/// the budget has none for `target`.
async fn merge_budget_categories(
    conn: &mut PgConnection,
    family_id: Uuid,
    source_id: Uuid,
    target_id: Uuid,
) -> Result<()> {
    let source_rows: Vec<BudgetCategory> = sqlx::query_as(
        "SELECT bc.* FROM budget_categories bc JOIN budgets b ON b.id = bc.budget_id \
         WHERE b.family_id = $1 AND bc.category_id = $2",
    )
    .bind(family_id)
    .bind(source_id)
    .fetch_all(&mut *conn)
    .await?;
    for source_row in source_rows {
        let target_row: Option<BudgetCategory> = sqlx::query_as(
            "SELECT bc.* FROM budget_categories bc JOIN budgets b ON b.id = bc.budget_id \
             WHERE b.family_id = $1 AND bc.budget_id = $2 AND bc.category_id = $3",
        )
        .bind(family_id)
        .bind(source_row.budget_id)
        .bind(target_id)
        .fetch_optional(&mut *conn)
        .await?;
        match target_row {
            Some(target_row) => {
                sqlx::query(
                    "UPDATE budget_categories SET budgeted_spending = $1, \
                     updated_at = (now() AT TIME ZONE 'utc') WHERE id = $2",
                )
                .bind(target_row.budgeted_spending + source_row.budgeted_spending)
                .bind(target_row.id)
                .execute(&mut *conn)
                .await?;
                sqlx::query("DELETE FROM budget_categories WHERE id = $1")
                    .bind(source_row.id)
                    .execute(&mut *conn)
                    .await?;
            }
            None => {
                sqlx::query(
                    "UPDATE budget_categories SET category_id = $1, \
                     updated_at = (now() AT TIME ZONE 'utc') WHERE id = $2",
                )
                .bind(target_id)
                .bind(source_row.id)
                .execute(&mut *conn)
                .await?;
            }
        }
    }
    Ok(())
}
