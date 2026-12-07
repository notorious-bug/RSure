//! Port of Sure's `test/architecture/csp_inline_script_test.rb`. The Content-Security-Policy only
//! runs inline scripts that carry the request nonce, so inline event handlers and `javascript:`
//! URLs (which cannot carry one) are dropped by the browser. This finds them before they ship, in
//! the markup the crate generates (Rust sources, templates and the JS it inlines), and checks the
//! rendered layouts too.

mod common;

use std::path::{Path, PathBuf};

use common::*;
use ui::{
    html::Html,
    layouts::{AuthTab, Layout, Page},
};

const EVENTS: &[&str] = &[
    "abort",
    "animationend",
    "beforeunload",
    "blur",
    "change",
    "click",
    "contextmenu",
    "copy",
    "cut",
    "dblclick",
    "drag",
    "dragend",
    "dragover",
    "dragstart",
    "drop",
    "error",
    "focus",
    "focusin",
    "focusout",
    "input",
    "invalid",
    "keydown",
    "keypress",
    "keyup",
    "load",
    "mousedown",
    "mouseenter",
    "mouseleave",
    "mousemove",
    "mouseout",
    "mouseover",
    "mouseup",
    "paste",
    "pointerdown",
    "pointerup",
    "reset",
    "resize",
    "scroll",
    "select",
    "submit",
    "toggle",
    "touchend",
    "touchmove",
    "touchstart",
    "transitionend",
    "unload",
    "wheel",
    "mousewheel",
    "pointermove",
    "keyevent",
    "focuswithin",
];

fn files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files(&path, out);
        } else if path
            .extension()
            .is_some_and(|e| e == "rs" || e == "html" || e == "js")
        {
            out.push(path);
        }
    }
}

fn sources() -> Vec<(String, String)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut paths = Vec::new();
    files(&root.join("src"), &mut paths);
    files(&root.join("templates"), &mut paths);
    paths.sort();
    paths
        .into_iter()
        .map(|p| {
            let name = p.strip_prefix(root).unwrap().display().to_string();
            (name, std::fs::read_to_string(p).unwrap())
        })
        .collect()
}

/// ` onclick="` (any quote style, optional spaces around `=`) in markup.
fn inline_handler(line: &str) -> bool {
    let lower = line.to_lowercase();
    EVENTS.iter().any(|event| {
        let needle = format!(" on{event}");
        lower.match_indices(&needle).any(|(at, _)| {
            let rest = lower[at + needle.len()..].trim_start();
            rest.strip_prefix('=')
                .map(str::trim_start)
                .is_some_and(|r| r.starts_with('"') || r.starts_with('\'') || r.starts_with("\\\""))
        })
    })
}

fn javascript_url(line: &str) -> bool {
    let lower = line.to_lowercase();
    ["\"", "'"].iter().any(|quote| {
        lower
            .match_indices(&format!("{quote}javascript:"))
            .next()
            .is_some()
            || lower.contains(&format!("{quote} javascript:"))
    })
}

/// The source with comment lines blanked (line numbers stay right): comments may mention
/// `<script>` in prose.
fn without_comments(source: &str) -> String {
    source
        .lines()
        .map(|line| {
            let line_start = line.trim_start();
            if line_start.starts_with("//") || line_start.starts_with("* ") {
                ""
            } else {
                line
            }
        })
        .collect::<Vec<_>>()
        .join(
            "
",
        )
}

/// Offending `<script` tags: no nonce, no `src`, and not a JSON data block.
fn scripts_without_nonce(source: &str) -> Vec<usize> {
    source
        .match_indices("<script")
        .filter_map(|(at, _)| {
            let after = &source[at + 7..];
            if after.starts_with(|c: char| c.is_alphanumeric()) {
                return None;
            }
            let end = after.find('>')?;
            let attributes = &after[..end];
            let ok = attributes.contains("nonce")
                || attributes.contains("src=")
                || attributes.contains("application/json")
                || attributes.contains("application/ld+json");
            (!ok).then(|| source[..at].matches('\n').count() + 1)
        })
        .collect()
}

#[test]
fn templates_have_no_inline_event_handlers() {
    let offenses: Vec<String> = sources()
        .iter()
        .flat_map(|(name, source)| {
            source
                .lines()
                .enumerate()
                .filter(|(_, line)| inline_handler(line))
                .map(|(n, _)| format!("{name}:{}", n + 1))
                .collect::<Vec<_>>()
        })
        .collect();

    assert!(
        offenses.is_empty(),
        "inline event handler (use a Stimulus action instead):\n{}",
        offenses.join("\n")
    );
}

#[test]
fn templates_have_no_javascript_urls() {
    let offenses: Vec<String> = sources()
        .iter()
        .flat_map(|(name, source)| {
            source
                .lines()
                .enumerate()
                .filter(|(_, line)| javascript_url(line))
                .map(|(n, _)| format!("{name}:{}", n + 1))
                .collect::<Vec<_>>()
        })
        .collect();

    assert!(
        offenses.is_empty(),
        "javascript: URL (use a Stimulus action instead):\n{}",
        offenses.join("\n")
    );
}

#[test]
fn inline_script_tags_carry_the_csp_nonce() {
    let offenses: Vec<String> = sources()
        .iter()
        .filter(|(name, _)| !name.ends_with("csp_inline_script.rs"))
        .flat_map(|(name, source)| {
            scripts_without_nonce(&without_comments(source))
                .into_iter()
                .map(|line| format!("{name}:{line}"))
                .collect::<Vec<_>>()
        })
        .collect();

    assert!(
        offenses.is_empty(),
        "inline <script> without a nonce:\n{}",
        offenses.join("\n")
    );
}

#[test]
fn the_checks_catch_what_they_are_meant_to_catch() {
    assert!(inline_handler(r#"<img src="x" onerror="this.remove()">"#));
    assert!(inline_handler(r#"<button ONCLICK = 'go()'>"#));
    assert!(inline_handler(r#"format!(" onclick=\"go()\"")"#));
    assert!(!inline_handler(
        r#"data-action="click->menu#toggle" onboarding="x""#
    ));
    assert!(javascript_url(r#"<a href="javascript:void(0)">"#));
    assert!(!javascript_url("a javascript: mention in prose"));
    assert_eq!(vec![1], scripts_without_nonce("<script>alert(1)</script>"));
    assert!(
        scripts_without_nonce(r#"<script nonce="x">1</script><script src="/a.js"></script>"#)
            .is_empty()
    );
    assert!(scripts_without_nonce("<script type=\"application/json\">{}</script>").is_empty());
}

#[test]
fn every_rendered_layout_nonces_its_inline_scripts_and_has_no_inline_handlers() {
    kernel::i18n::ensure_loaded();
    let layout = Layout::new().nonce("abc123");
    let mut auth = Page::new(Html::raw("<p>x</p>"));
    auth.auth_tab = Some(AuthTab::SignIn);
    let page = Page::new(Html::raw("<p>x</p>"));
    let documents = [
        layout.application(&page),
        layout.auth(&auth),
        layout.blank(&page),
        layout.onboardings(&page),
        layout.settings(&page),
        layout.wizard(&page),
        layout.print(&page),
    ];

    for document in documents {
        assert_eq!(
            count(&document, "script:not([src])"),
            count(&document, "script:not([src])[nonce=abc123]"),
            "an inline script lacks the nonce"
        );
        for line in document.as_str().lines() {
            assert!(!inline_handler(line), "inline handler in {line}");
        }
    }
}
