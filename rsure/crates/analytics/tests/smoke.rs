//! The shared scope and test world work against Sure's schema.

mod support;

use analytics::scope::{FamilyScope, ScopedQuery, TransactionScope};
use support::*;

#[tokio::test]
async fn the_transaction_scope_selects_what_the_relation_would() {
    let w = world().await;
    let checking = w.account("Checking", "Depository", "USD", 5000).await;
    let food = w.category("Food", None).await;
    w.transaction(txn(checking, 200).category(food)).await;
    w.transaction(txn(checking, 50).date(days_from_now(3)))
        .await;
    w.transaction(txn(checking, 70).extra(serde_json::json!({"plaid": {"pending": true}})))
        .await;

    let sql = TransactionScope::reportable(w.family_id, today()).to_sql();
    let ids: Vec<uuid::Uuid> =
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT id FROM ({sql}) s")))
            .fetch_all(&*w.db)
            .await
            .unwrap();
    assert_eq!(ids.len(), 1);
}

#[tokio::test]
async fn the_family_scope_loads_currency_and_tax_advantaged_accounts() {
    let w = world().await;
    let scope = FamilyScope::load(&w, w.family_id, today()).await.unwrap();
    assert_eq!(scope.currency, "USD");
    assert!(scope.tax_advantaged_account_ids.is_empty());
    let query = ScopedQuery {
        family: &scope,
        account_ids: None,
    };
    let expected = if scope.investment_contributions_as_spending {
        "'investment_contribution' THEN 'expense'"
    } else {
        "'investment_contribution' THEN 'investment'"
    };
    assert!(query.classification_sql("t").contains(expected));
}
