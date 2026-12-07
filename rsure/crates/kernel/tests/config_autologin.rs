//! `SURE_DEV_AUTOLOGIN` is a development convenience: it is refused where other machines can connect.

use std::collections::HashMap;

use kernel::config::{Config, ConfigError};

fn load(pairs: &[(&str, &str)]) -> Result<Config, ConfigError> {
    let map: HashMap<String, String> = pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    Config::load(None, &move |key| map.get(key).cloned())
}

const REQUIRED: [(&str, &str); 2] = [
    ("DATABASE_URL", "postgres://u:p@h/db"),
    ("SECRET_KEY_BASE", "abc"),
];

fn with(extra: &[(&'static str, &'static str)]) -> Vec<(&'static str, &'static str)> {
    let mut vars = REQUIRED.to_vec();
    vars.extend_from_slice(extra);
    vars
}

#[test]
fn dev_autologin_is_refused_on_an_address_other_machines_can_reach() {
    let error = load(&with(&[
        ("SURE_DEV_AUTOLOGIN", "1"),
        ("RSURE_BIND", "0.0.0.0:3000"),
    ]))
    .unwrap_err();

    assert!(
        matches!(error, ConfigError::AutologinNotLocal(_)),
        "{error}"
    );
}

#[test]
fn dev_autologin_is_allowed_on_loopback_and_ordinary_serving_is_not_restricted() {
    let ipv6 = load(&with(&[
        ("SURE_DEV_AUTOLOGIN", "1"),
        ("RSURE_BIND", "[::1]:3000"),
    ]))
    .unwrap();
    let open = load(&with(&[("RSURE_BIND", "0.0.0.0:3000")])).unwrap();

    assert!(ipv6.dev_autologin);
    assert!(!open.dev_autologin);
}
