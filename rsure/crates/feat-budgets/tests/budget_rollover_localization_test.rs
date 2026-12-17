//! Port of Sure's `BudgetRolloverLocalizationTest` (`test/controllers/budget_rollover_localization_test.rb`).
//!
//! Ported: all four tests. Sure's setup gives the line `rollover_enabled: true`, so every test
//! here does.
mod common;
mod web_support;

use chrono::{Datelike, Months, NaiveDate, Utc};
use common::{dec, label, today};
use kernel::db::Db;
use kernel::i18n::{has_key, t_in_with};
use uuid::Uuid;
use web_support::{
    ADMIN, SignedIn, body, document, dylan_family, insert_budget, insert_budget_category,
    matches_in_line, rails_text, select_count, select_texts, status,
};

use axum::http::StatusCode;

/// The first day of the current month, the start of `budgets(:one)`.
fn this_month() -> NaiveDate {
    let today = Utc::now().date_naive();
    NaiveDate::from_ymd_opt(today.year(), today.month(), 1).unwrap()
}

/// The first day of the month before this one.
fn previous_month() -> NaiveDate {
    this_month().checked_sub_months(Months::new(1)).unwrap()
}

/// `budget_budget_categories_path(budgets(:one))`.
fn wizard_path() -> String {
    format!(
        "/budgets/{}/budget_categories",
        feat_budgets::budget::date_to_param(this_month())
    )
}

/// `Category.create! name:, color:, family:` for a family's own category.
async fn category(db: &Db, family: Uuid, name: &str, color: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO categories (family_id, name, color, lucide_icon, created_at, updated_at) \
         VALUES ($1, $2, $3, 'shapes', now(), now()) RETURNING id",
    )
    .bind(family)
    .bind(name)
    .bind(color)
    .fetch_one(db)
    .await
    .expect("category inserted")
}

/// Sets the signed-in user's locale.
async fn set_locale(db: &Db, locale: &str) {
    sqlx::query("UPDATE users SET locale = $1 WHERE id = $2")
        .bind(locale)
        .bind(label(ADMIN))
        .execute(db)
        .await
        .expect("locale updated");
}

/// Sets the budget's rollover flag on a line.
async fn enable_rollover(db: &Db, line: Uuid) {
    sqlx::query("UPDATE budget_categories SET rollover_enabled = true WHERE id = $1")
        .bind(line)
        .execute(db)
        .await
        .expect("rollover enabled");
}

/// Sure: test/controllers/budget_rollover_localization_test.rb: "German rollover translations exist without fallback and preserve the amount"
#[test]
fn german_rollover_translations_exist_without_fallback_and_preserve_the_amount() {
    kernel::i18n::ensure_loaded();
    let amount = "25,00 €";
    let expected = [
        ("budget_category.rolled_over", "+25,00 € übertragen"),
        ("budget_category_form.rollover_label", "Übertrag"),
        (
            "budget_category_form.rollover_title",
            "Nicht ausgegebenes Geld dieser Kategorie in den nächsten Monat übertragen",
        ),
        ("show.rolled_over", "Übertragen"),
    ];
    for (key, text) in expected {
        let full_key = format!("budget_categories.{key}");
        assert!(has_key("de", &full_key), "{full_key} missing in de");
        assert_eq!(
            t_in_with(
                "de",
                &full_key,
                &[("amount", &amount as &dyn std::fmt::Display)]
            ),
            text
        );
    }
}

/// Sure: test/controllers/budget_rollover_localization_test.rb: "German category form renders the rollover label and tooltip"
#[tokio::test]
async fn german_category_form_renders_the_rollover_label_and_tooltip() {
    let browser = SignedIn::admin().await;
    let db = &*browser.db;
    let category = category(db, dylan_family(), "Synthetic rollover category", "#4da568").await;
    let line = insert_budget_category(db, label("one"), category, dec("100")).await;
    enable_rollover(db, line).await;
    set_locale(db, "de").await;

    // The test router does not mount kernel's `localize` middleware; the locale is set here.
    let response = kernel::i18n::scope("de", browser.get(&wizard_path())).await;

    assert_eq!(status(&response), StatusCode::OK);
    let doc = document(&body(response).await);
    let labels = select_texts(&doc, "label");
    assert!(labels.iter().any(|text| text == "Übertrag"), "{labels:?}");
    assert!(
        select_count(
            &doc,
            "div[title=\"Nicht ausgegebenes Geld dieser Kategorie in den nächsten Monat übertragen\"]"
        ) > 0
    );
}

/// Sure: test/controllers/budget_rollover_localization_test.rb: "German category detail renders the carried amount label"
#[tokio::test]
async fn german_category_detail_renders_the_carried_amount_label() {
    let browser = SignedIn::admin().await;
    let db = &*browser.db;
    let family = dylan_family();
    let category = category(db, family, "Synthetic rollover category", "#4da568").await;
    let line = insert_budget_category(db, label("one"), category, dec("100")).await;
    enable_rollover(db, line).await;
    set_locale(db, "de").await;

    let previous = insert_budget(db, family, previous_month()).await;
    sqlx::query("UPDATE budgets SET budgeted_spending = 25, expected_income = 100 WHERE id = $1")
        .bind(previous)
        .execute(db)
        .await
        .unwrap();
    let previous_line = insert_budget_category(db, previous, category, dec("25")).await;
    enable_rollover(db, previous_line).await;

    let response =
        kernel::i18n::scope("de", browser.get(&format!("{}/{line}", wizard_path()))).await;

    assert_eq!(status(&response), StatusCode::OK);
    let dts = select_texts(&document(&body(response).await), "dt");
    assert!(dts.iter().any(|text| text == "Übertragen"), "{dts:?}");

    let response = kernel::i18n::scope(
        "de",
        browser.get(&format!(
            "/budgets/{}",
            feat_budgets::budget::date_to_param(today())
        )),
    )
    .await;

    assert_eq!(status(&response), StatusCode::OK);
    let page = document(&body(response).await);
    let href = format!("{}/{line}", wizard_path());
    let anchors = scraper::Selector::parse(&format!("a[href=\"{href}\"]")).expect("selector");
    let texts: Vec<String> = page.select(&anchors).map(rails_text).collect();
    assert!(
        texts
            .iter()
            .any(|text| matches_in_line(text, &["+", "25", "übertragen"])),
        "/\\+.*25.*übertragen/ on the line's card: {texts:?}"
    );
}

/// Sure: test/controllers/budget_rollover_localization_test.rb: "English category form preserves rollover copy"
#[tokio::test]
async fn english_category_form_preserves_rollover_copy() {
    let browser = SignedIn::admin().await;
    let db = &*browser.db;
    let category = category(db, dylan_family(), "Synthetic rollover category", "#4da568").await;
    let line = insert_budget_category(db, label("one"), category, dec("100")).await;
    enable_rollover(db, line).await;
    set_locale(db, "en").await;

    let response = browser.get(&wizard_path()).await;

    assert_eq!(status(&response), StatusCode::OK);
    let doc = document(&body(response).await);
    let labels = select_texts(&doc, "label");
    assert!(labels.iter().any(|text| text == "Rollover"), "{labels:?}");
    assert!(
        select_count(
            &doc,
            "div[title=\"Keep this category's unspent money from one month to the next\"]"
        ) > 0
    );
}
