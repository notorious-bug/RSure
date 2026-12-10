//! Reconciliation status of manual accounts, ported from the manual branch of Sure's
//! `Account::ReconciliationIndicator`. A counted transaction is reconciled when its
//! `reconciled_status` is `reconciled`. Statement-backed accounts are not ported yet, so callers
//! pass manual account ids only.

use std::collections::HashMap;

use sqlx::PgPool;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Matched,
    NeedsAttention,
}

/// The status of each of `account_ids` that has at least one counted transaction. An account with
/// no counted transactions has no entry, which is Sure's `nil` indicator.
pub async fn statuses(db: &PgPool, account_ids: &[Uuid]) -> sqlx::Result<HashMap<Uuid, Status>> {
    let counts: Vec<(Uuid, i64, i64)> = sqlx::query_as(
        "SELECT account_id, COUNT(*), COUNT(*) FILTER (WHERE reconciled_status <> 'reconciled') \
           FROM entries \
          WHERE account_id = ANY($1) AND entryable_type = 'Transaction' AND excluded = false \
          GROUP BY account_id",
    )
    .bind(account_ids)
    .fetch_all(db)
    .await?;
    Ok(counts
        .into_iter()
        .filter_map(
            |(account_id, total, unreconciled)| match (total, unreconciled) {
                (0, _) => None,
                (_, 0) => Some((account_id, Status::Matched)),
                _ => Some((account_id, Status::NeedsAttention)),
            },
        )
        .collect())
}

#[cfg(test)]
mod tests {
    use chrono::NaiveDate;
    use kernel::test_support::{self, TestDb};
    use rust_decimal::Decimal;
    use uuid::Uuid;

    use super::{Status, statuses};

    async fn db() -> TestDb {
        let db = test_support::test_db().await;
        test_support::fixtures(&db).await.unwrap();
        db
    }

    /// A new, empty manual depository account in the fixture family.
    async fn account(db: &TestDb) -> Uuid {
        let id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO accounts (id, family_id, accountable_type, name, currency, balance, \
                 cash_balance, status, created_at, updated_at) \
             VALUES ($1, $2, 'Depository', 'Reconciliation account', 'USD', 0, 0, 'active', now(), now())",
        )
        .bind(id)
        .bind(test_support::identify("dylan_family"))
        .execute(&**db)
        .await
        .unwrap();
        id
    }

    /// Writes a transaction of 25 dated `date` with `reconciled_status` set to `status`.
    async fn transaction(db: &TestDb, account_id: Uuid, date: NaiveDate, status: &str) {
        let transaction_id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO transactions (id, created_at, updated_at) VALUES ($1, now(), now())",
        )
        .bind(transaction_id)
        .execute(&**db)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO entries (id, account_id, amount, currency, date, name, entryable_type, \
                 entryable_id, reconciled_status, created_at, updated_at) \
             VALUES ($1, $2, $3, 'USD', $4, 'Transaction', 'Transaction', $5, $6, now(), now())",
        )
        .bind(Uuid::new_v4())
        .bind(account_id)
        .bind(Decimal::from(25))
        .bind(date)
        .bind(transaction_id)
        .bind(status)
        .execute(&**db)
        .await
        .unwrap();
    }

    fn today() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 12, 8).unwrap()
    }

    #[tokio::test]
    async fn is_matched_when_every_transaction_is_reconciled() {
        let db = db().await;
        let account_id = account(&db).await;
        transaction(&db, account_id, today(), "reconciled").await;

        let found = statuses(&db, &[account_id]).await.unwrap();

        assert_eq!(found.get(&account_id), Some(&Status::Matched));
    }

    #[tokio::test]
    async fn needs_attention_when_a_transaction_is_unreconciled() {
        let db = db().await;
        let account_id = account(&db).await;
        transaction(&db, account_id, today(), "unreconciled").await;

        let found = statuses(&db, &[account_id]).await.unwrap();

        assert_eq!(found.get(&account_id), Some(&Status::NeedsAttention));
    }

    #[tokio::test]
    async fn has_no_indicator_without_transactions() {
        let db = db().await;
        let account_id = account(&db).await;

        let found = statuses(&db, &[account_id]).await.unwrap();

        assert_eq!(found.get(&account_id), None);
    }
}
