//! Test helpers: DOM assertions on rendered fragments, and comparison with HTML that Sure's own
//! Ruby components rendered (`tests/golden/components.json`, produced from Sure `6cc5d94`).

#![allow(dead_code)]

use std::{collections::BTreeMap, sync::LazyLock};

use scraper::{ElementRef, Html as Dom, Selector};
use ui::html::Html;

static GOLDEN: LazyLock<BTreeMap<String, String>> = LazyLock::new(|| {
    let mut all: BTreeMap<String, String> =
        serde_json::from_str(include_str!("../golden/components.json")).expect("golden json");
    let more: BTreeMap<String, String> =
        serde_json::from_str(include_str!("../golden/components2.json")).expect("golden json 2");
    all.extend(more);
    let layouts: BTreeMap<String, String> =
        serde_json::from_str(include_str!("../golden/layouts.json")).expect("golden json 3");
    all.extend(layouts);
    all
});

/// The text Sure's Ruby rendered for `case`, entities decoded.
pub fn golden_text(case: &str) -> String {
    let html = GOLDEN
        .get(case)
        .unwrap_or_else(|| panic!("no golden case {case}"));
    Dom::parse_fragment(html)
        .root_element()
        .text()
        .collect::<String>()
        .trim()
        .to_string()
}

pub fn dom(html: &Html) -> Dom {
    if html.as_str().starts_with("<!DOCTYPE") {
        Dom::parse_document(html.as_str())
    } else {
        Dom::parse_fragment(html.as_str())
    }
}

/// Number of elements matching `selector`.
pub fn count(html: &Html, selector: &str) -> usize {
    dom(html)
        .select(&Selector::parse(selector).unwrap())
        .count()
}

pub fn has(html: &Html, selector: &str) -> bool {
    count(html, selector) > 0
}

#[track_caller]
pub fn assert_selector(html: &Html, selector: &str) {
    assert!(
        has(html, selector),
        "no `{selector}` in:\n{}",
        html.as_str()
    );
}

#[track_caller]
pub fn assert_no_selector(html: &Html, selector: &str) {
    assert!(
        !has(html, selector),
        "unexpected `{selector}` in:\n{}",
        html.as_str()
    );
}

/// Some element matching `selector` has `text` in its text (whitespace collapsed).
#[track_caller]
pub fn assert_selector_text(html: &Html, selector: &str, text: &str) {
    let dom = dom(html);
    let found = dom
        .select(&Selector::parse(selector).unwrap())
        .any(|e| collapse(&e.text().collect::<String>()).contains(text));
    assert!(
        found,
        "no `{selector}` containing {text:?} in:\n{}",
        html.as_str()
    );
}

pub fn text(html: &Html) -> String {
    collapse(&dom(html).root_element().text().collect::<String>())
}

/// The value of `attr` on the first element matching `selector`.
pub fn attr(html: &Html, selector: &str, attr: &str) -> Option<String> {
    dom(html)
        .select(&Selector::parse(selector).unwrap())
        .next()
        .and_then(|e| e.value().attr(attr).map(str::to_string))
}

pub fn classes(html: &Html, selector: &str) -> Vec<String> {
    attr(html, selector, "class")
        .map(|c| c.split_whitespace().map(str::to_string).collect())
        .unwrap_or_default()
}

