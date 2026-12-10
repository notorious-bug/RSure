//! Port of `test/helpers/recurring_transactions_helper_test.rb` (WS-23b, task P1b).
//!
//! Sure tests the helper functions directly. Here they are private to the crate, so each test reads
//! the same options off the rendered edit form, which is where the helpers' output lands.

mod common;

#[path = "common/p1.rs"]
mod p1;

use chrono::Utc;
use feat_recurring::engine::recurrence_rule::LAST;
use kernel::db::Db;
use p1::*;
use scraper::Selector;
use uuid::Uuid;

fn modal() -> [(&'static str, &'static str); 1] {
    [("Turbo-Frame", "modal")]
}

const DAY_SELECT: &str = "select[name='recurring_transaction[frequency_day_of_month]']";
const PRESET_SELECT: &str = "select[name='recurring_transaction[frequency_preset]']";

/// `FrequencyPreset::PRESETS`, in Sure's order.
const PRESETS: [&str; 8] = [
    "once",
    "monthly",
    "weekly",
    "biweekly",
    "semimonthly",
    "quarterly",
    "semiannual",
    "annual",
];

fn option_values(html: &str, select: &str) -> Vec<String> {
    let options = Selector::parse(&format!("{select} option")).expect("a selector");
    document(html)
        .select(&options)
        .filter_map(|option| option.value().attr("value").map(str::to_string))
        .collect()
}

async fn edit_page(app: &SignedIn, series: Uuid, query: &str) -> String {
    body(
        app.get_with(
            &format!("/recurring_transactions/{series}/edit{query}"),
            &modal(),
        )
        .await,
    )
    .await
}

// The day picker follows the active locale's ordinals, as Sure's localized_ordinal does.
#[tokio::test]
async fn day_options_follow_the_locales_ordinals() {
    let app = SignedIn::admin().await;
    let series = fixture_series(&app.db).await.id;

    let english = edit_page(&app, series, "").await;
    assert_eq!(
        text_of(&english, &format!("{DAY_SELECT} option")).as_deref(),
        Some("1st")
    );

    let catalan = edit_page(&app, series, "?locale=ca").await;
    assert_eq!(
        text_of(&catalan, &format!("{DAY_SELECT} option")).as_deref(),
        Some("1r")
    );

    let spanish = edit_page(&app, series, "?locale=es").await;
    assert_eq!(
        text_of(&spanish, &format!("{DAY_SELECT} option")).as_deref(),
        Some("1")
    );
}

// The named presets come first; custom appears only when the series has a custom cadence, and the
// interval option always closes the list.
#[tokio::test]
async fn the_two_custom_options_follow_the_named_presets_together() {
    let app = SignedIn::admin().await;
    let series = fixture_series(&app.db).await.id;

    let plain = option_values(&edit_page(&app, series, "").await, PRESET_SELECT);
    assert_eq!(plain.last().map(String::as_str), Some("interval"));

    insert_third_friday_rule(&app.db, series).await;
    let custom = option_values(&edit_page(&app, series, "").await, PRESET_SELECT);
    let named: Vec<String> = PRESETS.iter().map(|preset| preset.to_string()).collect();
    assert_eq!(custom[..PRESETS.len()].to_vec(), named);
    assert_eq!(custom[PRESETS.len()..].to_vec(), vec!["custom", "interval"]);
}

// The day list ends with the last-day sentinel, labelled as the locale says.
#[tokio::test]
async fn day_options_end_with_the_last_day_sentinel() {
    let app = SignedIn::admin().await;
    let series = fixture_series(&app.db).await.id;

    let html = edit_page(&app, series, "").await;
    let document = document(&html);
    let options = Selector::parse(&format!("{DAY_SELECT} option")).expect("a selector");
    let last = document.select(&options).next_back().expect("a day option");

    assert_eq!(last.value().attr("value"), Some(LAST.to_string().as_str()));
    assert_eq!(
        last.text().collect::<String>().trim(),
        ui::i18n::t("recurring_transactions.frequency.last_day")
    );
}

/// A monthly rule on the third Friday: a cadence the picker cannot name, so the series is custom.
async fn insert_third_friday_rule(db: &Db, series: Uuid) {
    let now = Utc::now().naive_utc();
    sqlx::query(
        "INSERT INTO recurrence_rules (recurring_transaction_id, frequency, \"interval\", weekday, weekday_ordinal, position, created_at, updated_at) \
         VALUES ($1, 'monthly', 1, 5, 3, 0, $2, $2)",
    )
    .bind(series)
    .bind(now)
    .execute(db)
    .await
    .expect("rule inserted");
}
