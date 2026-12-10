//! Port of `test/controllers/recurring_transactions_controller_test.rb` (WS-23b, task P1).
//! Test names follow the Sure tests; `#[ignore]` marks the ones that depend on the AI features.

mod common;

#[path = "common/p1.rs"]
mod p1;
#[path = "common/p1b.rs"]
mod p1b;

use axum::http::{Method, StatusCode};
use chrono::{Datelike, NaiveDate, Utc};
use feat_recurring::engine::series_create;
use kernel::db::Db;
use kernel::test_support::identify;
use p1::*;
use p1b::*;
use uuid::Uuid;

const SETTINGS: &str = "/recurring_transactions";

fn toggle_path(id: uuid::Uuid) -> String {
    format!("/recurring_transactions/{id}/toggle_status")
}

#[tokio::test]
async fn identify_runs_the_pipeline_over_post() {
    let app = SignedIn::admin().await;

    let response = app.post("/recurring_transactions/identify").await;

    assert_eq!(status(&response), StatusCode::FOUND);
    assert_eq!(location(&response), SETTINGS);
}

#[tokio::test]
async fn cleanup_retires_stale_series_over_post() {
    let app = SignedIn::admin().await;

    let response = app.post("/recurring_transactions/cleanup").await;

    assert_eq!(status(&response), StatusCode::FOUND);
    assert_eq!(location(&response), SETTINGS);
}

#[tokio::test]
async fn toggle_status_pauses_and_resumes_over_post() {
    let app = SignedIn::admin().await;
    let series = fixture_series(&app.db).await;
    assert_eq!(status_of(&app.db, series.id).await, "active");

    app.post(&toggle_path(series.id)).await;
    assert_ne!(status_of(&app.db, series.id).await, "active");

    app.post(&toggle_path(series.id)).await;
    assert_eq!(status_of(&app.db, series.id).await, "active");
}

// Pause is offered from the Bills drawer and the bill's page as well as from this settings page,
// and it used to send all of them here.
#[tokio::test]
async fn toggle_status_returns_to_the_page_it_was_pressed_on() {
    let app = SignedIn::admin().await;
    let series = fixture_series(&app.db).await;

    let response = app
        .post_with(
            &toggle_path(series.id),
            &[("Host", "localhost"), ("Referer", "http://localhost/bills")],
        )
        .await;

    assert_eq!(location(&response), "/bills");
}

// These three mutate, so they must not answer GET: a plain URL would sit outside CSRF protection.
#[tokio::test]
async fn the_mutating_actions_refuse_get() {
    let app = SignedIn::admin().await;
    let series = fixture_series(&app.db).await;

    for path in [
        "/recurring_transactions/identify".to_string(),
        "/recurring_transactions/cleanup".to_string(),
        toggle_path(series.id),
    ] {
        let response = app.get(&path).await;
        assert_eq!(
            status(&response),
            StatusCode::METHOD_NOT_ALLOWED,
            "{path} must not answer GET"
        );
    }
}

#[tokio::test]
async fn dismissing_from_the_bills_page_tombstones_and_returns_there() {
    let app = SignedIn::admin().await;
    let family = dylan_family();
    let suggestion = create_series(
        &app.db,
        family,
        SeriesArgs {
            name: "PHANTOM SUB",
            account_id: Some(label("depository")),
            merchant_id: None,
            status: "suggested",
            payment_url: None,
            amount: rust_decimal::Decimal::from(12),
            bill_type: "bill",
        },
    )
    .await;

    let response = app
        .post_with(
            &format!("/recurring_transactions/{suggestion}/dismiss"),
            &[("Host", "localhost"), ("Referer", "http://localhost/bills")],
        )
        .await;

    assert_eq!(location(&response), "/bills");
    assert_eq!(status_of(&app.db, suggestion).await, "ended");
}

#[tokio::test]
async fn settings_reviews_detected_income_in_its_own_strip_not_as_a_possible_bill() {
    let app = SignedIn::admin().await;
    let family = dylan_family();
    create_series(
        &app.db,
        family,
        SeriesArgs {
            name: "CITY WATER",
            account_id: None,
            merchant_id: None,
            status: "suggested",
            payment_url: None,
            amount: rust_decimal::Decimal::from(80),
            bill_type: "bill",
        },
    )
    .await;
    create_series(
        &app.db,
        family,
        SeriesArgs {
            name: "ACME PAYROLL",
            account_id: None,
            merchant_id: None,
            status: "suggested",
            payment_url: None,
            amount: rust_decimal::Decimal::from(-2500),
            bill_type: "income",
        },
    )
    .await;

    let response = app.get(SETTINGS).await;
    assert_eq!(status(&response), StatusCode::OK);
    let html = body(response).await;
    let document = document(&html);

    let bills = scraper::Selector::parse("[data-persisted-disclosure-key-value='bills-suggested']")
        .expect("selector");
    let income =
        scraper::Selector::parse("[data-persisted-disclosure-key-value='income-suggested']")
            .expect("selector");
    let bills_text: String = document
        .select(&bills)
        .flat_map(|element| element.text())
        .collect();
    let income_text: String = document
        .select(&income)
        .flat_map(|element| element.text())
        .collect();
    assert!(bills_text.contains("CITY WATER"));
    assert!(!bills_text.contains("ACME PAYROLL"));
    assert!(income_text.contains("ACME PAYROLL"));
    assert!(html.contains(&format!(
        ">{}<",
        ui::i18n::t("recurring_transactions.suggested_income.dismiss")
    )));
}

#[tokio::test]
async fn confirming_an_income_suggestion_says_income_was_added() {
    let app = SignedIn::admin().await;
    let suggestion = create_series(
        &app.db,
        dylan_family(),
        SeriesArgs {
            name: "ACME PAYROLL",
            account_id: None,
            merchant_id: None,
            status: "suggested",
            payment_url: None,
            amount: rust_decimal::Decimal::from(-2500),
            bill_type: "income",
        },
    )
    .await;

    let response = app
        .post(&format!("/recurring_transactions/{suggestion}/confirm"))
        .await;
    assert_eq!(status(&response), StatusCode::FOUND);
    assert_eq!(status_of(&app.db, suggestion).await, "active");

    // `flash[:notice]` is shown on the next full page.
    let page = body(app.get(SETTINGS).await).await;
    assert!(page.contains(&ui::i18n::t("recurring_transactions.confirmed_income")));
}

#[tokio::test]
async fn settings_list_the_suggestions_under_the_overviews_heading_collapsible() {
    let app = SignedIn::admin().await;
    create_series(
        &app.db,
        dylan_family(),
        SeriesArgs {
            name: "Maybe A Bill",
            account_id: None,
            merchant_id: None,
            status: "suggested",
            payment_url: None,
            amount: rust_decimal::Decimal::from(25),
            bill_type: "bill",
        },
    )
    .await;

    let response = app.get(SETTINGS).await;
    assert_eq!(status(&response), StatusCode::OK);
    let html = body(response).await;

    assert_eq!(
        count(
            &html,
            "details[data-persisted-disclosure-key-value='bills-suggested']"
        ),
        1
    );
    assert!(html.contains("Maybe A Bill"));
    assert!(html.contains(&ui::i18n::t("recurring_transactions.suggested.confirm")));
}

#[tokio::test]
async fn the_pre_bills_settings_actions_stay_reachable_without_the_preview_flag() {
    let app = SignedIn::admin().await;
    app.disable_preview().await;

    let response = app.get(SETTINGS).await;
    assert_eq!(status(&response), StatusCode::OK);

    let series = fixture_series(&app.db).await;
    let response = app.post(&toggle_path(series.id)).await;
    assert_eq!(location(&response), SETTINGS);
}

fn item_path(id: uuid::Uuid) -> String {
    format!("/recurring_transactions/{id}")
}

fn modal() -> [(&'static str, &'static str); 1] {
    [("Turbo-Frame", "modal")]
}

async fn payment_url_of(db: &kernel::db::Db, id: uuid::Uuid) -> Option<String> {
    sqlx::query_scalar("SELECT payment_url FROM recurring_transactions WHERE id = $1")
        .bind(id)
        .fetch_one(db)
        .await
        .expect("series row")
}

async fn bank_reference_of(db: &kernel::db::Db, id: uuid::Uuid) -> Option<String> {
    sqlx::query_scalar(
        "SELECT matcher_hints->>'bank_reference' FROM recurring_transactions WHERE id = $1",
    )
    .bind(id)
    .fetch_one(db)
    .await
    .expect("series row")
}

async fn reference_only_of(db: &kernel::db::Db, id: uuid::Uuid) -> bool {
    sqlx::query_scalar("SELECT COALESCE((matcher_hints->>'reference_only')::boolean, false) FROM recurring_transactions WHERE id = $1")
        .bind(id)
        .fetch_one(db)
        .await
        .expect("series row")
}

#[tokio::test]
async fn update_saves_a_payment_link() {
    let app = SignedIn::admin().await;
    let series = fixture_series(&app.db).await;

    let response = app
        .send(
            Method::PATCH,
            &item_path(series.id),
            &form(&[("recurring_transaction[payment_url]", "pay.example.com/bill")]),
        )
        .await;

    assert_eq!(status(&response), StatusCode::FOUND);
    assert_eq!(location(&response), SETTINGS);
    assert_eq!(
        payment_url_of(&app.db, series.id).await.as_deref(),
        Some("https://pay.example.com/bill")
    );
}

#[tokio::test]
async fn update_saves_and_clears_a_bank_reference() {
    let app = SignedIn::admin().await;
    let series = fixture_series(&app.db).await;

    app.send(
        Method::PATCH,
        &item_path(series.id),
        &form(&[("recurring_transaction[bank_reference]", "VN 4711")]),
    )
    .await;
    assert_eq!(
        bank_reference_of(&app.db, series.id).await.as_deref(),
        Some("VN 4711")
    );

    app.send(
        Method::PATCH,
        &item_path(series.id),
        &form(&[("recurring_transaction[bank_reference]", "")]),
    )
    .await;
    assert_eq!(bank_reference_of(&app.db, series.id).await, None);
}

#[tokio::test]
async fn update_toggles_match_by_reference_only() {
    let app = SignedIn::admin().await;
    let series = fixture_series(&app.db).await;

    app.send(
        Method::PATCH,
        &item_path(series.id),
        &form(&[
            ("recurring_transaction[bank_reference]", "VN 4711"),
            ("recurring_transaction[reference_only]", "1"),
        ]),
    )
    .await;
    assert!(reference_only_of(&app.db, series.id).await);

    app.send(
        Method::PATCH,
        &item_path(series.id),
        &form(&[
            ("recurring_transaction[bank_reference]", "VN 4711"),
            ("recurring_transaction[reference_only]", "0"),
        ]),
    )
    .await;
    assert!(!reference_only_of(&app.db, series.id).await);
}

#[tokio::test]
async fn edit_offers_the_bank_reference_field() {
    let app = SignedIn::admin().await;
    let series = fixture_series(&app.db).await;

    let response = app
        .get_with(
            &format!("/recurring_transactions/{}/edit", series.id),
            &modal(),
        )
        .await;
    let html = body(response).await;

    assert!(html.contains("recurring_transaction[bank_reference]"));
    assert!(html.contains("recurring_transaction[reference_only]"));
}