fn collapse(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

const VOID: &[&str] = &["input", "br", "hr", "img", "meta", "link"];

fn walk(el: ElementRef, out: &mut String) {
    for child in el.children() {
        if let Some(text) = child.value().as_text() {
            let text = collapse(text);
            if !text.is_empty() {
                out.push_str(&ui::html::escape(&text));
                out.push('\n');
            }
        } else if let Some(element) = ElementRef::wrap(child) {
            let name = element.value().name();
            let mut attrs: Vec<(String, String)> = element
                .value()
                .attrs()
                .map(|(k, v)| (k.to_string(), collapse(v)))
                .collect();
            attrs.sort();
            out.push('<');
            out.push_str(name);
            for (k, v) in attrs {
                out.push_str(&format!(" {k}=\"{v}\""));
            }
            out.push_str(">\n");
            if !VOID.contains(&name) {
                walk(element, out);
                out.push_str(&format!("</{name}>\n"));
            }
        }
    }
}

/// A canonical string for a fragment: attributes sorted, whitespace collapsed, blank text
/// dropped, and the random ids components generate replaced by a placeholder.
pub fn normalize(html: &str) -> String {
    let dom = Dom::parse_fragment(html);
    let mut out = String::new();
    walk(dom.root_element(), &mut out);
    scrub_random_ids(&out)
}

/// `SecureRandom.hex(4)` ids and `object_id`-based prefixes differ on every render.
fn scrub_random_ids(s: &str) -> String {
    const PREFIXES: &[&str] = &[
        "popover-",
        "menu-",
        "tooltip-",
        "dialog-title-",
        "DS-alert-title-",
        "tabs-",
    ];
    let mut out = String::new();
    let mut rest = s;
    'outer: while !rest.is_empty() {
        for prefix in PREFIXES {
            if let Some(after) = rest.strip_prefix(prefix) {
                let run: String = after
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric())
                    .collect();
                let hex8 = run.len() == 8 && run.chars().all(|c| c.is_ascii_hexdigit());
                let digits = *prefix == "tabs-"
                    && !run.is_empty()
                    && run.chars().all(|c| c.is_ascii_digit());
                if hex8 || digits {
                    out.push_str(prefix);
                    out.push_str("RANDOM");
                    rest = &after[run.len()..];
                    continue 'outer;
                }
            }
        }
        let c = rest.chars().next().unwrap();
        out.push(c);
        rest = &rest[c.len_utf8()..];
    }
    out
}

/// Compares `actual` with what Sure's component rendered for the same inputs.
#[track_caller]
pub fn assert_golden(case: &str, actual: &Html) {
    let expected = GOLDEN
        .get(case)
        .unwrap_or_else(|| panic!("no golden case {case}"));
    assert!(
        !expected.starts_with("ERROR"),
        "golden {case} failed in Ruby: {expected}"
    );
    let (expected, actual_n) = (normalize(expected), normalize(actual.as_str()));
    assert_eq!(
        actual_n,
        expected,
        "case {case}\nactual html: {}",
        actual.as_str()
    );
}

/// The inside of `<body>`.
fn body_of(document: &str) -> &str {
    let start = document.find("<body").expect("a <body>");
    let start = start + document[start..].find('>').expect("end of <body>") + 1;
    let end = document.rfind("</body>").expect("a </body>");
    &document[start..end]
}

/// Drops what differs between two renderings of one page: the CSP nonce and asset digests.
fn scrub_document(html: &str) -> String {
    let mut out = String::new();
    let mut rest = html;
    while let Some(i) = rest.find(" nonce=\"") {
        out.push_str(&rest[..i]);
        let after = &rest[i + 8..];
        rest = &after[after.find('"').map_or(0, |q| q + 1)..];
    }
    out.push_str(rest);
    let mut result = String::new();
    let mut rest = out.as_str();
    while let Some(i) = rest.find("/assets/") {
        let (head, tail) = rest.split_at(i + 8);
        result.push_str(head);
        let end = tail.find(['"', '\'', ')']).unwrap_or(tail.len());
        let (url, after) = tail.split_at(end);
        match (url.rfind('-'), url.rfind('.')) {
            (Some(dash), Some(dot))
                if dash < dot
                    && dot - dash > 8
                    && url[dash + 1..dot].chars().all(|c| c.is_ascii_hexdigit()) =>
            {
                result.push_str(&url[..dash]);
                result.push_str(&url[dot..]);
            }
            _ => result.push_str(url),
        }
        rest = after;
    }
    result.push_str(rest);
    result
}

/// Compares the `<body>` of a whole page with what Sure rendered. The head differs by design
/// (asset digests, import map), so it is checked structurally in the layout tests instead.
#[track_caller]
pub fn assert_golden_body(case: &str, actual: &Html) {
    let expected = GOLDEN
        .get(case)
        .unwrap_or_else(|| panic!("no golden case {case}"));
    assert!(
        !expected.starts_with("ERROR"),
        "golden {case} failed in Ruby: {expected}"
    );
    let expected = normalize(&scrub_document(body_of(expected)));
    let actual_n = normalize(&scrub_document(body_of(actual.as_str())));
    assert_eq!(
        actual_n,
        expected,
        "case {case}\nactual html: {}",
        actual.as_str()
    );
}
