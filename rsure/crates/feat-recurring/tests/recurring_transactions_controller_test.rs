//! Port of `test/controllers/recurring_transactions_controller_test.rb` (WS-23b, task P1).
//! Test names follow the Sure tests; `#[ignore]` marks the ones that depend on the AI features.

mod common;

#[path = "common/p1.rs"]
mod p1;

use axum::http::{Method, StatusCode};
use chrono::{Datelike, NaiveDate};
use feat_recurring::engine::series_create;
use p1::*;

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

// Sure tests not yet ported. Each stub is ignored with the reason it is deferred.

#[tokio::test]
#[ignore = "form DOM assertions (money field, category grouping and lock) not yet ported"]
async fn the_add_form_leads_with_the_essentials_and_tucks_the_rest_away() {}

#[tokio::test]
#[ignore = "form DOM assertions (money field, category grouping and lock) not yet ported"]
async fn the_add_and_edit_forms_use_the_app_s_money_field_and_category_select() {}

#[tokio::test]
#[ignore = "form DOM assertions (money field, category grouping and lock) not yet ported"]
async fn the_bill_edit_form_groups_categories_under_their_parent_and_searches_them() {}

#[tokio::test]
#[ignore = "form DOM assertions (money field, category grouping and lock) not yet ported"]
async fn the_bill_edit_form_does_not_offer_to_create_categories_when_the_family_locked_them() {}

#[tokio::test]
#[ignore = "amount precision, price history and currency rules not yet ported"]
async fn update_refuses_an_amount_finer_than_the_column_keeps() {}

#[tokio::test]
#[ignore = "amount precision, price history and currency rules not yet ported"]
async fn update_keeps_the_previous_amount_in_the_bill_s_price_history() {}

#[tokio::test]
#[ignore = "amount precision, price history and currency rules not yet ported"]
async fn the_amount_steps_by_the_currency_never_finer_than_the_column() {}

#[tokio::test]
#[ignore = "amount precision, price history and currency rules not yet ported"]
async fn create_keeps_the_currency_picked_on_the_form() {}

#[tokio::test]
#[ignore = "edit form render not yet ported"]
async fn edit_renders_the_form() {}

#[tokio::test]
#[ignore = "turbo-frame modal rendering assertions not yet ported"]
async fn edit_responds_to_a_turbo_frame_request_with_a_single_modal_frame() {}

#[tokio::test]
#[ignore = "turbo-frame modal rendering assertions not yet ported"]
async fn a_failed_update_still_renders_a_single_modal_frame() {}

#[tokio::test]
#[ignore = "accessible_by check dropped in the single-user port"]
async fn new_ignores_a_transaction_from_an_account_the_user_was_never_given() {}

#[tokio::test]
#[ignore = "bill removal and ledger flows not yet ported"]
async fn prefilling_from_an_inflow_pre_selects_income() {}

#[tokio::test]
#[ignore = "bill removal and ledger flows not yet ported"]
async fn editing_income_keeps_bill_wording_out_of_the_dialog() {}

#[tokio::test]
#[ignore = "bill removal and ledger flows not yet ported"]
async fn removing_a_bill_never_touches_the_ledger_and_lands_back_on_bills() {}

#[tokio::test]
#[ignore = "bill removal and ledger flows not yet ported"]
async fn deleting_a_bill_from_its_own_url_lands_on_the_overview() {}

#[tokio::test]
#[ignore = "bill removal and ledger flows not yet ported"]
async fn the_add_bill_dialog_does_not_offer_to_make_it_income() {}

#[tokio::test]
#[ignore = "bill removal and ledger flows not yet ported"]
async fn the_add_income_dialog_carries_the_answer_without_asking() {}

#[tokio::test]
#[ignore = "declared-bill deletion and tombstone flows not yet ported"]
async fn a_deleted_detected_bill_does_not_come_back_on_the_next_detection_run() {}

#[tokio::test]
#[ignore = "declared-bill deletion and tombstone flows not yet ported"]
async fn a_declared_bill_is_deleted_outright() {}

#[tokio::test]
#[ignore = "declared-bill deletion and tombstone flows not yet ported"]
async fn creating_income_says_income_not_bill() {}

