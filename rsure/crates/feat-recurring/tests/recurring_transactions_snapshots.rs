//! Page snapshots for the recurring-transactions index, add and edit pages (WS-23b, task P1b).
//! CSRF tokens, random ids, UUIDs and the ISO dates the fixtures derive from today are redacted so
//! the snapshots only move when markup does.

mod common;

#[path = "common/p1.rs"]
mod p1;

use p1::*;

fn modal() -> [(&'static str, &'static str); 1] {
    [("Turbo-Frame", "modal")]
}

#[tokio::test]
async fn index_page_snapshot() {
    let app = SignedIn::admin().await;
    fixture_series(&app.db).await;

    let html = body(app.get("/recurring_transactions").await).await;

    // The stylesheet's digest depends on the build environment, not on the markup.
    let mut settings = insta::Settings::clone_current();
    settings.add_filter(r"tailwind-[0-9a-f]+\.css", "tailwind-[hash].css");
    settings.bind(|| insta::assert_snapshot!("index_page", redact(&html)));
}

#[tokio::test]
async fn new_dialog_snapshot() {
    let app = SignedIn::admin().await;

    let html = body(app.get_with("/recurring_transactions/new", &modal()).await).await;

    insta::assert_snapshot!("new_dialog", redact(&html));
}

#[tokio::test]
async fn edit_dialog_snapshot() {
    let app = SignedIn::admin().await;
    let series = fixture_series(&app.db).await;

    let html = body(
        app.get_with(
            &format!("/recurring_transactions/{}/edit", series.id),
            &modal(),
        )
        .await,
    )
    .await;

    insta::assert_snapshot!("edit_dialog", redact(&html));
}

/// Masks the values that differ between runs, in the same way the transfers snapshots do.
fn redact(html: &str) -> String {
    let mut out = html.to_string();
    for marker in [
        "csrf-token\" content=\"",
        "authenticity_token\" value=\"",
        "turbo-stream-source src=\"",
        "aria-labelledby=\"dialog-title-",
        "id=\"dialog-title-",
        "id=\"tooltip-",
        "aria-describedby=\"tooltip-",
        "id=\"menu-",
        "aria-controls=\"menu-",
    ] {
        out = redact_attribute(&out, marker);
    }
    redact_shapes(&out)
}

/// Replaces the value that follows `marker` up to the closing quote.
fn redact_attribute(html: &str, marker: &str) -> String {
    let mut rebuilt = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(pos) = rest.find(marker) {
        let (head, tail) = rest.split_at(pos + marker.len());
        rebuilt.push_str(head);
        rebuilt.push_str("REDACTED");
        rest = match tail.find('"') {
            Some(end) => &tail[end..],
            None => "",
        };
    }
    rebuilt.push_str(rest);
    rebuilt
}

/// Replaces every UUID and every `YYYY-MM-DD` date with a placeholder.
fn redact_shapes(html: &str) -> String {
    let bytes = html.as_bytes();
    let mut out = String::with_capacity(html.len());
    let mut i = 0;
    while i < bytes.len() {
        if is_uuid_at(bytes, i) {
            out.push_str("UUID");
            i += 36;
        } else if is_random_suffix_at(bytes, i) {
            // `random_hex8` ids such as `DS-alert-title-3f2a9c1b"`.
            out.push_str("-HEX8");
            i += 9;
        } else if is_date_at(bytes, i) {
            out.push_str("DATE");
            i += 10;
        } else {
            let ch = html[i..].chars().next().expect("a character");
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

fn is_uuid_at(bytes: &[u8], at: usize) -> bool {
    const HYPHENS: [usize; 4] = [8, 13, 18, 23];
    bytes.len() >= at + 36
        && (0..36).all(|offset| {
            let byte = bytes[at + offset];
            if HYPHENS.contains(&offset) {
                byte == b'-'
            } else {
                byte.is_ascii_hexdigit()
            }
        })
}

/// A `-` followed by eight hex digits and the closing quote of an attribute value.
fn is_random_suffix_at(bytes: &[u8], at: usize) -> bool {
    bytes.len() >= at + 10
        && bytes[at] == b'-'
        && bytes[at + 1..at + 9].iter().all(u8::is_ascii_hexdigit)
        && bytes[at + 9] == b'"'
}

fn is_date_at(bytes: &[u8], at: usize) -> bool {
    bytes.len() >= at + 10
        && (0..10).all(|offset| {
            let byte = bytes[at + offset];
            match offset {
                4 | 7 => byte == b'-',
                _ => byte.is_ascii_digit(),
            }
        })
}
