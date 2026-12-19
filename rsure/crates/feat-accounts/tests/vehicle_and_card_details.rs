//! Sure's `vehicles_controller_test` and `credit_cards_controller_test` for the account's own
//! details: a vehicle's make, model, year and mileage with its purchase anchor, and a card's
//! credit and statement-cycle columns.

mod common;

use axum::http::{Method, StatusCode};
use chrono::{Months, Utc};
use common::{SignedIn, body, location};
use kernel::test_support::identify;
use rust_decimal::Decimal;
use sqlx::Row;
use uuid::Uuid;

/// The account id of the named account in the fixture family.
async fn account_id(app: &SignedIn, name: &str) -> Uuid {
    sqlx::query_scalar("SELECT id FROM accounts WHERE name = $1 AND family_id = $2")
        .bind(name)
        .bind(identify("dylan_family"))
        .fetch_one(&*app.db)
        .await
        .unwrap()
}

/// The opening anchor's amount and date of the account, when it has one.
async fn anchor(app: &SignedIn, id: Uuid) -> Option<(Decimal, chrono::NaiveDate)> {
    sqlx::query_as(
        "SELECT e.amount, e.date FROM valuations v \
           JOIN entries e ON e.entryable_id = v.id AND e.entryable_type = 'Valuation' \
          WHERE e.account_id = $1 AND v.kind = 'opening_anchor'",
    )
    .bind(id)
    .fetch_optional(&*app.db)
    .await
    .unwrap()
}