#[tokio::test]
#[ignore = "frequency preset apply and one-off date rules not yet ported"]
async fn create_with_a_currency_formatted_amount_re_renders_with_an_error_instead_of_crashing() {}

#[tokio::test]
#[ignore = "frequency preset apply and one-off date rules not yet ported"]
async fn update_with_an_unresolvable_account_keeps_the_current_account_and_reports_the_error() {}

#[tokio::test]
#[ignore = "frequency preset apply and one-off date rules not yet ported"]
async fn create_stamps_dedup_scope_up_front_so_tiers_fork_and_true_duplicates_collide() {}

#[tokio::test]
#[ignore = "frequency preset apply and one-off date rules not yet ported"]
async fn creating_a_bill_with_frequency_once_schedules_that_date_and_no_other() {}

#[tokio::test]
#[ignore = "frequency preset apply and one-off date rules not yet ported"]
async fn a_one_off_dated_in_the_past_still_materializes_and_its_date_can_move() {}

#[tokio::test]
#[ignore = "frequency preset apply and one-off date rules not yet ported"]
async fn switching_a_repeating_bill_to_once_without_a_date_uses_its_current_due_date() {}

#[tokio::test]
#[ignore = "frequency preset apply and one-off date rules not yet ported"]
async fn moving_a_paid_one_off_is_refused_and_does_not_add_a_second_occurrence() {}

#[tokio::test]
#[ignore = "installment cap and progress engine seam not yet ported"]
async fn marking_a_bill_as_an_installment_plan_caps_its_occurrences_and_tracks_progress() {}

#[tokio::test]
#[ignore = "update frequency rules not yet ported"]
async fn update_applies_a_frequency_preset_as_recurrence_rules() {}

#[tokio::test]
#[ignore = "update frequency rules not yet ported"]
async fn moving_a_paid_bill_s_due_day_twice_keeps_its_cycle_to_one_occurrence() {}

#[tokio::test]
#[ignore = "update frequency rules not yet ported"]
async fn update_with_an_unchanged_frequency_does_not_rewrite_the_rules() {}

#[tokio::test]
#[ignore = "update frequency rules not yet ported"]
async fn update_with_an_incomplete_frequency_re_renders_the_form() {}

#[tokio::test]
#[ignore = "update frequency rules not yet ported"]
async fn update_applies_a_custom_interval_as_one_rule_every_n_units() {}

#[tokio::test]
#[ignore = "update frequency rules not yet ported"]
async fn update_with_an_out_of_range_interval_re_renders_without_touching_the_rules() {}

#[tokio::test]
#[ignore = "update frequency rules not yet ported"]
async fn edit_pre_fills_a_custom_interval() {}

#[tokio::test]
#[ignore = "payment-link, autopay and sibling copy not yet ported"]
async fn update_rejects_a_non_http_scheme_instead_of_storing_it() {}

#[tokio::test]
#[ignore = "payment-link, autopay and sibling copy not yet ported"]
async fn update_saves_autopay_and_notes() {}

#[tokio::test]
#[ignore = "payment-link, autopay and sibling copy not yet ported"]
async fn update_can_turn_autopay_back_off() {}

#[tokio::test]
#[ignore = "payment-link, autopay and sibling copy not yet ported"]
async fn update_clears_the_payment_link_when_submitted_blank() {}

#[tokio::test]
#[ignore = "payment-link, autopay and sibling copy not yet ported"]
async fn update_copies_the_payment_link_to_sibling_bills_of_the_same_merchant_when_asked() {}

#[tokio::test]
#[ignore = "payment-link, autopay and sibling copy not yet ported"]
async fn update_copies_the_payment_link_to_name_matched_siblings_when_there_is_no_merchant() {}

#[tokio::test]
#[ignore = "payment-link, autopay and sibling copy not yet ported"]
async fn update_does_not_touch_siblings_unless_asked() {}

#[tokio::test]
#[ignore = "cross-family isolation depends on family-scope checks not yet ported"]
async fn update_cannot_reach_another_family_s_recurring_transaction() {}

#[tokio::test]
#[ignore = "edit field persistence not yet ported"]
async fn the_edit_dialog_exposes_name_amount_and_account() {}

#[tokio::test]
#[ignore = "edit field persistence not yet ported"]
async fn updating_name_amount_and_account_persists_all_three() {}

