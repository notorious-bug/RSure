//! Sure's `test/models/property/purchase_value_test.rb`, run through the property setup wizard's
//! value step: the purchase date's default and the date rules, and the purchase valuation written on
//! save. Sure's JSON-only cases (a number, a boolean, an array submitted as the date) have no
//! counterpart in a form post, so they are not ported.

mod common;

use axum::http::{Method, StatusCode};
use chrono::{Months, NaiveDate, Utc};
use common::{SignedIn, body};
use rust_decimal::Decimal;
use uuid::Uuid;

fn today() -> NaiveDate {
    Utc::now().date_naive()
}

fn years_ago(years: u32) -> NaiveDate {
    today().checked_sub_months(Months::new(years * 12)).unwrap()
}

fn update_balances(account: Uuid) -> String {
    format!("/properties/{account}/balances")
}

/// Creates a draft property through the create route and returns its account id.
async fn create_draft(app: &SignedIn) -> Uuid {
    let response = app
        .send(
            Method::POST,
            "/properties",
            "account[name]=Land&account[currency]=EUR&account[subtype]=plot",
        )
        .await;
    assert_eq!(response.status(), StatusCode::FOUND);
    common::location(&response)
        .strip_prefix("/properties/")
        .and_then(|rest| rest.strip_suffix("/balances"))
        .expect("the create of a draft redirects to its balances step")
        .parse()
        .unwrap()
}

/// Adds a manual reconciliation of `amount` on `date`, in `currency`.
async fn add_reconciliation(
    app: &SignedIn,
    account: Uuid,
    date: NaiveDate,
    amount: i64,
    currency: &str,
) {
    let valuation = Uuid::new_v4();
    sqlx::query("INSERT INTO valuations (id, kind, created_at, updated_at) VALUES ($1, 'reconciliation', now(), now())")
        .bind(valuation)
        .execute(&*app.db)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO entries (id, account_id, amount, currency, date, name, entryable_type, \
             entryable_id, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, 'Manual value update', 'Valuation', $6, now(), now())",
    )
    .bind(Uuid::new_v4())
    .bind(account)
    .bind(Decimal::from(amount))
    .bind(currency)
    .bind(date)
    .bind(valuation)
    .execute(&*app.db)
    .await
    .unwrap();
}

/// The purchase valuation (the opening anchor) of a draft as (date, amount, currency), if it has one.
async fn purchase_valuation(app: &SignedIn, account: Uuid) -> Option<(NaiveDate, Decimal, String)> {
    sqlx::query_as(
        "SELECT e.date, e.amount, e.currency FROM entries e JOIN valuations v ON v.id = e.entryable_id \
          WHERE e.account_id = $1 AND v.kind = 'opening_anchor'",
    )
    .bind(account)
    .fetch_optional(&*app.db)
    .await
    .unwrap()
}

async fn account_balance(app: &SignedIn, account: Uuid) -> Decimal {
    sqlx::query_scalar("SELECT balance FROM accounts WHERE id = $1")
        .bind(account)
        .fetch_one(&*app.db)
        .await
        .unwrap()
}

