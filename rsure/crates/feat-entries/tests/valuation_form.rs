mod common;

use axum::http::{Method, StatusCode};
use chrono::NaiveDate;
use common::{SignedIn, body, family_id, other_family_id};
use feat_entries::service::{NewValuation, create_valuation};
use kernel::test_support::identify;
use rust_decimal::Decimal;
use std::str::FromStr;
use uuid::Uuid;

async fn valuation_count(app: &SignedIn, date: &str) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM entries WHERE account_id = $1 AND date = $2::date \
         AND entryable_type = 'Valuation'",
    )
    .bind(identify("depository"))
    .bind(date)
    .fetch_one(&*app.db)
    .await
    .unwrap()
}

#[tokio::test]
async fn the_new_form_lists_the_family_accounts() {
    let app = SignedIn::new().await;

    let html = body(app.get("/valuations/new").await).await;

    assert!(html.contains("Checking Account"), "{html}");
    assert!(html.contains("name=\"entry[amount]\""), "{html}");
    assert!(html.contains("name=\"authenticity_token\""), "{html}");
}

#[tokio::test]
async fn previewing_a_balance_update_never_writes_and_confirming_moves_the_valuation() {
    let app = SignedIn::new().await;
    let account = identify("depository");
    let first = format!("entry[account_id]={account}&entry[date]=2026-04-04&entry[amount]=55");
    let preview = app
        .send(Method::POST, "/valuations/confirm_create", &first)
        .await;
    assert_eq!(preview.status(), StatusCode::OK);
    assert!(body(preview).await.contains("$55.00"));
    assert_eq!(valuation_count(&app, "2026-04-04").await, 0);

    let created = app.send(Method::POST, "/valuations", &first).await;
    assert_eq!(created.status(), StatusCode::FOUND);
    let id: Uuid = sqlx::query_scalar(
        "SELECT id FROM entries WHERE account_id = $1 AND date = '2026-04-04' AND entryable_type = 'Valuation'",
    ).bind(account).fetch_one(&*app.db).await.unwrap();

    let replacement = "entry[date]=2026-04-05&entry[amount]=65";
    let preview = app
        .send(
            Method::POST,
            &format!("/valuations/{id}/confirm_update"),
            replacement,
        )
        .await;
    assert_eq!(preview.status(), StatusCode::OK);
    assert!(body(preview).await.contains("$65.00"));
    assert_eq!(valuation_count(&app, "2026-04-04").await, 1);
    assert_eq!(valuation_count(&app, "2026-04-05").await, 0);

    let updated = app
        .send(Method::PATCH, &format!("/valuations/{id}"), replacement)
        .await;
    assert_eq!(updated.status(), StatusCode::FOUND);
    let (date, amount): (NaiveDate, Decimal) =
        sqlx::query_as("SELECT date, amount FROM entries WHERE id = $1")
            .bind(id)
            .fetch_one(&*app.db)
            .await
            .unwrap();
    assert_eq!(date, NaiveDate::from_ymd_opt(2026, 4, 5).unwrap());
    assert_eq!(amount, Decimal::from(65));
}

