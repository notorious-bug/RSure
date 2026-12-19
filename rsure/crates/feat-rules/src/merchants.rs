//! `Rule.replace_merchant_references!`: points the family's merchant conditions and actions at
//! another merchant after its transactions moved there (a provider merchant converted to a family
//! merchant, or merchants merged). Otherwise a rule would keep matching or setting the old
//! merchant and undo the move on its next run.

use chrono::Utc;
use sqlx::PgConnection;
use uuid::Uuid;

/// `from` are the merchants the transactions left, `to` the one they moved to.
pub async fn replace_merchant_references(
    conn: &mut PgConnection,
    family_id: Uuid,
    from: &[Uuid],
    to: Uuid,
) -> sqlx::Result<()> {
    if from.is_empty() {
        return Ok(());
    }
    let from: Vec<String> = from
        .iter()
        .map(|id| id.to_string().to_lowercase())
        .collect();
    let now = Utc::now().naive_utc();
    sqlx::query(
        "UPDATE rule_conditions SET value = $3, updated_at = $4 \
         WHERE condition_type = 'transaction_merchant' AND LOWER(value) = ANY($2) \
         AND (rule_id IN (SELECT id FROM rules WHERE family_id = $1) \
              OR parent_id IN (SELECT id FROM rule_conditions \
                               WHERE rule_id IN (SELECT id FROM rules WHERE family_id = $1)))",
    )
    .bind(family_id)
    .bind(&from)
    .bind(to.to_string())
    .bind(now)
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        "UPDATE rule_actions SET value = $3, updated_at = $4 \
         WHERE action_type = 'set_transaction_merchant' AND LOWER(value) = ANY($2) \
         AND rule_id IN (SELECT id FROM rules WHERE family_id = $1)",
    )
    .bind(family_id)
    .bind(&from)
    .bind(to.to_string())
    .bind(now)
    .execute(conn)
    .await?;
    Ok(())
}
