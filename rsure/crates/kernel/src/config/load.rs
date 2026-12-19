//! Reading [`Config`] from a TOML file and the environment.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use super::Config;

/// The keys of the TOML file. Every one can also come from the environment, which wins.
#[derive(Debug, Default, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct FileConfig {
    bind: Option<String>,
    database_url: Option<String>,
    data_dir: Option<PathBuf>,
    backup_keep_days: Option<u32>,
    secret_key_base: Option<String>,
    dev_autologin: Option<bool>,
    encryption_primary_key: Option<String>,
    encryption_deterministic_key: Option<String>,
    encryption_key_derivation_salt: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("cannot read the config file {path}: {source}")]
    Read {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("invalid config file {path}: {source}")]
    Parse {
        path: PathBuf,
        source: toml::de::Error,
    },
    #[error("{0} is not set (environment variable {1} or the config file key {2})")]
    Missing(&'static str, &'static str, &'static str),
    #[error("{0:?} is not a whole number of days for RSURE_BACKUP_KEEP_DAYS")]
    InvalidKeepDays(String),
    #[error("{0:?} is not a socket address such as 127.0.0.1:3000")]
    InvalidBind(String),
    #[error(
        "SURE_DEV_AUTOLOGIN signs everyone in as the first user, so it needs a loopback bind address, not {0}"
    )]
    AutologinNotLocal(std::net::SocketAddr),
}

pub const DEFAULT_BIND: &str = "127.0.0.1:3000";
pub const DEFAULT_DATA_DIR: &str = "data";
pub const DEFAULT_BACKUP_KEEP_DAYS: u32 = 14;

fn read_file(file: Option<&Path>) -> Result<FileConfig, ConfigError> {
    let Some(path) = file else {
        return Ok(FileConfig::default());
    };
    let text = std::fs::read_to_string(path).map_err(|source| ConfigError::Read {
        path: path.to_path_buf(),
        source,
    })?;
    toml::from_str(&text).map_err(|source| ConfigError::Parse {
        path: path.to_path_buf(),
        source,
    })
}

/// The address the server binds to, from `RSURE_BIND` or the file's `bind`, else
/// [`DEFAULT_BIND`]. Unlike [`Config::load`] it needs no database URL or secret, so a health
/// check can run with the server's address alone.
///
/// # Errors
/// If the file cannot be read or parsed, or the address is not `host:port`.
pub fn bind_address(
    file: Option<&Path>,
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<SocketAddr, ConfigError> {
    let bind = env("RSURE_BIND")
        .filter(|value| !value.trim().is_empty())
        .or(read_file(file)?.bind)
        .unwrap_or_else(|| DEFAULT_BIND.to_string());
    bind.parse().map_err(|_| ConfigError::InvalidBind(bind))
}

impl Config {
    /// Reads the TOML file (if any) and then the environment: `RSURE_BIND`, `DATABASE_URL`,
    /// `RSURE_DATA_DIR`, `RSURE_BACKUP_KEEP_DAYS`, `SECRET_KEY_BASE`, `SURE_DEV_AUTOLOGIN` and the three
    /// `ACTIVE_RECORD_ENCRYPTION_*` keys. Environment values override the file; blank ones count
    /// as unset. `DATABASE_URL` and `SECRET_KEY_BASE` are required.
    pub fn load(
        file: Option<&Path>,
        env: &dyn Fn(&str) -> Option<String>,
    ) -> Result<Self, ConfigError> {
        let from_file = read_file(file)?;
        let set = |name: &str| env(name).filter(|value| !value.trim().is_empty());

        let bind = set("RSURE_BIND")
            .or(from_file.bind)
            .unwrap_or_else(|| DEFAULT_BIND.to_string());
        let bind: std::net::SocketAddr = bind
            .parse()
            .map_err(|_| ConfigError::InvalidBind(bind.clone()))?;
        let database_url =
            set("DATABASE_URL")
                .or(from_file.database_url)
                .ok_or(ConfigError::Missing(
                    "the database URL",
                    "DATABASE_URL",
                    "database_url",
                ))?;
        let secret_key_base =
            set("SECRET_KEY_BASE")
                .or(from_file.secret_key_base)
                .ok_or(ConfigError::Missing(
                    "the secret key base",
                    "SECRET_KEY_BASE",
                    "secret_key_base",
                ))?;
        let backup_keep_days = match set("RSURE_BACKUP_KEEP_DAYS") {
            Some(value) => value
                .trim()
                .parse()
                .map_err(|_| ConfigError::InvalidKeepDays(value.clone()))?,
            None => from_file
                .backup_keep_days
                .unwrap_or(DEFAULT_BACKUP_KEEP_DAYS),
        };
        let dev_autologin = match set("SURE_DEV_AUTOLOGIN") {
            Some(value) => matches!(value.trim().to_lowercase().as_str(), "1" | "true" | "yes"),
            None => from_file.dev_autologin.unwrap_or(false),
        };
        if dev_autologin && !bind.ip().is_loopback() {
            return Err(ConfigError::AutologinNotLocal(bind));
        }
        Ok(Self {
            bind,
            database_url,
            data_dir: set("RSURE_DATA_DIR")
                .map(PathBuf::from)
                .or(from_file.data_dir)
                .unwrap_or_else(|| PathBuf::from(DEFAULT_DATA_DIR)),
            backup_keep_days,
            secret_key_base,
            dev_autologin,
            encryption_primary_key: set("ACTIVE_RECORD_ENCRYPTION_PRIMARY_KEY")
                .or(from_file.encryption_primary_key),
            encryption_deterministic_key: set("ACTIVE_RECORD_ENCRYPTION_DETERMINISTIC_KEY")
                .or(from_file.encryption_deterministic_key),
            encryption_key_derivation_salt: set("ACTIVE_RECORD_ENCRYPTION_KEY_DERIVATION_SALT")
                .or(from_file.encryption_key_derivation_salt),
        })
    }
}