/// The value of the form field `name` on the page, read from its `<input>` tag.
fn field_value(html: &str, name: &str) -> String {
    let at = html
        .find(&format!(r#"name="{name}""#))
        .unwrap_or_else(|| panic!("no field {name} in the page"));
    let start = html[..at].rfind('<').unwrap();
    let end = at + html[at..].find('>').unwrap();
    let tag = &html[start..=end];
    let value_at = tag
        .find(r#"value=""#)
        .unwrap_or_else(|| panic!("no value in {tag}"))
        + 7;
    let rest = &tag[value_at..];
    rest[..rest.find('"').unwrap()].to_string()
}

async fn submit(app: &SignedIn, account: Uuid, fields: &str) -> axum::response::Response {
    app.send(Method::PATCH, &update_balances(account), fields)
        .await
}

#[tokio::test]
async fn defaults_the_date_to_today_on_a_draft_without_values() {
    let app = SignedIn::new().await;
    let id = create_draft(&app).await;

    let html = body(app.get(&update_balances(id)).await).await;

    assert_eq!(
        field_value(&html, "account[purchase_date]"),
        today().to_string()
    );
}

#[tokio::test]
async fn defaults_the_date_to_the_day_before_a_value_the_draft_already_has() {
    let app = SignedIn::new().await;
    let id = create_draft(&app).await;
    let five_years_ago = years_ago(5);
    add_reconciliation(&app, id, five_years_ago, 90_000, "EUR").await;

    let html = body(app.get(&update_balances(id)).await).await;

    assert_eq!(
        field_value(&html, "account[purchase_date]"),
        five_years_ago.pred_opt().unwrap().to_string()
    );
}

#[tokio::test]
async fn uses_a_submitted_date_over_the_default() {
    let app = SignedIn::new().await;
    let id = create_draft(&app).await;

    let response = submit(
        &app,
        id,
        "account[balance]=100000&account[currency]=EUR&account[purchase_date]=2020-03-01",
    )
    .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    let (date, _, _) = purchase_valuation(&app, id).await.unwrap();
    assert_eq!(date, NaiveDate::from_ymd_opt(2020, 3, 1).unwrap());
}

#[tokio::test]
async fn accepts_dates_from_the_day_after_the_oldest_supported_date_to_today() {
    let app = SignedIn::new().await;
    let id = create_draft(&app).await;
    // Entry.min_supported_date is thirty years back, and a date on it is refused.
    let oldest = years_ago(30);
    let accepted = [oldest.succ_opt().unwrap(), today()];
    let refused = [oldest, today().succ_opt().unwrap()];

    for date in accepted {
        let response = submit(
            &app,
            id,
            &format!("account[balance]=100000&account[currency]=EUR&account[purchase_date]={date}"),
        )
        .await;
        assert_eq!(response.status(), StatusCode::FOUND, "accepted {date}");
    }
    for date in refused {
        let response = submit(
            &app,
            id,
            &format!("account[balance]=100000&account[currency]=EUR&account[purchase_date]={date}"),
        )
        .await;
        assert_eq!(
            response.status(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "refused {date}"
        );
    }
    let response = submit(
        &app,
        id,
        "account[balance]=100000&account[currency]=EUR&account[purchase_date]=not+a+date",
    )
    .await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn rejects_a_submitted_date_that_is_not_a_string_the_parser_accepts() {
    // A date over 128 characters is refused by the parser, as Sure's parser refuses it.
    let app = SignedIn::new().await;
    let id = create_draft(&app).await;
    let long = format!("2020-03-01{}", "%20".repeat(119));

    let response = submit(
        &app,
        id,
        &format!("account[balance]=100000&account[currency]=EUR&account[purchase_date]={long}"),
    )
    .await;

    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn nil_or_a_blank_string_uses_the_default_date() {
    let app = SignedIn::new().await;
    let id = create_draft(&app).await;

    for blank in ["", "%20%20"] {
        let response = submit(
            &app,
            id,
            &format!(
                "account[balance]=100000&account[currency]=EUR&account[purchase_date]={blank}"
            ),
        )
        .await;
        assert_eq!(response.status(), StatusCode::FOUND, "blank {blank:?}");
        let (date, _, _) = purchase_valuation(&app, id).await.unwrap();
        assert_eq!(date, today(), "blank {blank:?}");
    }
}

#[tokio::test]
async fn saving_dates_the_purchase_valuation_and_sets_the_balance() {
    let app = SignedIn::new().await;
    let id = create_draft(&app).await;
    sqlx::query("UPDATE accounts SET currency = 'PYG' WHERE id = $1")
        .bind(id)
        .execute(&*app.db)
        .await
        .unwrap();
    let purchase = years_ago(3);

    let response = submit(
        &app,
        id,
        &format!(
            "account[balance]=150000000&account[currency]=PYG&account[purchase_date]={purchase}"
        ),
    )
    .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    let (date, amount, currency) = purchase_valuation(&app, id).await.unwrap();
    assert_eq!(date, purchase);
    assert_eq!(amount, Decimal::from(150_000_000));
    assert_eq!(currency, "PYG");
    assert_eq!(account_balance(&app, id).await, Decimal::from(150_000_000));
}

#[tokio::test]
async fn saving_a_date_on_or_after_the_drafts_other_values_fails_without_writing() {
    let app = SignedIn::new().await;
    let id = create_draft(&app).await;
    add_reconciliation(&app, id, years_ago(1), 90_000, "EUR").await;

    let response = submit(
        &app,
        id,
        &format!(
            "account[balance]=100000&account[currency]=EUR&account[purchase_date]={}",
            today()
        ),
    )
    .await;

    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let html = body(response).await;
    assert!(
        html.contains("Opening balance date must be before the oldest entry date"),
        "{html}"
    );
    assert!(purchase_valuation(&app, id).await.is_none());
}

#[tokio::test]
async fn the_price_is_the_saved_purchase_valuation_not_the_latest_value() {
    let app = SignedIn::new().await;
    let id = create_draft(&app).await;
    submit(
        &app,
        id,
        &format!(
            "account[balance]=100000&account[currency]=EUR&account[purchase_date]={}",
            years_ago(2)
        ),
    )
    .await;
    add_reconciliation(&app, id, today(), 250_000, "EUR").await;
    sqlx::query("UPDATE accounts SET balance = 250000 WHERE id = $1")
        .bind(id)
        .execute(&*app.db)
        .await
        .unwrap();

    let html = body(app.get(&update_balances(id)).await).await;

    assert_eq!(field_value(&html, "account[balance]"), "100000.00");
}
