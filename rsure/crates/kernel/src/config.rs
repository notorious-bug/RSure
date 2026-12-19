//! Server configuration from a TOML file plus environment variables.

use std::net::SocketAddr;
use std::path::PathBuf;

use crate::encryption::Encryption;

mod load;
pub use load::{
    ConfigError, DEFAULT_BACKUP_KEEP_DAYS, DEFAULT_BIND, DEFAULT_DATA_DIR, bind_address,
};

#[derive(Debug, Clone)]
pub struct Config {
    pub bind: SocketAddr,
    pub database_url: String,
    pub data_dir: PathBuf,
    /// Backups older than this many days are deleted after each new one (`RSURE_BACKUP_KEEP_DAYS`).
    pub backup_keep_days: u32,
    /// Sure's `SECRET_KEY_BASE`: signs RSure's cookies and, unless the three explicit encryption
    /// keys are set, is where the column encryption keys derive from.
    pub secret_key_base: String,
    /// `SURE_DEV_AUTOLOGIN=1`: requests without a session act as the first user.
    pub dev_autologin: bool,
    /// `ACTIVE_RECORD_ENCRYPTION_PRIMARY_KEY`.
    pub encryption_primary_key: Option<String>,
    /// `ACTIVE_RECORD_ENCRYPTION_DETERMINISTIC_KEY`.
    pub encryption_deterministic_key: Option<String>,
    /// `ACTIVE_RECORD_ENCRYPTION_KEY_DERIVATION_SALT`.
    pub encryption_key_derivation_salt: Option<String>,
}

#[derive(Debug, thiserror::Error)]
#[error("Active Record encryption environment variables are partially configured. Missing: {}", .missing.join(", "))]
pub struct PartialEncryptionKeys {
    pub missing: Vec<&'static str>,
}

impl Config {
    /// The column encryption to install, chosen as Sure's initializer does: all three explicit
    /// keys, else keys derived from `SECRET_KEY_BASE`, else none. A partial set is an error.
    pub fn encryption(&self) -> Result<Option<Encryption>, PartialEncryptionKeys> {
        let given = [
            self.encryption_primary_key.as_deref(),
            self.encryption_deterministic_key.as_deref(),
            self.encryption_key_derivation_salt.as_deref(),
        ]
        .map(|key| key.filter(|k| !k.is_empty()));
        if let [Some(primary), Some(deterministic), Some(salt)] = given {
            return Ok(Some(Encryption::from_keys(primary, deterministic, salt)));
        }
        if given.iter().any(Option::is_some) {
            let missing = ENCRYPTION_ENV_KEYS
                .into_iter()
                .zip(given)
                .filter_map(|(name, key)| key.is_none().then_some(name))
                .collect();
            return Err(PartialEncryptionKeys { missing });
        }
        Ok((!self.secret_key_base.is_empty())
            .then(|| Encryption::from_secret_key_base(&self.secret_key_base)))
    }
}

const ENCRYPTION_ENV_KEYS: [&str; 3] = [
    "ACTIVE_RECORD_ENCRYPTION_PRIMARY_KEY",
    "ACTIVE_RECORD_ENCRYPTION_DETERMINISTIC_KEY",
    "ACTIVE_RECORD_ENCRYPTION_KEY_DERIVATION_SALT",
];

/// Whether encrypted columns can be used: all three explicit encryption keys are set, or keys
/// can be derived at runtime from the secret key base (Sure's `Encryptable.encryption_ready?`).
pub fn encryption_ready(
    env: &dyn Fn(&str) -> Option<String>,
    secret_key_base: Option<&str>,
) -> bool {
    let present = |key: &str| env(key).is_some_and(|v| !v.is_empty());
    ENCRYPTION_ENV_KEYS.iter().all(|key| present(key))
        || secret_key_base.is_some_and(|s| !s.is_empty())
}
