//! Port of Sure's `encryptable_test`: when are encrypted columns usable.

use kernel::config::encryption_ready;
use std::collections::HashMap;

fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
    let map: HashMap<String, String> = pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    move |key| map.get(key).cloned()
}

#[test]
fn encryption_ready_is_true_with_explicit_env_keys() {
    let env = env(&[
        ("ACTIVE_RECORD_ENCRYPTION_PRIMARY_KEY", "a"),
        ("ACTIVE_RECORD_ENCRYPTION_DETERMINISTIC_KEY", "b"),
        ("ACTIVE_RECORD_ENCRYPTION_KEY_DERIVATION_SALT", "c"),
    ]);
    assert!(encryption_ready(&env, None));
}

#[test]
fn encryption_ready_is_true_for_the_secret_key_base_auto_generated_runtime_path() {
    assert!(encryption_ready(&env(&[]), Some("a-secret-key-base")));
}

#[test]
fn encryption_ready_is_false_when_neither_explicit_nor_runtime_config_is_present() {
    let partial = env(&[("ACTIVE_RECORD_ENCRYPTION_PRIMARY_KEY", "a")]);
    assert!(!encryption_ready(&partial, None));
    assert!(!encryption_ready(&partial, Some("")));
}
