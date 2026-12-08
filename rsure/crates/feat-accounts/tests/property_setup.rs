//! Sure's `properties_controller_test` for the property setup wizard: a draft property's value
//! step (purchase price and date, currency), its address step that activates it, and the
//! balances and address tabs of an active property.

mod common;

use axum::http::{Method, StatusCode};
use chrono::{Months, NaiveDate, Utc};
use common::{SignedIn, body, location};
use rust_decimal::Decimal;
use uuid::Uuid;

const ACTIVE: &str = "account[name]=Cabin&account[balance]=250000.00&account[currency]=USD\
    &account[opening_balance_date]=2025-01-15&account[accountable_attributes][year_built]=1990\
    &account[accountable_attributes][area_value]=1500&account[accountable_attributes][area_unit]=sqft";

fn today() -> NaiveDate {
    Utc::now().date_naive()
}

fn months_ago(months: u32) -> NaiveDate {
    today().checked_sub_months(Months::new(months)).unwrap()
}

/// The `<input>` tag of the form field `name`, so the attributes of one field are checked together.
fn field_tag<'a>(html: &'a str, name: &str) -> &'a str {
    let at = html
        .find(&format!(r#"name="{name}""#))
        .unwrap_or_else(|| panic!("no field {name} in the page"));
    let start = html[..at].rfind('<').unwrap();
    let end = at + html[at..].find('>').unwrap();
    &html[start..=end]
}

/// Creates an active property (the setup wizard run through its address step) and returns its id.
async fn active_property(app: &SignedIn) -> Uuid {
    common::active_property(app, ACTIVE).await
}

/// Creates a property without a balance through the create route: it is a draft that goes to the
/// balances step, and returns its account id.
async fn create_draft(app: &SignedIn) -> Uuid {
    let response = app
        .send(
            Method::POST,
            "/properties",
            "account[name]=Land&account[currency]=EUR&account[subtype]=plot",
        )
        .await;
    assert_eq!(response.status(), StatusCode::FOUND);
    location(&response)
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

/// The valuations of an account as (date, amount, currency).
async fn valuations(app: &SignedIn, account: Uuid) -> Vec<(NaiveDate, Decimal, String)> {
    sqlx::query_as(
        "SELECT date, amount, currency FROM entries \
          WHERE account_id = $1 AND entryable_type = 'Valuation' ORDER BY date",
    )
    .bind(account)
    .fetch_all(&*app.db)
    .await
    .unwrap()
}

async fn account_row(app: &SignedIn, account: Uuid) -> (String, String, Decimal) {
    sqlx::query_as("SELECT status, currency, balance FROM accounts WHERE id = $1")
        .bind(account)
        .fetch_one(&*app.db)
        .await
        .unwrap()
}

/// The amount of the account's opening anchor (the purchase valuation of a draft).
async fn opening_anchor_amount(app: &SignedIn, account: Uuid) -> Decimal {
    sqlx::query_scalar(
        "SELECT e.amount FROM entries e JOIN valuations v ON v.id = e.entryable_id           WHERE e.account_id = $1 AND v.kind = 'opening_anchor'",
    )
    .bind(account)
    .fetch_one(&*app.db)
    .await
    .unwrap()
}

async fn has_opening_anchor(app: &SignedIn, account: Uuid) -> bool {
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM entries e JOIN valuations v ON v.id = e.entryable_id \
          WHERE e.account_id = $1 AND v.kind = 'opening_anchor'",
    )
    .bind(account)
    .fetch_one(&*app.db)
    .await
    .unwrap();
    count > 0
}

fn update_balances(account: Uuid) -> String {
    format!("/properties/{account}/balances")
}

#[tokio::test]
async fn creates_property_in_draft_status_and_redirects_to_balances_step() {
    let app = SignedIn::new().await;

    let id = create_draft(&app).await;

    let (status, currency, balance) = account_row(&app, id).await;
    assert_eq!(status, "draft");
    assert_eq!(currency, "EUR");
    assert_eq!(balance, Decimal::ZERO);
    assert!(valuations(&app, id).await.is_empty());
}

#[tokio::test]
async fn shows_balances_tab() {
    let app = SignedIn::new().await;
    let id = active_property(&app).await;

    let response = app.get(&update_balances(id)).await;

    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn shows_address_tab() {
    let app = SignedIn::new().await;
    let id = active_property(&app).await;

    let response = app.get(&format!("/properties/{id}/address")).await;

    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn updates_balances_tab() {
    let app = SignedIn::new().await;
    let id = active_property(&app).await;

    let response = app
        .send(
            Method::PATCH,
            &update_balances(id),
            "account[balance]=600000&account[currency]=EUR",
        )
        .await;

    assert!(response.status().is_redirection() || response.status() == StatusCode::OK);
    let (_, currency, balance) = account_row(&app, id).await;
    assert_eq!(balance, Decimal::from(600_000));
    assert_eq!(currency, "EUR");
}

#[tokio::test]
async fn updates_address_tab() {
    let app = SignedIn::new().await;
    let id = active_property(&app).await;

    let response = app
        .send(
            Method::PATCH,
            &format!("/properties/{id}/address"),
            "address[line1]=456 New Street&address[locality]=San Francisco&address[region]=CA\
             &address[country]=US&address[postal_code]=94102",
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    let line1: String = sqlx::query_scalar(
        "SELECT a.line1 FROM addresses a JOIN properties p ON p.id = a.addressable_id \
          JOIN accounts acc ON acc.accountable_id = p.id WHERE acc.id = $1 AND a.addressable_type = 'Property'",
    )
    .bind(id)
    .fetch_one(&*app.db)
    .await
    .unwrap();
    assert_eq!(line1, "456 New Street");
}

#[tokio::test]
async fn address_update_activates_draft_account() {
    let app = SignedIn::new().await;
    let id = create_draft(&app).await;

    let response = app
        .send(
            Method::PATCH,
            &format!("/properties/{id}/address"),
            "address[line1]=789 Activate St&address[locality]=New York&address[region]=NY\
             &address[country]=US&address[postal_code]=10001",
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), format!("/accounts/{id}"));
    assert_eq!(account_row(&app, id).await.0, "active");
}

#[tokio::test]
async fn value_step_dates_the_first_valuation_on_the_purchase_date() {
    let app = SignedIn::new().await;
    let id = create_draft(&app).await;
    let purchase = months_ago(36);

    let response = app
        .send(
            Method::PATCH,
            &update_balances(id),
            &format!(
                "account[balance]=150000000&account[currency]=PYG&account[purchase_date]={purchase}"
            ),
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), format!("/properties/{id}/address"));
    let (_, currency, balance) = account_row(&app, id).await;
    assert_eq!(currency, "PYG");
    assert_eq!(balance, Decimal::from(150_000_000));
    let all = valuations(&app, id).await;
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].0, purchase);
    assert_eq!(all[0].1, Decimal::from(150_000_000));
    assert_eq!(all[0].2, "PYG");
}

