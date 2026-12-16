//! Sure's `Account#negative_positions` as the account page shows it: the securities whose calculated
//! position went below zero, listed in the account's status. The positions are seeded as the
//! holdings materializer writes them (feat-investments owns it, and feat-accounts does not depend on it).

mod common;

use axum::http::StatusCode;
use chrono::{Duration, NaiveDate, Utc};
use common::{SignedIn, body};
use kernel::test_support::identify;
use rust_decimal::Decimal;
use uuid::Uuid;

const MESSAGE: &str = "Some positions went below zero";

/// One calculated holding row of `security` at `qty` on `date`, priced at 400 (a sale without its
/// purchase, as the materializer leaves it).
async fn holding(app: &SignedIn, account: Uuid, security: Uuid, date: NaiveDate, qty: Decimal) {
    let price = Decimal::from(400);
    sqlx::query(
        "INSERT INTO holdings (account_id, security_id, date, currency, qty, price, amount, \
           created_at, updated_at) \
         VALUES ($1, $2, $3, 'USD', $4, $5, $6, now(), now())",
    )
    .bind(account)
    .bind(security)
    .bind(date)
    .bind(qty)
    .bind(price)
    .bind(qty * price)
    .execute(&*app.db)
    .await
    .unwrap();
}

/// Links the account to a provider, which makes it a synced account.
async fn link_provider(app: &SignedIn, account: Uuid) {
    sqlx::query(
        "INSERT INTO account_providers (account_id, provider_id, provider_type, created_at, updated_at) \
         VALUES ($1, gen_random_uuid(), 'CoinstatsAccount', now(), now())",
    )
    .bind(account)
    .execute(&*app.db)
    .await
    .unwrap();
}

async fn account_page(app: &SignedIn, account: Uuid) -> String {
    let response = app.get(&format!("/accounts/{account}")).await;
    assert_eq!(response.status(), StatusCode::OK);
    body(response).await
}

/// Sure: test/models/account_test.rb: "negative_positions lists calculated positions below zero"
#[tokio::test]
async fn negative_positions_lists_calculated_positions_below_zero() {
    let app = SignedIn::new().await;
    let investment = identify("investment");
    let three_days_ago = Utc::now().date_naive() - Duration::days(3);
    holding(
        &app,
        investment,
        identify("msft"),
        three_days_ago,
        Decimal::from(-3),
    )
    .await;

    let html = account_page(&app, investment).await;

    assert!(html.contains(MESSAGE), "{html}");
    let family_date_format: Option<String> =
        sqlx::query_scalar("SELECT date_format FROM families WHERE id = $1")
            .bind(common::family_id())
            .fetch_one(&*app.db)
            .await
            .unwrap();
    let expected =
        ui::helpers::format_date(three_days_ago, "default", family_date_format.as_deref());
    assert!(
        html.contains(&format!(
            "Microsoft (MSFT): below zero from {expected}, lowest -3"
        )),
        "{html}"
    );
    assert!(!html.contains("Apple (AAPL): below zero"), "{html}");
}

/// Sure: test/models/account_test.rb: "negative_positions ignores linked accounts"
#[tokio::test]
async fn negative_positions_ignores_linked_accounts() {
    let app = SignedIn::new().await;
    let investment = identify("investment");
    let three_days_ago = Utc::now().date_naive() - Duration::days(3);
    holding(
        &app,
        investment,
        identify("msft"),
        three_days_ago,
        Decimal::from(-3),
    )
    .await;
    link_provider(&app, investment).await;

    let html = account_page(&app, investment).await;

    assert!(!html.contains(MESSAGE), "{html}");
}

/// Sure: test/models/account/health_status_test.rb: "positions below zero list each security and link to the holdings tab"
#[tokio::test]
async fn positions_below_zero_list_each_security_and_link_to_the_holdings_tab() {
    let app = SignedIn::new().await;
    let investment = identify("investment");
    let three_days_ago = Utc::now().date_naive() - Duration::days(3);
    holding(
        &app,
        investment,
        identify("msft"),
        three_days_ago,
        Decimal::from(-3),
    )
    .await;

    let html = account_page(&app, investment).await;

    // Sure's `issues.sole`: the negative positions are the only issue, a warning and not an error.
    assert!(!html.contains("The last sync"), "{html}");
    let status = html
        .split_once("data-testid=\"account-health-status\"")
        .map(|(_, rest)| rest)
        .expect("the status is rendered");
    assert!(status.contains("bg-warning/10"), "{html}");
    assert!(!status.contains("bg-destructive/10"), "{html}");
    assert!(status.contains(MESSAGE), "{html}");
    assert!(
        status.contains("A purchase or transfer is probably missing."),
        "{html}"
    );
    assert!(
        status.contains(&format!("href=\"/accounts/{investment}?tab=holdings\"")),
        "{html}"
    );
}
