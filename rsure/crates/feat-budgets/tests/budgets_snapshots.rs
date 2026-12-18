//! Snapshot coverage of the budget pages' markup. These have no Sure counterpart: the Rails suite
//! asserts on fragments, and these pin the whole rendered page so a markup change shows up in review.
//!
//! The current month's name and year are masked, so the snapshots do not change with the calendar.

mod common;
mod web_support;

use chrono::Datelike;
use web_support::{SignedIn, body, redact_volatile};

use common::today;

/// Masks the current month's English name and year, which change with the calendar, the suggested
/// daily spend with the days left in the month, and the random eight-hex ids that the popover and tabs
/// components put after their `popover-` and `tabs-` prefixes.
fn mask_current_month(html: &str) -> String {
    let today = today();
    let month = today.format("%B").to_string();
    let abbr = today.format("%b").to_string();
    let year = today.year().to_string();
    mask_uuids(&mask_random_ids(
        &mask_daily_spend(&redact_volatile(html)),
        &["popover-", "tabs-"],
    ))
    .replace(&month, "MONTH")
    .replace(&abbr, "MON")
    .replace(&year, "YEAR")
}

/// Masks the figures of "$X suggested per day for N remaining days": the amount is the budget over
/// the days left, so both change with the date.
fn mask_daily_spend(html: &str) -> String {
    const SUFFIX: &str = " suggested per day for ";
    const UNIT: &str = " remaining days";
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(at) = rest.find(SUFFIX) {
        let amount_start = rest[..at].rfind('>').map_or(0, |open| open + 1);
        let days_start = at + SUFFIX.len();
        let Some(days_len) = rest[days_start..].find(UNIT) else {
            break;
        };
        out.push_str(&rest[..amount_start]);
        out.push_str("AMOUNT");
        out.push_str(SUFFIX);
        out.push_str("DAYS");
        rest = &rest[days_start + days_len..];
    }
    out.push_str(rest);
    out
}

/// Every UUID: sessions, donut segments and budget lines are created anew on each run.
fn mask_uuids(html: &str) -> String {
    let is_uuid = |text: &str| {
        text.len() == 36
            && text.char_indices().all(|(at, c)| match at {
                8 | 13 | 18 | 23 => c == '-',
                _ => c.is_ascii_hexdigit(),
            })
    };
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while !rest.is_empty() {
        match rest.get(..36) {
            Some(head) if is_uuid(head) => {
                out.push_str("UUID");
                rest = &rest[36..];
            }
            _ => {
                let mut chars = rest.chars();
                out.extend(chars.next());
                rest = chars.as_str();
            }
        }
    }
    out
}

/// Replaces the run of hex digits after each `prefix`; its length varies from run to run.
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
        let len = rest
            .find(|c: char| !c.is_ascii_hexdigit())
            .unwrap_or(rest.len());
        if len > 0 {
            out.push_str("HEX");
            rest = &rest[len..];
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