#[tokio::test]
async fn value_step_defaults_the_purchase_date_to_today() {
    let app = SignedIn::new().await;
    let id = create_draft(&app).await;

    let response = app
        .send(
            Method::PATCH,
            &update_balances(id),
            "account[balance]=500000&account[currency]=USD",
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    let dates: Vec<NaiveDate> = valuations(&app, id)
        .await
        .into_iter()
        .map(|v| v.0)
        .collect();
    assert_eq!(dates, vec![today()]);
}

#[tokio::test]
async fn resubmitting_the_value_step_moves_the_purchase_valuation_instead_of_adding_one() {
    let app = SignedIn::new().await;
    let id = create_draft(&app).await;
    app.send(
        Method::PATCH,
        &update_balances(id),
        &format!(
            "account[balance]=100&account[currency]=EUR&account[purchase_date]={}",
            months_ago(12)
        ),
    )
    .await;

    let response = app
        .send(
            Method::PATCH,
            &update_balances(id),
            &format!(
                "account[balance]=150000000&account[currency]=PYG&account[purchase_date]={}",
                months_ago(24)
            ),
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    let all = valuations(&app, id).await;
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].0, months_ago(24));
    assert_eq!(all[0].1, Decimal::from(150_000_000));
    assert_eq!(all[0].2, "PYG");
}