#[tokio::test]
#[ignore = "accessible_by check dropped in the single-user port"]
async fn a_bill_cannot_be_pointed_at_an_account_the_user_cannot_reach() {}

#[tokio::test]
#[ignore = "edit field persistence not yet ported"]
async fn editing_an_income_series_keeps_its_negative_sign() {}

#[tokio::test]
#[ignore = "edit field persistence not yet ported"]
async fn the_edit_form_shows_an_income_amount_as_a_positive_magnitude() {}

#[tokio::test]
#[ignore = "edit field persistence not yet ported"]
async fn the_edit_form_shows_a_bill_amount_as_it_is_stored() {}

#[tokio::test]
#[ignore = "edit field persistence not yet ported"]
async fn renaming_a_detected_bill_seeds_the_field_and_takes_effect() {}

#[tokio::test]
#[ignore = "confirm and activation history reconstruction (engine seam) not yet ported"]
async fn confirming_from_the_bills_page_returns_there_and_reconstructs_the_bill_s_history() {}

#[tokio::test]
#[ignore = "confirm and activation history reconstruction (engine seam) not yet ported"]
async fn confirming_while_a_pipeline_holds_the_family_lock_queues_the_history_instead_of_dropping_it()
 {
}

#[tokio::test]
#[ignore = "confirm and activation history reconstruction (engine seam) not yet ported"]
async fn confirming_a_detected_bill_leaves_other_bills_past_rows_alone() {}

#[tokio::test]
#[ignore = "confirm and activation history reconstruction (engine seam) not yet ported"]
async fn confirming_an_already_active_bill_queues_nothing() {}

#[tokio::test]
#[ignore = "confirm and activation history reconstruction (engine seam) not yet ported"]
async fn toggling_a_detected_bill_on_links_its_past_payments() {}

#[tokio::test]
#[ignore = "confirm and activation history reconstruction (engine seam) not yet ported"]
async fn toggling_a_detected_bill_on_succeeds_when_reconstructing_its_history_fails() {}

#[tokio::test]
#[ignore = "confirm and activation history reconstruction (engine seam) not yet ported"]
async fn toggling_a_detected_bill_on_still_links_its_past_payments_when_regenerating_its_future_fails()
 {
}

#[tokio::test]
#[ignore = "confirm and activation history reconstruction (engine seam) not yet ported"]
async fn toggling_a_detected_bill_on_links_an_early_payment_to_the_upcoming_occurrence() {}

#[tokio::test]
#[ignore = "confirm and activation history reconstruction (engine seam) not yet ported"]
async fn resuming_a_paused_bill_does_not_reconstruct_its_history() {}

#[tokio::test]
#[ignore = "confirm and activation history reconstruction (engine seam) not yet ported"]
async fn confirming_twice_does_not_double_anything() {}

#[tokio::test]
#[ignore = "picker filters, search and caps not yet ported (service implemented, tests pending)"]
async fn the_add_dialog_links_to_the_picker_whether_or_not_detection_found_anything() {}

#[tokio::test]
#[ignore = "picker filters, search and caps not yet ported (service implemented, tests pending)"]
async fn picker_lists_recent_outflows_as_prefill_links() {}

#[tokio::test]
#[ignore = "picker filters, search and caps not yet ported (service implemented, tests pending)"]
async fn picker_filters_by_sign_in_each_mode() {}

#[tokio::test]
#[ignore = "picker filters, search and caps not yet ported (service implemented, tests pending)"]
async fn picker_search_matches_the_merchant_behind_a_bank_blob_entry_name() {}

#[tokio::test]
#[ignore = "picker filters, search and caps not yet ported (service implemented, tests pending)"]
async fn picker_search_matches_notes() {}

#[tokio::test]
#[ignore = "picker filters, search and caps not yet ported (service implemented, tests pending)"]
async fn picker_search_treats_like_metacharacters_as_literals() {}

#[tokio::test]
#[ignore = "picker filters, search and caps not yet ported (service implemented, tests pending)"]
async fn picker_hides_transfers_and_excluded_entries() {}

#[tokio::test]
#[ignore = "picker filters, search and caps not yet ported (service implemented, tests pending)"]
async fn picker_never_shows_an_account_the_member_was_not_given_even_on_exact_match() {}

