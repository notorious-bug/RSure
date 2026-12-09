//! Merging merchants into one (Sure's `Merchant::Merger`).

use kernel::db::Db;
use kernel::models::{Merchant, MerchantType};
use sqlx::PgConnection;
use uuid::Uuid;

use super::merchant::destroy_in;
use super::unique_sources;
use super::{FAMILY_TRANSACTION_IDS_SQL, Result, TaxonomyError};

/// Moves the family's transactions of each source to `target_id`, flags the moved entries as
/// user-modified so a provider sync keeps the merge, and deletes each family-owned source.
/// Returns how many sources were merged; sources equal to the target are skipped.
pub async fn merge(
    db: &Db,
    family_id: Uuid,
    target_id: Uuid,
    source_ids: &[Uuid],
) -> Result<usize> {
    let mut tx = db.begin().await?;
    if family_merchant(&mut tx, family_id, target_id)
        .await?
        .is_none()
    {
        return Err(TaxonomyError::Rejected(
            "Target merchant does not belong to this family".into(),
        ));
    }
    let mut sources = Vec::new();
    for &source_id in unique_sources(source_ids, target_id).iter() {
        let source = family_merchant(&mut tx, family_id, source_id)
            .await?
            .ok_or_else(|| {
                TaxonomyError::Rejected("Source merchant does not belong to this family".into())
            })?;
        sources.push(source);
    }

    for source in &sources {
        let flag = format!(
            "UPDATE entries SET user_modified = TRUE \
             WHERE entryable_type = 'Transaction' AND entryable_id IN (\
             SELECT t.id FROM transactions t WHERE t.merchant_id = $2 AND t.id IN ({FAMILY_TRANSACTION_IDS_SQL}))"
        );
        sqlx::query(sqlx::AssertSqlSafe(flag))
            .bind(family_id)
            .bind(source.id)
            .execute(&mut *tx)
            .await?;
        let moved = format!(
            "UPDATE transactions SET merchant_id = $3 WHERE merchant_id = $2 \
             AND id IN ({FAMILY_TRANSACTION_IDS_SQL})"
        );
        sqlx::query(sqlx::AssertSqlSafe(moved))
            .bind(family_id)
            .bind(source.id)
            .bind(target_id)
            .execute(&mut *tx)
            .await?;
        // Only family-owned merchants are deleted; provider merchants may serve other families.
        if source.merchant_type == MerchantType::FamilyMerchant {
            destroy_in(&mut tx, source.id).await?;
        }
    }
    tx.commit().await?;
    Ok(sources.len())
}

/// A merchant the family may merge: one it owns, or one its transactions use.
async fn family_merchant(
    conn: &mut PgConnection,
    family_id: Uuid,
    id: Uuid,
) -> Result<Option<Merchant>> {
    let sql = format!(
        "SELECT m.* FROM merchants m WHERE m.id = $2 AND (m.family_id = $1 OR EXISTS (\
         SELECT 1 FROM transactions t WHERE t.merchant_id = m.id AND t.id IN ({FAMILY_TRANSACTION_IDS_SQL})))"
    );
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(family_id)
        .bind(id)
        .fetch_optional(conn)
        .await?)
}
