//! Server configuration from a TOML file plus environment variables.

use std::net::SocketAddr;
use std::path::PathBuf;

#[derive(Debug, Clone)]
pub struct Config {
    pub bind: SocketAddr,
    pub database_url: String,
    pub data_dir: PathBuf,
    pub secret_key: String,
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