#[tokio::test]
async fn new_renders_the_create_dialog_in_a_single_modal_frame() {
    let app = SignedIn::admin().await;

    let response = app.get_with("/recurring_transactions/new", &modal()).await;

    assert_eq!(status(&response), StatusCode::OK);
    let html = body(response).await;
    assert_eq!(count(&html, r#"turbo-frame[id="modal"]"#), 1);
}

#[tokio::test]
async fn add_income_opens_an_income_dialog_not_a_bill_dialog() {
    let app = SignedIn::admin().await;

    let response = app
        .get_with("/recurring_transactions/new?income=1", &modal())
        .await;

    assert_eq!(status(&response), StatusCode::OK);
    let html = body(response).await;
    assert!(html.contains(&kernel::i18n::t("recurring_transactions.new.income_title")));
    assert!(html.contains(&kernel::i18n::t(
        "recurring_transactions.form.income_name_label"
    )));
    assert!(html.contains(&kernel::i18n::t(
        "recurring_transactions.form.submit_income"
    )));
    // Nothing bill-shaped survives in income mode.
    assert!(!html.contains(&kernel::i18n::t("recurring_transactions.form.autopay_hint")));
    assert!(!html.contains(&kernel::i18n::t(
        "recurring_transactions.form.payment_url_label"
    )));
    assert!(!html.contains(&kernel::i18n::t("recurring_transactions.form.submit")));
}

#[tokio::test]
async fn fresh_bill_dialog_offers_detected_recurring_charges_as_starting_points() {
    let app = SignedIn::admin().await;
    let account = label("depository");
    for days in [30, 60] {
        create_entry(
            &app.db,
            account,
            "City Water",
            rust_decimal::Decimal::new(4500, 2),
            days,
            None,
        )
        .await;
    }

    let response = app.get_with("/recurring_transactions/new", &modal()).await;

    assert_eq!(status(&response), StatusCode::OK);
    let html = body(response).await;
    assert!(html.contains(&kernel::i18n::t(
        "recurring_transactions.new.start_from_title"
    )));
    assert!(html.contains("City Water"));
}

#[tokio::test]
#[ignore = "needs the accessible_by check, which the single-user port drops"]
async fn the_candidate_strip_never_offers_a_pattern_on_an_account_the_member_cannot_reach() {}

#[tokio::test]
async fn income_dialog_offers_only_detected_deposits() {
    let app = SignedIn::admin().await;
    let account = label("depository");
    for days in [30, 60] {
        create_entry(
            &app.db,
            account,
            "ACME PAYROLL",
            rust_decimal::Decimal::new(-184000, 2),
            days,
            None,
        )
        .await;
        create_entry(
            &app.db,
            account,
            "City Water",
            rust_decimal::Decimal::new(4500, 2),
            days,
            None,
        )
        .await;
    }

    let response = app
        .get_with("/recurring_transactions/new?income=1", &modal())
        .await;

    assert_eq!(status(&response), StatusCode::OK);
    let html = body(response).await;
    assert!(html.contains(&kernel::i18n::t(
        "recurring_transactions.new.start_from_income_title"
    )));
    assert!(html.contains("ACME PAYROLL"));
    assert!(!html.contains("City Water"));
}

#[tokio::test]
async fn prefilled_dialog_hides_the_picker() {
    let app = SignedIn::admin().await;
    let account = label("depository");
    let mut last = None;
    for days in [30, 60] {
        last = Some(
            create_entry(
                &app.db,
                account,
                "City Water",
                rust_decimal::Decimal::new(4500, 2),
                days,
                None,
            )
            .await,
        );
    }

    let response = app
        .get_with(
            &format!(
                "/recurring_transactions/new?entry_id={}",
                last.expect("entry")
            ),
            &modal(),
        )
        .await;

    assert_eq!(status(&response), StatusCode::OK);
    let html = body(response).await;
    assert!(!html.contains(&kernel::i18n::t(
        "recurring_transactions.new.start_from_title"
    )));
}

#[tokio::test]
async fn new_prefills_from_a_transaction() {
    let app = SignedIn::admin().await;
    let entry = create_entry(
        &app.db,
        label("depository"),
        "PG&E WEB PAYMENT",
        rust_decimal::Decimal::new(18437, 2),
        20,
        None,
    )
    .await;

    let response = app
        .get_with(
            &format!("/recurring_transactions/new?entry_id={entry}"),
            &modal(),
        )
        .await;

    assert_eq!(status(&response), StatusCode::OK);
    let html = body(response).await;
    assert!(html.contains("PG&amp;E WEB PAYMENT"));
    assert!(html.contains("184.37"));
}

#[tokio::test]
async fn new_prefills_the_category_of_the_transaction_it_starts_from() {
    let app = SignedIn::admin().await;
    let food = label("food_and_drink");
    let entry = create_entry(
        &app.db,
        label("depository"),
        "PET COVER",
        rust_decimal::Decimal::new(5473, 2),
        20,
        Some(food),
    )
    .await;

    let response = app
        .get_with(
            &format!("/recurring_transactions/new?entry_id={entry}"),
            &modal(),
        )
        .await;

    let html = body(response).await;
    assert_eq!(
        count(
            &html,
            &format!(r#"input[name="recurring_transaction[category_id]"][value="{food}"]"#)
        ),
        1
    );
}

// CategoriesController refuses to create a category while they are locked, so neither bill form
// may offer inline creation then. The flag is read by the category-select controller from this
// data attribute.
#[tokio::test]
async fn the_add_and_edit_category_selects_follow_the_familys_category_lock() {
    let app = SignedIn::admin().await;
    let series = fixture_series(&app.db).await;
    let entry = create_entry(
        &app.db,
        label("depository"),
        "PET COVER",
        rust_decimal::Decimal::new(5473, 2),
        20,
        Some(label("food_and_drink")),
    )
    .await;
    let selector = r#"[data-category-select-locked-value="true"]"#;

    for locked in [false, true] {
        set_categories_locked(&app.db, dylan_family(), locked).await;
        let expected = if locked { 1 } else { 0 };

        let new_html = body(
            app.get_with(
                &format!("/recurring_transactions/new?entry_id={entry}"),
                &modal(),
            )
            .await,
        )
        .await;
        assert_eq!(
            count(&new_html, selector),
            expected,
            "add dialog, locked={locked}"
        );

        let edit_html = body(
            app.get_with(
                &format!("/recurring_transactions/{}/edit", series.id),
                &modal(),
            )
            .await,
        )
        .await;
        assert_eq!(
            count(&edit_html, selector),
            expected,
            "edit dialog, locked={locked}"
        );
    }
}

#[tokio::test]
async fn new_offers_no_category_for_a_paycheck() {
    let app = SignedIn::admin().await;
    let entry = create_entry(
        &app.db,
        label("depository"),
        "ACME PAYROLL",
        rust_decimal::Decimal::new(-184000, 2),
        10,
        Some(label("income")),
    )
    .await;

    let response = app
        .get_with(
            &format!("/recurring_transactions/new?entry_id={entry}"),
            &modal(),
        )
        .await;

    let html = body(response).await;
    assert_eq!(
        count(&html, r#"[name="recurring_transaction[category_id]"]"#),
        0
    );
}

async fn load_series(db: &kernel::db::Db, id: uuid::Uuid) -> kernel::models::RecurringTransaction {
    series_create::load(db, id)
        .await
        .expect("query")
        .expect("series exists")
}

async fn count_series(db: &kernel::db::Db) -> i64 {
    row_count(db, "recurring_transactions").await
}

fn due_in(days: i64) -> NaiveDate {
    kernel::period::today_in("UTC") + chrono::Duration::days(days)
}

#[tokio::test]
async fn create_declares_a_manual_bill_and_materializes_its_occurrences() {
    let app = SignedIn::admin().await;
    let due = due_in(16);
    let before = count_series(&app.db).await;

    let response = app
        .send(
            Method::POST,
            "/recurring_transactions",
            &form(&[
                ("recurring_transaction[name]", "Watson Property"),
                ("recurring_transaction[amount]", "2150"),
                (
                    "recurring_transaction[account_id]",
                    label("depository").to_string().as_str(),
                ),
                (
                    "recurring_transaction[first_due_on]",
                    due.to_string().as_str(),
                ),
                ("recurring_transaction[frequency_preset]", "monthly"),
            ]),
        )
        .await;

    assert_eq!(status(&response), StatusCode::FOUND);
    assert_eq!(count_series(&app.db).await, before + 1);
    let bill = load_series(
        &app.db,
        series_named(&app.db, dylan_family(), "Watson Property").await,
    )
    .await;
    assert!(bill.manual);
    assert_eq!(bill.status, kernel::models::RecurringStatus::Active);
    assert_eq!(bill.amount, rust_decimal::Decimal::from(2150));
    assert_eq!(bill.expected_day_of_month, due.day() as i32);
    assert_eq!(bill.anchor_date, Some(due));
    assert!(occurrence_dates(&app.db, bill.id).await.contains(&due));
}

#[tokio::test]
async fn create_keeps_the_category_chosen_on_the_add_form() {
    let app = SignedIn::admin().await;
    let food = label("food_and_drink");

    let response = app
        .send(
            Method::POST,
            "/recurring_transactions",
            &form(&[
                ("recurring_transaction[name]", "Pet Cover"),
                ("recurring_transaction[amount]", "54.73"),
                (
                    "recurring_transaction[account_id]",
                    label("depository").to_string().as_str(),
                ),
                (
                    "recurring_transaction[first_due_on]",
                    due_in(5).to_string().as_str(),
                ),
                ("recurring_transaction[frequency_preset]", "monthly"),
                (
                    "recurring_transaction[category_id]",
                    food.to_string().as_str(),
                ),
            ]),
        )
        .await;

    assert_eq!(location(&response), "/bills");
    let bill = load_series(
        &app.db,
        series_named(&app.db, dylan_family(), "Pet Cover").await,
    )
    .await;
    assert_eq!(bill.category_id, Some(food));
}

#[tokio::test]
async fn create_leaves_a_declared_paycheck_uncategorised() {
    let app = SignedIn::admin().await;

    app.send(
        Method::POST,
        "/recurring_transactions",
        &form(&[
            ("recurring_transaction[name]", "Acme Payroll"),
            ("recurring_transaction[amount]", "1840"),
            (
                "recurring_transaction[account_id]",
                label("depository").to_string().as_str(),
            ),
            ("recurring_transaction[is_income]", "1"),
            (
                "recurring_transaction[first_due_on]",
                due_in(5).to_string().as_str(),
            ),
            ("recurring_transaction[frequency_preset]", "monthly"),
            (
                "recurring_transaction[category_id]",
                label("income").to_string().as_str(),
            ),
        ]),
    )
    .await;

    let bill = load_series(
        &app.db,
        series_named(&app.db, dylan_family(), "Acme Payroll").await,
    )
    .await;
    assert_eq!(bill.bill_type, kernel::models::BillType::Income);
    assert_eq!(bill.category_id, None);
}

#[tokio::test]
async fn create_rejects_another_familys_category() {
    let app = SignedIn::admin().await;
    let foreign = insert_category(&app.db, label("empty"), "Foreign Category").await;
    let before = count_series(&app.db).await;

    let response = app
        .send(
            Method::POST,
            "/recurring_transactions",
            &form(&[
                ("recurring_transaction[name]", "Pet Cover"),
                ("recurring_transaction[amount]", "54.73"),
                (
                    "recurring_transaction[account_id]",
                    label("depository").to_string().as_str(),
                ),
                (
                    "recurring_transaction[first_due_on]",
                    due_in(5).to_string().as_str(),
                ),
                ("recurring_transaction[frequency_preset]", "monthly"),
                (
                    "recurring_transaction[category_id]",
                    foreign.to_string().as_str(),
                ),
            ]),
        )
        .await;

    assert_eq!(status(&response), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(count_series(&app.db).await, before);
}

// The uuid column casts a malformed id to nil, which the ownership validation then skips, so
// without its own check the bill saved uncategorised.
#[tokio::test]
async fn create_rejects_a_category_id_that_is_not_an_id() {
    let app = SignedIn::admin().await;
    let before = count_series(&app.db).await;

    let response = app
        .send(
            Method::POST,
            "/recurring_transactions",
            &form(&[
                ("recurring_transaction[name]", "Pet Cover"),
                ("recurring_transaction[amount]", "54.73"),
                (
                    "recurring_transaction[account_id]",
                    label("depository").to_string().as_str(),
                ),
                (
                    "recurring_transaction[first_due_on]",
                    due_in(5).to_string().as_str(),
                ),
                ("recurring_transaction[frequency_preset]", "monthly"),
                ("recurring_transaction[category_id]", "not-a-category"),
            ]),
        )
        .await;

    assert_eq!(status(&response), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(count_series(&app.db).await, before);
    assert!(body(response).await.contains(&kernel::i18n::t(
        "recurring_transactions.create.category_invalid"
    )));
}

// A paycheck never takes a category, so whatever was posted for one is ignored rather than refused.
#[tokio::test]
async fn create_ignores_a_malformed_category_id_on_a_declared_paycheck() {
    let app = SignedIn::admin().await;
    let before = count_series(&app.db).await;

    app.send(
        Method::POST,
        "/recurring_transactions",
        &form(&[
            ("recurring_transaction[name]", "Acme Payroll"),
            ("recurring_transaction[amount]", "1840"),
            (
                "recurring_transaction[account_id]",
                label("depository").to_string().as_str(),
            ),
            ("recurring_transaction[is_income]", "1"),
            (
                "recurring_transaction[first_due_on]",
                due_in(5).to_string().as_str(),
            ),
            ("recurring_transaction[frequency_preset]", "monthly"),
            ("recurring_transaction[category_id]", "not-a-category"),
        ]),
    )
    .await;

    assert_eq!(count_series(&app.db).await, before + 1);
    let bill = load_series(
        &app.db,
        series_named(&app.db, dylan_family(), "Acme Payroll").await,
    )
    .await;
    assert_eq!(bill.category_id, None);
}

#[tokio::test]
async fn create_with_a_non_monthly_preset_writes_explicit_rules() {
    let app = SignedIn::admin().await;
    let due = due_in(4);

    app.send(
        Method::POST,
        "/recurring_transactions",
        &form(&[
            ("recurring_transaction[name]", "Cleaning service"),
            ("recurring_transaction[amount]", "80"),
            (
                "recurring_transaction[account_id]",
                label("depository").to_string().as_str(),
            ),
            (
                "recurring_transaction[first_due_on]",
                due.to_string().as_str(),
            ),
            ("recurring_transaction[frequency_preset]", "biweekly"),
        ]),
    )
    .await;

    let bill = load_series(
        &app.db,
        series_named(&app.db, dylan_family(), "Cleaning service").await,
    )
    .await;
    let rules = rules_of(&app.db, bill.id).await;
    assert_eq!(rules.len(), 1);
    assert_eq!(
        (rules[0].0.as_str(), rules[0].1, rules[0].2),
        (
            "weekly",
            2,
            Some(due.weekday().num_days_from_sunday() as i32)
        )
    );
    assert_eq!(bill.anchor_date, Some(due));
}

#[tokio::test]
async fn create_with_a_custom_interval_takes_its_day_from_the_due_date() {
    let app = SignedIn::admin().await;
    let due = due_in(4);

    app.send(
        Method::POST,
        "/recurring_transactions",
        &form(&[
            ("recurring_transaction[name]", "Haircut"),
            ("recurring_transaction[amount]", "16"),
            (
                "recurring_transaction[account_id]",
                label("depository").to_string().as_str(),
            ),
            (
                "recurring_transaction[first_due_on]",
                due.to_string().as_str(),
            ),
            ("recurring_transaction[frequency_preset]", "interval"),
            ("recurring_transaction[frequency_interval]", "3"),
            ("recurring_transaction[frequency_interval_unit]", "weekly"),
        ]),
    )
    .await;

    let bill = load_series(
        &app.db,
        series_named(&app.db, dylan_family(), "Haircut").await,
    )
    .await;
    let rules = rules_of(&app.db, bill.id).await;
    assert_eq!(rules.len(), 1);
    assert_eq!(
        (rules[0].0.as_str(), rules[0].1, rules[0].2),
        (
            "weekly",
            3,
            Some(due.weekday().num_days_from_sunday() as i32)
        )
    );
    assert_eq!(bill.anchor_date, Some(due));
}

#[tokio::test]
async fn create_without_a_due_date_re_renders_with_an_error() {
    let app = SignedIn::admin().await;
    let before = count_series(&app.db).await;

    let response = app
        .send(
            Method::POST,
            "/recurring_transactions",
            &form(&[
                ("recurring_transaction[name]", "No date"),
                ("recurring_transaction[amount]", "10"),
                ("recurring_transaction[frequency_preset]", "monthly"),
                ("recurring_transaction[first_due_on]", ""),
            ]),
        )
        .await;

    assert_eq!(status(&response), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(count_series(&app.db).await, before);
}

// --- Helpers for the ported tests below ------------------------------------------------------

/// `form(&[...])` where a value is computed: each value is turned into a string first.
macro_rules! kv {
    ($($key:expr => $value:expr),* $(,)?) => {
        form(&[$(($key, ($value).to_string().as_str())),*])
    };
}

/// Today in the fixture time zone, as `Date.current`.
fn today() -> NaiveDate {
    kernel::period::today_in("UTC")
}

/// The first day of the month `offset` months from `date`'s month (`beginning_of_month` plus months).
fn month_start(offset: i32) -> NaiveDate {
    let first = today().with_day(1).expect("the first exists");
    if offset >= 0 {
        first + chrono::Months::new(offset as u32)
    } else {
        first - chrono::Months::new(offset.unsigned_abs())
    }
}

/// `POST /recurring_transactions` for a declared bill, returning the series it made.
async fn create_declared_bill(
    app: &SignedIn,
    name: &str,
    amount: i64,
    preset: &str,
    due: NaiveDate,
) -> Uuid {
    app.send(
        Method::POST,
        "/recurring_transactions",
        &kv! {
            "recurring_transaction[name]" => name,
            "recurring_transaction[amount]" => amount,
            "recurring_transaction[account_id]" => label("depository"),
            "recurring_transaction[first_due_on]" => due,
            "recurring_transaction[frequency_preset]" => preset,
        },
    )
    .await;
    series_named(&app.db, dylan_family(), name).await
}

/// Runs the family's detection pipeline (`RecurringTransaction::Identifier.new(family).identify_recurring_patterns`).
async fn identify_now(db: &Db, family_id: Uuid) {
    let clock = feat_recurring::engine::occurrence_generator::Clock {
        today: today(),
        now: Utc::now().naive_utc(),
    };
    feat_recurring::engine::identifier::Identifier::new(db, family_id, clock)
        .identify_recurring_patterns()
        .await
        .expect("detection runs");
}

async fn is_manual(db: &Db, id: Uuid) -> bool {
    sqlx::query_scalar("SELECT manual FROM recurring_transactions WHERE id = $1")
        .bind(id)
        .fetch_one(db)
        .await
        .expect("series row")
}

/// The family's series with this name, as (id, status, dedup scope), smallest amount first.
async fn series_rows_named(db: &Db, family_id: Uuid, name: &str) -> Vec<(Uuid, String, String)> {
    sqlx::query_as(
        "SELECT id, status, dedup_scope FROM recurring_transactions \
         WHERE family_id = $1 AND name = $2 ORDER BY amount",
    )
    .bind(family_id)
    .bind(name)
    .fetch_all(db)
    .await
    .expect("series rows")
}

async fn series_count(db: &Db, family_id: Uuid) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM recurring_transactions WHERE family_id = $1")
        .bind(family_id)
        .fetch_one(db)
        .await
        .expect("count")
}

async fn amount_of(db: &Db, id: Uuid) -> rust_decimal::Decimal {
    sqlx::query_scalar("SELECT amount FROM recurring_transactions WHERE id = $1")
        .bind(id)
        .fetch_one(db)
        .await
        .expect("series row")
}

async fn currency_of(db: &Db, id: Uuid) -> String {
    sqlx::query_scalar("SELECT currency FROM recurring_transactions WHERE id = $1")
        .bind(id)
        .fetch_one(db)
        .await
        .expect("series row")
}

async fn name_of(db: &Db, id: Uuid) -> Option<String> {
    sqlx::query_scalar("SELECT name FROM recurring_transactions WHERE id = $1")
        .bind(id)
        .fetch_one(db)
        .await
        .expect("series row")
}

/// What the page shows for the series: its name, or its merchant's when it has none.
async fn display_name_of(db: &Db, id: Uuid) -> String {
    sqlx::query_scalar(
        "SELECT COALESCE(NULLIF(rt.name, ''), m.name, '') FROM recurring_transactions rt \
         LEFT JOIN merchants m ON m.id = rt.merchant_id WHERE rt.id = $1",
    )
    .bind(id)
    .fetch_one(db)
    .await
    .expect("series row")
}

async fn set_name(db: &Db, id: Uuid, name: Option<&str>) {
    sqlx::query("UPDATE recurring_transactions SET name = $2 WHERE id = $1")
        .bind(id)
        .bind(name)
        .execute(db)
        .await
        .expect("name set");
}

/// (previous, new, source) of each recorded price change, oldest first.
async fn price_changes_of(
    db: &Db,
    id: Uuid,
) -> Vec<(rust_decimal::Decimal, rust_decimal::Decimal, String)> {
    sqlx::query_as(
        "SELECT previous_amount, new_amount, source FROM recurring_price_changes \
         WHERE recurring_transaction_id = $1 ORDER BY effective_on, created_at",
    )
    .bind(id)
    .fetch_all(db)
    .await
    .expect("price changes")
}

/// The text of `attr` on every element matching `selector`, in document order.
fn attribute_values(html: &str, selector: &str, attr: &str) -> Vec<String> {
    let document = document(html);
    let selector = scraper::Selector::parse(selector).expect("valid selector");
    document
        .select(&selector)
        .filter_map(|element| element.value().attr(attr).map(str::to_string))
        .collect()
}

async fn anchor_of(db: &Db, id: Uuid) -> Option<NaiveDate> {
    sqlx::query_scalar("SELECT anchor_date FROM recurring_transactions WHERE id = $1")
        .bind(id)
        .fetch_one(db)
        .await
        .expect("series row")
}

async fn next_expected_of(db: &Db, id: Uuid) -> NaiveDate {
    sqlx::query_scalar("SELECT next_expected_date FROM recurring_transactions WHERE id = $1")
        .bind(id)
        .fetch_one(db)
        .await
        .expect("series row")
}

async fn set_anchor(db: &Db, id: Uuid, date: NaiveDate) {
    sqlx::query("UPDATE recurring_transactions SET anchor_date = $2 WHERE id = $1")
        .bind(id)
        .bind(date)
        .execute(db)
        .await
        .expect("anchor set");
}

/// `Allocator#mark_paid!` on one occurrence: the family's allocator settles what is left of it.
async fn mark_paid(db: &Db, occurrence_id: Uuid) {
    let family_id: Uuid =
        sqlx::query_scalar("SELECT family_id FROM recurring_occurrences WHERE id = $1")
            .bind(occurrence_id)
            .fetch_one(db)
            .await
            .expect("occurrence row");
    let clock = feat_recurring::engine::occurrence_generator::Clock {
        today: today(),
        now: Utc::now().naive_utc(),
    };
    feat_recurring::engine::allocator::Allocator::new(family_id, occurrence_id, clock)
        .mark_paid(db, None)
        .await
        .expect("marked paid");
}

async fn bill_type_of(db: &Db, id: Uuid) -> String {
    sqlx::query_scalar("SELECT bill_type FROM recurring_transactions WHERE id = $1")
        .bind(id)
        .fetch_one(db)
        .await
        .expect("series row")
}

async fn end_mode_of(db: &Db, id: Uuid) -> String {
    sqlx::query_scalar("SELECT end_mode FROM recurring_transactions WHERE id = $1")
        .bind(id)
        .fetch_one(db)
        .await
        .expect("series row")
}

/// (paid, total) occurrences of a series: the installment progress.
async fn installment_progress(db: &Db, id: Uuid) -> (i64, i64) {
    sqlx::query_as(
        "SELECT COUNT(*) FILTER (WHERE status = 'paid'), COUNT(*) FROM recurring_occurrences \
         WHERE recurring_transaction_id = $1",
    )
    .bind(id)
    .fetch_one(db)
    .await
    .expect("progress")
}

async fn rule_ids(db: &Db, id: Uuid) -> Vec<Uuid> {
    sqlx::query_scalar(
        "SELECT id FROM recurrence_rules WHERE recurring_transaction_id = $1 ORDER BY id",
    )
    .bind(id)
    .fetch_all(db)
    .await
    .expect("rule ids")
}

async fn insert_rule(db: &Db, id: Uuid, frequency: &str, interval: i32, day_of_month: Option<i32>) {
    let now = Utc::now().naive_utc();
    sqlx::query(
        "INSERT INTO recurrence_rules (recurring_transaction_id, frequency, \"interval\", day_of_month, position, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, 0, $5, $5)",
    )
    .bind(id)
    .bind(frequency)
    .bind(interval)
    .bind(day_of_month)
    .bind(now)
    .execute(db)
    .await
    .expect("rule inserted");
}

async fn schedule_pinned(db: &Db, id: Uuid) -> bool {
    sqlx::query_scalar(
        "SELECT matcher_hints ? 'schedule_pinned_at' FROM recurring_transactions WHERE id = $1",
    )
    .bind(id)
    .fetch_one(db)
    .await
    .expect("series row")
}

async fn notes_of(db: &Db, id: Uuid) -> Option<String> {
    sqlx::query_scalar("SELECT notes FROM recurring_transactions WHERE id = $1")
        .bind(id)
        .fetch_one(db)
        .await
        .expect("series row")
}

async fn autopay_of(db: &Db, id: Uuid) -> bool {
    sqlx::query_scalar("SELECT autopay FROM recurring_transactions WHERE id = $1")
        .bind(id)
        .fetch_one(db)
        .await
        .expect("series row")
}

async fn set_autopay(db: &Db, id: Uuid, on: bool) {
    sqlx::query("UPDATE recurring_transactions SET autopay = $2 WHERE id = $1")
        .bind(id)
        .bind(on)
        .execute(db)
        .await
        .expect("autopay set");
}

async fn set_payment_url(db: &Db, id: Uuid, url: &str) {
    sqlx::query("UPDATE recurring_transactions SET payment_url = $2 WHERE id = $1")
        .bind(id)
        .bind(url)
        .execute(db)
        .await
        .expect("payment url set");
}

async fn merchant_of(db: &Db, id: Uuid) -> Uuid {
    sqlx::query_scalar("SELECT merchant_id FROM recurring_transactions WHERE id = $1")
        .bind(id)
        .fetch_one(db)
        .await
        .expect("series row")
}

async fn account_of(db: &Db, id: Uuid) -> Option<Uuid> {
    sqlx::query_scalar("SELECT account_id FROM recurring_transactions WHERE id = $1")
        .bind(id)
        .fetch_one(db)
        .await
        .expect("series row")
}

/// A depository account of `family_id`, as `families(...).accounts.create!` makes one.
async fn insert_account(db: &Db, family_id: Uuid, name: &str) -> Uuid {
    let now = Utc::now().naive_utc();
    sqlx::query_scalar(
        "INSERT INTO accounts (family_id, name, balance, currency, accountable_type, created_at, updated_at) \
         VALUES ($1, $2, 0, 'USD', 'Depository', $3, $3) RETURNING id",
    )
    .bind(family_id)
    .bind(name)
    .bind(now)
    .fetch_one(db)
    .await
    .expect("account inserted")
}

/// Makes a series an income of `amount` (stored negative).
async fn set_income(db: &Db, id: Uuid, amount: rust_decimal::Decimal) {
    sqlx::query(
        "UPDATE recurring_transactions SET bill_type = 'income', amount = $2 WHERE id = $1",
    )
    .bind(id)
    .bind(amount)
    .execute(db)
    .await
    .expect("income set");
}

async fn set_status(db: &Db, id: Uuid, status: &str) {
    sqlx::query("UPDATE recurring_transactions SET status = $2 WHERE id = $1")
        .bind(id)
        .bind(status)
        .execute(db)
        .await
        .expect("status set");
}

async fn occurrence_count(db: &Db, series_id: Uuid) -> i64 {
    sqlx::query_scalar(
        "SELECT COUNT(*) FROM recurring_occurrences WHERE recurring_transaction_id = $1",
    )
    .bind(series_id)
    .fetch_one(db)
    .await
    .expect("count")
}

async fn paid_occurrences_on(db: &Db, series_id: Uuid, due: NaiveDate) -> i64 {
    sqlx::query_scalar(
        "SELECT COUNT(*) FROM recurring_occurrences \
         WHERE recurring_transaction_id = $1 AND due_on = $2 AND status = 'paid'",
    )
    .bind(series_id)
    .bind(due)
    .fetch_one(db)
    .await
    .expect("count")
}

async fn allocation_confirmed_for(db: &Db, entry_id: Uuid) -> bool {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM recurring_allocations WHERE entry_id = $1 AND state = 'confirmed')",
    )
    .bind(entry_id)
    .fetch_one(db)
    .await
    .expect("exists")
}

/// An open occurrence due on `due`, as `recurring_occurrences.create!` makes one.
async fn insert_occurrence(db: &Db, family_id: Uuid, series_id: Uuid, due: NaiveDate) -> Uuid {
    let now = Utc::now().naive_utc();
    sqlx::query_scalar(
        "INSERT INTO recurring_occurrences \
         (family_id, recurring_transaction_id, original_due_on, due_on, currency, status, created_at, updated_at) \
         VALUES ($1, $2, $3, $3, 'USD', 'scheduled', $4, $4) RETURNING id",
    )
    .bind(family_id)
    .bind(series_id)
    .bind(due)
    .bind(now)
    .fetch_one(db)
    .await
    .expect("occurrence inserted")
}

async fn occurrence_states(db: &Db, series_id: Uuid) -> Vec<(NaiveDate, String)> {
    sqlx::query_as(
        "SELECT due_on, status FROM recurring_occurrences WHERE recurring_transaction_id = $1 ORDER BY due_on",
    )
    .bind(series_id)
    .fetch_all(db)
    .await
    .expect("occurrence states")
}

/// A detected bill with a payment two cycles back: before the current cycle, so only a history pass can link it.
/// Returns the payment's date, the suggestion and the payment's entry.
async fn suggested_bill_with_past_payment(db: &Db, family_id: Uuid) -> (NaiveDate, Uuid, Uuid) {
    let paid_on = month_start(-2) + chrono::Duration::days(8);
    let suggestion = insert_series(
        db,
        SeriesInsert {
            account: Some(label("depository")),
            amount: rust_decimal::Decimal::from(80),
            expected_day: 9,
            last_occurrence: paid_on,
            next_expected: paid_on + chrono::Months::new(2),
            status: "suggested",
            manual: false,
            ..SeriesInsert::bill(family_id, "CITY WATER")
        },
    )
    .await;
    let entry = insert_entry(
        db,
        EntrySpec {
            date: paid_on,
            ..EntrySpec::today(
                label("depository"),
                "CITY WATER",
                rust_decimal::Decimal::from(80),
            )
        },
    )
    .await;
    (paid_on, suggestion, entry)
}

/// A transaction on `account` the picker can list. `amount` is in the entry's sign: outflows positive.
#[allow(clippy::too_many_arguments)]
async fn picker_entry(
    db: &Db,
    account: Uuid,
    name: &str,
    amount: impl ToString,
    merchant: Option<Uuid>,
    notes: Option<&str>,
    kind: &str,
    excluded: bool,
) -> Uuid {
    insert_entry(
        db,
        EntrySpec {
            merchant,
            notes,
            kind,
            excluded,
            ..EntrySpec::today(
                account,
                name,
                amount.to_string().parse().expect("an amount"),
            )
        },
    )
    .await
}

/// A transaction covered by a merchant-keyed bill with status `status` (the Betashares fixture).
/// Returns the entry and the bill.
async fn covered_entry_and_detected_bill(db: &Db, status: &str, account: Uuid) -> (Uuid, Uuid) {
    let family = dylan_family();
    let covering = merchant(db, family, "Betashares").await;
    let entry = insert_entry(
        db,
        EntrySpec {
            merchant: Some(covering),
            ..EntrySpec::today(
                account,
                "BETASHARES DIRECT DEBIT",
                rust_decimal::Decimal::from(100),
            )
        },
    )
    .await;
    let detected = insert_series(
        db,
        SeriesInsert {
            account: Some(account),
            merchant: Some(covering),
            name: None,
            amount: rust_decimal::Decimal::from(100),
            expected_day: today().day() as i32,
            last_occurrence: today() - chrono::Months::new(1),
            next_expected: today(),
            status,
            manual: false,
            occurrence_count: 2,
            ..SeriesInsert::bill(family, "")
        },
    )
    .await;
    (entry, detected)
}

/// The dialog's create fields for the covered entry: the merchant's name, never its id.
fn covered_create_form(entry: Uuid) -> String {
    kv! {
        "entry_id" => entry,
        "recurring_transaction[name]" => "Betashares",
        "recurring_transaction[amount]" => "100",
        "recurring_transaction[account_id]" => label("depository"),
        "recurring_transaction[first_due_on]" => (today() + chrono::Duration::days(31)),
        "recurring_transaction[frequency_preset]" => "monthly",
    }
}

/// `covered_create_form` without its due date, which the create refuses.
fn covered_create_form_missing_due(entry: Uuid) -> String {
    kv! {
        "entry_id" => entry,
        "recurring_transaction[name]" => "Betashares",
        "recurring_transaction[amount]" => "100",
        "recurring_transaction[account_id]" => label("depository"),
        "recurring_transaction[first_due_on]" => "",
        "recurring_transaction[frequency_preset]" => "monthly",
    }
}

/// Makes every allocation insert fail, so the history pass raises while the status change has committed.
async fn fail_allocation_inserts(db: &Db) {
    sqlx::raw_sql(
        "CREATE OR REPLACE FUNCTION rsure_test_fail_allocation() RETURNS trigger LANGUAGE plpgsql AS \
         $$ BEGIN RAISE EXCEPTION 'injected allocation failure'; END $$; \
         DROP TRIGGER IF EXISTS rsure_test_fail_allocation_insert ON recurring_allocations; \
         CREATE TRIGGER rsure_test_fail_allocation_insert BEFORE INSERT ON recurring_allocations \
           FOR EACH ROW EXECUTE FUNCTION rsure_test_fail_allocation();",
    )
    .execute(db)
    .await
    .expect("trigger installed");
}

async fn allow_allocation_inserts(db: &Db) {
    sqlx::raw_sql(
        "DROP TRIGGER IF EXISTS rsure_test_fail_allocation_insert ON recurring_allocations;",
    )
    .execute(db)
    .await
    .expect("trigger removed");
}

/// Holds the Allocator's entry lock in a transaction, as a concurrent allocation or create would.
async fn hold_entry_lock(db: &Db, entry_id: Uuid) -> sqlx::Transaction<'_, sqlx::Postgres> {
    let entry: kernel::models::Entry = sqlx::query_as("SELECT * FROM entries WHERE id = $1")
        .bind(entry_id)
        .fetch_one(db)
        .await
        .expect("entry row");
    let mut tx = db.begin().await.expect("transaction");
    kernel::db::advisory_xact_lock_ints(
        &mut tx,
        kernel::db::lock_namespace::RECURRING_ENTRY,
        feat_recurring::engine::allocator::entry_lock_id(&entry),
    )
    .await
    .expect("entry lock taken");
    tx
}

// --- The add and edit dialogs' markup -------------------------------------------------------

// The essentials lead the form and the rest sits under "more options", still in the markup.
#[tokio::test]
async fn the_add_form_leads_with_the_essentials_and_tucks_the_rest_away() {
    let app = SignedIn::admin().await;

    let response = app.get_with("/recurring_transactions/new", &modal()).await;

    assert_eq!(status(&response), StatusCode::OK);
    let html = body(response).await;
    let at = |needle: &str| {
        html.find(needle)
            .unwrap_or_else(|| panic!("{needle} is on the form"))
    };
    let name_at = at("recurring_transaction[name]");
    let amount_at = at("recurring_transaction[amount]");
    let due_at = at("recurring_transaction[first_due_on]");
    let often_at = at("recurring_transaction[frequency_preset]");
    let url_at = at("recurring_transaction[payment_url]");
    assert!(name_at < amount_at);
    assert!(amount_at < due_at);
    assert!(due_at < often_at, "how often belongs with the essentials");
    assert!(
        often_at < url_at,
        "and above the advanced fields, not below them"
    );

    // Tucked away is not the same as gone.
    assert!(html.contains("recurring_transaction[autopay]"));
    assert!(html.contains("recurring_transaction[notes]"));
    assert!(html.contains(&kernel::i18n::t("recurring_transactions.form.more_options")));
    assert!(html.contains(&kernel::i18n::t(
        "recurring_transactions.frequency_presets.once"
    )));
    assert!(html.contains(&kernel::i18n::t(
        "recurring_transactions.form.once_new_hint"
    )));
}

#[tokio::test]
async fn the_add_and_edit_forms_use_the_app_s_money_field_and_category_select() {
    let app = SignedIn::admin().await;
    let series = fixture_series(&app.db).await;

    let html = body(app.get_with("/recurring_transactions/new", &modal()).await).await;
    assert!(
        count(
            &html,
            ".form-field[data-controller~='money-field'] input[name='recurring_transaction[amount]']"
        ) >= 1
    );
    // Blurred in privacy mode, and still typeable.
    assert!(
        count(
            &html,
            "input.privacy-sensitive.privacy-sensitive-interactive[name='recurring_transaction[amount]']"
        ) >= 1
    );
    assert!(
        count(
            &html,
            "select[name='recurring_transaction[currency]']:not([disabled]) option[selected][value='USD']"
        ) >= 1
    );
    // The candidate list's rows are divided by a real token.
    assert!(!html.contains("divide-divider"));

    let entry = insert_entry(
        &app.db,
        EntrySpec {
            currency: "EUR",
            date: today() - chrono::Duration::days(20),
            ..EntrySpec::today(
                label("depository"),
                "STREAMBOX",
                rust_decimal::Decimal::new(1250, 2),
            )
        },
    )
    .await;
    let html = body(
        app.get_with(
            &format!("/recurring_transactions/new?entry_id={entry}"),
            &modal(),
        )
        .await,
    )
    .await;
    assert!(
        count(
            &html,
            "select[name='recurring_transaction[currency]'] option[selected][value='EUR']"
        ) >= 1
    );
    assert!(
        count(
            &html,
            "input[name='recurring_transaction[amount]'][value='12.50']"
        ) >= 1
    );

    let html = body(
        app.get_with(
            &format!("/recurring_transactions/{}/edit", series.id),
            &modal(),
        )
        .await,
    )
    .await;
    assert!(
        count(
            &html,
            "select[name='recurring_transaction[currency]'][disabled] option[selected][value='USD']"
        ) >= 1
    );
    assert!(count(&html, "#category_id_trigger") >= 1);
    assert!(
        count(
            &html,
            "input[type=hidden][name='recurring_transaction[category_id]']"
        ) >= 1
    );
}

// The bill form's category picker groups a subcategory under its parent and can be searched.
#[tokio::test]
async fn the_bill_edit_form_groups_categories_under_their_parent_and_searches_them() {
    let app = SignedIn::admin().await;
    let series = fixture_series(&app.db).await;

    let response = app
        .get_with(
            &format!("/recurring_transactions/{}/edit", series.id),
            &modal(),
        )
        .await;

    assert_eq!(status(&response), StatusCode::OK);
    let html = body(response).await;
    assert!(
        count(
            &html,
            "input[type=search][data-category-select-target='search']"
        ) >= 1
    );

    let names = attribute_values(
        &html,
        "[data-category-select-target=option]",
        "data-category-name",
    );
    let parent = "Food & Drink";
    let child = "Restaurants";
    let parent_at = names
        .iter()
        .position(|name| name == parent)
        .expect("parent listed");
    let child_at = names
        .iter()
        .position(|name| name == child)
        .expect("child listed");
    assert!(parent_at < child_at, "a subcategory follows its parent");

    assert!(
        count(
            &html,
            &format!(
                "[data-category-name='{child}'] [data-testid='category-select-subcategory-indicator']"
            )
        ) >= 1
    );
}

#[tokio::test]
async fn the_bill_edit_form_does_not_offer_to_create_categories_when_the_family_locked_them() {
    let app = SignedIn::admin().await;
    set_categories_locked(&app.db, dylan_family(), true).await;
    let series = fixture_series(&app.db).await;

    let response = app
        .get_with(
            &format!("/recurring_transactions/{}/edit", series.id),
            &modal(),
        )
        .await;

    assert_eq!(status(&response), StatusCode::OK);
    let html = body(response).await;
    assert!(count(&html, "[data-category-select-locked-value='true']") >= 1);
}

// Assigning the amount would already round it, so a finer one is refused instead of saved as another.
#[tokio::test]
async fn update_refuses_an_amount_finer_than_the_column_keeps() {
    let app = SignedIn::admin().await;
    let series = fixture_series(&app.db).await;

    let response = app
        .send(
            Method::PATCH,
            &item_path(series.id),
            &form(&[
                ("recurring_transaction[name]", "Netflix"),
                ("recurring_transaction[amount]", "15.123456"),
            ]),
        )
        .await;

    assert_eq!(status(&response), StatusCode::UNPROCESSABLE_ENTITY);
    let html = body(response).await;
    assert!(html.contains(&kernel::i18n::t(
        "recurring_transactions.create.amount_too_precise"
    )));
    assert_eq!(
        amount_of(&app.db, series.id).await,
        rust_decimal::Decimal::new(1599, 2)
    );
}

// Editing the amount is how a rent rise is declared, so the old price stays in history.
#[tokio::test]
async fn update_keeps_the_previous_amount_in_the_bill_s_price_history() {
    let app = SignedIn::admin().await;
    let series = fixture_series(&app.db).await;

    let response = app
        .send(
            Method::PATCH,
            &item_path(series.id),
            &form(&[
                ("recurring_transaction[name]", "Netflix"),
                ("recurring_transaction[amount]", "17.99"),
            ]),
        )
        .await;
    assert_eq!(status(&response), StatusCode::FOUND);

    assert_eq!(
        amount_of(&app.db, series.id).await,
        rust_decimal::Decimal::new(1799, 2)
    );
    let changes = price_changes_of(&app.db, series.id).await;
    assert_eq!(changes.len(), 1, "one price change recorded");
    assert_eq!(changes[0].0, rust_decimal::Decimal::new(1599, 2));
    assert_eq!(changes[0].1, rust_decimal::Decimal::new(1799, 2));
    assert_eq!(changes[0].2, "user", "recorded by the user");
}

#[tokio::test]
async fn the_amount_steps_by_the_currency_never_finer_than_the_column() {
    let app = SignedIn::admin().await;

    let html = body(app.get_with("/recurring_transactions/new", &modal()).await).await;

    assert!(
        count(
            &html,
            "input[name='recurring_transaction[amount]'][step='0.01']"
        ) >= 1
    );
}

#[tokio::test]
async fn create_keeps_the_currency_picked_on_the_form() {
    let app = SignedIn::admin().await;
    let due = today() + chrono::Duration::days(9);

    let response = app
        .send(
            Method::POST,
            "/recurring_transactions",
            &form(&[
                ("recurring_transaction[name]", "Streambox"),
                ("recurring_transaction[amount]", "12.50"),
                ("recurring_transaction[currency]", "EUR"),
                (
                    "recurring_transaction[account_id]",
                    &label("depository").to_string(),
                ),
                ("recurring_transaction[first_due_on]", &due.to_string()),
                ("recurring_transaction[frequency_preset]", "monthly"),
            ]),
        )
        .await;
    assert_eq!(status(&response), StatusCode::FOUND);

    let bill = series_named(&app.db, dylan_family(), "Streambox").await;
    assert_eq!(currency_of(&app.db, bill).await, "EUR");
    assert_eq!(
        amount_of(&app.db, bill).await,
        rust_decimal::Decimal::new(1250, 2)
    );
}

#[tokio::test]
async fn edit_renders_the_form() {
    let app = SignedIn::admin().await;
    let series = fixture_series(&app.db).await;

    let response = app
        .get(&format!("/recurring_transactions/{}/edit", series.id))
        .await;

    assert_eq!(status(&response), StatusCode::OK);
}

#[tokio::test]
async fn edit_responds_to_a_turbo_frame_request_with_a_single_modal_frame() {
    let app = SignedIn::admin().await;
    let series = fixture_series(&app.db).await;

    let response = app
        .get_with(
            &format!("/recurring_transactions/{}/edit", series.id),
            &modal(),
        )
        .await;

    assert_eq!(status(&response), StatusCode::OK);
    assert_eq!(
        count(&body(response).await, r#"turbo-frame[id="modal"]"#),
        1
    );
}

#[tokio::test]
async fn a_failed_update_still_renders_a_single_modal_frame() {
    let app = SignedIn::admin().await;
    let series = fixture_series(&app.db).await;

    let response = app
        .send_with(
            Method::PATCH,
            &item_path(series.id),
            &form(&[("recurring_transaction[payment_url]", "javascript:alert(1)")]),
            &modal(),
        )
        .await;

    assert_eq!(status(&response), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        count(&body(response).await, r#"turbo-frame[id="modal"]"#),
        1
    );
}

#[tokio::test]
#[ignore = "accessible_by check dropped in the single-user port: the picker's visibility is per account share"]
async fn new_ignores_a_transaction_from_an_account_the_user_was_never_given() {}

#[tokio::test]
async fn prefilling_from_an_inflow_pre_selects_income() {
    let app = SignedIn::admin().await;
    let entry = insert_entry(
        &app.db,
        EntrySpec {
            date: today() - chrono::Duration::days(10),
            ..EntrySpec::today(
                label("depository"),
                "ACME PAYROLL",
                rust_decimal::Decimal::from(-1840),
            )
        },
    )
    .await;

    let response = app
        .get_with(
            &format!("/recurring_transactions/new?entry_id={entry}"),
            &modal(),
        )
        .await;

    assert_eq!(status(&response), StatusCode::OK);
    let html = body(response).await;
    assert!(html.contains(&kernel::i18n::t("recurring_transactions.new.income_title")));
}

#[tokio::test]
async fn editing_income_keeps_bill_wording_out_of_the_dialog() {
    let app = SignedIn::admin().await;
    let payday = today() + chrono::Duration::days(3);
    let income = insert_series(
        &app.db,
        SeriesInsert {
            name: Some("Paycheck"),
            account: Some(label("depository")),
            amount: rust_decimal::Decimal::from(-1840),
            bill_type: "income",
            expected_day: chrono::Datelike::day(&payday) as i32,
            last_occurrence: payday,
            next_expected: payday,
            anchor_date: Some(payday),
            ..SeriesInsert::bill(dylan_family(), "Paycheck")
        },
    )
    .await;

    let response = app
        .get_with(&format!("/recurring_transactions/{income}/edit"), &modal())
        .await;

    assert_eq!(status(&response), StatusCode::OK);
    let html = body(response).await;
    assert!(html.contains(&ui::i18n::t_with(
        "recurring_transactions.edit.income_title",
        &[("name", &"Paycheck")],
    )));
    // Apostrophes HTML-escape in the body, so match on stable fragments.
    assert!(html.contains("match your payday"));
    assert!(!html.contains("comes due"));
}

// --- Removing a bill, and the add dialog's kind ------------------------------------------

// Removing a bill never deletes its ledger entries: the allocation goes, the entry stays.
#[tokio::test]
async fn removing_a_bill_never_touches_the_ledger_and_lands_back_on_bills() {
    let app = SignedIn::admin().await;
    let bill = create_declared_bill(
        &app,
        "City Water",
        45,
        "monthly",
        today() + chrono::Duration::days(5),
    )
    .await;
    let occurrence = first_occurrence(&app.db, bill).await;
    let entry = insert_entry(
        &app.db,
        EntrySpec::today(
            label("depository"),
            "CITY WATER",
            rust_decimal::Decimal::from(45),
        ),
    )
    .await;
    confirmed_allocation(&app.db, occurrence, entry, rust_decimal::Decimal::from(45)).await;

    let response = app
        .send_with(
            Method::DELETE,
            &item_path(bill),
            "",
            &[("Host", "localhost"), ("Referer", "http://localhost/bills")],
        )
        .await;

    assert_eq!(status(&response), StatusCode::FOUND);
    assert_eq!(location(&response), "/bills");
    assert!(
        row_exists(&app.db, "entries", entry).await,
        "removing a bill must never delete ledger entries"
    );
}

// A bill visited at its own URL opens over the overview, so going back there would reopen it.
#[tokio::test]
async fn deleting_a_bill_from_its_own_url_lands_on_the_overview() {
    let app = SignedIn::admin().await;
    let bill = insert_series(&app.db, SeriesInsert::bill(dylan_family(), "City Water")).await;

    let response = app
        .send_with(
            Method::DELETE,
            &item_path(bill),
            "",
            &[
                ("Host", "localhost"),
                ("Referer", &format!("http://localhost/bills/{bill}")),
            ],
        )
        .await;

    assert_eq!(location(&response), "/bills");
}

// Which kind this is was settled by the entry point that opened the dialog: no checkbox asks again.
#[tokio::test]
async fn the_add_bill_dialog_does_not_offer_to_make_it_income() {
    let app = SignedIn::admin().await;

    let response = app.get_with("/recurring_transactions/new", &modal()).await;

    assert_eq!(status(&response), StatusCode::OK);
    let html = body(response).await;
    assert!(count(&html, "input[name='recurring_transaction[is_income]']") == 0);
}

#[tokio::test]
async fn the_add_income_dialog_carries_the_answer_without_asking() {
    let app = SignedIn::admin().await;

    let response = app
        .get_with("/recurring_transactions/new?income=1", &modal())
        .await;

    assert_eq!(status(&response), StatusCode::OK);
    let html = body(response).await;
    assert!(
        count(
            &html,
            "input[type=hidden][name='recurring_transaction[is_income]']"
        ) == 1
    );
    assert!(
        count(
            &html,
            "input[type=checkbox][name='recurring_transaction[is_income]']"
        ) == 0
    );
}

// A deleted detected bill is tombstoned, so the next detection run does not bring it back.
#[tokio::test]
async fn a_deleted_detected_bill_does_not_come_back_on_the_next_detection_run() {
    let app = SignedIn::admin().await;
    let family = dylan_family();
    let account = label("depository");
    let anchor = today().with_day(8).expect("the eighth exists");
    let food = label("food_and_drink");
    for months in 0..3 {
        let date = anchor
            .checked_sub_months(chrono::Months::new(months))
            .expect("a date");
        insert_entry(
            &app.db,
            EntrySpec {
                date,
                category: Some(food),
                ..EntrySpec::today(account, "City Water", rust_decimal::Decimal::new(4200, 2))
            },
        )
        .await;
    }
    identify_now(&app.db, family).await;
    let detected = series_named(&app.db, family, "City Water").await;
    assert!(
        !is_manual(&app.db, detected).await,
        "detected, not declared"
    );

    let response = app.send(Method::DELETE, &item_path(detected), "").await;
    assert_eq!(status(&response), StatusCode::FOUND);

    identify_now(&app.db, family).await;

    let rows = series_rows_named(&app.db, family, "City Water").await;
    assert_eq!(
        rows.len(),
        1,
        "detection must not build a second row for a pattern the user removed"
    );
    assert_eq!(
        rows[0].1, "ended",
        "and the one that remains is a tombstone, not a live bill"
    );
}

#[tokio::test]
async fn a_declared_bill_is_deleted_outright() {
    let app = SignedIn::admin().await;
    let family = dylan_family();
    let bill = insert_series(&app.db, SeriesInsert::bill(family, "Typo Bill")).await;
    let before = series_count(&app.db, family).await;

    let response = app.send(Method::DELETE, &item_path(bill), "").await;

    assert_eq!(status(&response), StatusCode::FOUND);
    assert_eq!(series_count(&app.db, family).await, before - 1);
}

#[tokio::test]
async fn creating_income_says_income_not_bill() {
    let app = SignedIn::admin().await;
    let due = today() + chrono::Duration::days(3);

    let response = app
        .send(
            Method::POST,
            "/recurring_transactions",
            &form(&[
                ("recurring_transaction[name]", "Paycheck"),
                ("recurring_transaction[amount]", "1840"),
                (
                    "recurring_transaction[account_id]",
                    &label("depository").to_string(),
                ),
                ("recurring_transaction[first_due_on]", &due.to_string()),
                ("recurring_transaction[frequency_preset]", "biweekly"),
                ("recurring_transaction[is_income]", "1"),
            ]),
        )
        .await;
    assert_eq!(status(&response), StatusCode::FOUND);

    let page = body(app.get(SETTINGS).await).await;
    assert!(page.contains(&kernel::i18n::t(
        "recurring_transactions.create.success_income"
    )));
}

#[tokio::test]
async fn create_with_a_currency_formatted_amount_re_renders_with_an_error_instead_of_crashing() {
    let app = SignedIn::admin().await;
    let before = series_count(&app.db, dylan_family()).await;

    let response = app
        .send(
            Method::POST,
            "/recurring_transactions",
            &form(&[
                ("recurring_transaction[name]", "Trash Pickup"),
                ("recurring_transaction[amount]", "$40.00"),
                (
                    "recurring_transaction[account_id]",
                    &label("depository").to_string(),
                ),
                (
                    "recurring_transaction[first_due_on]",
                    &(today() + chrono::Duration::days(5)).to_string(),
                ),
                ("recurring_transaction[frequency_preset]", "monthly"),
            ]),
        )
        .await;

    assert_eq!(series_count(&app.db, dylan_family()).await, before);
    assert_eq!(status(&response), StatusCode::UNPROCESSABLE_ENTITY);
    let html = body(response).await;
    assert!(html.contains(&kernel::i18n::t(
        "recurring_transactions.create.amount_invalid"
    )));
}

#[tokio::test]
async fn update_with_an_unresolvable_account_keeps_the_current_account_and_reports_the_error() {
    let app = SignedIn::admin().await;
    let series = fixture_series(&app.db).await;
    let original = account_of(&app.db, series.id).await;

    let response = app
        .send(
            Method::PATCH,
            &item_path(series.id),
            &form(&[(
                "recurring_transaction[account_id]",
                &uuid::Uuid::new_v4().to_string(),
            )]),
        )
        .await;

    assert_eq!(status(&response), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        account_of(&app.db, series.id).await,
        original,
        "a present-but-unresolvable id must not silently detach the account"
    );
}

// Two tiers of the same name keep their own dedup scope, so the first identical duplicate collides.
#[tokio::test]
async fn create_stamps_dedup_scope_up_front_so_tiers_fork_and_true_duplicates_collide() {
    let app = SignedIn::admin().await;
    let family = dylan_family();
    let account = label("depository");
    let due_in = |days: i64| (today() + chrono::Duration::days(days)).to_string();
    let post = |amount: &str, days: i64| {
        form(&[
            ("recurring_transaction[name]", "STREAMCO"),
            ("recurring_transaction[amount]", amount),
            ("recurring_transaction[account_id]", &account.to_string()),
            ("recurring_transaction[first_due_on]", &due_in(days)),
            ("recurring_transaction[frequency_preset]", "monthly"),
        ])
    };

    app.send(Method::POST, "/recurring_transactions", &post("5.99", 3))
        .await;
    app.send(Method::POST, "/recurring_transactions", &post("24.99", 9))
        .await;

    let tiers = series_rows_named(&app.db, family, "STREAMCO").await;
    assert_eq!(tiers.len(), 2);
    let scopes: Vec<String> = tiers.iter().map(|row| row.2.clone()).collect();
    assert_eq!(scopes, vec!["5.99".to_string(), "24.99".to_string()]);

    // The stamp makes the very first identical duplicate collide on insert.
    app.send(Method::POST, "/recurring_transactions", &post("5.99", 3))
        .await;
    assert_eq!(
        series_rows_named(&app.db, family, "STREAMCO").await.len(),
        2
    );
}

// A one-off schedules its date and no other, and the edit dialog and history show it as one.
#[tokio::test]
#[ignore = "needs the bills detail history frame (/bills/{id}?display=history), not served by this crate yet"]
async fn creating_a_bill_with_frequency_once_schedules_that_date_and_no_other() {
    let app = SignedIn::admin().await;
    let family = dylan_family();
    let due = today() + chrono::Duration::days(20);

    let response = app
        .send(
            Method::POST,
            "/recurring_transactions",
            &form(&[
                ("recurring_transaction[name]", "Car registration"),
                ("recurring_transaction[amount]", "320"),
                (
                    "recurring_transaction[account_id]",
                    &label("depository").to_string(),
                ),
                ("recurring_transaction[first_due_on]", &due.to_string()),
                ("recurring_transaction[frequency_preset]", "once"),
            ]),
        )
        .await;
    assert_eq!(status(&response), StatusCode::FOUND);

    let bill = series_named(&app.db, family, "Car registration").await;
    assert_eq!(anchor_of(&app.db, bill).await, Some(due));
    assert_eq!(next_expected_of(&app.db, bill).await, due);
    assert_eq!(occurrence_dates(&app.db, bill).await, vec![due]);

    let html = body(
        app.get_with(&format!("/recurring_transactions/{bill}/edit"), &modal())
            .await,
    )
    .await;
    assert!(count(&html, "option[selected][value='once']") >= 1);
    assert!(
        count(
            &html,
            &format!("input[name='recurring_transaction[frequency_once_on]'][value='{due}']")
        ) >= 1
    );

    let history = body(
        app.get_with(
            &format!("/bills/{bill}?display=history"),
            &[("Turbo-Frame", &format!("history_{bill}"))],
        )
        .await,
    )
    .await;
    assert!(history.contains(&kernel::i18n::t("bills.detail.once_kind_hint")));
}

// A one-off dated in the past still materializes, and moving its date moves the occurrence.
#[tokio::test]
async fn a_one_off_dated_in_the_past_still_materializes_and_its_date_can_move() {
    let app = SignedIn::admin().await;
    let family = dylan_family();
    let due = today() - chrono::Duration::days(3);

    app.send(
        Method::POST,
        "/recurring_transactions",
        &form(&[
            ("recurring_transaction[name]", "School fee"),
            ("recurring_transaction[amount]", "80"),
            ("recurring_transaction[first_due_on]", &due.to_string()),
            ("recurring_transaction[frequency_preset]", "once"),
        ]),
    )
    .await;
    let bill = series_named(&app.db, family, "School fee").await;
    assert_eq!(occurrence_dates(&app.db, bill).await, vec![due]);

    let moved = today() + chrono::Duration::days(12);
    app.send(
        Method::PATCH,
        &item_path(bill),
        &form(&[
            ("recurring_transaction[frequency_preset]", "once"),
            (
                "recurring_transaction[frequency_once_on]",
                &moved.to_string(),
            ),
        ]),
    )
    .await;

    assert_eq!(occurrence_dates(&app.db, bill).await, vec![moved]);
    assert_eq!(next_expected_of(&app.db, bill).await, moved);
}

// What Smart Configure submits (the preset alone) uses the bill's current due date.
#[tokio::test]
async fn switching_a_repeating_bill_to_once_without_a_date_uses_its_current_due_date() {
    let app = SignedIn::admin().await;
    let family = dylan_family();
    let due = today() + chrono::Duration::days(5);
    app.send(
        Method::POST,
        "/recurring_transactions",
        &form(&[
            ("recurring_transaction[name]", "Tuition"),
            ("recurring_transaction[amount]", "900"),
            ("recurring_transaction[first_due_on]", &due.to_string()),
            ("recurring_transaction[frequency_preset]", "monthly"),
        ]),
    )
    .await;
    let bill = series_named(&app.db, family, "Tuition").await;
    set_anchor(&app.db, bill, today() - chrono::Duration::days(200)).await;

    let html = body(
        app.get_with(&format!("/recurring_transactions/{bill}/edit"), &modal())
            .await,
    )
    .await;
    assert!(
        count(
            &html,
            &format!("input[name='recurring_transaction[frequency_once_on]'][value='{due}']")
        ) >= 1
    );

    app.send(
        Method::PATCH,
        &item_path(bill),
        &form(&[("recurring_transaction[frequency_preset]", "once")]),
    )
    .await;

    assert_eq!(anchor_of(&app.db, bill).await, Some(due));
    assert_eq!(occurrence_dates(&app.db, bill).await, vec![due]);
}

// A paid one-off keeps its date: moving it is refused and adds no second occurrence.
#[tokio::test]
async fn moving_a_paid_one_off_is_refused_and_does_not_add_a_second_occurrence() {
    let app = SignedIn::admin().await;
    let family = dylan_family();
    let due = today() + chrono::Duration::days(4);
    app.send(
        Method::POST,
        "/recurring_transactions",
        &form(&[
            ("recurring_transaction[name]", "Registration"),
            ("recurring_transaction[amount]", "80"),
            ("recurring_transaction[first_due_on]", &due.to_string()),
            ("recurring_transaction[frequency_preset]", "once"),
        ]),
    )
    .await;
    let bill = series_named(&app.db, family, "Registration").await;
    let occurrence = first_occurrence(&app.db, bill).await;
    mark_paid(&app.db, occurrence).await;

    let response = app
        .send(
            Method::PATCH,
            &item_path(bill),
            &form(&[
                ("recurring_transaction[frequency_preset]", "once"),
                (
                    "recurring_transaction[frequency_once_on]",
                    &(due + chrono::Duration::days(30)).to_string(),
                ),
            ]),
        )
        .await;

    assert_eq!(status(&response), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(anchor_of(&app.db, bill).await, Some(due));
    assert_eq!(occurrence_dates(&app.db, bill).await, vec![due]);
}

// Each installment is one occurrence, the plan caps at its count, and progress counts the paid ones.
#[tokio::test]
async fn marking_a_bill_as_an_installment_plan_caps_its_occurrences_and_tracks_progress() {
    let app = SignedIn::admin().await;
    let family = dylan_family();
    let due = today() + chrono::Duration::days(5);
    app.send(
        Method::POST,
        "/recurring_transactions",
        &form(&[
            ("recurring_transaction[name]", "Klarna sofa"),
            ("recurring_transaction[amount]", "120"),
            ("recurring_transaction[first_due_on]", &due.to_string()),
            ("recurring_transaction[frequency_preset]", "monthly"),
        ]),
    )
    .await;
    let bill = series_named(&app.db, family, "Klarna sofa").await;

    app.send(
        Method::PATCH,
        &item_path(bill),
        &form(&[
            ("recurring_transaction[bill_type]", "installment"),
            ("recurring_transaction[end_after_count]", "4"),
        ]),
    )
    .await;

    assert_eq!(bill_type_of(&app.db, bill).await, "installment");
    assert_eq!(end_mode_of(&app.db, bill).await, "after_count");
    assert_eq!(
        occurrence_dates(&app.db, bill).await.len(),
        4,
        "the plan materializes exactly its four payments"
    );
    assert_eq!(installment_progress(&app.db, bill).await, (0, 4));

    mark_paid(&app.db, first_occurrence(&app.db, bill).await).await;
    assert_eq!(installment_progress(&app.db, bill).await, (1, 4));
}

// --- The frequency picker on update ---------------------------------------------------------

#[tokio::test]
async fn update_applies_a_frequency_preset_as_recurrence_rules() {
    let app = SignedIn::admin().await;
    let series = fixture_series(&app.db).await;

    let response = app
        .send(
            Method::PATCH,
            &item_path(series.id),
            &kv! {
                "recurring_transaction[frequency_preset]" => "biweekly",
                "recurring_transaction[frequency_weekday]" => 5,
            },
        )
        .await;

    assert_eq!(status(&response), StatusCode::FOUND);
    assert_eq!(location(&response), SETTINGS);
    assert_eq!(
        rules_of(&app.db, series.id).await,
        vec![("weekly".to_string(), 2, Some(5))]
    );
    assert!(anchor_of(&app.db, series.id).await.is_some());
}

// The frequency picker rewrites the rule and regenerates on save; two moves in a row keep one occurrence
// in the paid cycle. (The Sure test pins the clock with travel_to; see the report.)
#[tokio::test]
#[ignore = "needs a travel_to clock: the web layer reads the wall clock, so the fixed October cycle cannot be pinned"]
async fn moving_a_paid_bill_s_due_day_twice_keeps_its_cycle_to_one_occurrence() {}

#[tokio::test]
async fn update_with_an_unchanged_frequency_does_not_rewrite_the_rules() {
    let app = SignedIn::admin().await;
    let series = fixture_series(&app.db).await;
    let frequency = [
        ("recurring_transaction[frequency_preset]", "weekly"),
        ("recurring_transaction[frequency_weekday]", "3"),
    ];
    app.send(Method::PATCH, &item_path(series.id), &form(&frequency))
        .await;
    let original_ids = rule_ids(&app.db, series.id).await;

    app.send(
        Method::PATCH,
        &item_path(series.id),
        &kv! {
            "recurring_transaction[notes]" => "edited",
            "recurring_transaction[frequency_preset]" => "weekly",
            "recurring_transaction[frequency_weekday]" => 3,
        },
    )
    .await;

    assert_eq!(rule_ids(&app.db, series.id).await, original_ids);
    assert_eq!(
        notes_of(&app.db, series.id).await.as_deref(),
        Some("edited")
    );
}

#[tokio::test]
async fn update_with_an_incomplete_frequency_re_renders_the_form() {
    let app = SignedIn::admin().await;
    let series = fixture_series(&app.db).await;

    let response = app
        .send_with(
            Method::PATCH,
            &item_path(series.id),
            &form(&[("recurring_transaction[frequency_preset]", "weekly")]),
            &modal(),
        )
        .await;

    assert_eq!(status(&response), StatusCode::UNPROCESSABLE_ENTITY);
    assert!(rules_of(&app.db, series.id).await.is_empty());
}

#[tokio::test]
async fn update_applies_a_custom_interval_as_one_rule_every_n_units() {
    let app = SignedIn::admin().await;
    let series = fixture_series(&app.db).await;

    let response = app
        .send(
            Method::PATCH,
            &item_path(series.id),
            &kv! {
                "recurring_transaction[frequency_preset]" => "interval",
                "recurring_transaction[frequency_interval]" => 3,
                "recurring_transaction[frequency_interval_unit]" => "weekly",
                "recurring_transaction[frequency_weekday]" => 5,
            },
        )
        .await;

    assert_eq!(status(&response), StatusCode::FOUND);
    assert_eq!(location(&response), SETTINGS);
    assert_eq!(
        rules_of(&app.db, series.id).await,
        vec![("weekly".to_string(), 3, Some(5))]
    );
    assert!(schedule_pinned(&app.db, series.id).await);
}

#[tokio::test]
async fn update_with_an_out_of_range_interval_re_renders_without_touching_the_rules() {
    let app = SignedIn::admin().await;
    let series = fixture_series(&app.db).await;

    let response = app
        .send_with(
            Method::PATCH,
            &item_path(series.id),
            &kv! {
                "recurring_transaction[frequency_preset]" => "interval",
                "recurring_transaction[frequency_interval]" => 0,
                "recurring_transaction[frequency_interval_unit]" => "monthly",
            },
            &modal(),
        )
        .await;

    assert_eq!(status(&response), StatusCode::UNPROCESSABLE_ENTITY);
    assert!(rules_of(&app.db, series.id).await.is_empty());
}

#[tokio::test]
async fn edit_pre_fills_a_custom_interval() {
    let app = SignedIn::admin().await;
    let series = fixture_series(&app.db).await;
    set_anchor(&app.db, series.id, today()).await;
    insert_rule(&app.db, series.id, "monthly", 2, Some(12)).await;

    let response = app
        .get(&format!("/recurring_transactions/{}/edit", series.id))
        .await;

    assert_eq!(status(&response), StatusCode::OK);
    let html = body(response).await;
    assert!(
        count(
            &html,
            "select[name='recurring_transaction[frequency_preset]'] option[selected][value='interval']"
        ) >= 1
    );
    assert!(
        count(
            &html,
            "input[name='recurring_transaction[frequency_interval]'][value='2']"
        ) >= 1
    );
    assert!(
        count(
            &html,
            "select[name='recurring_transaction[frequency_interval_unit]'] option[selected][value='monthly']"
        ) >= 1
    );
}

#[tokio::test]
async fn update_rejects_a_non_http_scheme_instead_of_storing_it() {
    let app = SignedIn::admin().await;
    let series = fixture_series(&app.db).await;

    let response = app
        .send(
            Method::PATCH,
            &item_path(series.id),
            &form(&[("recurring_transaction[payment_url]", "javascript:alert(1)")]),
        )
        .await;

    assert_eq!(status(&response), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(payment_url_of(&app.db, series.id).await, None);
}

#[tokio::test]
async fn update_saves_autopay_and_notes() {
    let app = SignedIn::admin().await;
    let series = fixture_series(&app.db).await;

    app.send(
        Method::PATCH,
        &item_path(series.id),
        &kv! {
            "recurring_transaction[autopay]" => 1,
            "recurring_transaction[notes]" => "Account 4821",
        },
    )
    .await;

    assert!(autopay_of(&app.db, series.id).await);
    assert_eq!(
        notes_of(&app.db, series.id).await.as_deref(),
        Some("Account 4821")
    );
}

#[tokio::test]
async fn update_can_turn_autopay_back_off() {
    let app = SignedIn::admin().await;
    let series = fixture_series(&app.db).await;
    set_autopay(&app.db, series.id, true).await;

    app.send(
        Method::PATCH,
        &item_path(series.id),
        &form(&[("recurring_transaction[autopay]", "0")]),
    )
    .await;

    assert!(!autopay_of(&app.db, series.id).await);
}

// --- Payment links and their siblings --------------------------------------------------------

#[tokio::test]
async fn update_clears_the_payment_link_when_submitted_blank() {
    let app = SignedIn::admin().await;
    let series = fixture_series(&app.db).await;
    set_payment_url(&app.db, series.id, "https://pay.example.com").await;

    app.send(
        Method::PATCH,
        &item_path(series.id),
        &form(&[("recurring_transaction[payment_url]", "")]),
    )
    .await;

    assert_eq!(payment_url_of(&app.db, series.id).await, None);
}

// One biller owns several bills that pay at one portal, so the link can be fanned out on request.
#[tokio::test]
async fn update_copies_the_payment_link_to_sibling_bills_of_the_same_merchant_when_asked() {
    let app = SignedIn::admin().await;
    let family = dylan_family();
    let series = fixture_series(&app.db).await;
    let netflix = merchant_of(&app.db, series.id).await;
    let sibling = insert_series(
        &app.db,
        SeriesInsert {
            account: Some(label("depository")),
            merchant: Some(netflix),
            amount: rust_decimal::Decimal::new(499, 2),
            name: None,
            ..SeriesInsert::bill(family, "")
        },
    )
    .await;
    let other = insert_series(
        &app.db,
        SeriesInsert {
            account: Some(label("depository")),
            merchant: Some(label("amazon")),
            amount: rust_decimal::Decimal::new(799, 2),
            name: None,
            ..SeriesInsert::bill(family, "")
        },
    )
    .await;

    app.send(
        Method::PATCH,
        &item_path(series.id),
        &kv! {
            "recurring_transaction[payment_url]" => "https://pay.example.com",
            "apply_to_siblings" => 1,
        },
    )
    .await;

    assert_eq!(
        payment_url_of(&app.db, sibling).await.as_deref(),
        Some("https://pay.example.com")
    );
    assert_eq!(payment_url_of(&app.db, other).await, None);
}

// Auto-detected bills often have no merchant, so siblings are matched by name alone.
#[tokio::test]
async fn update_copies_the_payment_link_to_name_matched_siblings_when_there_is_no_merchant() {
    let app = SignedIn::admin().await;
    let family = dylan_family();
    let account = Some(label("depository"));
    let named = insert_series(
        &app.db,
        SeriesInsert {
            account,
            amount: rust_decimal::Decimal::new(2499, 2),
            ..SeriesInsert::bill(family, "TWITCH")
        },
    )
    .await;
    let same_name = insert_series(
        &app.db,
        SeriesInsert {
            account,
            amount: rust_decimal::Decimal::new(599, 2),
            ..SeriesInsert::bill(family, "TWITCH")
        },
    )
    .await;
    let different_name = insert_series(
        &app.db,
        SeriesInsert {
            account,
            amount: rust_decimal::Decimal::from(40),
            ..SeriesInsert::bill(family, "HUNTR.CO")
        },
    )
    .await;

    app.send(
        Method::PATCH,
        &item_path(named),
        &kv! {
            "recurring_transaction[payment_url]" => "https://twitch.tv/subscriptions",
            "apply_to_siblings" => 1,
        },
    )
    .await;

    assert_eq!(
        payment_url_of(&app.db, same_name).await.as_deref(),
        Some("https://twitch.tv/subscriptions")
    );
    assert_eq!(payment_url_of(&app.db, different_name).await, None);
    // A merchant-backed row must not be swept up by a name match.
    assert_eq!(
        payment_url_of(&app.db, fixture_series(&app.db).await.id).await,
        None
    );
}

#[tokio::test]
async fn update_does_not_touch_siblings_unless_asked() {
    let app = SignedIn::admin().await;
    let family = dylan_family();
    let series = fixture_series(&app.db).await;
    let netflix = merchant_of(&app.db, series.id).await;
    let sibling = insert_series(
        &app.db,
        SeriesInsert {
            account: Some(label("depository")),
            merchant: Some(netflix),
            amount: rust_decimal::Decimal::new(499, 2),
            name: None,
            ..SeriesInsert::bill(family, "")
        },
    )
    .await;

    app.send(
        Method::PATCH,
        &item_path(series.id),
        &form(&[(
            "recurring_transaction[payment_url]",
            "https://pay.example.com",
        )]),
    )
    .await;

    assert_eq!(payment_url_of(&app.db, sibling).await, None);
}

// A bill of another family is not found, whatever it is sent.
#[tokio::test]
async fn update_cannot_reach_another_family_s_recurring_transaction() {
    let app = SignedIn::admin().await;
    let other_family = identify("empty");
    let foreign = insert_series(
        &app.db,
        SeriesInsert {
            amount: rust_decimal::Decimal::from(10),
            ..SeriesInsert::bill(other_family, "Someone else's bill")
        },
    )
    .await;

    let response = app
        .send(
            Method::PATCH,
            &item_path(foreign),
            &form(&[(
                "recurring_transaction[payment_url]",
                "https://evil.example.com",
            )]),
        )
        .await;

    assert_eq!(status(&response), StatusCode::NOT_FOUND);
    assert_eq!(payment_url_of(&app.db, foreign).await, None);
}

// --- Editing name, amount, account and the amount's sign ---------------------------------------

// A bill outliving its price is normal, so name, amount and account are editable after creation.
#[tokio::test]
async fn the_edit_dialog_exposes_name_amount_and_account() {
    let app = SignedIn::admin().await;
    let series = fixture_series(&app.db).await;

    let response = app
        .get(&format!("/recurring_transactions/{}/edit", series.id))
        .await;

    assert_eq!(status(&response), StatusCode::OK);
    let html = body(response).await;
    for field in ["name", "amount", "account_id"] {
        assert!(
            html.contains(&format!("name=\"recurring_transaction[{field}]\"")),
            "{field} should be editable after creation"
        );
    }
    // first_due_on is inert on a persisted series; the frequency picker owns the schedule.
    assert!(!html.contains("name=\"recurring_transaction[first_due_on]\""));
}

#[tokio::test]
async fn updating_name_amount_and_account_persists_all_three() {
    let app = SignedIn::admin().await;
    let series = fixture_series(&app.db).await;
    let other = label("credit_card");

    app.send(
        Method::PATCH,
        &item_path(series.id),
        &kv! {
            "recurring_transaction[name]" => "Netflix Premium",
            "recurring_transaction[amount]" => "24.99",
            "recurring_transaction[account_id]" => other,
        },
    )
    .await;

    assert_eq!(
        name_of(&app.db, series.id).await.as_deref(),
        Some("Netflix Premium")
    );
    assert_eq!(
        amount_of(&app.db, series.id).await,
        rust_decimal::Decimal::new(2499, 2)
    );
    assert_eq!(account_of(&app.db, series.id).await, Some(other));
}

// A crafted account id of another family's account must not reach the bill.
#[tokio::test]
async fn a_bill_cannot_be_pointed_at_an_account_the_user_cannot_reach() {
    let app = SignedIn::admin().await;
    let series = fixture_series(&app.db).await;
    let foreign = insert_account(&app.db, identify("empty"), "Someone else's checking").await;

    app.send(
        Method::PATCH,
        &item_path(series.id),
        &kv! { "recurring_transaction[account_id]" => foreign },
    )
    .await;

    assert_ne!(
        account_of(&app.db, series.id).await,
        Some(foreign),
        "a crafted account_id must not reach another family's account"
    );
}

#[tokio::test]
async fn editing_an_income_series_keeps_its_negative_sign() {
    let app = SignedIn::admin().await;
    let income = fixture_series(&app.db).await;
    set_income(&app.db, income.id, rust_decimal::Decimal::from(-2000)).await;

    app.send(
        Method::PATCH,
        &item_path(income.id),
        &form(&[("recurring_transaction[amount]", "2500")]),
    )
    .await;

    assert_eq!(
        amount_of(&app.db, income.id).await,
        rust_decimal::Decimal::from(-2500),
        "income is stored negative; a raw assignment would flip it into a bill"
    );
}

#[tokio::test]
async fn the_edit_form_shows_an_income_amount_as_a_positive_magnitude() {
    let app = SignedIn::admin().await;
    let income = fixture_series(&app.db).await;
    set_income(&app.db, income.id, rust_decimal::Decimal::from(-2000)).await;

    let response = app
        .get_with(
            &format!("/recurring_transactions/{}/edit", income.id),
            &modal(),
        )
        .await;

    assert_eq!(status(&response), StatusCode::OK);
    let html = body(response).await;
    assert!(
        count(
            &html,
            "input[name='recurring_transaction[amount]'][value='2000.00']"
        ) >= 1
    );
}

#[tokio::test]
async fn the_edit_form_shows_a_bill_amount_as_it_is_stored() {
    let app = SignedIn::admin().await;
    let series = fixture_series(&app.db).await;

    let response = app
        .get_with(
            &format!("/recurring_transactions/{}/edit", series.id),
            &modal(),
        )
        .await;

    assert_eq!(status(&response), StatusCode::OK);
    let html = body(response).await;
    assert!(
        count(
            &html,
            "input[name='recurring_transaction[amount]'][value='15.99']"
        ) >= 1
    );
}

// Detected bills have a merchant and no name, so the field must arrive seeded and the rename must stick.
#[tokio::test]
async fn renaming_a_detected_bill_seeds_the_field_and_takes_effect() {
    let app = SignedIn::admin().await;
    let series = fixture_series(&app.db).await;
    assert!(
        name_of(&app.db, series.id).await.is_none(),
        "premise: this bill is named by its merchant"
    );

    let html = body(
        app.get_with(
            &format!("/recurring_transactions/{}/edit", series.id),
            &modal(),
        )
        .await,
    )
    .await;
    assert!(
        count(
            &html,
            "input[name='recurring_transaction[name]'][value='Netflix']"
        ) >= 1
    );

    app.send(
        Method::PATCH,
        &item_path(series.id),
        &form(&[("recurring_transaction[name]", "Netflix Premium")]),
    )
    .await;

    assert_eq!(
        display_name_of(&app.db, series.id).await,
        "Netflix Premium",
        "a name the user typed should win over the detected merchant"
    );
}

// --- Confirming and resuming: history is reconstructed on activation -------------------------

// Confirming a detected bill materialises its schedule and closes the history a real entry anchors.
#[tokio::test]
async fn confirming_from_the_bills_page_returns_there_and_reconstructs_the_bill_s_history() {
    let app = SignedIn::admin().await;
    let family = dylan_family();
    let last_month_ninth = month_start(-1) + chrono::Duration::days(8);
    let suggestion = insert_series(
        &app.db,
        SeriesInsert {
            account: Some(label("depository")),
            amount: rust_decimal::Decimal::from(80),
            expected_day: 9,
            last_occurrence: last_month_ninth,
            next_expected: last_month_ninth + chrono::Months::new(1),
            status: "suggested",
            manual: false,
            ..SeriesInsert::bill(family, "CITY WATER")
        },
    )
    .await;
    insert_entry(
        &app.db,
        EntrySpec {
            date: last_month_ninth,
            ..EntrySpec::today(
                label("depository"),
                "CITY WATER",
                rust_decimal::Decimal::from(80),
            )
        },
    )
    .await;

    let response = app
        .send_with(
            Method::POST,
            &format!("/recurring_transactions/{suggestion}/confirm"),
            "",
            &[("Host", "localhost"), ("Referer", "http://localhost/bills")],
        )
        .await;

    assert_eq!(status(&response), StatusCode::FOUND);
    assert_eq!(location(&response), "/bills");
    assert_eq!(status_of(&app.db, suggestion).await, "active");
    assert!(
        occurrence_count(&app.db, suggestion).await > 0,
        "confirming must materialize the schedule"
    );
    assert_eq!(
        paid_occurrences_on(&app.db, suggestion, last_month_ninth).await,
        1,
        "confirming must close history a real entry anchors"
    );
}

// A pipeline holding the family lock: the history is queued, not dropped, and nothing runs under the lock.
#[tokio::test]
async fn confirming_while_a_pipeline_holds_the_family_lock_queues_the_history_instead_of_dropping_it()
 {
    let app = SignedIn::admin().await;
    let family = dylan_family();
    let (paid_on, suggestion, entry) = suggested_bill_with_past_payment(&app.db, family).await;

    let lock = feat_recurring::engine::pipeline::lock_family(&app.db, family)
        .await
        .expect("lock query")
        .expect("the family lock is free");
    let response = app
        .post(&format!("/recurring_transactions/{suggestion}/confirm"))
        .await;
    drop(lock);

    assert_eq!(status(&response), StatusCode::FOUND);
    assert_eq!(status_of(&app.db, suggestion).await, "active");
    assert_eq!(
        paid_occurrences_on(&app.db, suggestion, paid_on).await,
        0,
        "nothing may run under another session's lock"
    );
    assert_eq!(pending_backfill_jobs(&app.db, suggestion).await, 1);

    feat_recurring::engine::jobs::backfill_perform(
        &app.db,
        &serde_json::json!({ "series_id": suggestion }),
    )
    .await
    .expect("the queued backfill runs");

    assert_eq!(paid_occurrences_on(&app.db, suggestion, paid_on).await, 1);
    assert!(allocation_confirmed_for(&app.db, entry).await);
}

// The backfill prunes unpaid past rows of whatever it is scoped to: another bill's history is not this confirm's.
#[tokio::test]
async fn confirming_a_detected_bill_leaves_other_bills_past_rows_alone() {
    let app = SignedIn::admin().await;
    let family = dylan_family();
    let (_, suggestion, _) = suggested_bill_with_past_payment(&app.db, family).await;
    let other = fixture_series(&app.db).await.id;
    let other_row =
        insert_occurrence(&app.db, family, other, today() - chrono::Duration::days(90)).await;

    let response = app
        .post(&format!("/recurring_transactions/{suggestion}/confirm"))
        .await;

    assert_eq!(status(&response), StatusCode::FOUND);
    assert_eq!(status_of(&app.db, suggestion).await, "active");
    assert!(
        row_exists(&app.db, "recurring_occurrences", other_row).await,
        "another bill's history is not this confirm's to prune"
    );
}

#[tokio::test]
async fn confirming_an_already_active_bill_queues_nothing() {
    let app = SignedIn::admin().await;
    let family = dylan_family();
    let series = fixture_series(&app.db).await;
    assert_eq!(status_of(&app.db, series.id).await, "active");

    let lock = feat_recurring::engine::pipeline::lock_family(&app.db, family)
        .await
        .expect("lock query")
        .expect("the family lock is free");
    app.post(&format!("/recurring_transactions/{}/confirm", series.id))
        .await;
    drop(lock);

    assert_eq!(pending_backfill_jobs(&app.db, series.id).await, 0);
}

// Toggling a detected bill on reaches it too: the action only asks whether the series is active.
#[tokio::test]
async fn toggling_a_detected_bill_on_links_its_past_payments() {
    let app = SignedIn::admin().await;
    let family = dylan_family();
    let (paid_on, suggestion, entry) = suggested_bill_with_past_payment(&app.db, family).await;

    let response = app.post(&toggle_path(suggestion)).await;

    assert_eq!(status(&response), StatusCode::FOUND);
    assert_eq!(paid_occurrences_on(&app.db, suggestion, paid_on).await, 1);
    assert_eq!(status_of(&app.db, suggestion).await, "active");
    assert!(allocation_confirmed_for(&app.db, entry).await);
}

// The status change has committed, so a failing reconstruction is handed to the job and the user's action succeeds.
// The failure is injected at the database: the backfill's allocation insert raises.
#[tokio::test]
async fn toggling_a_detected_bill_on_succeeds_when_reconstructing_its_history_fails() {
    let app = SignedIn::admin().await;
    let family = dylan_family();
    let (_, suggestion, _) = suggested_bill_with_past_payment(&app.db, family).await;
    fail_allocation_inserts(&app.db).await;

    let response = app.post(&toggle_path(suggestion)).await;
    allow_allocation_inserts(&app.db).await;

    assert_eq!(status(&response), StatusCode::FOUND);
    assert_eq!(location(&response), SETTINGS);
    assert_eq!(status_of(&app.db, suggestion).await, "active");
    assert_eq!(pending_backfill_jobs(&app.db, suggestion).await, 1);
}

// Activation changes a schedule-shaping column, so regeneration runs too; the history pass must still run.
#[tokio::test]
#[ignore = "needs a fault that fails regenerate_future_occurrences alone; the history pass writes the same rows, so a DB trigger cannot separate them"]
async fn toggling_a_detected_bill_on_still_links_its_past_payments_when_regenerating_its_future_fails()
 {
}

// The upcoming occurrence must exist by the history pass, so an early payment belongs to it.
#[tokio::test]
#[ignore = "needs a travel_to clock: the web layer reads the wall clock, so the October fixture cannot be pinned"]
async fn toggling_a_detected_bill_on_links_an_early_payment_to_the_upcoming_occurrence() {}

// Resuming a paused bill is not an activation from a suggestion, so no history is reconstructed.
#[tokio::test]
async fn resuming_a_paused_bill_does_not_reconstruct_its_history() {
    let app = SignedIn::admin().await;
    let family = dylan_family();
    let (paid_on, suggestion, _) = suggested_bill_with_past_payment(&app.db, family).await;
    set_status(&app.db, suggestion, "inactive").await;

    let response = app.post(&toggle_path(suggestion)).await;

    assert_eq!(status(&response), StatusCode::FOUND);
    assert_eq!(paid_occurrences_on(&app.db, suggestion, paid_on).await, 0);
    assert_eq!(status_of(&app.db, suggestion).await, "active");
}

#[tokio::test]
async fn confirming_twice_does_not_double_anything() {
    let app = SignedIn::admin().await;
    let family = dylan_family();
    let suggestion = insert_series(
        &app.db,
        SeriesInsert {
            account: Some(label("depository")),
            amount: rust_decimal::Decimal::from(55),
            expected_day: 9,
            last_occurrence: month_start(-1) + chrono::Duration::days(8),
            next_expected: month_start(0) + chrono::Duration::days(8),
            status: "suggested",
            manual: false,
            ..SeriesInsert::bill(family, "CITY GAS")
        },
    )
    .await;

    app.post(&format!("/recurring_transactions/{suggestion}/confirm"))
        .await;
    let state = occurrence_states(&app.db, suggestion).await;

    app.post(&format!("/recurring_transactions/{suggestion}/confirm"))
        .await;

    assert_eq!(occurrence_states(&app.db, suggestion).await, state);
}

// --- The add dialog's picker ----------------------------------------------------------------

#[tokio::test]
async fn the_add_dialog_links_to_the_picker_whether_or_not_detection_found_anything() {
    let app = SignedIn::admin().await;

    let response = app.get_with("/recurring_transactions/new", &modal()).await;

    assert_eq!(status(&response), StatusCode::OK);
    let html = body(response).await;
    assert!(html.contains(&kernel::i18n::t(
        "recurring_transactions.new.search_all_cta"
    )));
    assert!(count(&html, "a[href='/recurring_transactions/new?picker=1']") >= 1);
}

#[tokio::test]
async fn picker_lists_recent_outflows_as_prefill_links() {
    let app = SignedIn::admin().await;
    let entry = picker_entry(
        &app.db,
        label("depository"),
        "ACME POWER",
        120,
        None,
        None,
        "standard",
        false,
    )
    .await;

    let response = app
        .get_with("/recurring_transactions/new?picker=1", &modal())
        .await;

    assert_eq!(status(&response), StatusCode::OK);
    let html = body(response).await;
    assert!(html.contains("ACME POWER"));
    assert!(
        count(
            &html,
            &format!("a[href='/recurring_transactions/new?entry_id={entry}']")
        ) >= 1
    );
}

#[tokio::test]
async fn picker_filters_by_sign_in_each_mode() {
    let app = SignedIn::admin().await;
    let account = label("depository");
    picker_entry(
        &app.db,
        account,
        "PAYCHECK DEPOSIT",
        -900,
        None,
        None,
        "standard",
        false,
    )
    .await;
    picker_entry(
        &app.db,
        account,
        "ACME POWER",
        120,
        None,
        None,
        "standard",
        false,
    )
    .await;

    let html = body(
        app.get_with("/recurring_transactions/new?picker=1", &modal())
            .await,
    )
    .await;
    assert!(html.contains("ACME POWER"));
    assert!(!html.contains("PAYCHECK DEPOSIT"));

    let html = body(
        app.get_with("/recurring_transactions/new?picker=1&income=1", &modal())
            .await,
    )
    .await;
    assert!(html.contains("PAYCHECK DEPOSIT"));
    assert!(!html.contains("ACME POWER"));
}

#[tokio::test]
async fn picker_search_matches_the_merchant_behind_a_bank_blob_entry_name() {
    let app = SignedIn::admin().await;
    let netflix = label("netflix");
    let account = label("depository");
    picker_entry(
        &app.db,
        account,
        "ACH WEB PMT 0042",
        "15.49",
        Some(netflix),
        None,
        "standard",
        false,
    )
    .await;
    picker_entry(
        &app.db,
        account,
        "UNRELATED CHARGE",
        8,
        None,
        None,
        "standard",
        false,
    )
    .await;

    let html = body(
        app.get_with("/recurring_transactions/new?picker=1&q=Netflix", &modal())
            .await,
    )
    .await;

    assert!(html.contains("ACH WEB PMT 0042"));
    assert!(!html.contains("UNRELATED CHARGE"));
}

#[tokio::test]
async fn picker_search_matches_notes() {
    let app = SignedIn::admin().await;
    let account = label("depository");
    picker_entry(
        &app.db,
        account,
        "CHECK 1042",
        300,
        None,
        Some("quarterly water bill"),
        "standard",
        false,
    )
    .await;
    picker_entry(
        &app.db,
        account,
        "CHECK 1043",
        300,
        None,
        None,
        "standard",
        false,
    )
    .await;

    let html = body(
        app.get_with(
            "/recurring_transactions/new?picker=1&q=quarterly+water",
            &modal(),
        )
        .await,
    )
    .await;

    assert!(html.contains("CHECK 1042"));
    assert!(!html.contains("CHECK 1043"));
}

#[tokio::test]
async fn picker_search_treats_like_metacharacters_as_literals() {
    let app = SignedIn::admin().await;
    let account = label("depository");
    picker_entry(
        &app.db,
        account,
        "100% Juice Co",
        6,
        None,
        None,
        "standard",
        false,
    )
    .await;
    picker_entry(
        &app.db,
        account,
        "1003 Deli",
        9,
        None,
        None,
        "standard",
        false,
    )
    .await;

    let response = app
        .get_with("/recurring_transactions/new?picker=1&q=100%25", &modal())
        .await;

    assert_eq!(status(&response), StatusCode::OK);
    let html = body(response).await;
    assert!(html.contains("100% Juice Co"));
    assert!(!html.contains("1003 Deli"));
}

#[tokio::test]
async fn picker_hides_transfers_and_excluded_entries() {
    let app = SignedIn::admin().await;
    let account = label("depository");
    picker_entry(
        &app.db,
        account,
        "CARD PAYMENT",
        200,
        None,
        None,
        "cc_payment",
        false,
    )
    .await;
    picker_entry(
        &app.db,
        account,
        "HIDDEN CHARGE",
        25,
        None,
        None,
        "standard",
        true,
    )
    .await;
    picker_entry(
        &app.db,
        account,
        "REAL CHARGE",
        25,
        None,
        None,
        "standard",
        false,
    )
    .await;

    let html = body(
        app.get_with("/recurring_transactions/new?picker=1", &modal())
            .await,
    )
    .await;

    assert!(html.contains("REAL CHARGE"));
    assert!(!html.contains("CARD PAYMENT"));
    assert!(!html.contains("HIDDEN CHARGE"));
}

// An entry already backing a bill stays listed with a chip that names the bill, once, on its row.
#[tokio::test]
async fn an_entry_already_backing_a_bill_carries_a_chip_instead_of_being_hidden() {
    let app = SignedIn::admin().await;
    let family = dylan_family();
    let account = label("depository");
    let claimed = picker_entry(
        &app.db,
        account,
        "NETFLIX.COM",
        "15.99",
        None,
        None,
        "standard",
        false,
    )
    .await;
    let series = insert_series(
        &app.db,
        SeriesInsert {
            account: Some(account),
            amount: rust_decimal::Decimal::new(1599, 2),
            manual: true,
            status: "active",
            ..SeriesInsert::bill(family, "Netflix")
        },
    )
    .await;
    let occurrence = insert_occurrence(&app.db, family, series, today()).await;
    confirmed_allocation(
        &app.db,
        occurrence,
        claimed,
        rust_decimal::Decimal::new(1599, 2),
    )
    .await;
    picker_entry(
        &app.db,
        account,
        "UNCLAIMED CHARGE",
        12,
        None,
        None,
        "standard",
        false,
    )
    .await;

    let html = body(
        app.get_with("/recurring_transactions/new?picker=1", &modal())
            .await,
    )
    .await;

    let chip = ui::i18n::t_with(
        "recurring_transactions.picker_row.claimed",
        &[("name", &"Netflix")],
    );
    assert!(html.contains(&chip));
    assert_eq!(
        html.matches(&chip).count(),
        1,
        "the chip names its bill once, on the claimed row only"
    );
}

#[tokio::test]
async fn picker_caps_at_twenty_rows_and_says_so() {
    let app = SignedIn::admin().await;
    let account = label("depository");
    for i in 0..25 {
        picker_entry(
            &app.db,
            account,
            &format!("CHARGE {i:02}"),
            5 + i,
            None,
            None,
            "standard",
            false,
        )
        .await;
    }

    let html = body(
        app.get_with("/recurring_transactions/new?picker=1", &modal())
            .await,
    )
    .await;

    let shown = (0..25)
        .filter(|i| html.contains(&format!("CHARGE {i:02}")))
        .count();
    assert_eq!(shown, 20, "picker shows exactly its cap");
    assert!(html.contains(&kernel::i18n::t_with(
        "recurring_transactions.pick_entry.showing_recent",
        &[("count", &20)],
    )));
}

#[tokio::test]
async fn picker_with_no_results_explains_and_offers_the_way_back() {
    let app = SignedIn::admin().await;

    let response = app
        .get_with(
            "/recurring_transactions/new?picker=1&q=zzz-nothing-matches",
            &modal(),
        )
        .await;

    assert_eq!(status(&response), StatusCode::OK);
    let html = body(response).await;
    assert!(html.contains("zzz-nothing-matches"));
    assert!(html.contains(&kernel::i18n::t("recurring_transactions.pick_entry.back")));
}

// --- The create dialog: covered transactions and duplicates ---------------------------------

// Clearing a payment link is about one bill; the opt-in copy must not blank the siblings' own links.
#[tokio::test]
async fn clearing_the_payment_link_never_blanks_the_siblings() {
    let app = SignedIn::admin().await;
    let family = dylan_family();
    let netflix = label("netflix");
    let source = insert_series(
        &app.db,
        SeriesInsert {
            merchant: Some(netflix),
            payment_url: Some("https://pay.example/1"),
            ..SeriesInsert::bill(family, "Twitch Tier 1")
        },
    )
    .await;
    let sibling = insert_series(
        &app.db,
        SeriesInsert {
            merchant: Some(netflix),
            payment_url: Some("https://pay.example/keep"),
            ..SeriesInsert::bill(family, "Twitch Tier 2")
        },
    )
    .await;

    let response = app
        .send(
            Method::PATCH,
            &item_path(source),
            &kv! {
                "apply_to_siblings" => 1,
                "recurring_transaction[payment_url]" => "",
            },
        )
        .await;

    assert_eq!(status(&response), StatusCode::FOUND);
    assert_eq!(payment_url_of(&app.db, source).await, None);
    assert_eq!(
        payment_url_of(&app.db, sibling).await.as_deref(),
        Some("https://pay.example/keep")
    );
}

// "Create bill" from a transaction a bill already covers names that bill and links to it.
#[tokio::test]
async fn new_from_a_transaction_a_bill_already_covers_names_that_bill_and_links_to_it() {
    let app = SignedIn::admin().await;
    let (entry, detected) =
        covered_entry_and_detected_bill(&app.db, "active", label("depository")).await;

    let response = app
        .get_with(
            &format!("/recurring_transactions/new?entry_id={entry}"),
            &modal(),
        )
        .await;

    assert_eq!(status(&response), StatusCode::OK);
    let html = body(response).await;
    assert!(html.contains(&ui::i18n::t("recurring_transactions.new.covered_title")));
    assert!(count(&html, &format!("a[href='/bills/{detected}']")) >= 1);
    assert!(
        count(
            &html,
            &format!("input[type=hidden][name=entry_id][value='{entry}']")
        ) >= 1
    );
    assert!(count(&html, "input[type=hidden][name=allow_duplicate][value='1']") >= 1);
    assert!(
        count(
            &html,
            &format!("a[href='/recurring_transactions/{detected}/confirm']")
        ) == 0
    );
}

#[tokio::test]
async fn new_from_a_deposit_a_recurring_income_covers_speaks_of_income() {
    let app = SignedIn::admin().await;
    let family = dylan_family();
    let covering = merchant(&app.db, family, "Betashares").await;
    let entry = insert_entry(
        &app.db,
        EntrySpec {
            amount: rust_decimal::Decimal::from(-1840),
            name: "ACME PAYROLL",
            merchant: Some(covering),
            ..EntrySpec::today(
                label("depository"),
                "ACME PAYROLL",
                rust_decimal::Decimal::from(-1840),
            )
        },
    )
    .await;
    let income = insert_series(
        &app.db,
        SeriesInsert {
            account: Some(label("depository")),
            merchant: Some(covering),
            bill_type: "income",
            amount: rust_decimal::Decimal::from(-1840),
            last_occurrence: month_start(-1),
            next_expected: today(),
            manual: false,
            occurrence_count: 2,
            ..SeriesInsert::bill(family, "")
        },
    )
    .await;
    // The series is nameless (a merchant-keyed income).
    set_name(&app.db, income, None).await;

    for (status_value, income_title, bill_title) in [
        ("active", "covered_income_title", "covered_title"),
        (
            "suggested",
            "covered_income_suggested_title",
            "covered_suggested_title",
        ),
    ] {
        set_status(&app.db, income, status_value).await;

        let html = body(
            app.get_with(
                &format!("/recurring_transactions/new?entry_id={entry}"),
                &modal(),
            )
            .await,
        )
        .await;

        assert!(html.contains(&ui::i18n::t(&format!(
            "recurring_transactions.new.{income_title}"
        ))));
        assert!(!html.contains(&ui::i18n::t(&format!(
            "recurring_transactions.new.{bill_title}"
        ))));
        assert!(count(&html, &format!("a[href='/bills/{income}']")) >= 1);
        assert!(html.contains(&ui::i18n::t(
            "recurring_transactions.new.covered_income_create_anyway"
        )));
    }
    let html = body(
        app.get_with(
            &format!("/recurring_transactions/new?entry_id={entry}"),
            &modal(),
        )
        .await,
    )
    .await;
    assert!(
        count(
            &html,
            &format!("a[href='/recurring_transactions/{income}/confirm']")
        ) >= 1
    );
}

// A suggestion covering the transaction is offered as a confirm, with the separate bill behind it.
#[tokio::test]
async fn new_from_a_transaction_a_suggested_bill_covers_offers_to_confirm_it() {
    let app = SignedIn::admin().await;
    let (entry, suggested) =
        covered_entry_and_detected_bill(&app.db, "suggested", label("depository")).await;

    let html = body(
        app.get_with(
            &format!("/recurring_transactions/new?entry_id={entry}"),
            &modal(),
        )
        .await,
    )
    .await;

    assert!(html.contains(&ui::i18n::t(
        "recurring_transactions.new.covered_suggested_title"
    )));
    assert!(!html.contains(&ui::i18n::t("recurring_transactions.new.covered_title")));
    // Confirming links payments within the bill's tolerance, not necessarily this one: the copy must not promise it.
    assert!(html.contains(&ui::i18n::t_with(
        "recurring_transactions.new.covered_suggested_body",
        &[("name", &"Betashares")],
    )));
    assert!(!html.contains("track this payment"));
    assert!(
        count(
            &html,
            &format!(
                "a[href='/recurring_transactions/{suggested}/confirm'][data-turbo-method='post'][data-turbo-frame='_top']"
            )
        ) >= 1
    );
    assert!(count(&html, &format!("a[href='/bills/{suggested}']")) >= 1);
    assert!(count(&html, "input[type=hidden][name=allow_duplicate][value='1']") >= 1);
}

#[tokio::test]
#[ignore = "sharing: a read-only account share; the single-user port drops writable_by and accessible_by"]
async fn a_read_only_share_is_told_about_the_suggestion_but_not_offered_the_confirm() {}

#[tokio::test]
async fn new_from_a_transaction_no_bill_covers_shows_no_warning() {
    let app = SignedIn::admin().await;
    let family = dylan_family();
    let covering = merchant(&app.db, family, "Betashares").await;
    let entry = insert_entry(
        &app.db,
        EntrySpec {
            merchant: Some(covering),
            ..EntrySpec::today(
                label("depository"),
                "FRESH CHARGE",
                rust_decimal::Decimal::from(100),
            )
        },
    )
    .await;

    let html = body(
        app.get_with(
            &format!("/recurring_transactions/new?entry_id={entry}"),
            &modal(),
        )
        .await,
    )
    .await;

    assert!(!html.contains(&ui::i18n::t("recurring_transactions.new.covered_title")));
    assert!(
        count(
            &html,
            &format!("input[type=hidden][name=entry_id][value='{entry}']")
        ) >= 1
    );
    assert_eq!(count(&html, "input[name=allow_duplicate]"), 0);
}

// The submitted fields carry only a name; the detected bill has a merchant and no name, so identity comes from the entry.
#[tokio::test]
async fn create_refuses_a_second_bill_for_a_transaction_a_merchant_keyed_bill_covers() {
    let app = SignedIn::admin().await;
    let (entry, detected) =
        covered_entry_and_detected_bill(&app.db, "active", label("depository")).await;
    let before = series_count(&app.db, dylan_family()).await;

    let response = app
        .send(
            Method::POST,
            "/recurring_transactions",
            &covered_create_form(entry),
        )
        .await;

    assert_eq!(series_count(&app.db, dylan_family()).await, before);
    assert_eq!(status(&response), StatusCode::UNPROCESSABLE_ENTITY);
    let html = body(response).await;
    assert!(html.contains(&ui::i18n::t("recurring_transactions.new.covered_title")));
    assert!(count(&html, &format!("a[href='/bills/{detected}']")) >= 1);
}

#[tokio::test]
async fn create_makes_the_separate_bill_when_asked_to() {
    let app = SignedIn::admin().await;
    let (entry, _) = covered_entry_and_detected_bill(&app.db, "active", label("depository")).await;
    let before = series_count(&app.db, dylan_family()).await;

    let response = app
        .send(
            Method::POST,
            "/recurring_transactions",
            &format!("{}&allow_duplicate=1", covered_create_form(entry)),
        )
        .await;

    assert_eq!(series_count(&app.db, dylan_family()).await, before + 1);
    assert_eq!(location(&response), "/bills");
}

// The dialog only posts "1"; any other value, such as "0" or "false", is not the separate-bill choice.
#[tokio::test]
async fn create_refuses_a_covered_transaction_when_allow_duplicate_is_anything_but_1() {
    let app = SignedIn::admin().await;
    let (entry, _) = covered_entry_and_detected_bill(&app.db, "active", label("depository")).await;
    let before = series_count(&app.db, dylan_family()).await;

    for value in ["0", "false"] {
        let response = app
            .send(
                Method::POST,
                "/recurring_transactions",
                &format!("{}&allow_duplicate={value}", covered_create_form(entry)),
            )
            .await;

        assert_eq!(
            series_count(&app.db, dylan_family()).await,
            before,
            "allow_duplicate={value} skipped the check"
        );
        assert_eq!(status(&response), StatusCode::UNPROCESSABLE_ENTITY);
        let html = body(response).await;
        assert!(html.contains(&ui::i18n::t("recurring_transactions.new.covered_title")));
    }
}

#[tokio::test]
async fn a_failed_create_does_not_turn_another_allow_duplicate_value_into_the_choice() {
    let app = SignedIn::admin().await;
    let family = dylan_family();
    let covering = merchant(&app.db, family, "Betashares").await;
    let entry = insert_entry(
        &app.db,
        EntrySpec {
            merchant: Some(covering),
            ..EntrySpec::today(
                label("depository"),
                "FRESH CHARGE",
                rust_decimal::Decimal::from(100),
            )
        },
    )
    .await;

    let response = app
        .send(
            Method::POST,
            "/recurring_transactions",
            &format!(
                "{}&allow_duplicate=0",
                covered_create_form_missing_due(entry)
            ),
        )
        .await;

    assert_eq!(status(&response), StatusCode::UNPROCESSABLE_ENTITY);
    let html = body(response).await;
    assert!(
        count(
            &html,
            &format!("input[type=hidden][name=entry_id][value='{entry}']")
        ) >= 1
    );
    assert_eq!(count(&html, "input[name=allow_duplicate]"), 0);
}

#[tokio::test]
async fn create_from_a_transaction_no_bill_covers_still_saves() {
    let app = SignedIn::admin().await;
    let family = dylan_family();
    let covering = merchant(&app.db, family, "Betashares").await;
    let entry = insert_entry(
        &app.db,
        EntrySpec {
            merchant: Some(covering),
            ..EntrySpec::today(
                label("depository"),
                "FRESH CHARGE",
                rust_decimal::Decimal::from(100),
            )
        },
    )
    .await;
    let before = series_count(&app.db, family).await;

    let response = app
        .send(
            Method::POST,
            "/recurring_transactions",
            &covered_create_form(entry),
        )
        .await;

    assert_eq!(series_count(&app.db, family).await, before + 1);
    assert_eq!(location(&response), "/bills");
}

// A separate-bill choice survives a validation error, so fixing the error and resubmitting is not refused again.
#[tokio::test]
async fn a_failed_create_keeps_the_separate_bill_choice_on_the_re_render() {
    let app = SignedIn::admin().await;
    let (entry, _) = covered_entry_and_detected_bill(&app.db, "active", label("depository")).await;
    let before = series_count(&app.db, dylan_family()).await;

    let response = app
        .send(
            Method::POST,
            "/recurring_transactions",
            &format!(
                "{}&allow_duplicate=1",
                covered_create_form_missing_due(entry)
            ),
        )
        .await;

    assert_eq!(series_count(&app.db, dylan_family()).await, before);
    assert_eq!(status(&response), StatusCode::UNPROCESSABLE_ENTITY);
    let html = body(response).await;
    assert!(html.contains(&ui::html::escape(&ui::i18n::t(
        "recurring_transactions.create.due_date_required"
    ))));
    assert!(
        count(
            &html,
            &format!("input[type=hidden][name=entry_id][value='{entry}']")
        ) >= 1
    );
    assert!(count(&html, "input[type=hidden][name=allow_duplicate][value='1']") >= 1);
}

#[tokio::test]
async fn a_failed_create_that_never_chose_a_separate_bill_does_not_gain_the_choice() {
    let app = SignedIn::admin().await;
    let family = dylan_family();
    let covering = merchant(&app.db, family, "Betashares").await;
    let entry = insert_entry(
        &app.db,
        EntrySpec {
            merchant: Some(covering),
            ..EntrySpec::today(
                label("depository"),
                "FRESH CHARGE",
                rust_decimal::Decimal::from(100),
            )
        },
    )
    .await;

    let response = app
        .send(
            Method::POST,
            "/recurring_transactions",
            &covered_create_form_missing_due(entry),
        )
        .await;

    assert_eq!(status(&response), StatusCode::UNPROCESSABLE_ENTITY);
    let html = body(response).await;
    assert!(
        count(
            &html,
            &format!("input[type=hidden][name=entry_id][value='{entry}']")
        ) >= 1
    );
    assert_eq!(count(&html, "input[name=allow_duplicate]"), 0);
}

// Two submissions from one transaction must not both save: the check and the save hold the entry lock.
// The lock is held elsewhere, so the create must wait for it before it checks and saves.
#[tokio::test]
async fn create_checks_for_a_covering_bill_and_saves_while_holding_the_entry_lock() {
    let app = SignedIn::admin().await;
    let family = dylan_family();
    let covering = merchant(&app.db, family, "Betashares").await;
    let entry = insert_entry(
        &app.db,
        EntrySpec {
            merchant: Some(covering),
            ..EntrySpec::today(
                label("depository"),
                "FRESH CHARGE",
                rust_decimal::Decimal::from(100),
            )
        },
    )
    .await;
    let before = series_count(&app.db, family).await;

    let holder = hold_entry_lock(&app.db, entry).await;
    let create_form = covered_create_form(entry);
    let mut pending = Box::pin(app.send(Method::POST, "/recurring_transactions", &create_form));
    let early = tokio::time::timeout(std::time::Duration::from_millis(300), &mut pending).await;
    assert!(
        early.is_err(),
        "the create ran while another session held the entry lock"
    );
    holder.commit().await.expect("lock released");
    let response = pending.await;
    assert_eq!(status(&response), StatusCode::FOUND);

    assert_eq!(series_count(&app.db, family).await, before + 1);
}

// The save is inside the lock's transaction, so a unique-index collision must still come back as a 422.
#[tokio::test]
async fn create_under_the_lock_still_reports_an_existing_bill_with_the_same_identity() {
    let app = SignedIn::admin().await;
    let family = dylan_family();
    let covering = merchant(&app.db, family, "Betashares").await;
    let entry = insert_entry(
        &app.db,
        EntrySpec {
            merchant: Some(covering),
            ..EntrySpec::today(
                label("depository"),
                "FRESH CHARGE",
                rust_decimal::Decimal::from(100),
            )
        },
    )
    .await;
    insert_series(
        &app.db,
        SeriesInsert {
            account: Some(label("depository")),
            amount: rust_decimal::Decimal::from(100),
            // The identity stamp Sure writes: BigDecimal("100").to_s("F") is "100.0".
            dedup_scope: Some("100.0".to_string()),
            occurrence_count: 0,
            ..SeriesInsert::bill(family, "Household Plan")
        },
    )
    .await;
    let before = series_count(&app.db, family).await;

    let response = app
        .send(
            Method::POST,
            "/recurring_transactions",
            &kv! {
                "entry_id" => entry,
                "recurring_transaction[name]" => "Household Plan",
                "recurring_transaction[amount]" => "100",
                "recurring_transaction[account_id]" => label("depository"),
                "recurring_transaction[first_due_on]" => (today() + chrono::Duration::days(30)),
                "recurring_transaction[frequency_preset]" => "monthly",
            },
        )
        .await;

    assert_eq!(series_count(&app.db, family).await, before);
    assert_eq!(status(&response), StatusCode::UNPROCESSABLE_ENTITY);
    let html = body(response).await;
    assert!(html.contains(&ui::i18n::t("recurring_transactions.create.already_exists")));
}

// --- The bills-era actions behind the preview gate -------------------------------------------

#[tokio::test]
async fn the_bills_era_actions_sit_behind_the_preview_gate() {
    let app = SignedIn::admin().await;
    app.disable_preview().await;
    let series = fixture_series(&app.db).await;

    let response = app.get("/recurring_transactions/new").await;
    assert_eq!(location(&response), "/");

    let family = dylan_family();
    let before = series_count(&app.db, family).await;
    let response = app
        .send(
            Method::POST,
            "/recurring_transactions",
            &kv! {
                "recurring_transaction[name]" => "Gated",
                "recurring_transaction[amount]" => 10,
                "recurring_transaction[first_due_on]" => today(),
                "recurring_transaction[frequency_preset]" => "monthly",
            },
        )
        .await;
    assert_eq!(series_count(&app.db, family).await, before);
    assert_eq!(location(&response), "/");

    let name_before = name_of(&app.db, series.id).await;
    let response = app
        .send(
            Method::PATCH,
            &item_path(series.id),
            &form(&[("recurring_transaction[name]", "Renamed")]),
        )
        .await;
    assert_eq!(location(&response), "/");
    assert_eq!(name_of(&app.db, series.id).await, name_before);

    let suggestion = insert_series(
        &app.db,
        SeriesInsert {
            status: "suggested",
            manual: false,
            ..SeriesInsert::bill(family, "Maybe A Bill")
        },
    )
    .await;
    let response = app
        .post(&format!("/recurring_transactions/{suggestion}/confirm"))
        .await;
    assert_eq!(location(&response), "/");
    assert_eq!(status_of(&app.db, suggestion).await, "suggested");
}

// --- Sharing: per-account read-only shares (single user; kept by name) ---------------------------

#[tokio::test]
#[ignore = "sharing: a read-only account share; the single-user port drops accessible_by and writable_by"]
async fn picker_never_shows_an_account_the_member_was_not_given_even_on_exact_match() {}

#[tokio::test]
#[ignore = "sharing: a read-only account share; the single-user port drops accessible_by and writable_by"]
async fn a_read_only_account_share_can_see_but_not_mutate_a_series() {}

#[tokio::test]
#[ignore = "sharing: a read-only account share; the single-user port drops accessible_by and writable_by"]
async fn an_accountless_series_carries_no_account_write_gate() {}

#[tokio::test]
#[ignore = "sharing: a read-only account share; the single-user port drops accessible_by and writable_by"]
async fn a_read_only_account_cannot_become_a_series_destination() {}

#[tokio::test]
#[ignore = "sharing: a read-only account share; the single-user port drops accessible_by and writable_by"]
async fn the_sibling_copy_skips_series_on_accounts_the_user_cannot_write() {}