#[tokio::test]
async fn value_step_rejects_a_purchase_date_in_the_future() {
    let app = SignedIn::new().await;
    let id = create_draft(&app).await;
    let future = today().succ_opt().unwrap();

    let response = app
        .send(
            Method::PATCH,
            &update_balances(id),
            &format!("account[balance]=100&account[currency]=EUR&account[purchase_date]={future}"),
        )
        .await;

    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert!(valuations(&app, id).await.is_empty());
}

#[tokio::test]
async fn value_step_shows_the_purchase_date_only_while_the_property_is_being_set_up() {
    let app = SignedIn::new().await;
    let draft = create_draft(&app).await;
    let active = active_property(&app).await;

    let draft_html = body(app.get(&update_balances(draft)).await).await;
    let active_html = body(app.get(&update_balances(active)).await).await;

    assert!(
        draft_html.contains(r#"name="account[purchase_date]""#),
        "{draft_html}"
    );
    assert!(
        !active_html.contains(r#"name="account[purchase_date]""#),
        "{active_html}"
    );
}

#[tokio::test]
async fn value_step_asks_for_the_purchase_price_while_the_property_is_being_set_up() {
    let app = SignedIn::new().await;
    let draft = create_draft(&app).await;
    let active = active_property(&app).await;

    let draft_html = body(app.get(&update_balances(draft)).await).await;
    let active_html = body(app.get(&update_balances(active)).await).await;

    assert!(draft_html.contains("Purchase price"), "{draft_html}");
    assert!(
        !draft_html.contains("Estimated market value"),
        "{draft_html}"
    );
    assert!(
        active_html.contains("Estimated market value"),
        "{active_html}"
    );
    assert!(!active_html.contains("Purchase price"), "{active_html}");
}

#[tokio::test]
async fn value_step_defaults_the_purchase_date_to_before_a_value_the_draft_already_has() {
    let app = SignedIn::new().await;
    let id = create_draft(&app).await;
    add_reconciliation(&app, id, today(), 90_000, "EUR").await;
    let yesterday = today().pred_opt().unwrap();

    let html = body(app.get(&update_balances(id)).await).await;
    assert!(
        field_tag(&html, "account[purchase_date]").contains(&format!(r#"value="{yesterday}""#)),
        "{html}"
    );

    let response = app
        .send(
            Method::PATCH,
            &update_balances(id),
            &format!(
                "account[balance]=100000&account[currency]=EUR&account[purchase_date]={yesterday}"
            ),
        )
        .await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(
        valuations(&app, id)
            .await
            .iter()
            .find(|v| v.1 == Decimal::from(100_000))
            .unwrap()
            .0,
        yesterday
    );
}

#[tokio::test]
async fn value_step_dates_a_blank_purchase_date_before_a_value_the_draft_already_has() {
    let app = SignedIn::new().await;
    let id = create_draft(&app).await;
    let oldest = months_ago(60);
    add_reconciliation(&app, id, oldest, 90_000, "EUR").await;

    let response = app
        .send(
            Method::PATCH,
            &update_balances(id),
            "account[balance]=100000&account[currency]=EUR",
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    let purchase = valuations(&app, id)
        .await
        .into_iter()
        .find(|v| v.1 == Decimal::from(100_000))
        .unwrap();
    assert_eq!(purchase.0, oldest.pred_opt().unwrap());
}

#[tokio::test]
async fn value_step_keeps_the_default_purchase_date_within_the_accepted_range() {
    let app = SignedIn::new().await;
    let id = create_draft(&app).await;
    let earliest = months_ago(360).succ_opt().unwrap();
    add_reconciliation(&app, id, earliest, 90_000, "EUR").await;

    let html = body(app.get(&update_balances(id)).await).await;

    assert!(
        field_tag(&html, "account[purchase_date]").contains(&format!(r#"value="{earliest}""#)),
        "{html}"
    );
}

#[tokio::test]
async fn value_step_shows_the_saved_purchase_price_not_a_later_value() {
    let app = SignedIn::new().await;
    let id = create_draft(&app).await;
    add_reconciliation(&app, id, today(), 90_000, "EUR").await;
    app.send(
        Method::PATCH,
        &update_balances(id),
        &format!(
            "account[balance]=100000&account[currency]=EUR&account[purchase_date]={}",
            months_ago(12)
        ),
    )
    .await;

    let html = body(app.get(&update_balances(id)).await).await;

    assert!(
        field_tag(&html, "account[balance]").contains(r#"value="100000.00""#),
        "{html}"
    );
}

#[tokio::test]
async fn value_step_keeps_showing_the_saved_purchase_price_when_a_blank_price_is_rejected() {
    let app = SignedIn::new().await;
    let id = create_draft(&app).await;
    add_reconciliation(&app, id, today(), 90_000, "EUR").await;
    app.send(
        Method::PATCH,
        &update_balances(id),
        &format!(
            "account[balance]=100000&account[currency]=EUR&account[purchase_date]={}",
            months_ago(12)
        ),
    )
    .await;
    let future = today().succ_opt().unwrap();

    let response = app
        .send(
            Method::PATCH,
            &update_balances(id),
            &format!("account[balance]=&account[currency]=EUR&account[purchase_date]={future}"),
        )
        .await;

    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let html = body(response).await;
    assert!(
        field_tag(&html, "account[balance]").contains(r#"value="100000.00""#),
        "{html}"
    );
}

#[tokio::test]
async fn value_step_ignores_a_malformed_account_parameter() {
    let app = SignedIn::new().await;
    let id = create_draft(&app).await;

    let response = app.get(&format!("{}?account=x", update_balances(id))).await;

    assert_eq!(response.status(), StatusCode::OK);
    let html = body(response).await;
    assert!(
        field_tag(&html, "account[purchase_date]").contains(&format!(r#"value="{}""#, today())),
        "{html}"
    );
}

#[tokio::test]
async fn value_step_rejects_an_unknown_currency() {
    let app = SignedIn::new().await;
    let id = create_draft(&app).await;
    add_reconciliation(&app, id, months_ago(12), 90_000, "EUR").await;

    for purchase in [today().succ_opt().unwrap(), today()] {
        let response = app
            .send(
                Method::PATCH,
                &update_balances(id),
                &format!("account[balance]=250000&account[currency]=XXX&account[purchase_date]={purchase}"),
            )
            .await;

        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let html = body(response).await;
        assert!(
            field_tag(&html, "account[balance]").contains(r#"value="250000.00""#),
            "{html}"
        );
    }
    assert_eq!(account_row(&app, id).await.1, "EUR");
    assert!(!has_opening_anchor(&app, id).await);
}

#[tokio::test]
async fn value_step_rejects_an_unknown_currency_on_a_valid_submission() {
    let app = SignedIn::new().await;
    let id = create_draft(&app).await;

    let response = app
        .send(
            Method::PATCH,
            &update_balances(id),
            &format!(
                "account[balance]=250000&account[currency]=XXX&account[purchase_date]={}",
                months_ago(12)
            ),
        )
        .await;

    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let html = body(response).await;
    assert!(html.contains("Choose a currency from the list."), "{html}");
    assert_eq!(account_row(&app, id).await.1, "EUR");
    assert!(!has_opening_anchor(&app, id).await);
}

#[tokio::test]
async fn value_step_saves_a_blank_price_as_zero() {
    // Sure reads the blank price with String#to_d, which is 0, and saves it: only the currency and
    // the purchase date are checked on this step.
    let app = SignedIn::new().await;
    let id = create_draft(&app).await;
    add_reconciliation(&app, id, months_ago(12), 90_000, "EUR").await;

    let response = app
        .send(
            Method::PATCH,
            &update_balances(id),
            &format!(
                "account[balance]=&account[currency]=EUR&account[purchase_date]={}",
                months_ago(24)
            ),
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), format!("/properties/{id}/address"));
    assert_eq!(account_row(&app, id).await.2, Decimal::ZERO);
    assert_eq!(opening_anchor_amount(&app, id).await, Decimal::ZERO);
}

#[tokio::test]
async fn value_step_reads_a_price_with_trailing_text_by_its_leading_number() {
    // Sure's String#to_d reads "12abc" as 12, where a strict parse would refuse it.
    let app = SignedIn::new().await;
    let id = create_draft(&app).await;
    add_reconciliation(&app, id, months_ago(12), 90_000, "EUR").await;

    let response = app
        .send(
            Method::PATCH,
            &update_balances(id),
            &format!(
                "account[balance]=12abc&account[currency]=EUR&account[purchase_date]={}",
                months_ago(24)
            ),
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(account_row(&app, id).await.2, Decimal::from(12));
    assert_eq!(opening_anchor_amount(&app, id).await, Decimal::from(12));
}

#[tokio::test]
async fn value_step_keeps_the_submitted_price_when_the_purchase_date_is_rejected() {
    let app = SignedIn::new().await;
    let id = create_draft(&app).await;
    add_reconciliation(&app, id, months_ago(12), 90_000, "EUR").await;

    let refused = app
        .send(
            Method::PATCH,
            &update_balances(id),
            &format!(
                "account[balance]=250000&account[currency]=EUR&account[purchase_date]={}",
                today()
            ),
        )
        .await;
    assert_eq!(refused.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let html = body(refused).await;
    assert!(
        field_tag(&html, "account[balance]").contains(r#"value="250000.00""#),
        "{html}"
    );
    assert!(
        html.contains("Opening balance date must be before the oldest entry date"),
        "{html}"
    );

    let future = today().succ_opt().unwrap();
    let invalid = app
        .send(
            Method::PATCH,
            &update_balances(id),
            &format!(
                "account[balance]=260000&account[currency]=EUR&account[purchase_date]={future}"
            ),
        )
        .await;
    assert_eq!(invalid.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let html = body(invalid).await;
    assert!(
        field_tag(&html, "account[balance]").contains(r#"value="260000.00""#),
        "{html}"
    );
}

#[tokio::test]
async fn value_step_rejects_an_oversized_purchase_date_and_keeps_the_submitted_price() {
    let app = SignedIn::new().await;
    let id = create_draft(&app).await;
    let oversized = format!("2020-03-01{}", " ".repeat(119));

    let response = app
        .send(
            Method::PATCH,
            &update_balances(id),
            &format!(
                "account[balance]=250000&account[currency]=EUR&account[purchase_date]={oversized}"
            ),
        )
        .await;

    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let html = body(response).await;
    assert!(
        field_tag(&html, "account[balance]").contains(r#"value="250000.00""#),
        "{html}"
    );
    assert!(!has_opening_anchor(&app, id).await);
}

#[tokio::test]
async fn new_and_edit_forms_let_the_user_keep_notes_on_the_property() {
    let app = SignedIn::new().await;
    let id = active_property(&app).await;
    sqlx::query("UPDATE accounts SET notes = 'Cadastral number 12345' WHERE id = $1")
        .bind(id)
        .execute(&*app.db)
        .await
        .unwrap();

    let edit = body(app.get(&format!("/properties/{id}/edit")).await).await;
    assert!(
        edit.contains(r#"name="account[notes]""#) && edit.contains("Cadastral number 12345"),
        "{edit}"
    );

    let new = body(app.get("/properties/new").await).await;
    assert!(new.contains(r#"name="account[notes]""#), "{new}");
}
