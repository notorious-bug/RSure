//! Snapshots of the categories index page and the category form. The UI kit draws a random id
//! for each dialog title and alert; `normalize` replaces those so the snapshots stay stable.

mod common;

use common::{SignedIn, body};
use scraper::{Html, Selector};

/// The outer HTML of the first element matching `selector`.
fn fragment(document: &str, selector: &str) -> String {
    let parsed = Html::parse_document(document);
    let selector = Selector::parse(selector).expect("selector");
    parsed
        .select(&selector)
        .next()
        .unwrap_or_else(|| panic!("no element matches {selector:?}"))
        .html()
}

/// Replaces the value of each `authenticity_token` field, which is new for every session.
fn redact_csrf(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(at) = rest.find("authenticity_token") {
        let (head, tail) = rest.split_at(at + "authenticity_token".len());
        out.push_str(head);
        match tail.find("value=\"") {
            Some(value) if value < 80 => {
                let (before, after) = tail.split_at(value + "value=\"".len());
                out.push_str(before);
                out.push_str("TOKEN");
                rest = &after[after.find('"').unwrap_or(after.len())..];
            }
            _ => rest = tail,
        }
    }
    out.push_str(rest);
    out
}

/// Replaces each `-` followed by eight lowercase hex digits (the UI kit's random suffix) with a
/// fixed placeholder. UUIDs are left alone: their segments are not eight digits after a dash.
fn normalize(html: &str) -> String {
    let html = redact_csrf(html);
    let bytes = html.as_bytes();
    let mut out = String::with_capacity(html.len());
    let mut i = 0;
    while i < bytes.len() {
        let is_suffix = bytes[i] == b'-'
            && bytes.len() >= i + 9
            && bytes[i + 1..i + 9]
                .iter()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            && !bytes.get(i + 9).is_some_and(|b| b.is_ascii_alphanumeric());
        if is_suffix {
            out.push_str("-RANDOM");
            i += 9;
        } else {
            out.push(bytes[i] as char);
            i += 1;
        }
    }
    out
}

#[tokio::test]
async fn categories_index() {
    let app = SignedIn::admin().await;

    let text = body(app.get("/categories").await).await;

    insta::assert_snapshot!("categories_index", normalize(&fragment(&text, "main")));
}

#[tokio::test]
async fn categories_form() {
    let app = SignedIn::admin().await;

    let text = body(app.get("/categories/new").await).await;

    insta::assert_snapshot!(
        "categories_form",
        normalize(&fragment(&text, "turbo-frame#modal"))
    );
}