#[tokio::test]
async fn create_records_the_balance_and_returns_to_the_account() {
    let app = SignedIn::new().await;
    let account = identify("depository");

    let response = app
        .send(
            Method::POST,
            "/valuations",
            &format!(
                "entry%5Baccount_id%5D={account}&entry%5Bdate%5D=2026-04-01&entry%5Bamount%5D=1200"
            ),
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(
        response.headers()["location"].to_str().unwrap(),
        format!("/accounts/{account}")
    );
    assert_eq!(valuation_count(&app, "2026-04-01").await, 1);
}

#[tokio::test]
async fn a_blank_amount_shows_the_error_and_saves_nothing() {
    let app = SignedIn::new().await;
    let account = identify("depository");

    let response = app
        .send(
            Method::POST,
            "/valuations",
            &format!(
                "entry%5Baccount_id%5D={account}&entry%5Bdate%5D=2026-04-02&entry%5Bamount%5D="
            ),
        )
        .await;

    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let html = body(response).await;
    assert!(html.contains("Amount is required"), "{html}");
    assert_eq!(valuation_count(&app, "2026-04-02").await, 0);
}

#[tokio::test]
async fn a_second_valuation_on_the_same_day_is_refused() {
    let app = SignedIn::new().await;
    let account = identify("depository");
    let form =
        format!("entry%5Baccount_id%5D={account}&entry%5Bdate%5D=2026-04-03&entry%5Bamount%5D=50");
    app.send(Method::POST, "/valuations", &form).await;

    let response = app.send(Method::POST, "/valuations", &form).await;

    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let html = body(response).await;
    assert!(html.contains("Date has already been taken"), "{html}");
    assert_eq!(valuation_count(&app, "2026-04-03").await, 1);
}

#[tokio::test]
async fn updating_a_valuation_saves_its_notes() {
    let app = SignedIn::new().await;
    let entry = create_valuation(
        &app.state,
        family_id(),
        NewValuation {
            account_id: identify("depository"),
            date: NaiveDate::from_ymd_opt(2026, 4, 4).unwrap(),
            amount: Decimal::from_str("900").unwrap(),
            currency: "USD".to_string(),
        },
    )
    .await
    .unwrap();

    let response = app
        .send(
            Method::PATCH,
            &format!("/valuations/{entry}"),
            "entry%5Bnotes%5D=Statement+checked",
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    let notes: Option<String> = sqlx::query_scalar("SELECT notes FROM entries WHERE id = $1")
        .bind(entry)
        .fetch_one(&*app.db)
        .await
        .unwrap();
    assert_eq!(notes.as_deref(), Some("Statement checked"));
}

#[tokio::test]
async fn clearing_a_valuation_note_saves_it_cleared() {
    let app = SignedIn::new().await;
    let entry = create_valuation(
        &app.state,
        family_id(),
        NewValuation {
            account_id: identify("depository"),
            date: NaiveDate::from_ymd_opt(2026, 4, 10).unwrap(),
            amount: Decimal::from_str("640").unwrap(),
            currency: "USD".to_string(),
        },
    )
    .await
    .unwrap();
    sqlx::query("UPDATE entries SET notes = 'Old note' WHERE id = $1")
        .bind(entry)
        .execute(&*app.db)
        .await
        .unwrap();

    app.send(
        Method::PATCH,
        &format!("/valuations/{entry}"),
        "entry%5Bnotes%5D=",
    )
    .await;

    let notes: Option<String> = sqlx::query_scalar("SELECT notes FROM entries WHERE id = $1")
        .bind(entry)
        .fetch_one(&*app.db)
        .await
        .unwrap();
    assert_eq!(notes, None);
}

#[tokio::test]
async fn a_valuation_update_without_the_notes_field_keeps_the_note() {
    let app = SignedIn::new().await;
    let entry = create_valuation(
        &app.state,
        family_id(),
        NewValuation {
            account_id: identify("depository"),
            date: NaiveDate::from_ymd_opt(2026, 4, 11).unwrap(),
            amount: Decimal::from_str("650").unwrap(),
            currency: "USD".to_string(),
        },
    )
    .await
    .unwrap();
    sqlx::query("UPDATE entries SET notes = 'Kept note' WHERE id = $1")
        .bind(entry)
        .execute(&*app.db)
        .await
        .unwrap();

    app.send(Method::PATCH, &format!("/valuations/{entry}"), "other=1")
        .await;

    let notes: Option<String> = sqlx::query_scalar("SELECT notes FROM entries WHERE id = $1")
        .bind(entry)
        .fetch_one(&*app.db)
        .await
        .unwrap();
    assert_eq!(notes.as_deref(), Some("Kept note"));
}

/// Copies the checking account into the other family, as the family tests do, and returns the copy.
async fn account_in_other_family(app: &SignedIn) -> Uuid {
    let columns: Vec<String> = sqlx::query_scalar(
        "SELECT column_name::text FROM information_schema.columns \
         WHERE table_schema = 'public' AND table_name = 'accounts' AND is_generated = 'NEVER' \
         ORDER BY ordinal_position",
    )
    .fetch_all(&*app.db)
    .await
    .unwrap();
    let select: Vec<String> = columns
        .iter()
        .map(|column| match column.as_str() {
            "id" => "$1::uuid".to_string(),
            "family_id" => "$2::uuid".to_string(),
            other => other.to_string(),
        })
        .collect();
    let account = Uuid::new_v4();
    let sql = format!(
        "INSERT INTO accounts ({}) SELECT {} FROM accounts WHERE id = $3",
        columns.join(", "),
        select.join(", ")
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(account)
        .bind(other_family_id())
        .bind(identify("depository"))
        .execute(&*app.db)
        .await
        .unwrap();
    account
}

#[tokio::test]
async fn another_familys_valuation_notes_are_not_changed() {
    let app = SignedIn::new().await;
    let account = account_in_other_family(&app).await;
    let entry = create_valuation(
        &app.state,
        other_family_id(),
        NewValuation {
            account_id: account,
            date: NaiveDate::from_ymd_opt(2026, 4, 5).unwrap(),
            amount: Decimal::from_str("300").unwrap(),
            currency: "USD".to_string(),
        },
    )
    .await
    .unwrap();

    let response = app
        .send(
            Method::PATCH,
            &format!("/valuations/{entry}"),
            "entry%5Bnotes%5D=Mine",
        )
        .await;

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let notes: Option<String> = sqlx::query_scalar("SELECT notes FROM entries WHERE id = $1")
        .bind(entry)
        .fetch_one(&*app.db)
        .await
        .unwrap();
    assert_eq!(notes, None);
}

#[tokio::test]
async fn an_unknown_valuation_is_not_found() {
    let app = SignedIn::new().await;

    let response = app
        .send(
            Method::PATCH,
            &format!("/valuations/{}", Uuid::nil()),
            "entry%5Bnotes%5D=x",
        )
        .await;

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn deleting_a_valuation_removes_it_and_returns_to_the_account() {
    let app = SignedIn::new().await;
    let account = identify("depository");
    let entry = create_valuation(
        &app.state,
        family_id(),
        NewValuation {
            account_id: account,
            date: NaiveDate::from_ymd_opt(2026, 4, 6).unwrap(),
            amount: Decimal::from_str("410").unwrap(),
            currency: "USD".to_string(),
        },
    )
    .await
    .unwrap();

    let response = app
        .send(Method::DELETE, &format!("/valuations/{entry}"), "")
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(
        response.headers()["location"].to_str().unwrap(),
        format!("/accounts/{account}")
    );
    assert_eq!(valuation_count(&app, "2026-04-06").await, 0);
}

#[tokio::test]
async fn another_familys_valuation_is_not_deleted() {
    let app = SignedIn::new().await;
    let account = account_in_other_family(&app).await;
    let entry = create_valuation(
        &app.state,
        other_family_id(),
        NewValuation {
            account_id: account,
            date: NaiveDate::from_ymd_opt(2026, 4, 7).unwrap(),
            amount: Decimal::from_str("220").unwrap(),
            currency: "USD".to_string(),
        },
    )
    .await
    .unwrap();

    let response = app
        .send(Method::DELETE, &format!("/valuations/{entry}"), "")
        .await;

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let remaining: i64 = sqlx::query_scalar("SELECT count(*) FROM entries WHERE id = $1")
        .bind(entry)
        .fetch_one(&*app.db)
        .await
        .unwrap();
    assert_eq!(remaining, 1);
}

#[tokio::test]
async fn the_valuation_page_shows_its_balance_notes_and_delete() {
    let app = SignedIn::new().await;
    let entry = create_valuation(
        &app.state,
        family_id(),
        NewValuation {
            account_id: identify("depository"),
            date: NaiveDate::from_ymd_opt(2026, 4, 8).unwrap(),
            amount: Decimal::from_str("777").unwrap(),
            currency: "USD".to_string(),
        },
    )
    .await
    .unwrap();
    sqlx::query("UPDATE entries SET notes = 'Statement checked' WHERE id = $1")
        .bind(entry)
        .execute(&*app.db)
        .await
        .unwrap();

    let response = app.get(&format!("/valuations/{entry}")).await;

    assert_eq!(response.status(), StatusCode::OK);
    let html = body(response).await;
    assert!(html.contains("$777.00"), "{html}");
    assert!(html.contains("Statement checked"), "{html}");
    assert!(html.contains("name=\"entry[notes]\""), "{html}");
    assert!(html.contains("name=\"_method\" value=\"delete\""), "{html}");
}

#[tokio::test]
async fn another_familys_valuation_page_is_not_found() {
    let app = SignedIn::new().await;
    let account = account_in_other_family(&app).await;
    let entry = create_valuation(
        &app.state,
        other_family_id(),
        NewValuation {
            account_id: account,
            date: NaiveDate::from_ymd_opt(2026, 4, 9).unwrap(),
            amount: Decimal::from_str("300").unwrap(),
            currency: "USD".to_string(),
        },
    )
    .await
    .unwrap();

    let response = app.get(&format!("/valuations/{entry}")).await;

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}
