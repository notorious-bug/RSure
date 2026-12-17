//! Snapshot coverage of the budget pages' markup. These have no Sure counterpart: the Rails suite
//! asserts on fragments, and these pin the whole rendered page so a markup change shows up in review.
//!
//! The current month's name and year are masked, so the snapshots do not change with the calendar.

mod common;
mod web_support;

use chrono::Datelike;
use web_support::{SignedIn, body, redact_volatile};

use common::today;

/// Masks the current month's English name and year, which change with the calendar, and the random
/// eight-hex ids that the popover and tabs components put after their `popover-` and `tabs-` prefixes.
fn mask_current_month(html: &str) -> String {
    let today = today();
    let month = today.format("%B").to_string();
    let abbr = today.format("%b").to_string();
    let year = today.year().to_string();
    mask_random_ids(&redact_volatile(html), &["popover-", "tabs-"])
        .replace(&month, "MONTH")
        .replace(&abbr, "MON")
        .replace(&year, "YEAR")
}

/// Replaces the eight characters after each `prefix` when they are hex digits.
fn mask_random_ids(html: &str, prefixes: &[&str]) -> String {
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some((at, prefix)) = prefixes
        .iter()
        .filter_map(|prefix| rest.find(prefix).map(|at| (at, *prefix)))
        .min_by_key(|(at, _)| *at)
    {
        let cut = at + prefix.len();
        out.push_str(&rest[..cut]);
        rest = &rest[cut..];
        let hex = rest.chars().take(8).all(|c| c.is_ascii_hexdigit());
        if hex && rest.len() >= 8 {
            out.push_str("HEX8");
            rest = &rest[8..];
        }
    }
    out.push_str(rest);
    out
}

#[tokio::test]
async fn picker_for_a_fixed_year() {
    let browser = SignedIn::admin().await;

    let response = browser.get("/budgets/picker?year=2026").await;

    insta::assert_snapshot!("picker_2026", redact_volatile(&body(response).await));
}

#[tokio::test]
async fn edit_setup_page_for_the_current_month() {
    let browser = SignedIn::admin().await;
    let path = format!(
        "/budgets/{}/edit",
        feat_budgets::budget::date_to_param(today())
    );

    let response = browser.get(&path).await;

    insta::assert_snapshot!("edit_setup", mask_current_month(&body(response).await));
}

#[tokio::test]
async fn show_page_for_the_current_month() {
    let browser = SignedIn::admin().await;
    let path = format!("/budgets/{}", feat_budgets::budget::date_to_param(today()));

    let response = browser.get(&path).await;

    insta::assert_snapshot!(
        "show_current_month",
        mask_current_month(&body(response).await)
    );
}
