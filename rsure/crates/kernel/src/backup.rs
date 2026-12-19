//! Backups of the database with `pg_dump` and `pg_restore`, kept under `<data dir>/backups`.
//!
//! The PostgreSQL client tools must be on `PATH` and match the server's major version; the
//! container image installs them. The connection settings reach them through `PG*` environment
//! variables, so the database password never appears in a process list.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, SystemTime};

use chrono::NaiveDateTime;
use tokio::process::Command;

use crate::config::Config;
use crate::jobs::{CronEntry, Registry};

/// Name of the job the nightly cron entry runs.
pub const BACKUP_JOB: &str = "backup";
/// Nightly at 03:30 UTC.
pub const NIGHTLY_SCHEDULE: &str = "30 3 * * *";

const PREFIX: &str = "rsure-";
const SUFFIX: &str = ".dump";

/// Why a dump was taken; it ends up in the file name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    Nightly,
    Manual,
    BeforeMigration,
}

impl Reason {
    fn label(self) -> &'static str {
        match self {
            Self::Nightly => "nightly",
            Self::Manual => "manual",
            Self::BeforeMigration => "pre-migration",
        }
    }
}

/// What a restore does with data already in the database.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestoreMode {
    /// The database must hold no tables.
    IntoEmpty,
    /// Drops every object in the dump before recreating it.
    ReplaceExisting,
}

#[derive(Debug, thiserror::Error)]
pub enum BackupError {
    #[error("the database URL is not a PostgreSQL URL")]
    InvalidUrl,
    #[error("{path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("cannot run {tool} (is the PostgreSQL client installed?): {source}")]
    Spawn {
        tool: &'static str,
        source: std::io::Error,
    },
    #[error("{tool} failed ({status}): {stderr}")]
    Tool {
        tool: &'static str,
        status: std::process::ExitStatus,
        stderr: String,
    },
}

/// Where the dumps are written.
pub fn backups_dir(config: &Config) -> PathBuf {
    config.data_dir.join("backups")
}

/// Dumps the database in `pg_dump`'s custom format and returns the file.
///
/// The dump is written under a temporary name and renamed once complete, so a failed run never
/// leaves something that looks like a backup.
///
/// # Errors
/// If the directory cannot be created, `pg_dump` is missing, or it fails.
pub async fn create(
    config: &Config,
    reason: Reason,
    now: NaiveDateTime,
) -> Result<PathBuf, BackupError> {
    let dir = backups_dir(config);
    tokio::fs::create_dir_all(&dir)
        .await
        .map_err(|source| io_error(&dir, source))?;
    let name = format!(
        "{PREFIX}{}-{}{SUFFIX}",
        now.format("%Y%m%d-%H%M%S"),
        reason.label()
    );
    let target = dir.join(&name);
    let partial = dir.join(format!("{name}.partial"));
    let mut command = Command::new("pg_dump");
    command
        .args(["--format=custom", "--no-owner", "--no-privileges", "--file"])
        .arg(&partial);
    if let Err(error) = run("pg_dump", &mut command, &config.database_url).await {
        let _ = tokio::fs::remove_file(&partial).await;
        return Err(error);
    }
    tokio::fs::rename(&partial, &target)
        .await
        .map_err(|source| io_error(&target, source))?;
    Ok(target)
}

/// A dump in the backups directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupFile {
    pub path: PathBuf,
    pub size: u64,
    /// When the file was last written.
    pub modified: SystemTime,
}

/// The dumps under [`backups_dir`], newest first (ties broken by name, descending). A missing
/// directory means no backups yet. Files that do not look like dumps, such as a `.partial` one
/// from a run in progress, are left out.
///
/// # Errors
/// If the directory exists but cannot be read.
pub async fn list(config: &Config) -> Result<Vec<BackupFile>, BackupError> {
    let dir = backups_dir(config);
    let mut entries = match tokio::fs::read_dir(&dir).await {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(source) => return Err(io_error(&dir, source)),
    };
    let mut files = Vec::new();
    while let Some(entry) = entries
        .next_entry()
        .await
        .map_err(|source| io_error(&dir, source))?
    {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !(name.starts_with(PREFIX) && name.ends_with(SUFFIX)) {
            continue;
        }
        let path = entry.path();
        let meta = entry
            .metadata()
            .await
            .map_err(|source| io_error(&path, source))?;
        if !meta.is_file() {
            continue;
        }
        let modified = meta.modified().map_err(|source| io_error(&path, source))?;
        files.push(BackupFile {
            path,
            size: meta.len(),
            modified,
        });
    }
    files.sort_by(|a, b| (b.modified, &b.path).cmp(&(a.modified, &a.path)));
    Ok(files)
}

