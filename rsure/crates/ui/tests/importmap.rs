//! Port of Sure's `test/config/importmap_test.rb`, plus checks that the generated
//! map is complete for the JavaScript that is actually served.

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use tower::ServiceExt;

fn static_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../static")
}

fn imports() -> BTreeMap<String, String> {
    let json: serde_json::Value = serde_json::from_str(ui::assets::importmap_json()).unwrap();
    json["imports"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, v)| (k.clone(), v.as_str().unwrap().to_string()))
        .collect()
}

fn files_under(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files_under(&path, out);
        } else {
            out.push(path);
        }
    }
}

// `pin_all_from` only picks up .js files in Rails, so every .mjs helper needed its
// own pin; a helper left out fails silently in the browser.
#[test]
fn every_mjs_helper_under_utils_is_pinned() {
    let imports = imports();
    for entry in fs::read_dir(static_dir().join("js/utils")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "mjs") {
            let specifier = format!("utils/{}", path.file_stem().unwrap().to_str().unwrap());
            assert!(
                imports.contains_key(&specifier),
                "{specifier} is not pinned"
            );
        }
    }
}

#[test]
fn controllers_are_pinned_without_their_feature_folder() {
    let imports = imports();
    // Shared controllers, the components' own controllers, and the combobox gem's.
    for key in [
        "controllers/hotkey_controller",
        "controllers/DS/dialog_controller",
        "controllers/hw_combobox_controller",
        "controllers/application",
        "controllers",
        "application",
    ] {
        assert!(imports.contains_key(key), "{key} is not pinned");
    }
    assert!(
        imports["controllers/DS/dialog_controller"]
            .starts_with("/assets/controllers/DS/dialog_controller-")
    );
    assert!(
        imports["controllers/hw_combobox_controller"].starts_with("/assets/hotwire_combobox.esm-")
    );
}

#[test]
fn vendored_libraries_are_pinned_like_sures_importmap() {
    let imports = imports();
    let expected = [
        ("@hotwired/turbo-rails", "/assets/turbo.min-"),
        ("@hotwired/stimulus", "/assets/stimulus.min-"),
        ("@hotwired/stimulus-loading", "/assets/stimulus-loading-"),
        ("@github/hotkey", "/assets/@github--hotkey-"),
        ("@simonwep/pickr", "/assets/@simonwep--pickr-"),
        ("@floating-ui/dom", "/assets/@floating-ui--dom-"),
        (
            "@floating-ui/utils/dom",
            "/assets/@floating-ui--utils--dom-",
        ),
        ("d3", "/assets/d3-"),
        ("d3-array", "/assets/shims/d3-array-default-"),
        ("d3-shape", "/assets/shims/d3-shape-default-"),
        ("d3-array-src", "/assets/d3-array-"),
        ("d3-sankey", "/assets/d3-sankey-"),
        ("internmap", "/assets/internmap-"),
    ];
    for (key, prefix) in expected {
        let url = imports
            .get(key)
            .unwrap_or_else(|| panic!("{key} is not pinned"));
        assert!(url.starts_with(prefix), "{key} -> {url}");
    }
}

#[test]
fn every_bare_specifier_used_by_served_javascript_resolves() {
    let imports = imports();
    let mut files = Vec::new();
    files_under(&static_dir().join("js"), &mut files);
    files_under(&static_dir().join("vendor"), &mut files);
    for file in files {
        let ext = file.extension().and_then(|e| e.to_str()).unwrap_or("");
        if ext != "js" && ext != "mjs" {
            continue;
        }
        let source = fs::read_to_string(&file).unwrap();
        for specifier in bare_specifiers(&source) {
            assert!(
                imports.contains_key(&specifier),
                "{} imports {specifier}, which the import map does not pin",
                file.display()
            );
        }
    }
}

// Static `import ... from "x"` and `import "x"` statements, which is all Sure's JS uses.
fn bare_specifiers(source: &str) -> Vec<String> {
    let mut found = Vec::new();
    for line in source.lines() {
        let line = line.trim_start();
        if !(line.starts_with("import ") || line.starts_with("export ") && line.contains(" from "))
        {
            continue;
        }
        let Some(q) = line.find(['"', '\'']) else {
            continue;
        };
        let quote = line.as_bytes()[q] as char;
        let rest = &line[q + 1..];
        let Some(end) = rest.find(quote) else {
            continue;
        };
        let spec = &rest[..end];
        if !spec.starts_with('.') && !spec.starts_with('/') {
            found.push(spec.to_string());
        }
    }
    found
}

#[tokio::test]
async fn every_pinned_url_is_served() {
    let app = ui::assets::router::<()>();
    for (key, url) in imports() {
        let response = app
            .clone()
            .oneshot(Request::builder().uri(&url).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{key} -> {url}");
    }
}

// The category pickers import `utils/category_create` from `controllers/taxonomy/utils/`.
#[test]
fn category_create_helper_is_pinned_and_both_pickers_import_it() {
    let imports = imports();
    assert!(imports.contains_key("utils/category_create"));
    for controller in ["category_select", "category_quick_create"] {
        let path = static_dir().join(format!(
            "js/controllers/taxonomy/{controller}_controller.js"
        ));
        let source = fs::read_to_string(path).unwrap();
        assert!(source.contains("\"utils/category_create\""), "{controller}");
    }
}
