//! Which encryption `Config` selects, following Sure's `active_record_encryption.rb` initializer.

use kernel::config::Config;
use kernel::encryption::{Encryption, Mode};

fn config(secret_key_base: &str, keys: [Option<&str>; 3]) -> Config {
    Config {
        bind: "127.0.0.1:3000".parse().unwrap(),
        database_url: String::new(),
        data_dir: ".".into(),
        backup_keep_days: 14,
        secret_key_base: secret_key_base.to_string(),
        dev_autologin: false,
        encryption_primary_key: keys[0].map(str::to_string),
        encryption_deterministic_key: keys[1].map(str::to_string),
        encryption_key_derivation_salt: keys[2].map(str::to_string),
    }
}

#[test]
fn keys_derive_from_secret_key_base_when_the_explicit_ones_are_absent() {
    let encryption = config("abc", [None; 3]).encryption().unwrap().unwrap();

    assert_eq!(
        encryption.encrypt("x", Mode::Deterministic),
        Encryption::from_secret_key_base("abc").encrypt("x", Mode::Deterministic)
    );
}

#[test]
fn explicit_keys_win_over_secret_key_base() {
    let encryption = config("abc", [Some("p"), Some("d"), Some("s")])
        .encryption()
        .unwrap()
        .unwrap();

    assert_eq!(
        encryption.encrypt("x", Mode::Deterministic),
        Encryption::from_keys("p", "d", "s").encrypt("x", Mode::Deterministic)
    );
}

#[test]
fn partially_configured_keys_are_refused_like_sure_does() {
    let error = config("abc", [Some("p"), None, None])
        .encryption()
        .unwrap_err();

    assert!(
        error
            .to_string()
            .contains("ACTIVE_RECORD_ENCRYPTION_DETERMINISTIC_KEY")
    );
}

#[test]
fn no_keys_and_no_secret_key_base_means_plaintext() {
    assert!(config("", [None; 3]).encryption().unwrap().is_none());
}