#[tokio::test]
async fn creating_a_vehicle_stores_its_details() {
    let app = SignedIn::new().await;

    let response = app
        .send(
            Method::POST,
            "/vehicles",
            "account[name]=Vehicle&account[balance]=30000&account[currency]=USD\
             &account[institution_name]=Auto+Lender&account[institution_domain]=autolender.example\
             &account[notes]=Lease+notes&account[accountable_attributes][make]=Toyota\
             &account[accountable_attributes][model]=Camry&account[accountable_attributes][year]=2020\
             &account[accountable_attributes][mileage_value]=15000&account[accountable_attributes][mileage_unit]=mi",
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    let row = sqlx::query(
        "SELECT a.name, a.balance, v.make, v.model, v.year, v.mileage_value, v.mileage_unit \
           FROM accounts a JOIN vehicles v ON v.id = a.accountable_id \
          WHERE a.name = 'Vehicle' AND a.family_id = $1",
    )
    .bind(identify("dylan_family"))
    .fetch_one(&*app.db)
    .await
    .unwrap();
    assert_eq!(row.get::<Decimal, _>("balance"), Decimal::from(30000));
    assert_eq!(
        row.get::<Option<String>, _>("make").as_deref(),
        Some("Toyota")
    );
    assert_eq!(
        row.get::<Option<String>, _>("model").as_deref(),
        Some("Camry")
    );
    assert_eq!(row.get::<Option<i32>, _>("year"), Some(2020));
    assert_eq!(row.get::<Option<i32>, _>("mileage_value"), Some(15000));
    assert_eq!(
        row.get::<Option<String>, _>("mileage_unit").as_deref(),
        Some("mi")
    );
    assert!(location(&response).starts_with("/accounts/"));
}

#[tokio::test]
async fn updating_a_vehicle_stores_details_and_moves_its_purchase_anchor() {
    let app = SignedIn::new().await;
    let id = account_id(&app, "Honda Accord").await;
    let accountable: Uuid = sqlx::query_scalar("SELECT accountable_id FROM accounts WHERE id = $1")
        .bind(id)
        .fetch_one(&*app.db)
        .await
        .unwrap();
    let purchased = Utc::now()
        .date_naive()
        .checked_sub_months(Months::new(36))
        .unwrap();

    let response = app
        .send(
            Method::PATCH,
            &format!("/vehicles/{id}"),
            &format!(
                "account[name]=Updated+Vehicle&account[balance]=28000&account[currency]=USD\
                 &account[institution_name]=Updated+Lender&account[institution_domain]=updatedlender.example\
                 &account[notes]=Updated+lease+notes&account[accountable_attributes][id]={accountable}\
                 &account[accountable_attributes][make]=Honda&account[accountable_attributes][model]=Accord\
                 &account[accountable_attributes][year]=2021&account[accountable_attributes][mileage_value]=20000\
                 &account[accountable_attributes][mileage_unit]=mi\
                 &account[accountable_attributes][initial_balance]=32000\
                 &account[accountable_attributes][purchase_date]={purchased}"
            ),
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    let (make, year): (Option<String>, Option<i32>) =
        sqlx::query_as("SELECT make, year FROM vehicles WHERE id = $1")
            .bind(accountable)
            .fetch_one(&*app.db)
            .await
            .unwrap();
    assert_eq!(make.as_deref(), Some("Honda"));
    assert_eq!(year, Some(2021));
    assert_eq!(
        anchor(&app, id).await,
        Some((Decimal::from(32000), purchased))
    );
}

#[tokio::test]
async fn creating_a_credit_card_stores_its_details() {
    let app = SignedIn::new().await;

    let response = app
        .send(
            Method::POST,
            "/credit_cards",
            "account[name]=New+Credit+Card&account[balance]=1000&account[currency]=USD\
             &account[institution_name]=Amex&account[institution_domain]=americanexpress.com\
             &account[notes]=Primary+card&account[accountable_attributes][available_credit]=5000\
             &account[accountable_attributes][minimum_payment]=25.51&account[accountable_attributes][apr]=15.99\
             &account[accountable_attributes][expiration_date]=2030-06-30&account[accountable_attributes][annual_fee]=99",
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    let row = sqlx::query(
        "SELECT c.available_credit, c.minimum_payment, c.apr, c.expiration_date, c.annual_fee \
           FROM accounts a JOIN credit_cards c ON c.id = a.accountable_id \
          WHERE a.name = 'New Credit Card' AND a.family_id = $1",
    )
    .bind(identify("dylan_family"))
    .fetch_one(&*app.db)
    .await
    .unwrap();
    assert_eq!(
        row.get::<Option<Decimal>, _>("available_credit"),
        Some(Decimal::from(5000))
    );
    assert_eq!(
        row.get::<Option<Decimal>, _>("minimum_payment"),
        Some("25.51".parse().unwrap())
    );
    assert_eq!(
        row.get::<Option<Decimal>, _>("apr"),
        Some("15.99".parse().unwrap())
    );
    assert_eq!(
        row.get::<Option<chrono::NaiveDate>, _>("expiration_date"),
        Some(chrono::NaiveDate::from_ymd_opt(2030, 6, 30).unwrap())
    );
    assert_eq!(
        row.get::<Option<Decimal>, _>("annual_fee"),
        Some(Decimal::from(99))
    );
}

#[tokio::test]
async fn updating_a_credit_card_stores_its_details() {
    let app = SignedIn::new().await;
    let id = account_id(&app, "Credit Card").await;
    let accountable: Uuid = sqlx::query_scalar("SELECT accountable_id FROM accounts WHERE id = $1")
        .bind(id)
        .fetch_one(&*app.db)
        .await
        .unwrap();

    let response = app
        .send(
            Method::PATCH,
            &format!("/credit_cards/{id}"),
            &format!(
                "account[name]=Updated+Credit+Card&account[balance]=2000&account[currency]=USD\
                 &account[institution_name]=Chase&account[institution_domain]=chase.com\
                 &account[notes]=Updated+notes&account[accountable_attributes][id]={accountable}\
                 &account[accountable_attributes][available_credit]=6000\
                 &account[accountable_attributes][minimum_payment]=50&account[accountable_attributes][apr]=14.99\
                 &account[accountable_attributes][expiration_date]=2031-06-30&account[accountable_attributes][annual_fee]=0"
            ),
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    let row = sqlx::query(
        "SELECT available_credit, minimum_payment, apr, annual_fee FROM credit_cards WHERE id = $1",
    )
    .bind(accountable)
    .fetch_one(&*app.db)
    .await
    .unwrap();
    assert_eq!(
        row.get::<Option<Decimal>, _>("available_credit"),
        Some(Decimal::from(6000))
    );
    assert_eq!(
        row.get::<Option<Decimal>, _>("minimum_payment"),
        Some(Decimal::from(50))
    );
    assert_eq!(
        row.get::<Option<Decimal>, _>("apr"),
        Some("14.99".parse().unwrap())
    );
    assert_eq!(
        row.get::<Option<Decimal>, _>("annual_fee"),
        Some(Decimal::ZERO)
    );
}

#[tokio::test]
async fn updating_the_statement_cycle_stores_its_days() {
    let app = SignedIn::new().await;
    let id = account_id(&app, "Credit Card").await;
    let accountable: Uuid = sqlx::query_scalar("SELECT accountable_id FROM accounts WHERE id = $1")
        .bind(id)
        .fetch_one(&*app.db)
        .await
        .unwrap();

    let response = app
        .send(
            Method::PATCH,
            &format!("/credit_cards/{id}"),
            &format!(
                "account[name]=Credit+Card&account[balance]=1000&account[currency]=USD\
                 &account[accountable_attributes][id]={accountable}\
                 &account[accountable_attributes][statement_close_day]=25&account[accountable_attributes][due_day]=5"
            ),
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    let (close, due): (Option<i32>, Option<i32>) =
        sqlx::query_as("SELECT statement_close_day, due_day FROM credit_cards WHERE id = $1")
            .bind(accountable)
            .fetch_one(&*app.db)
            .await
            .unwrap();
    assert_eq!((close, due), (Some(25), Some(5)));
}

#[tokio::test]
async fn clearing_the_statement_cycle_stores_blanks_as_no_cycle() {
    let app = SignedIn::new().await;
    let id = account_id(&app, "Credit Card").await;
    let accountable: Uuid = sqlx::query_scalar("SELECT accountable_id FROM accounts WHERE id = $1")
        .bind(id)
        .fetch_one(&*app.db)
        .await
        .unwrap();
    sqlx::query("UPDATE credit_cards SET statement_close_day = 25, due_day = 5 WHERE id = $1")
        .bind(accountable)
        .execute(&*app.db)
        .await
        .unwrap();

    let response = app
        .send(
            Method::PATCH,
            &format!("/credit_cards/{id}"),
            &format!(
                "account[name]=Credit+Card&account[balance]=1000&account[currency]=USD\
                 &account[accountable_attributes][id]={accountable}\
                 &account[accountable_attributes][statement_close_day]=&account[accountable_attributes][due_day]="
            ),
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    let (close, due): (Option<i32>, Option<i32>) =
        sqlx::query_as("SELECT statement_close_day, due_day FROM credit_cards WHERE id = $1")
            .bind(accountable)
            .fetch_one(&*app.db)
            .await
            .unwrap();
    assert_eq!((close, due), (None, None));
}

#[tokio::test]
async fn a_statement_cycle_day_outside_the_month_is_rejected() {
    let app = SignedIn::new().await;
    let id = account_id(&app, "Credit Card").await;
    let accountable: Uuid = sqlx::query_scalar("SELECT accountable_id FROM accounts WHERE id = $1")
        .bind(id)
        .fetch_one(&*app.db)
        .await
        .unwrap();

    let response = app
        .send(
            Method::PATCH,
            &format!("/credit_cards/{id}"),
            &format!(
                "account[name]=Credit+Card&account[balance]=1000&account[currency]=USD\
                 &account[accountable_attributes][id]={accountable}\
                 &account[accountable_attributes][statement_close_day]=45&account[accountable_attributes][due_day]=5"
            ),
        )
        .await;

    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let html = body(response).await;
    assert!(
        html.contains("Statement close day must be less than or equal to 31"),
        "{html}"
    );
    let close: Option<i32> =
        sqlx::query_scalar("SELECT statement_close_day FROM credit_cards WHERE id = $1")
            .bind(accountable)
            .fetch_one(&*app.db)
            .await
            .unwrap();
    assert_eq!(close, None);
}

/// The `credit_cards` row id of the fixture card account, with the account id.
async fn card_ids(app: &SignedIn) -> (Uuid, Uuid) {
    let id = account_id(app, "Credit Card").await;
    let accountable: Uuid = sqlx::query_scalar("SELECT accountable_id FROM accounts WHERE id = $1")
        .bind(id)
        .fetch_one(&*app.db)
        .await
        .unwrap();
    (id, accountable)
}

/// The `PATCH` body for the fixture card with `fields` as its own attributes.
fn card_body(accountable: Uuid, fields: &str) -> String {
    format!(
        "account[name]=Credit+Card&account[balance]=1000&account[currency]=USD\
         &account[accountable_attributes][id]={accountable}{fields}"
    )
}

#[tokio::test]
async fn updating_a_credit_card_stores_its_limit_minimum_rule_intro_rate_and_due_offset() {
    let app = SignedIn::new().await;
    let (id, accountable) = card_ids(&app).await;
    let attributes = "&account[accountable_attributes][credit_limit]=6000\
         &account[accountable_attributes][minimum_payment_percent]=2\
         &account[accountable_attributes][minimum_payment_floor]=20\
         &account[accountable_attributes][apr]=0\
         &account[accountable_attributes][intro_apr_expires_on]=2027-01-05\
         &account[accountable_attributes][after_intro_apr]=22.9\
         &account[accountable_attributes][day_count_convention]=actual_360\
         &account[accountable_attributes][statement_close_day]=10\
         &account[accountable_attributes][due_days_after_close]=21";

    let response = app
        .send(
            Method::PATCH,
            &format!("/credit_cards/{id}"),
            &card_body(accountable, attributes),
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    let row = sqlx::query(
        "SELECT credit_limit, minimum_payment_percent, minimum_payment_floor, apr, \
                intro_apr_expires_on, after_intro_apr, day_count_convention, due_days_after_close \
           FROM credit_cards WHERE id = $1",
    )
    .bind(accountable)
    .fetch_one(&*app.db)
    .await
    .unwrap();
    assert_eq!(
        row.get::<Option<Decimal>, _>("credit_limit"),
        Some(Decimal::from(6000))
    );
    assert_eq!(
        row.get::<Option<Decimal>, _>("minimum_payment_percent"),
        Some(Decimal::from(2))
    );
    assert_eq!(
        row.get::<Option<Decimal>, _>("minimum_payment_floor"),
        Some(Decimal::from(20))
    );
    assert_eq!(row.get::<Option<Decimal>, _>("apr"), Some(Decimal::ZERO));
    assert_eq!(
        row.get::<Option<chrono::NaiveDate>, _>("intro_apr_expires_on"),
        chrono::NaiveDate::from_ymd_opt(2027, 1, 5)
    );
    assert_eq!(
        row.get::<Option<Decimal>, _>("after_intro_apr"),
        Some("22.9".parse().unwrap())
    );
    assert_eq!(row.get::<String, _>("day_count_convention"), "actual_360");
    assert_eq!(row.get::<Option<i32>, _>("due_days_after_close"), Some(21));
}

#[tokio::test]
async fn clearing_the_intro_end_date_makes_the_rate_after_it_the_apr() {
    let app = SignedIn::new().await;
    let (id, accountable) = card_ids(&app).await;
    sqlx::query(
        "UPDATE credit_cards SET apr = 0, after_intro_apr = 22.9, intro_apr_expires_on = '2027-01-05' \
          WHERE id = $1",
    )
    .bind(accountable)
    .execute(&*app.db)
    .await
    .unwrap();

    // The form sends the end date empty and the rate after the intro still filled.
    let attributes = "&account[accountable_attributes][apr]=0\
         &account[accountable_attributes][intro_apr_expires_on]=\
         &account[accountable_attributes][after_intro_apr]=22.9";
    let response = app
        .send(
            Method::PATCH,
            &format!("/credit_cards/{id}"),
            &card_body(accountable, attributes),
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    let (apr, after, ends): (Option<Decimal>, Option<Decimal>, Option<chrono::NaiveDate>) =
        sqlx::query_as(
            "SELECT apr, after_intro_apr, intro_apr_expires_on FROM credit_cards WHERE id = $1",
        )
        .bind(accountable)
        .fetch_one(&*app.db)
        .await
        .unwrap();
    assert_eq!(apr, Some("22.9".parse().unwrap()));
    assert_eq!(after, None);
    assert_eq!(ends, None);
}

#[tokio::test]
async fn a_credit_card_refuses_a_limit_or_rate_it_cannot_hold_and_keeps_what_was_stored() {
    let app = SignedIn::new().await;
    let (id, accountable) = card_ids(&app).await;
    let before: Option<Decimal> = sqlx::query_scalar("SELECT apr FROM credit_cards WHERE id = $1")
        .bind(accountable)
        .fetch_one(&*app.db)
        .await
        .unwrap();

    for attributes in [
        "&account[accountable_attributes][credit_limit]=-1&account[accountable_attributes][apr]=5",
        "&account[accountable_attributes][due_days_after_close]=61&account[accountable_attributes][apr]=5",
        "&account[accountable_attributes][intro_apr_expires_on]=2027-01-05&account[accountable_attributes][apr]=5",
        "&account[accountable_attributes][day_count_convention]=30_360&account[accountable_attributes][apr]=5",
    ] {
        let response = app
            .send(
                Method::PATCH,
                &format!("/credit_cards/{id}"),
                &card_body(accountable, attributes),
            )
            .await;

        assert_eq!(
            response.status(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "{attributes}"
        );
    }
    let after: Option<Decimal> = sqlx::query_scalar("SELECT apr FROM credit_cards WHERE id = $1")
        .bind(accountable)
        .fetch_one(&*app.db)
        .await
        .unwrap();
    assert_eq!(after, before);
}

#[tokio::test]
async fn the_credit_card_form_shows_the_card_fields_with_their_stored_values() {
    let app = SignedIn::new().await;
    let (id, accountable) = card_ids(&app).await;
    sqlx::query(
        "UPDATE credit_cards SET credit_limit = 6000, minimum_payment_percent = 2, \
             minimum_payment_floor = 20, apr = 0, after_intro_apr = 22.9, \
             intro_apr_expires_on = '2027-01-05', day_count_convention = 'actual_360', \
             due_days_after_close = 21, statement_close_day = 10 WHERE id = $1",
    )
    .bind(accountable)
    .execute(&*app.db)
    .await
    .unwrap();

    let response = app
        .send(Method::GET, &format!("/credit_cards/{id}/edit"), "")
        .await;

    assert_eq!(response.status(), StatusCode::OK);
    let html = body(response).await;
    for name in [
        "credit_limit",
        "minimum_payment_percent",
        "minimum_payment_floor",
        "intro_apr_expires_on",
        "after_intro_apr",
        "day_count_convention",
        "due_days_after_close",
        "statement_close_day",
    ] {
        assert!(
            html.contains(&format!("account[accountable_attributes][{name}]")),
            "the form has a {name} field"
        );
    }
    assert!(html.contains("value=\"6000\""));
    assert!(html.contains("value=\"2027-01-05\""));
    assert!(html.contains("value=\"22.9\""));
    // With an intro rate saved the APR field is the intro rate, and the basis is selected.
    assert!(html.contains(&ui::i18n::t("credit_cards.form.intro_apr")));
    assert!(html.contains("<option selected=\"selected\" value=\"actual_360\">"));
}

#[tokio::test]
async fn the_new_credit_card_form_starts_on_the_actual_365_basis() {
    let app = SignedIn::new().await;

    let response = app.send(Method::GET, "/credit_cards/new", "").await;

    assert_eq!(response.status(), StatusCode::OK);
    let html = body(response).await;
    assert!(html.contains("account[accountable_attributes][credit_limit]"));
    assert!(html.contains("<option selected=\"selected\" value=\"actual_365\">"));
}
