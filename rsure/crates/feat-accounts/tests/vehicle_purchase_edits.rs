//! Sure's `vehicles_controller_test` for editing a vehicle's purchase price and date: how the
//! opening anchor moves, what is kept as today's reading, and what is refused.

mod common;

use axum::http::{Method, StatusCode};
use chrono::{Months, NaiveDate, Utc};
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

fn months_ago(months: u32) -> NaiveDate {
    Utc::now()
        .date_naive()
        .checked_sub_months(Months::new(months))
        .unwrap()
}

/// Clears the account's opening anchor and every valuation, so a test starts with none.
async fn clear_valuations(app: &SignedIn, account: Uuid) {
    sqlx::query("DELETE FROM entries WHERE account_id = $1 AND entryable_type = 'Valuation'")
        .bind(account)
        .execute(&*app.db)
        .await
        .unwrap();
}

/// Adds a valuation of `kind` with `amount` dated `date`.
async fn add_valuation(
    app: &SignedIn,
    account: Uuid,
    kind: &str,
    date: NaiveDate,
    amount: Decimal,
) {
    let valuation = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO valuations (id, kind, created_at, updated_at) VALUES ($1, $2, now(), now())",
    )
    .bind(valuation)
    .bind(kind)
    .execute(&*app.db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO entries (id, account_id, amount, currency, date, name, entryable_type, \
             entryable_id, created_at, updated_at) \
         VALUES ($1, $2, $3, 'USD', $4, 'Valuation', 'Valuation', $5, now(), now())",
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

/// The opening anchor's amount and date, when the account has one.
async fn anchor(app: &SignedIn, account: Uuid) -> Option<(Decimal, NaiveDate)> {
    sqlx::query_as(
        "SELECT e.amount, e.date FROM valuations v \
           JOIN entries e ON e.entryable_id = v.id AND e.entryable_type = 'Valuation' \
          WHERE e.account_id = $1 AND v.kind = 'opening_anchor'",
    )
    .bind(account)
    .fetch_optional(&*app.db)
    .await
    .unwrap()
}

/// The amounts of the valuations of `kind` dated `date`.
async fn valuations_on(app: &SignedIn, account: Uuid, kind: &str, date: NaiveDate) -> Vec<Decimal> {
    sqlx::query_scalar(
        "SELECT e.amount FROM valuations v \
           JOIN entries e ON e.entryable_id = v.id AND e.entryable_type = 'Valuation' \
          WHERE e.account_id = $1 AND v.kind = $2 AND e.date = $3",
    )
    .bind(account)
    .bind(kind)
    .bind(date)
    .fetch_all(&*app.db)
    .await
    .unwrap()
}

async fn entry_count(app: &SignedIn, account: Uuid) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM entries WHERE account_id = $1")
        .bind(account)
        .fetch_one(&*app.db)
        .await
        .unwrap()
}

async fn accountable(app: &SignedIn, account: Uuid) -> Uuid {
    sqlx::query_scalar("SELECT accountable_id FROM accounts WHERE id = $1")
        .bind(account)
        .fetch_one(&*app.db)
        .await
        .unwrap()
}

