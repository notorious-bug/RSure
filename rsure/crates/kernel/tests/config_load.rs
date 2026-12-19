//! `Config::load`: a TOML file plus environment variables, the environment winning.

use std::collections::HashMap;

use kernel::config::{Config, ConfigError};

fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
    let map: HashMap<String, String> = pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    move |key| map.get(key).cloned()
}

fn file(contents: &str) -> tempfile_like::TempFile {
    tempfile_like::TempFile::with(contents)
}

/// A file under the system temp dir, removed on drop.
mod tempfile_like {
    pub struct TempFile(pub std::path::PathBuf);

    impl TempFile {
        pub fn with(contents: &str) -> Self {
            let path =
                std::env::temp_dir().join(format!("rsure-config-{}.toml", uuid::Uuid::new_v4()));
            std::fs::File::create(&path)
                .unwrap()
                .write_all(contents.as_bytes())
                .unwrap();
            Self(path)
        }
    }

    impl Drop for TempFile {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    use std::io::Write;
}

const REQUIRED: [(&str, &str); 2] = [
    ("DATABASE_URL", "postgres://u:p@h/db"),
    ("SECRET_KEY_BASE", "abc"),
];

#[test]
fn the_environment_alone_is_enough_and_defaults_fill_the_rest() {
    let config = Config::load(None, &env(&REQUIRED)).unwrap();

    assert_eq!(config.database_url, "postgres://u:p@h/db");
    assert_eq!(config.secret_key_base, "abc");
    assert_eq!(config.bind.to_string(), "127.0.0.1:3000");
    assert_eq!(config.data_dir, std::path::PathBuf::from("data"));
    assert!(!config.dev_autologin);
    assert!(config.encryption_primary_key.is_none());
}

#[test]
fn the_file_provides_values_and_the_environment_overrides_them() {
    let toml = file(
        r#"
        bind = "127.0.0.1:8080"
        database_url = "postgres://file/db"
        secret_key_base = "from-file"
        data_dir = "/var/rsure"
        dev_autologin = true
        encryption_primary_key = "p"
        encryption_deterministic_key = "d"
        encryption_key_derivation_salt = "s"
        "#,
    );

    let from_file_only = Config::load(Some(&toml.0), &env(&[])).unwrap();
    let overridden = Config::load(
        Some(&toml.0),
        &env(&[
            ("SECRET_KEY_BASE", "from-env"),
            ("RSURE_BIND", "127.0.0.1:9"),
        ]),
    )
    .unwrap();

    assert_eq!(from_file_only.bind.to_string(), "127.0.0.1:8080");
    assert_eq!(from_file_only.database_url, "postgres://file/db");
    assert_eq!(from_file_only.secret_key_base, "from-file");
    assert_eq!(
        from_file_only.data_dir,
        std::path::PathBuf::from("/var/rsure")
    );
    assert!(from_file_only.dev_autologin);
    assert_eq!(from_file_only.encryption_primary_key.as_deref(), Some("p"));
    assert_eq!(overridden.secret_key_base, "from-env");
    assert_eq!(overridden.bind.to_string(), "127.0.0.1:9");
    assert_eq!(overridden.database_url, "postgres://file/db");
}

#[test]
fn the_encryption_keys_come_from_sures_variable_names() {
    let mut vars = REQUIRED.to_vec();
    vars.extend([
        ("ACTIVE_RECORD_ENCRYPTION_PRIMARY_KEY", "p"),
        ("ACTIVE_RECORD_ENCRYPTION_DETERMINISTIC_KEY", "d"),
        ("ACTIVE_RECORD_ENCRYPTION_KEY_DERIVATION_SALT", "s"),
    ]);

    let config = Config::load(None, &env(&vars)).unwrap();

    assert!(config.encryption().unwrap().is_some());
    assert_eq!(config.encryption_key_derivation_salt.as_deref(), Some("s"));
}

#[test]
fn sure_dev_autologin_accepts_1_and_true_and_overrides_the_file() {
    let mut on = REQUIRED.to_vec();
    on.push(("SURE_DEV_AUTOLOGIN", "1"));
    let mut off = REQUIRED.to_vec();
    off.push(("SURE_DEV_AUTOLOGIN", "0"));
    let toml = file("dev_autologin = true");

    assert!(Config::load(None, &env(&on)).unwrap().dev_autologin);
    assert!(!Config::load(Some(&toml.0), &env(&REQUIRED[..])).is_err());
    assert!(
        !Config::load(Some(&toml.0), &env(&off))
            .unwrap()
            .dev_autologin
    );
}

#[test]
fn a_missing_database_url_or_secret_is_named_in_the_error() {
    let no_secret = Config::load(None, &env(&[("DATABASE_URL", "postgres://x/y")])).unwrap_err();
    let no_database = Config::load(None, &env(&[("SECRET_KEY_BASE", "abc")])).unwrap_err();

    assert!(matches!(
        no_secret,
        ConfigError::Missing(_, "SECRET_KEY_BASE", _)
    ));
    assert!(no_secret.to_string().contains("SECRET_KEY_BASE"));
    assert!(matches!(
        no_database,
        ConfigError::Missing(_, "DATABASE_URL", _)
    ));
}

#[test]
fn a_blank_environment_value_counts_as_unset() {
    let result = Config::load(
        None,
        &env(&[("DATABASE_URL", "x"), ("SECRET_KEY_BASE", "  ")]),
    );

    assert!(matches!(result, Err(ConfigError::Missing(..))));
}

#[test]
fn a_bad_bind_address_a_missing_file_and_unknown_keys_are_errors() {
    let mut vars = REQUIRED.to_vec();
    vars.push(("RSURE_BIND", "everywhere"));
    let unknown = file("colour = \"red\"");

    assert!(matches!(
        Config::load(None, &env(&vars)),
        Err(ConfigError::InvalidBind(_))
    ));
    assert!(matches!(
        Config::load(
            Some(std::path::Path::new("/no/such/rsure.toml")),
            &env(&REQUIRED)
        ),
        Err(ConfigError::Read { .. })
    ));
    assert!(matches!(
        Config::load(Some(&unknown.0), &env(&REQUIRED)),
        Err(ConfigError::Parse { .. })
    ));
}

#[test]
fn backup_retention_defaults_to_two_weeks_and_can_be_set() {
    let base = [
        ("DATABASE_URL", "postgres://x@h/d"),
        ("SECRET_KEY_BASE", "s"),
    ];
    let default = Config::load(None, &env(&base)).unwrap();
    assert_eq!(default.backup_keep_days, 14);

    let mut with = base.to_vec();
    with.push(("RSURE_BACKUP_KEEP_DAYS", "30"));
    assert_eq!(
        Config::load(None, &env(&with)).unwrap().backup_keep_days,
        30
    );

    let mut bad = base.to_vec();
    bad.push(("RSURE_BACKUP_KEEP_DAYS", "soon"));
    assert!(matches!(
        Config::load(None, &env(&bad)),
        Err(ConfigError::InvalidKeepDays(_))
    ));
}

#[test]
fn bind_address_needs_neither_a_database_url_nor_a_secret() {
    let toml = file("bind = \"0.0.0.0:8080\"");

    assert_eq!(
        kernel::config::bind_address(None, &env(&[]))
            .unwrap()
            .to_string(),
        "127.0.0.1:3000"
    );
    assert_eq!(
        kernel::config::bind_address(Some(&toml.0), &env(&[]))
            .unwrap()
            .to_string(),
        "0.0.0.0:8080"
    );
    assert_eq!(
        kernel::config::bind_address(Some(&toml.0), &env(&[("RSURE_BIND", "[::]:9")]))
            .unwrap()
            .to_string(),
        "[::]:9"
    );
    assert!(matches!(
        kernel::config::bind_address(None, &env(&[("RSURE_BIND", "everywhere")])),
        Err(ConfigError::InvalidBind(_))
    ));
}
