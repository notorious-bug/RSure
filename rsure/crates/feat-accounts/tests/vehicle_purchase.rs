//! Sure's `vehicles_controller_test` for a vehicle's purchase: created with a price, and the edit
//! form that shows the price and date.

mod common;

use axum::http::{Method, StatusCode};
use chrono::{Months, Utc};
use common::{SignedIn, body};
use kernel::test_support::identify;
use rust_decimal::Decimal;
use uuid::Uuid;

async fn account_id(app: &SignedIn, name: &str) -> Uuid {
    sqlx::query_scalar("SELECT id FROM accounts WHERE name = $1 AND family_id = $2")
        .bind(name)
        .bind(identify("dylan_family"))
        .fetch_one(&*app.db)
        .await
        .unwrap()
}

/// Sets the account's opening anchor to `amount` dated `date`, inserting one when there is none.
async fn set_anchor(app: &SignedIn, account: Uuid, amount: Decimal, date: chrono::NaiveDate) {
    let existing: Option<Uuid> = sqlx::query_scalar(
        "SELECT e.id FROM valuations v \
           JOIN entries e ON e.entryable_id = v.id AND e.entryable_type = 'Valuation' \
          WHERE e.account_id = $1 AND v.kind = 'opening_anchor'",
    )
    .bind(account)
    .fetch_optional(&*app.db)
    .await
    .unwrap();
    match existing {
        Some(entry) => {
            sqlx::query("UPDATE entries SET amount = $2, date = $3 WHERE id = $1")
                .bind(entry)
                .bind(amount)
                .bind(date)
                .execute(&*app.db)
                .await
                .unwrap();
        }
        None => {
            let valuation = Uuid::new_v4();
            sqlx::query("INSERT INTO valuations (id, kind, created_at, updated_at) VALUES ($1, 'opening_anchor', now(), now())")
                .bind(valuation)
                .execute(&*app.db)
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO entries (id, account_id, amount, currency, date, name, entryable_type, \
                     entryable_id, created_at, updated_at) \
                 VALUES ($1, $2, $3, 'USD', $4, 'Original purchase price', 'Valuation', $5, now(), now())",
            )
            .bind(Uuid::new_v4())
            .bind(account)
            .bind(amount)
            .bind(date)
            .bind(valuation)
            .execute(&*app.db)
            .await
            .unwrap();
        }
    }
}

/// The value attribute of the input named `name` in `html`, when it has one.
fn input_value(html: &str, name: &str) -> Option<String> {
    let start = html.find(&format!(r#"name="{name}""#))?;
    let tag = &html[start..];
    let tag = &tag[..tag.find('>')?];
    let after = &tag[tag.find(r#"value=""#)? + 7..];
    Some(after[..after.find('"')?].to_string())
}

#[tokio::test]
async fn creating_a_vehicle_with_a_purchase_price_anchors_it_and_records_today() {
    let app = SignedIn::new().await;
    let opened = Utc::now()
        .date_naive()
        .checked_sub_months(Months::new(12))
        .unwrap();

    let response = app
        .send(
            Method::POST,
            "/vehicles",
            &format!(
                "account[name]=Vehicle&account[balance]=30000&account[currency]=USD\
                 &account[opening_balance_date]={opened}&account[accountable_attributes][make]=Toyota\
                 &account[accountable_attributes][initial_balance]=35000"
            ),
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    let id = account_id(&app, "Vehicle").await;
    let balance: Decimal = sqlx::query_scalar("SELECT balance FROM accounts WHERE id = $1")
        .bind(id)
        .fetch_one(&*app.db)
        .await
        .unwrap();
    assert_eq!(balance, Decimal::from(30000));
    let anchor: (Decimal, chrono::NaiveDate) = sqlx::query_as(
        "SELECT e.amount, e.date FROM valuations v \
           JOIN entries e ON e.entryable_id = v.id AND e.entryable_type = 'Valuation' \
          WHERE e.account_id = $1 AND v.kind = 'opening_anchor'",
    )
    .bind(id)
    .fetch_one(&*app.db)
    .await
    .unwrap();
    assert_eq!(anchor, (Decimal::from(35000), opened));
    let reconciled: Decimal = sqlx::query_scalar(
        "SELECT e.amount FROM valuations v \
           JOIN entries e ON e.entryable_id = v.id AND e.entryable_type = 'Valuation' \
          WHERE e.account_id = $1 AND v.kind = 'reconciliation'",
    )
    .bind(id)
    .fetch_one(&*app.db)
    .await
    .unwrap();
    assert_eq!(reconciled, Decimal::from(30000));
}

#[tokio::test]
async fn the_edit_form_shows_the_purchase_price_and_date() {
    let app = SignedIn::new().await;
    let id = account_id(&app, "Honda Accord").await;
    let purchased = Utc::now()
        .date_naive()
        .checked_sub_months(Months::new(24))
        .unwrap();
    set_anchor(&app, id, Decimal::from(21000), purchased).await;

    let response = app.get(&format!("/vehicles/{id}/edit")).await;

    assert_eq!(response.status(), StatusCode::OK);
    let html = body(response).await;
    assert_eq!(
        input_value(&html, "account[accountable_attributes][initial_balance]").as_deref(),
        Some("21000.00"),
        "{html}"
    );
    assert_eq!(
        input_value(&html, "account[accountable_attributes][purchase_date]"),
        Some(purchased.to_string()),
        "{html}"
    );
    assert_eq!(
        input_value(
            &html,
            "account[accountable_attributes][initial_balance_shown]"
        )
        .as_deref(),
        Some("21000.0"),
        "{html}"
    );
}
