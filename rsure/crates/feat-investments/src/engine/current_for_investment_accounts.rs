//! `Holding::CurrentForInvestmentAccounts`: the holdings that are current for a set of investment
//! accounts. A non-zero row that belongs to the latest provider import of its account, or the
//! latest row of each security in a manually kept account in that account's currency.

use kernel::db::Db;
use kernel::models::Holding;
use uuid::Uuid;

/// Sure's `CURRENT_HOLDINGS_SQL` with the `IN (:account_ids)` lists written as `= ANY($1)`, so
/// the ids bind once. Correlated subqueries are avoided: each is grouped or DISTINCT ON over the
/// requested accounts only.
const CURRENT_HOLDINGS_SQL: &str = "
    SELECT holdings.* FROM holdings
    WHERE holdings.account_id = ANY($1)
      AND holdings.qty <> 0
      AND (
        (
          holdings.account_provider_id IS NOT NULL
          AND (holdings.account_id, holdings.updated_at::date) IN (
            SELECT provider_holdings.account_id, MAX(provider_holdings.updated_at::date)
            FROM holdings provider_holdings
            WHERE provider_holdings.account_id = ANY($1)
              AND provider_holdings.account_provider_id IS NOT NULL
            GROUP BY provider_holdings.account_id
          )
        ) OR holdings.id IN (
          SELECT DISTINCT ON (latest_holdings.account_id, latest_holdings.security_id) latest_holdings.id
          FROM holdings latest_holdings
          INNER JOIN accounts ON accounts.id = latest_holdings.account_id
          WHERE latest_holdings.account_id = ANY($1)
            AND accounts.id = ANY($1)
            AND latest_holdings.currency = accounts.currency
            AND latest_holdings.account_id NOT IN (
              SELECT provider_holdings.account_id
              FROM holdings provider_holdings
              WHERE provider_holdings.account_id = ANY($1)
                AND provider_holdings.account_provider_id IS NOT NULL
            )
          ORDER BY latest_holdings.account_id, latest_holdings.security_id, latest_holdings.date DESC
        )
      )
    ORDER BY holdings.id";

/// The current holdings of `account_ids`, in id order. Empty when no accounts are given.
pub async fn current_holdings(db: &Db, account_ids: &[Uuid]) -> sqlx::Result<Vec<Holding>> {
    if account_ids.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as(CURRENT_HOLDINGS_SQL)
        .bind(account_ids)
        .fetch_all(db)
        .await
}

/// The ids of [`current_holdings`], for callers that only need which rows are current.
pub async fn current_holding_ids(db: &Db, account_ids: &[Uuid]) -> sqlx::Result<Vec<Uuid>> {
    Ok(current_holdings(db, account_ids)
        .await?
        .into_iter()
        .map(|holding| holding.id)
        .collect())
}
