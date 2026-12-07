//! Sure's `test/i18n_test.rb` asks that every key the templates use exists in `en`
//! (`test_no_missing_keys`, which Sure itself skips). Here it runs: every literal key passed to
//! `t`, `t_with` or `t_html` in this crate must be in the English locale. `t_or` calls carry
//! their own default, as `t(key, default:)` does in Sure, so they are not checked.

use std::path::{Path, PathBuf};

use kernel::i18n;

const CALLS: [&str; 3] = ["t(", "t_with(", "t_html("];

/// Keys built with `format!` in the layouts, listed in full.
const DYNAMIC_KEYS: [&str; 8] = [
    "layouts.application.nav.home",
    "layouts.application.nav.transactions",
    "layouts.application.nav.bills",
    "layouts.application.nav.reports",
    "layouts.application.nav.budgets",
    "layouts.application.resize_left_sidebar",
    "layouts.application.resize_right_sidebar",
    "shared.preview",
];

fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            sources(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// The string literals right after each translation call, with the line they are on.
fn used_keys(source: &str) -> Vec<(usize, String)> {
    let mut keys = Vec::new();
    for call in CALLS {
        let mut from = 0;
        while let Some(found) = source[from..].find(call) {
            let at = from + found;
            from = at + call.len();
            // `format!(` and `Foo::set(` end in `t(` too: the call must start a word.
            let before = source[..at].chars().next_back();
            if before.is_some_and(|c| c.is_alphanumeric() || c == '_') {
                continue;
            }
            let rest = source[from..].trim_start();
            let Some(rest) = rest.strip_prefix('"') else {
                continue;
            };
            let Some(end) = rest.find('"') else { continue };
            let key = &rest[..end];
            if key.contains('{') || !key.contains('.') {
                continue;
            }
            let line = source[..at].matches('\n').count() + 1;
            keys.push((line, key.to_string()));
        }
    }
    keys
}

#[test]
fn every_key_used_in_the_templates_exists_in_english() {
    i18n::ensure_loaded();
    let mut files = Vec::new();
    sources(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut files,
    );
    assert!(files.len() > 20);

    let mut missing = Vec::new();
    let mut checked = 0;
    for file in files {
        let source = std::fs::read_to_string(&file).unwrap();
        for (line, key) in used_keys(&source) {
            checked += 1;
            if !i18n::has_key("en", &key) {
                missing.push(format!("{}:{line} {key}", file.display()));
            }
        }
    }

    assert!(
        checked > 50,
        "found only {checked} keys, the scan is broken"
    );
    assert!(
        missing.is_empty(),
        "keys missing from en:\n{}",
        missing.join("\n")
    );
}

#[test]
fn the_layouts_dynamic_keys_exist_in_english() {
    i18n::ensure_loaded();
    for key in DYNAMIC_KEYS {
        assert!(i18n::has_key("en", key), "{key}");
    }
}

#[test]
fn the_scan_finds_calls_and_skips_look_alikes() {
    let source = "let a = t(\"a.b\"); let b = format!(\"{}\", x); let c = t_with(\"c.d\", &[]);\nlet d = t(&key); let e = set(\"x.y\");";
    let keys: Vec<String> = used_keys(source).into_iter().map(|(_, k)| k).collect();

    assert_eq!(vec!["a.b".to_string(), "c.d".to_string()], keys);
}
