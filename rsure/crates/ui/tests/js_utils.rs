//! Runs Sure's JavaScript unit tests for the shared utils (`test/javascript/*.mjs`) with Node
//! against the files `ui` serves.

use std::{path::Path, process::Command};

#[test]
fn sures_javascript_unit_tests_pass_against_the_copied_utils() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/js");
    let mut tests: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "mjs"))
        .collect();
    tests.sort();
    assert!(!tests.is_empty());

    let output = Command::new("node")
        .arg("--test")
        .args(&tests)
        .output()
        .expect("Node is needed to run the JavaScript tests");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
}
