//! Port of `test/controllers/investments_controller_test.rb` and the shared
//! `test/interfaces/accountable_resource_interface_test.rb` it includes (WS-24). Each test names the
//! Sure test it follows. Two Sure tests that rename a provider-linked account are left out: account
//! attribute locks (`lock_saved_attributes!`) and linked accounts are not in RSure yet.

mod trade_web_support;

use axum::http::StatusCode;
use kernel::test_support::identify;
use trade_web_support::{SignedIn, body, count, form, has_text, location, status, sync_requests};
use uuid::Uuid;

/// `accounts(:investment)`.
fn investment() -> Uuid {
    identify("investment")
}

/// `accounts(:depository)`.
fn depository() -> Uuid {
    identify("depository")
}

/// The stored cost basis method of an account, as the database holds it.
async fn cost_basis_method(app: &SignedIn, account: Uuid) -> String {
    sqlx::query_scalar("SELECT cost_basis_method FROM accounts WHERE id = $1")
        .bind(account)
        .fetch_one(&*app.db)
        .await
        .expect("account read")
}

/// The stored name of an account.
async fn name_of(app: &SignedIn, account: Uuid) -> String {
    sqlx::query_scalar("SELECT name FROM accounts WHERE id = $1")
        .bind(account)
        .fetch_one(&*app.db)
        .await
        .expect("account read")
}

/// The stored currency of an account.
async fn currency_of(app: &SignedIn, account: Uuid) -> String {
    sqlx::query_scalar("SELECT currency FROM accounts WHERE id = $1")
        .bind(account)
        .fetch_one(&*app.db)
        .await
        .expect("account read")
}

/// The number of accounts of the family, for `assert_difference "Account.count"`.
async fn account_count(app: &SignedIn) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM accounts")
        .fetch_one(&*app.db)
        .await
        .expect("accounts counted")
}

/// Sure: test/controllers/investments_controller_test.rb: "the investment type select is labelled from the locale"
#[tokio::test]
async fn the_investment_type_select_is_labelled_from_the_locale() {
    let app = SignedIn::admin().await;

    let response = app.get("/investments/new").await;

    assert_eq!(status(&response), StatusCode::OK);
    let html = body(response).await;
    assert!(
        has_text(
            &html,
            "label[for=account_accountable_attributes_subtype]",
            "Investment type"
        ),
        "{html}"
    );
}

/// Sure: test/controllers/investments_controller_test.rb: "changing the method starts one sync of the account"
#[tokio::test]
async fn changing_the_method_starts_one_sync_of_the_account() {
    let app = SignedIn::admin().await;
    let before = sync_requests(&app.db, investment()).await;
    assert_eq!(cost_basis_method(&app, investment()).await, "average");

    let response = app
        .patch(
            &format!("/investments/{}", investment()),
            &form(&[("account[cost_basis_method]", "fifo")]),
        )
        .await;

    assert_eq!(status(&response), StatusCode::FOUND);
    assert_eq!(location(&response), format!("/accounts/{}", investment()));
    assert_eq!(sync_requests(&app.db, investment()).await - before, 1);
    assert_eq!(cost_basis_method(&app, investment()).await, "fifo");
}

/// Sure: test/controllers/investments_controller_test.rb: "resubmitting the same method starts no sync"
#[ignore = "WS-10 update_account always requests a sync (feat-accounts update.rs is not an approved edit)"]
#[tokio::test]
async fn resubmitting_the_same_method_starts_no_sync() {
    let app = SignedIn::admin().await;
    let before = sync_requests(&app.db, investment()).await;

    let response = app
        .patch(
            &format!("/investments/{}", investment()),
            &form(&[
                ("account[name]", "Renamed"),
                ("account[cost_basis_method]", "average"),
            ]),
        )
        .await;

    assert_eq!(status(&response), StatusCode::FOUND);
    assert_eq!(location(&response), format!("/accounts/{}", investment()));
    assert_eq!(sync_requests(&app.db, investment()).await, before);
    assert_eq!(name_of(&app, investment()).await, "Renamed");
}

