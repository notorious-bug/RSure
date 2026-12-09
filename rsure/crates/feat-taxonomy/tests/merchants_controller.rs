//! Port of Sure's `test/controllers/merchants_controller_test.rb`.
//!
//! Skipped, with the reason:
//! - "shows a provider merchant assigned to the family's transactions" and "does not show a
//!   provider merchant used only on accounts the user cannot access": provider merchants are out
//!   of scope for WS-13.
//! - "leaves out transactions from accounts the user cannot access": account sharing is dropped
//!   (single user).
//! - "filters the list and summary by the search", "leaves spending out of the summary when the
//!   type filter excludes expenses", "keeps the page size when filtering", "filter menu carries no
//!   account_ids or active_accounts_only field", "keeps the page's merchant when another one is
//!   passed in the filters": they need `Transaction::Search` and the transactions search menu,
//!   which belong to WS-11.

mod common;

use axum::http::{Method, StatusCode};
use common::signed_in::{SignedIn, body, encode, location, status};
use common::*;
use feat_taxonomy::models::merchant::{self, MerchantForm};
use kernel::db::Db;
use kernel::test_support::identify;
use scraper::{Html, Selector};
use uuid::Uuid;

/// `families(:empty).merchants.create!(name: "Elsewhere")`: a merchant of another family.
async fn elsewhere(app: &SignedIn) -> Uuid {
    merchant::create(
        &app.db,
        empty_family(),
        MerchantForm {
            name: "Elsewhere",
            color: None,
            website_url: None,
        },
    )
    .await
    .expect("merchant created")
    .id
}

/// Inserts a transaction of `merchant_id` named `name` for `amount` in `account_id`.
async fn insert_named_transaction(
    db: &Db,
    account_id: Uuid,
    merchant_id: Uuid,
    name: &str,
    amount: i64,
) {
    let transaction_id: Uuid = sqlx::query_scalar(
        "INSERT INTO transactions (merchant_id, created_at, updated_at) \
         VALUES ($1, (now() AT TIME ZONE 'utc'), (now() AT TIME ZONE 'utc')) RETURNING id",
    )
    .bind(merchant_id)
    .fetch_one(db)
    .await
    .expect("transaction inserted");
    sqlx::query(
        "INSERT INTO entries (account_id, amount, currency, date, name, entryable_type, entryable_id, \
         created_at, updated_at) \
         VALUES ($1, $2, 'USD', $3, $4, 'Transaction', $5, \
         (now() AT TIME ZONE 'utc'), (now() AT TIME ZONE 'utc'))",
    )
    .bind(account_id)
    .bind(rust_decimal::Decimal::from(amount))
    .bind(now().date())
    .bind(name)
    .bind(transaction_id)
    .execute(db)
    .await
    .expect("entry inserted");
}

/// The text of the `dd` that follows the `dt` reading `label` in the summary list.
fn summary_value(html: &str, label: &str) -> Option<String> {
    let document = Html::parse_document(html);
    let dt = Selector::parse("dt").expect("selector");
    let term = document
        .select(&dt)
        .find(|element| element.text().collect::<String>().trim() == label)?;
    let value = term.next_siblings().find_map(scraper::ElementRef::wrap)?;
    Some(value.text().collect::<String>().trim().to_string())
}

#[tokio::test]
async fn lists_the_merchants_transactions_from_every_account() {
    let app = SignedIn::new().await;
    let db: &Db = &app.db;
    let netflix = identify("netflix");
    insert_named_transaction(db, identify("depository"), netflix, "Netflix checking", 10).await;
    insert_named_transaction(db, identify("credit_card"), netflix, "Netflix card", 10).await;
    insert_named_transaction(
        db,
        identify("depository"),
        identify("amazon"),
        "Amazon order",
        10,
    )
    .await;

    let response = app.get(&format!("/merchants/{netflix}")).await;

    assert_eq!(status(&response), StatusCode::OK);
    let html = body(response).await;
    assert!(html.contains("Netflix checking"));
    assert!(html.contains("Netflix card"));
    assert!(!html.contains("Amazon order"));
}

#[tokio::test]
async fn edit_link_returns_to_the_merchant_page_it_was_opened_from() {
    let app = SignedIn::new().await;
    let netflix = identify("netflix");

    let response = app.get(&format!("/merchants/{netflix}?page=2")).await;

    assert_eq!(status(&response), StatusCode::OK);
    let html = body(response).await;
    let href = format!(
        "/family_merchants/{netflix}/edit?return_to={}",
        encode(&format!("/merchants/{netflix}?page=2"))
    );
    assert_eq!(count(&html, &format!("a[href='{href}']")), 1);
}

#[tokio::test]
async fn averages_spending_over_purchases_only() {
    let app = SignedIn::new().await;
    let db: &Db = &app.db;
    let netflix = identify("netflix");
    insert_named_transaction(db, identify("depository"), netflix, "Netflix plan", 100).await;
    insert_named_transaction(db, identify("depository"), netflix, "Netflix refund", -100).await;

    let response = app.get(&format!("/merchants/{netflix}")).await;

    assert_eq!(status(&response), StatusCode::OK);
    let html = body(response).await;
    assert_eq!(
        summary_value(&html, "Average transaction").as_deref(),
        Some("$100.00")
    );
}

#[tokio::test]
async fn does_not_show_another_familys_merchant() {
    let app = SignedIn::new().await;
    let other = elsewhere(&app).await;

    let response = app.get(&format!("/merchants/{other}")).await;

    assert_eq!(status(&response), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn clearing_a_filter_keeps_the_others() {
    let app = SignedIn::new().await;
    let netflix = identify("netflix");

    let response = app
        .send_with(
            Method::DELETE,
            &format!(
                "/merchants/{netflix}/clear_filter?param_key=categories&param_value=Food\
                 &q%5Bsearch%5D=plan&q%5Bcategories%5D%5B%5D=Food&q%5Bcategories%5D%5B%5D=Income"
            ),
            "",
            &[],
        )
        .await;

    assert_eq!(status(&response), StatusCode::FOUND);
    assert_eq!(
        location(&response),
        format!("/merchants/{netflix}?q%5Bcategories%5D%5B%5D=Income&q%5Bsearch%5D=plan")
    );
}

#[tokio::test]
async fn does_not_clear_filters_on_another_familys_merchant() {
    let app = SignedIn::new().await;
    let other = elsewhere(&app).await;

    let response = app
        .send(
            Method::DELETE,
            &format!("/merchants/{other}/clear_filter?param_key=search"),
            "",
        )
        .await;

    assert_eq!(status(&response), StatusCode::NOT_FOUND);
}
