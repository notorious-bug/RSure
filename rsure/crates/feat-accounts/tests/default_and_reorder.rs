//! Sure's `accounts_controller_test` for the manual account order: a reorder keeps only the
//! accounts of the viewer's own family.

mod common;

use axum::http::{Method, StatusCode};
use common::SignedIn;
use kernel::test_support::identify;
use uuid::Uuid;

/// Adds a depository of another family directly, and returns its account id.
async fn foreign_depository(app: &SignedIn) -> Uuid {
    let (family, user, depository, account) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    sqlx::query("INSERT INTO families (id, created_at, updated_at) VALUES ($1, now(), now())")
        .bind(family)
        .execute(&*app.db)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO users (id, family_id, created_at, updated_at) VALUES ($1, $2, now(), now())",
    )
    .bind(user)
    .bind(family)
    .execute(&*app.db)
    .await
    .unwrap();
    sqlx::query("INSERT INTO depositories (id, created_at, updated_at) VALUES ($1, now(), now())")
        .bind(depository)
        .execute(&*app.db)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO accounts (id, family_id, owner_id, accountable_id, accountable_type, name, \
             currency, balance, cash_balance, status, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, 'Depository', 'Foreign', 'USD', 0, 0, 'active', now(), now())",
    )
    .bind(account)
    .bind(family)
    .bind(user)
    .bind(depository)
    .execute(&*app.db)
    .await
    .unwrap();
    account
}

#[tokio::test]
async fn reorder_drops_accounts_from_another_family() {
    let app = SignedIn::new().await;
    let foreign = foreign_depository(&app).await;
    let own = identify("depository");

    let response = app
        .send(
            Method::PATCH,
            "/accounts/reorder",
            &format!("group=depository&account_ids%5B%5D={foreign}&account_ids%5B%5D={own}"),
        )
        .await;

    assert_eq!(response.status(), StatusCode::OK);
    let order: String = sqlx::query_scalar(
        "SELECT preferences->'manual_account_order'->>'depository' FROM users WHERE id = $1",
    )
    .bind(identify("family_admin"))
    .fetch_one(&*app.db)
    .await
    .unwrap();
    assert!(!order.contains(&foreign.to_string()), "{order}");
    assert!(order.contains(&own.to_string()), "{order}");
}
