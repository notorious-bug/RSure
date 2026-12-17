//! Snapshots of the categories wizard and the category drawer, with the volatile values masked by
//! `redact_volatile`. Sure has no snapshot tests; these pin the markup the views produce so a
//! change to a partial shows up in review.
mod common;
mod web_support;

use chrono::{Datelike, NaiveDate, Utc};
use common::{dec, label};
use kernel::db::Db;
use uuid::Uuid;
use web_support::{SignedIn, body, dylan_family, insert_budget_category, redact_volatile};

/// Masks what changes between runs beyond `redact_volatile`: record ids (line, category and
/// session UUIDs) and the popover ids the layout derives from them.
fn mask_ids(html: &str) -> String {
    let is_hex = |b: u8| b.is_ascii_hexdigit();
    let is_uuid = |bytes: &[u8]| {
        bytes.len() >= 36
            && bytes[..36].iter().enumerate().all(|(i, &b)| match i {
                8 | 13 | 18 | 23 => b == b'-',
                _ => is_hex(b),
            })
    };
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while !rest.is_empty() {
        if is_uuid(rest.as_bytes()) {
            out.push_str("UUID");
            rest = &rest[36..];
        } else if let Some(after) = rest.strip_prefix("popover-") {
            let hex = after.bytes().take_while(|&b| is_hex(b)).count();
            out.push_str("popover-POPOVER");
            rest = &after[hex..];
        } else {
            let c = rest.chars().next().expect("non-empty");
            out.push(c);
            rest = &rest[c.len_utf8()..];
        }
    }
    out
}

/// A category row for the family.
async fn category(db: &Db, name: &str, parent: Option<Uuid>) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO categories (family_id, name, color, lucide_icon, parent_id, created_at, updated_at) \
         VALUES ($1, $2, '#4da568', 'house', $3, now(), now()) RETURNING id",
    )
    .bind(dylan_family())
    .bind(name)
    .bind(parent)
    .fetch_one(db)
    .await
    .expect("category inserted")
}

/// The first day of the current month, as the budget's path names it.
fn this_month() -> NaiveDate {
    let today = Utc::now().date_naive();
    NaiveDate::from_ymd_opt(today.year(), today.month(), 1).unwrap()
}

/// Dylan's current budget with a parent category and one subcategory.
async fn seeded() -> (SignedIn, Uuid) {
    let browser = SignedIn::admin().await;
    let db = &*browser.db;
    let parent = category(db, "Snapshot Bills", None).await;
    let child = category(db, "Snapshot Electric", Some(parent)).await;
    let parent_line = insert_budget_category(db, label("one"), parent, dec("500")).await;
    insert_budget_category(db, label("one"), child, dec("100")).await;
    (browser, parent_line)
}

#[tokio::test]
async fn categories_wizard_page() {
    let (browser, _) = seeded().await;
    let path = format!(
        "/budgets/{}/budget_categories",
        feat_budgets::budget::date_to_param(this_month())
    );
    let html = body(browser.get(&path).await).await;
    insta::assert_snapshot!(mask_ids(&redact_volatile(&html)));
}

#[tokio::test]
async fn category_drawer_page() {
    let (browser, parent_line) = seeded().await;
    let path = format!(
        "/budgets/{}/budget_categories/{parent_line}",
        feat_budgets::budget::date_to_param(this_month())
    );
    let html = body(browser.get(&path).await).await;
    insta::assert_snapshot!(mask_ids(&redact_volatile(&html)));
}
