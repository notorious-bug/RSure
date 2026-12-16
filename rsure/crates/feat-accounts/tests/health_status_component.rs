//! Sure's `test/components/UI/account/health_status_test.rb` as the account page shows it: a healthy
//! account renders no status, and a failed sync renders its issue as a design-system alert.

mod common;

use chrono::{Duration, NaiveDate, Utc};
use common::{SignedIn, body};
use kernel::test_support::identify;
use rust_decimal::Decimal;
use uuid::Uuid;

fn depository() -> Uuid {
    identify("depository")
}

#[tokio::test]
async fn renders_nothing_for_a_healthy_account() {
    let app = SignedIn::new().await;

    let html = body(app.get(&format!("/accounts/{}", depository())).await).await;

    assert!(
        !html.contains("data-testid=\"account-health-status\""),
        "{html}"
    );
}

#[tokio::test]
async fn a_failed_sync_renders_the_status_as_a_destructive_alert_with_its_hint() {
    let app = SignedIn::new().await;
    let created_at = (Utc::now() + Duration::hours(1)).naive_utc();
    sqlx::query(
        "INSERT INTO syncs (id, syncable_type, syncable_id, status, created_at, updated_at) \
         VALUES ($1, 'Account', $2, 'failed', $3, $3)",
    )
    .bind(Uuid::new_v4())
    .bind(depository())
    .bind(created_at)
    .execute(&*app.db)
    .await
    .unwrap();

    let html = body(app.get(&format!("/accounts/{}", depository())).await).await;

    let status = html
        .split_once("data-testid=\"account-health-status\"")
        .map(|(_, rest)| rest)
        .expect("the status is rendered");
    assert!(status.contains("The last sync failed"), "{html}");
    assert!(status.contains("bg-destructive/10"), "{html}");
    assert!(
        status.contains("The figures here may be out of date"),
        "{html}"
    );
}

/// One calculated holding row of `security` at `qty` on `date`, priced at 400.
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

/// The text of every element matching `selector`, trimmed.
fn texts(html: &str, selector: &str) -> Vec<String> {
    let document = scraper::Html::parse_document(html);
    let selector = scraper::Selector::parse(selector).expect("valid selector");
    document
        .select(&selector)
        .map(|element| element.text().collect::<String>().trim().to_string())
        .collect()
}

/// Sure: test/components/UI/account/health_status_test.rb: "renders each issue with its details and link"
#[tokio::test]
async fn renders_each_issue_with_its_details_and_link() {
    let app = SignedIn::new().await;
    let investment = identify("investment");
    let created_at = (Utc::now() + Duration::hours(1)).naive_utc();
    sqlx::query(
        "INSERT INTO syncs (id, syncable_type, syncable_id, status, created_at, updated_at) \
         VALUES ($1, 'Account', $2, 'failed', $3, $3)",
    )
    .bind(Uuid::new_v4())
    .bind(investment)
    .bind(created_at)
    .execute(&*app.db)
    .await
    .unwrap();
    let three_days_ago = Utc::now().date_naive() - Duration::days(3);
    holding(
        &app,
        investment,
        identify("msft"),
        three_days_ago,
        Decimal::from(-3),
    )
    .await;

    let html = body(app.get(&format!("/accounts/{investment}")).await).await;

    let status = html
        .split_once("data-testid=\"account-health-status\"")
        .map(|(_, rest)| rest)
        .expect("the status is rendered");
    assert!(status.contains("The last sync failed"), "{html}");
    assert!(status.contains("Some positions went below zero"), "{html}");
    assert!(
        texts(&html, ".privacy-sensitive")
            .iter()
            .any(|text| text.contains("Microsoft (MSFT)")),
        "{html}"
    );
    assert!(
        status.contains("A purchase or transfer is probably missing."),
        "{html}"
    );
    let href = format!("/accounts/{investment}?tab=holdings");
    let linked = scraper::Html::parse_document(&html)
        .select(&scraper::Selector::parse("a[href]").unwrap())
        .any(|link| {
            link.value().attr("href") == Some(href.as_str())
                && link.text().collect::<String>().trim() == "Review holdings"
        });
    assert!(linked, "{html}");
    assert!(!status.contains("accounts.health_status."), "{html}");
}

/// Sure: test/components/UI/account/health_status_test.rb: "formats each position's date and quantity the way the family sees them"
#[tokio::test]
async fn formats_each_position_s_date_and_quantity_the_way_the_family_sees_them() {
    let app = SignedIn::new().await;
    let investment = identify("investment");
    sqlx::query("UPDATE families SET date_format = '%d.%m.%Y' WHERE id = $1")
        .bind(common::family_id())
        .execute(&*app.db)
        .await
        .unwrap();
    holding(
        &app,
        investment,
        identify("msft"),
        NaiveDate::from_ymd_opt(2026, 4, 10).unwrap(),
        Decimal::new(-15, 1),
    )
    .await;

    let html = body(app.get(&format!("/accounts/{investment}")).await).await;

    assert!(
        texts(&html, ".privacy-sensitive")
            .iter()
            .any(|text| text == "Microsoft (MSFT): below zero from 10.04.2026, lowest -1.5"),
        "{html}"
    );
}
