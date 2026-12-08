//! Sure's `test/interfaces/accountable_resource_interface_test.rb`: the new, edit and update routes
//! every accountable resource shares. Sure's `edit_account_url` resolves to the accountable's own
//! edit form, which is the route used here. Run for a depository and a credit card.

mod common;

use axum::http::{Method, StatusCode};
use common::SignedIn;
use kernel::test_support::identify;
use uuid::Uuid;

struct Resource {
    /// The accountable's path, as `/depositories` or `/credit_cards`.
    path: &'static str,
    account: Uuid,
}

async fn credit_card(app: &SignedIn) -> Uuid {
    sqlx::query_scalar("SELECT id FROM accounts WHERE family_id = $1 AND name = 'Credit Card'")
        .bind(common::family_id())
        .fetch_one(&*app.db)
        .await
        .unwrap()
}

async fn currency_of(app: &SignedIn, account: Uuid) -> String {
    sqlx::query_scalar("SELECT currency FROM accounts WHERE id = $1")
        .bind(account)
        .fetch_one(&*app.db)
        .await
        .unwrap()
}

async fn each_resource(app: &SignedIn) -> Vec<Resource> {
    vec![
        Resource {
            path: "/depositories",
            account: identify("depository"),
        },
        Resource {
            path: "/credit_cards",
            account: credit_card(app).await,
        },
    ]
}

#[tokio::test]
async fn shows_new_form() {
    let app = SignedIn::new().await;

    for resource in each_resource(&app).await {
        let response = app.get(&format!("{}/new", resource.path)).await;
        assert_eq!(response.status(), StatusCode::OK, "{}", resource.path);
    }
}

#[tokio::test]
async fn shows_edit_form() {
    let app = SignedIn::new().await;

    for resource in each_resource(&app).await {
        let response = app
            .get(&format!("{}/{}/edit", resource.path, resource.account))
            .await;
        assert_eq!(response.status(), StatusCode::OK, "{}", resource.path);
    }
}

#[tokio::test]
async fn update_saves_currency_change() {
    let app = SignedIn::new().await;

    for resource in each_resource(&app).await {
        let account = resource.account;
        sqlx::query("UPDATE accounts SET currency = 'USD' WHERE id = $1")
            .bind(account)
            .execute(&*app.db)
            .await
            .unwrap();

        app.send(
            Method::PATCH,
            &format!("{}/{account}", resource.path),
            "account[name]=Renamed&account[currency]=EUR",
        )
        .await;

        assert_eq!(currency_of(&app, account).await, "EUR", "{}", resource.path);
    }
}