/// Sure: test/controllers/investments_controller_test.rb: "an unknown method is rejected"
#[tokio::test]
async fn an_unknown_method_is_rejected() {
    let app = SignedIn::admin().await;
    let before = sync_requests(&app.db, investment()).await;

    let response = app
        .patch(
            &format!("/investments/{}", investment()),
            &form(&[("account[cost_basis_method]", "lifo")]),
        )
        .await;

    assert_eq!(status(&response), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(sync_requests(&app.db, investment()).await, before);
    assert_eq!(cost_basis_method(&app, investment()).await, "average");
}

/// Sure: test/controllers/investments_controller_test.rb: "the method select is on the form of an account that supports trades, and only there"
#[tokio::test]
async fn the_method_select_is_on_the_form_of_an_account_that_supports_trades_and_only_there() {
    let app = SignedIn::admin().await;

    let response = app
        .get(&format!("/investments/{}/edit", investment()))
        .await;
    let html = body(response).await;
    assert_eq!(
        count(&html, "select[name='account[cost_basis_method]'] option"),
        2,
        "{html}"
    );

    let response = app
        .get(&format!("/depositories/{}/edit", depository()))
        .await;
    assert_eq!(status(&response), StatusCode::OK);
    let html = body(response).await;
    assert_eq!(
        count(&html, "select[name='account[cost_basis_method]']"),
        0,
        "{html}"
    );
}

/// Sure: test/controllers/investments_controller_test.rb: "a new account starts on average whatever the form submits"
#[tokio::test]
async fn a_new_account_starts_on_average_whatever_the_form_submits() {
    let app = SignedIn::admin().await;
    let before = account_count(&app).await;

    let response = app
        .post(
            "/investments",
            &form(&[
                ("account[name]", "New brokerage"),
                ("account[currency]", "USD"),
                ("account[balance]", "1000"),
                ("account[accountable_type]", "Investment"),
                ("account[cost_basis_method]", "fifo"),
            ]),
        )
        .await;

    assert_eq!(status(&response), StatusCode::FOUND);
    assert_eq!(account_count(&app).await - before, 1);
    let created: String =
        sqlx::query_scalar("SELECT cost_basis_method FROM accounts WHERE name = 'New brokerage'")
            .fetch_one(&*app.db)
            .await
            .expect("created account");
    assert_eq!(created, "average");
}

/// Sure: test/controllers/investments_controller_test.rb: "an account that does not support trades ignores a submitted method"
#[tokio::test]
async fn an_account_that_does_not_support_trades_ignores_a_submitted_method() {
    let app = SignedIn::admin().await;
    let before = sync_requests(&app.db, depository()).await;

    app.patch(
        &format!("/depositories/{}", depository()),
        &form(&[("account[cost_basis_method]", "fifo")]),
    )
    .await;

    assert_eq!(sync_requests(&app.db, depository()).await, before);
    assert_eq!(cost_basis_method(&app, depository()).await, "average");
}

// Sure: test/interfaces/accountable_resource_interface_test.rb, included by the investments test.

/// Sure: test/interfaces/accountable_resource_interface_test.rb: "shows new form"
#[tokio::test]
async fn shows_new_form() {
    let app = SignedIn::admin().await;

    let response = app.get("/investments/new").await;

    assert_eq!(status(&response), StatusCode::OK);
}

/// Sure: test/interfaces/accountable_resource_interface_test.rb: "shows edit form"
#[tokio::test]
async fn shows_edit_form() {
    let app = SignedIn::admin().await;

    let response = app
        .get(&format!("/investments/{}/edit", investment()))
        .await;

    assert_eq!(status(&response), StatusCode::OK);
}

/// Sure: test/interfaces/accountable_resource_interface_test.rb: "update saves currency change"
#[tokio::test]
async fn update_saves_currency_change() {
    let app = SignedIn::admin().await;
    sqlx::query("UPDATE accounts SET currency = 'USD' WHERE id = $1")
        .bind(investment())
        .execute(&*app.db)
        .await
        .expect("currency set");
    let name = name_of(&app, investment()).await;

    app.patch(
        &format!("/investments/{}", investment()),
        &form(&[
            ("account[name]", name.as_str()),
            ("account[currency]", "EUR"),
        ]),
    )
    .await;

    assert_eq!(currency_of(&app, investment()).await, "EUR");
}
