//! Port of `test/controllers/recurring_transactions_controller_test.rb` (WS-23b, task P1).
//! Test names follow the Sure tests; `#[ignore]` marks the ones that depend on the AI features.

mod common;

#[path = "common/p1.rs"]
mod p1;

use axum::http::{Method, StatusCode};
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