/// Deletes dumps last written more than `keep_days` days ago; `0` keeps everything. Returns how
/// many it removed.
///
/// # Errors
/// If the directory cannot be read. A file that cannot be removed is logged and skipped.
pub async fn prune(config: &Config, keep_days: u32) -> Result<usize, BackupError> {
    if keep_days == 0 {
        return Ok(0);
    }
    let dir = backups_dir(config);
    let limit = Duration::from_secs(u64::from(keep_days) * 86_400);
    let mut entries = tokio::fs::read_dir(&dir)
        .await
        .map_err(|source| io_error(&dir, source))?;
    let mut removed = 0;
    while let Some(entry) = entries
        .next_entry()
        .await
        .map_err(|source| io_error(&dir, source))?
    {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !(name.starts_with(PREFIX) && name.ends_with(SUFFIX)) {
            continue;
        }
        let age = entry
            .metadata()
            .await
            .and_then(|meta| meta.modified())
            .ok()
            .and_then(|modified| SystemTime::now().duration_since(modified).ok());
        if age.is_some_and(|age| age > limit) {
            match tokio::fs::remove_file(entry.path()).await {
                Ok(()) => removed += 1,
                Err(error) => {
                    tracing::warn!(%error, file = %name, "could not delete an old backup")
                }
            }
        }
    }
    Ok(removed)
}

/// Loads a dump made by [`create`] into the database. Stop the server first.
///
/// The restore is one transaction, so a failure leaves the database as it was. The caller checks
/// that the database is empty for [`RestoreMode::IntoEmpty`].
///
/// # Errors
/// If the file is unreadable, `pg_restore` is missing, or it fails.
pub async fn restore(config: &Config, file: &Path, mode: RestoreMode) -> Result<(), BackupError> {
    tokio::fs::metadata(file)
        .await
        .map_err(|source| io_error(file, source))?;
    let mut command = Command::new("pg_restore");
    command.args(["--single-transaction", "--exit-on-error", "--no-owner"]);
    if mode == RestoreMode::ReplaceExisting {
        command.args(["--clean", "--if-exists"]);
    }
    command
        .arg("--dbname")
        .arg(database_name(&config.database_url)?);
    command.arg(file);
    run("pg_restore", &mut command, &config.database_url).await
}

/// Registers the nightly backup.
pub fn register_jobs(registry: &mut Registry) {
    registry.register(BACKUP_JOB, |state, _args| async move {
        let file = create(
            &state.config,
            Reason::Nightly,
            chrono::Utc::now().naive_utc(),
        )
        .await?;
        tracing::info!(file = %file.display(), "backup written");
        let removed = prune(&state.config, state.config.backup_keep_days).await?;
        if removed > 0 {
            tracing::info!(removed, "old backups deleted");
        }
        Ok(())
    });
    if let Ok(entry) = CronEntry::new("backup", NIGHTLY_SCHEDULE, BACKUP_JOB) {
        registry.cron(entry);
    }
}

fn io_error(path: &Path, source: std::io::Error) -> BackupError {
    BackupError::Io {
        path: path.to_path_buf(),
        source,
    }
}

fn database_name(database_url: &str) -> Result<String, BackupError> {
    let url = url::Url::parse(database_url).map_err(|_| BackupError::InvalidUrl)?;
    let name = url.path().trim_start_matches('/');
    if name.is_empty() {
        return Err(BackupError::InvalidUrl);
    }
    Ok(percent_decode(name))
}

/// The `PG*` variables for a `postgres://user:password@host:port/database?sslmode=…` URL.
fn libpq_env(database_url: &str) -> Result<Vec<(&'static str, String)>, BackupError> {
    let url = url::Url::parse(database_url).map_err(|_| BackupError::InvalidUrl)?;
    if !matches!(url.scheme(), "postgres" | "postgresql") {
        return Err(BackupError::InvalidUrl);
    }
    let mut vars = Vec::new();
    if let Some(host) = url.host_str().filter(|host| !host.is_empty()) {
        vars.push(("PGHOST", host.trim_matches(['[', ']']).to_string()));
    }
    if let Some(port) = url.port() {
        vars.push(("PGPORT", port.to_string()));
    }
    if !url.username().is_empty() {
        vars.push(("PGUSER", percent_decode(url.username())));
    }
    if let Some(password) = url.password() {
        vars.push(("PGPASSWORD", percent_decode(password)));
    }
    for (key, value) in url.query_pairs() {
        match key.as_ref() {
            "sslmode" => vars.push(("PGSSLMODE", value.into_owned())),
            "host" => vars.push(("PGHOST", value.into_owned())),
            _ => {}
        }
    }
    vars.push(("PGDATABASE", database_name(database_url)?));
    Ok(vars)
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(hex) = text.get(i + 1..i + 3)
            && let Ok(byte) = u8::from_str_radix(hex, 16)
        {
            out.push(byte);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

async fn run(
    tool: &'static str,
    command: &mut Command,
    database_url: &str,
) -> Result<(), BackupError> {
    for (key, value) in libpq_env(database_url)? {
        command.env(key, value);
    }
    let output = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .output()
        .await
        .map_err(|source| BackupError::Spawn { tool, source })?;
    if output.status.success() {
        return Ok(());
    }
    Err(BackupError::Tool {
        tool,
        status: output.status,
        stderr: String::from_utf8_lossy(&output.stderr).trim().to_string(),
    })
}