#[tokio::test]
#[ignore = "picker filters, search and caps not yet ported (service implemented, tests pending)"]
async fn an_entry_already_backing_a_bill_carries_a_chip_instead_of_being_hidden() {}

#[tokio::test]
#[ignore = "picker filters, search and caps not yet ported (service implemented, tests pending)"]
async fn picker_caps_at_twenty_rows_and_says_so() {}

#[tokio::test]
#[ignore = "picker filters, search and caps not yet ported (service implemented, tests pending)"]
async fn picker_with_no_results_explains_and_offers_the_way_back() {}

#[tokio::test]
#[ignore = "bills-era preview gate assertions not yet ported"]
async fn the_bills_era_actions_sit_behind_the_preview_gate() {}

#[tokio::test]
#[ignore = "read-only account share tests: accessible_by and writable_by dropped in the single-user port"]
async fn a_read_only_account_share_can_see_but_not_mutate_a_series() {}

#[tokio::test]
#[ignore = "read-only account share tests: accessible_by and writable_by dropped in the single-user port"]
async fn an_accountless_series_carries_no_account_write_gate() {}

#[tokio::test]
#[ignore = "read-only account share tests: accessible_by and writable_by dropped in the single-user port"]
async fn a_read_only_account_cannot_become_a_series_destination() {}

#[tokio::test]
#[ignore = "read-only account share tests: accessible_by and writable_by dropped in the single-user port"]
async fn clearing_the_payment_link_never_blanks_the_siblings() {}

#[tokio::test]
#[ignore = "read-only account share tests: accessible_by and writable_by dropped in the single-user port"]
async fn the_sibling_copy_skips_series_on_accounts_the_user_cannot_write() {}

#[tokio::test]
#[ignore = "covered-transaction warning copy not yet ported"]
async fn new_from_a_transaction_a_bill_already_covers_names_that_bill_and_links_to_it() {}

#[tokio::test]
#[ignore = "covered-transaction warning copy not yet ported"]
async fn new_from_a_deposit_a_recurring_income_covers_speaks_of_income() {}

#[tokio::test]
#[ignore = "covered-transaction warning copy not yet ported"]
async fn new_from_a_transaction_a_suggested_bill_covers_offers_to_confirm_it() {}

#[tokio::test]
#[ignore = "covered-transaction warning copy not yet ported"]
async fn a_read_only_share_is_told_about_the_suggestion_but_not_offered_the_confirm() {}

#[tokio::test]
#[ignore = "covered-transaction warning copy not yet ported"]
async fn new_from_a_transaction_no_bill_covers_shows_no_warning() {}

#[tokio::test]
#[ignore = "covered-transaction duplicate guard tests not yet ported"]
async fn create_refuses_a_second_bill_for_a_transaction_a_merchant_keyed_bill_covers() {}

#[tokio::test]
#[ignore = "covered-transaction duplicate guard tests not yet ported"]
async fn create_makes_the_separate_bill_when_asked_to() {}

#[tokio::test]
#[ignore = "covered-transaction duplicate guard tests not yet ported"]
async fn create_refuses_a_covered_transaction_when_allow_duplicate_is_anything_but_1() {}

#[tokio::test]
#[ignore = "covered-transaction duplicate guard tests not yet ported"]
async fn a_failed_create_does_not_turn_another_allow_duplicate_value_into_the_choice() {}

#[tokio::test]
#[ignore = "covered-transaction duplicate guard tests not yet ported"]
async fn create_from_a_transaction_no_bill_covers_still_saves() {}

#[tokio::test]
#[ignore = "covered-transaction duplicate guard tests not yet ported"]
async fn a_failed_create_keeps_the_separate_bill_choice_on_the_re_render() {}

#[tokio::test]
#[ignore = "covered-transaction duplicate guard tests not yet ported"]
async fn a_failed_create_that_never_chose_a_separate_bill_does_not_gain_the_choice() {}

#[tokio::test]
#[ignore = "covered-transaction duplicate guard tests not yet ported"]
async fn create_checks_for_a_covering_bill_and_saves_while_holding_the_entry_lock() {}

#[tokio::test]
#[ignore = "entry-lock create test not yet ported"]
async fn create_under_the_lock_still_reports_an_existing_bill_with_the_same_identity() {}