#[tokio::test]
async fn keeps_the_current_value_when_only_the_purchase_price_changes() {
    let app = SignedIn::new().await;
    let id = account_id(&app, "Honda Accord").await;
    clear_valuations(&app, id).await;
    add_valuation(
        &app,
        id,
        "opening_anchor",
        months_ago(24),
        Decimal::from(18000),
    )
    .await;
    let vehicle = accountable(&app, id).await;

    let response = app
        .send(
            Method::PATCH,
            &format!("/vehicles/{id}"),
            &format!(
                "account[name]=Honda+Accord&account[balance]=18000&account[currency]=USD\
                 &account[accountable_attributes][id]={vehicle}\
                 &account[accountable_attributes][initial_balance]=25000\
                 &account[accountable_attributes][purchase_date]={}",
                months_ago(24)
            ),
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(
        anchor(&app, id).await,
        Some((Decimal::from(25000), months_ago(24)))
    );
    let balance: Decimal = sqlx::query_scalar("SELECT balance FROM accounts WHERE id = $1")
        .bind(id)
        .fetch_one(&*app.db)
        .await
        .unwrap();
    assert_eq!(balance, Decimal::from(18000));
    assert_eq!(
        valuations_on(&app, id, "reconciliation", Utc::now().date_naive()).await,
        vec![Decimal::from(18000)]
    );
}

#[tokio::test]
async fn a_future_valuation_does_not_stop_the_current_value_being_kept() {
    let app = SignedIn::new().await;
    let id = account_id(&app, "Honda Accord").await;
    clear_valuations(&app, id).await;
    add_valuation(
        &app,
        id,
        "opening_anchor",
        months_ago(24),
        Decimal::from(18000),
    )
    .await;
    let future = Utc::now()
        .date_naive()
        .checked_add_months(Months::new(1))
        .unwrap();
    add_valuation(&app, id, "reconciliation", future, Decimal::from(15000)).await;
    let vehicle = accountable(&app, id).await;

    app.send(
        Method::PATCH,
        &format!("/vehicles/{id}"),
        &format!(
            "account[name]=Honda+Accord&account[balance]=18000&account[currency]=USD\
             &account[accountable_attributes][id]={vehicle}\
             &account[accountable_attributes][initial_balance]=25000\
             &account[accountable_attributes][purchase_date]={}",
            months_ago(24)
        ),
    )
    .await;

    assert_eq!(
        valuations_on(&app, id, "reconciliation", Utc::now().date_naive()).await,
        vec![Decimal::from(18000)]
    );
}

#[tokio::test]
async fn moving_only_the_purchase_date_keeps_the_anchor_balance_when_a_valuation_predates_it() {
    let app = SignedIn::new().await;
    let id = account_id(&app, "Honda Accord").await;
    clear_valuations(&app, id).await;
    add_valuation(
        &app,
        id,
        "opening_anchor",
        months_ago(12),
        Decimal::from(21000),
    )
    .await;
    add_valuation(
        &app,
        id,
        "reconciliation",
        months_ago(24),
        Decimal::from(22000),
    )
    .await;
    let vehicle = accountable(&app, id).await;

    let response = app
        .send(
            Method::PATCH,
            &format!("/vehicles/{id}"),
            &format!(
                "account[name]=Honda+Accord&account[balance]=18000&account[currency]=USD\
                 &account[accountable_attributes][id]={vehicle}\
                 &account[accountable_attributes][initial_balance]=21000.00\
                 &account[accountable_attributes][purchase_date]={}",
                months_ago(36)
            ),
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(
        anchor(&app, id).await,
        Some((Decimal::from(21000), months_ago(36)))
    );
}

#[tokio::test]
async fn resubmitting_the_prefilled_purchase_fields_changes_nothing_but_the_name() {
    let app = SignedIn::new().await;
    let id = account_id(&app, "Honda Accord").await;
    clear_valuations(&app, id).await;
    add_valuation(
        &app,
        id,
        "opening_anchor",
        months_ago(24),
        Decimal::from(21000),
    )
    .await;
    let vehicle = accountable(&app, id).await;
    let before = entry_count(&app, id).await;

    let response = app
        .send(
            Method::PATCH,
            &format!("/vehicles/{id}"),
            &format!(
                "account[name]=Renamed&account[balance]=18000&account[currency]=USD\
                 &account[accountable_attributes][id]={vehicle}\
                 &account[accountable_attributes][initial_balance]=21000.00\
                 &account[accountable_attributes][purchase_date]={}",
                months_ago(24)
            ),
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(entry_count(&app, id).await, before);
    let name: String = sqlx::query_scalar("SELECT name FROM accounts WHERE id = $1")
        .bind(id)
        .fetch_one(&*app.db)
        .await
        .unwrap();
    assert_eq!(name, "Renamed");
}

#[tokio::test]
async fn an_edit_of_a_vehicle_without_an_anchor_does_not_invent_one() {
    let app = SignedIn::new().await;
    let id = account_id(&app, "Honda Accord").await;
    clear_valuations(&app, id).await;
    let vehicle = accountable(&app, id).await;
    let before = entry_count(&app, id).await;

    let response = app
        .send(
            Method::PATCH,
            &format!("/vehicles/{id}"),
            &format!(
                "account[name]=Renamed&account[balance]=18000&account[currency]=USD\
                 &account[accountable_attributes][id]={vehicle}\
                 &account[accountable_attributes][initial_balance]=18000.00"
            ),
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(entry_count(&app, id).await, before);
    assert_eq!(anchor(&app, id).await, None);
}

#[tokio::test]
async fn moving_the_purchase_date_of_a_vehicle_without_an_anchor_keeps_its_price() {
    let app = SignedIn::new().await;
    let id = account_id(&app, "Honda Accord").await;
    clear_valuations(&app, id).await;
    add_valuation(
        &app,
        id,
        "reconciliation",
        months_ago(12),
        Decimal::from(20000),
    )
    .await;
    let vehicle = accountable(&app, id).await;

    let response = app
        .send(
            Method::PATCH,
            &format!("/vehicles/{id}"),
            &format!(
                "account[name]=Honda+Accord&account[balance]=20000&account[currency]=USD\
                 &account[accountable_attributes][id]={vehicle}\
                 &account[accountable_attributes][initial_balance]=20000.00\
                 &account[accountable_attributes][purchase_date]={}",
                months_ago(24)
            ),
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(
        anchor(&app, id).await,
        Some((Decimal::from(20000), months_ago(24)))
    );
}

#[tokio::test]
async fn an_unchanged_purchase_date_is_not_revalidated_against_older_entries() {
    let app = SignedIn::new().await;
    let id = account_id(&app, "Honda Accord").await;
    clear_valuations(&app, id).await;
    add_valuation(
        &app,
        id,
        "opening_anchor",
        months_ago(12),
        Decimal::from(21000),
    )
    .await;
    add_valuation(
        &app,
        id,
        "reconciliation",
        months_ago(24),
        Decimal::from(22000),
    )
    .await;
    let vehicle = accountable(&app, id).await;

    let response = app
        .send(
            Method::PATCH,
            &format!("/vehicles/{id}"),
            &format!(
                "account[name]=Renamed&account[balance]=18000&account[currency]=USD\
                 &account[accountable_attributes][id]={vehicle}\
                 &account[accountable_attributes][purchase_date]={}",
                months_ago(12)
            ),
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    let name: String = sqlx::query_scalar("SELECT name FROM accounts WHERE id = $1")
        .bind(id)
        .fetch_one(&*app.db)
        .await
        .unwrap();
    assert_eq!(name, "Renamed");
}

#[tokio::test]
async fn rejects_a_purchase_date_that_is_not_a_date() {
    let app = SignedIn::new().await;
    let id = account_id(&app, "Honda Accord").await;
    clear_valuations(&app, id).await;
    add_valuation(
        &app,
        id,
        "opening_anchor",
        months_ago(24),
        Decimal::from(21000),
    )
    .await;
    let vehicle = accountable(&app, id).await;

    let response = app
        .send(
            Method::PATCH,
            &format!("/vehicles/{id}"),
            &format!(
                "account[name]=Renamed&account[balance]=18000&account[currency]=USD\
                 &account[accountable_attributes][id]={vehicle}\
                 &account[accountable_attributes][purchase_date]=not-a-date"
            ),
        )
        .await;

    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        anchor(&app, id).await,
        Some((Decimal::from(21000), months_ago(24)))
    );
}

#[tokio::test]
async fn a_balance_only_edit_keeps_the_new_balance_when_the_anchor_is_dated_today() {
    let app = SignedIn::new().await;
    let id = account_id(&app, "Honda Accord").await;
    clear_valuations(&app, id).await;
    let today = Utc::now().date_naive();
    add_valuation(&app, id, "opening_anchor", today, Decimal::from(18000)).await;
    let vehicle = accountable(&app, id).await;

    let response = app
        .send(
            Method::PATCH,
            &format!("/vehicles/{id}"),
            &format!(
                "account[name]=Honda+Accord&account[balance]=15000&account[currency]=USD\
                 &account[accountable_attributes][id]={vehicle}\
                 &account[accountable_attributes][initial_balance]=18000.00\
                 &account[accountable_attributes][initial_balance_shown]=18000.00\
                 &account[accountable_attributes][purchase_date]={today}"
            ),
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    let balance: Decimal = sqlx::query_scalar("SELECT balance FROM accounts WHERE id = $1")
        .bind(id)
        .fetch_one(&*app.db)
        .await
        .unwrap();
    assert_eq!(balance, Decimal::from(15000));
    assert_eq!(anchor(&app, id).await, Some((Decimal::from(15000), today)));
}

#[tokio::test]
async fn moving_a_same_day_purchase_date_while_changing_the_balance_keeps_both() {
    let app = SignedIn::new().await;
    let id = account_id(&app, "Honda Accord").await;
    clear_valuations(&app, id).await;
    let today = Utc::now().date_naive();
    add_valuation(&app, id, "opening_anchor", today, Decimal::from(18000)).await;
    let vehicle = accountable(&app, id).await;

    let response = app
        .send(
            Method::PATCH,
            &format!("/vehicles/{id}"),
            &format!(
                "account[name]=Honda+Accord&account[balance]=15000&account[currency]=USD\
                 &account[accountable_attributes][id]={vehicle}\
                 &account[accountable_attributes][initial_balance]=18000.00\
                 &account[accountable_attributes][initial_balance_shown]=18000.00\
                 &account[accountable_attributes][purchase_date]={}",
                months_ago(12)
            ),
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(
        anchor(&app, id).await,
        Some((Decimal::from(18000), months_ago(12)))
    );
    assert_eq!(
        valuations_on(&app, id, "reconciliation", today).await,
        vec![Decimal::from(15000)]
    );
}

#[tokio::test]
async fn a_date_only_edit_alongside_other_details_keeps_the_anchors_own_balance() {
    let app = SignedIn::new().await;
    let id = account_id(&app, "Honda Accord").await;
    clear_valuations(&app, id).await;
    add_valuation(
        &app,
        id,
        "opening_anchor",
        months_ago(12),
        Decimal::from(21000),
    )
    .await;
    add_valuation(
        &app,
        id,
        "reconciliation",
        months_ago(24),
        Decimal::from(22000),
    )
    .await;
    let vehicle = accountable(&app, id).await;

    let response = app
        .send(
            Method::PATCH,
            &format!("/vehicles/{id}"),
            &format!(
                "account[name]=Honda+Accord&account[balance]=18000&account[currency]=USD\
                 &account[accountable_attributes][id]={vehicle}\
                 &account[accountable_attributes][make]=Honda\
                 &account[accountable_attributes][initial_balance]=21000.00\
                 &account[accountable_attributes][initial_balance_shown]=21000.00\
                 &account[accountable_attributes][purchase_date]={}",
                months_ago(36)
            ),
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(
        anchor(&app, id).await,
        Some((Decimal::from(21000), months_ago(36)))
    );
}

#[tokio::test]
async fn the_purchase_price_is_the_anchor_even_when_a_valuation_predates_it() {
    let app = SignedIn::new().await;
    let id = account_id(&app, "Honda Accord").await;
    clear_valuations(&app, id).await;
    add_valuation(
        &app,
        id,
        "opening_anchor",
        months_ago(12),
        Decimal::from(21000),
    )
    .await;
    add_valuation(
        &app,
        id,
        "reconciliation",
        months_ago(24),
        Decimal::from(22000),
    )
    .await;
    let vehicle = accountable(&app, id).await;

    let form = body(app.get(&format!("/vehicles/{id}/edit")).await).await;
    assert!(form.contains(r#"value="21000.00""#), "{form}");

    app.send(
        Method::PATCH,
        &format!("/vehicles/{id}"),
        &format!(
            "account[name]=Honda+Accord&account[balance]=18000&account[currency]=USD\
             &account[accountable_attributes][id]={vehicle}\
             &account[accountable_attributes][initial_balance]=25000.00\
             &account[accountable_attributes][initial_balance_shown]=21000.00"
        ),
    )
    .await;

    assert_eq!(
        anchor(&app, id).await.map(|a| a.0),
        Some(Decimal::from(25000))
    );
}

#[tokio::test]
async fn a_price_shown_rounded_to_the_currency_precision_is_not_an_edit() {
    let app = SignedIn::new().await;
    let id = account_id(&app, "Honda Accord").await;
    clear_valuations(&app, id).await;
    add_valuation(
        &app,
        id,
        "opening_anchor",
        months_ago(24),
        "21000.1234".parse().unwrap(),
    )
    .await;
    let vehicle = accountable(&app, id).await;

    let response = app
        .send(
            Method::PATCH,
            &format!("/vehicles/{id}"),
            &format!(
                "account[name]=Renamed&account[balance]=18000&account[currency]=USD\
                 &account[accountable_attributes][id]={vehicle}\
                 &account[accountable_attributes][initial_balance]=21000.12\
                 &account[accountable_attributes][initial_balance_shown]=21000.1234\
                 &account[accountable_attributes][purchase_date]={}",
                months_ago(24)
            ),
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(
        anchor(&app, id).await.map(|a| a.0),
        Some("21000.1234".parse().unwrap())
    );
}

#[tokio::test]
async fn blank_purchase_fields_leave_the_opening_anchor_alone() {
    let app = SignedIn::new().await;
    let id = account_id(&app, "Honda Accord").await;
    clear_valuations(&app, id).await;
    add_valuation(
        &app,
        id,
        "opening_anchor",
        months_ago(24),
        Decimal::from(21000),
    )
    .await;
    let vehicle = accountable(&app, id).await;

    let response = app
        .send(
            Method::PATCH,
            &format!("/vehicles/{id}"),
            &format!(
                "account[name]=Renamed&account[balance]=18000&account[currency]=USD\
                 &account[accountable_attributes][id]={vehicle}\
                 &account[accountable_attributes][initial_balance]=&account[accountable_attributes][purchase_date]="
            ),
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(
        anchor(&app, id).await,
        Some((Decimal::from(21000), months_ago(24)))
    );
}

#[tokio::test]
async fn rejects_a_purchase_date_that_is_not_before_the_oldest_entry() {
    let app = SignedIn::new().await;
    let id = account_id(&app, "Honda Accord").await;
    clear_valuations(&app, id).await;
    add_valuation(
        &app,
        id,
        "opening_anchor",
        months_ago(24),
        Decimal::from(21000),
    )
    .await;
    add_valuation(
        &app,
        id,
        "reconciliation",
        months_ago(12),
        Decimal::from(19000),
    )
    .await;
    let vehicle = accountable(&app, id).await;

    let response = app
        .send(
            Method::PATCH,
            &format!("/vehicles/{id}"),
            &format!(
                "account[name]=Renamed&account[balance]=18000&account[currency]=USD\
                 &account[accountable_attributes][id]={vehicle}\
                 &account[accountable_attributes][purchase_date]={}",
                months_ago(12)
            ),
        )
        .await;

    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let html = body(response).await;
    assert!(
        html.contains("Purchase date must be before the account&#39;s oldest entry"),
        "{html}"
    );
    assert_eq!(
        anchor(&app, id).await,
        Some((Decimal::from(21000), months_ago(24)))
    );
}

#[tokio::test]
async fn an_unparseable_purchase_date_is_reported_as_invalid() {
    let app = SignedIn::new().await;
    let id = account_id(&app, "Honda Accord").await;
    clear_valuations(&app, id).await;
    add_valuation(
        &app,
        id,
        "opening_anchor",
        months_ago(24),
        Decimal::from(21000),
    )
    .await;
    let vehicle = accountable(&app, id).await;

    let response = app
        .send(
            Method::PATCH,
            &format!("/vehicles/{id}"),
            &format!(
                "account[name]=Renamed&account[balance]=18000&account[currency]=USD\
                 &account[accountable_attributes][id]={vehicle}\
                 &account[accountable_attributes][purchase_date]=not-a-date"
            ),
        )
        .await;

    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let html = body(response).await;
    assert!(html.contains("Purchase date is invalid"), "{html}");
    assert_eq!(
        anchor(&app, id).await,
        Some((Decimal::from(21000), months_ago(24)))
    );
}

#[tokio::test]
async fn updating_the_purchase_price_without_touching_the_purchase_date() {
    let app = SignedIn::new().await;
    let id = account_id(&app, "Honda Accord").await;
    clear_valuations(&app, id).await;
    add_valuation(&app, id, "opening_anchor", months_ago(24), Decimal::ZERO).await;
    let vehicle = accountable(&app, id).await;

    let response = app
        .send(
            Method::PATCH,
            &format!("/vehicles/{id}"),
            &format!(
                "account[name]=Honda+Accord&account[balance]=18000&account[currency]=USD\
                 &account[accountable_attributes][id]={vehicle}\
                 &account[accountable_attributes][initial_balance]=21000&account[accountable_attributes][purchase_date]="
            ),
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(
        anchor(&app, id).await,
        Some((Decimal::from(21000), months_ago(24)))
    );
}
