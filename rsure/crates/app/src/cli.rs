//! The `rsure` command line: `serve`, `backup`, `restore`, `healthcheck` and `user`.

use std::io::BufRead;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, bail};
use clap::{Parser, Subcommand};
use kernel::auth::users::{self, CreateUserError, NewUser};
use kernel::backup::{self, Reason, RestoreMode};
use kernel::config::Config;
use kernel::db::Db;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[derive(Debug, Parser)]
#[command(name = "rsure", about = "RSure, a Rust rewrite of Sure", version)]
pub struct Cli {
    /// TOML file with the settings; environment variables override it.
    #[arg(long, global = true, env = "RSURE_CONFIG")]
    pub config: Option<PathBuf>,
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Starts the web server and the job workers.
    Serve,
    /// Writes a backup of the database to the data directory's `backups` folder.
    Backup {
        #[command(subcommand)]
        command: BackupCommand,
    },
    /// Exits 0 when the server answers `GET /up` with 200, 1 otherwise. Needs no database settings.
    Healthcheck,
    /// Loads a backup file into the database. Stop `rsure serve` first.
    Restore {
        file: PathBuf,
        /// Drop what is in the database first. Without it the database must be empty.
        #[arg(long)]
        replace: bool,
    },
    /// Manages users.
    User {
        #[command(subcommand)]
        command: UserCommand,
    },
}

#[derive(Debug, Subcommand)]
pub enum BackupCommand {
    /// Takes a backup now and deletes the ones past the retention period.
    Now,
    /// Lists the backups in the data directory, newest first.
    List,
}

#[derive(Debug, Subcommand)]
pub enum UserCommand {
    /// Registers a user in a family of their own. The first user of an installation is its super admin.
    Create {
        #[arg(long)]
        email: String,
        /// Read from the first line of standard input when omitted, so it stays out of the process list.
        #[arg(long)]
        password: Option<String>,
        #[arg(long)]
        first_name: Option<String>,
        #[arg(long)]
        last_name: Option<String>,
    },
    /// Sets a new password for the user with this email.
    ResetPassword {
        #[arg(long)]
        email: String,
        /// Read from the first line of standard input when omitted.
        #[arg(long)]
        password: Option<String>,
    },
}

/// Runs a parsed command line.
pub async fn run(cli: Cli) -> anyhow::Result<()> {
    if matches!(cli.command, Command::Healthcheck) {
        return healthcheck(cli.config.as_deref()).await;
    }
    let config = Config::load(cli.config.as_deref(), &|name| std::env::var(name).ok())?;
    match cli.command {
        Command::Serve => crate::server::serve(config).await,
        Command::Backup {
            command: BackupCommand::Now,
        } => {
            let file =
                backup::create(&config, Reason::Manual, chrono::Utc::now().naive_utc()).await?;
            let removed = backup::prune(&config, config.backup_keep_days).await?;
            println!(
                "Backup written to {} ({removed} old backups deleted)",
                file.display()
            );
            Ok(())
        }
        Command::Backup {
            command: BackupCommand::List,
        } => {
            let files = backup::list(&config).await?;
            if files.is_empty() {
                println!("No backups in {}", backup::backups_dir(&config).display());
            }
            for file in files {
                println!("{}", describe_backup(&file));
            }
            Ok(())
        }
        Command::Healthcheck => unreachable!("handled before the configuration is loaded"),
        Command::Restore { file, replace } => restore_backup(&config, &file, replace).await,
        Command::User { command } => {
            let state = crate::server::prepare_runtime(config).await?;
            let message = match command {
                UserCommand::Create {
                    email,
                    password,
                    first_name,
                    last_name,
                } => {
                    let password = password_or_stdin(password)?;
                    create_user(
                        &state.db,
                        &email,
                        &password,
                        first_name.as_deref(),
                        last_name.as_deref(),
                    )
                    .await?
                }
                UserCommand::ResetPassword { email, password } => {
                    let password = password_or_stdin(password)?;
                    reset_password(&state.db, &email, &password).await?
                }
            };
            println!("{message}");
            Ok(())
        }
    }
}

/// One line of `rsure backup list`: modification time (UTC), size in bytes, path.
fn describe_backup(file: &backup::BackupFile) -> String {
    let modified: chrono::DateTime<chrono::Utc> = file.modified.into();
    format!(
        "{}  {:>12}  {}",
        modified.format("%Y-%m-%d %H:%M:%S"),
        file.size,
        file.path.display()
    )
}

const HEALTHCHECK_TIMEOUT: Duration = Duration::from_secs(2);

/// `rsure healthcheck`: asks the server configured by `RSURE_BIND` or the file's `bind` for `/up`.
async fn healthcheck(config: Option<&std::path::Path>) -> anyhow::Result<()> {
    let bind = kernel::config::bind_address(config, &|name| std::env::var(name).ok())?;
    probe(probe_address(bind)).await
}

/// The address to connect to for a server bound to `bind`: a wildcard becomes the loopback
/// address of the same family.
pub fn probe_address(bind: SocketAddr) -> SocketAddr {
    let ip = match bind.ip() {
        IpAddr::V4(ip) if ip.is_unspecified() => IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V6(ip) if ip.is_unspecified() => IpAddr::V6(Ipv6Addr::LOCALHOST),
        ip => ip,
    };
    SocketAddr::new(ip, bind.port())
}

/// Sends `GET /up` over plain HTTP/1.1 and succeeds only on a `200` answer within two seconds.
///
/// # Errors
/// If the server cannot be reached, is too slow, or answers with another status.
pub async fn probe(address: SocketAddr) -> anyhow::Result<()> {
    tokio::time::timeout(HEALTHCHECK_TIMEOUT, async {
        let mut stream = tokio::net::TcpStream::connect(address)
            .await
            .with_context(|| format!("connecting to {address}"))?;
        let request = format!("GET /up HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n");
        stream.write_all(request.as_bytes()).await?;
        // The status line is all that matters, and a server that keeps the connection open
        // after answering must not make the check wait.
        let mut head = Vec::new();
        let mut buffer = [0; 256];
        while !head.contains(&b'\n') && head.len() < 1024 {
            let read = stream.read(&mut buffer).await?;
            if read == 0 {
                break;
            }
            head.extend_from_slice(&buffer[..read]);
        }
        let line = String::from_utf8_lossy(head.split(|&byte| byte == b'\n').next().unwrap_or(&[]))
            .trim()
            .to_string();
        if line.split(' ').nth(1) == Some("200") {
            Ok(())
        } else {
            bail!("{address}/up answered {line:?}")
        }
    })
    .await
    .unwrap_or_else(|_| bail!("{address}/up did not answer within 2 seconds"))
}

/// `rsure restore`: refuses to touch a database that has data unless `replace` is set.
async fn restore_backup(
    config: &Config,
    file: &std::path::Path,
    replace: bool,
) -> anyhow::Result<()> {
    let db = kernel::db::connect(&config.database_url)
        .await
        .context("connecting to the database")?;
    let has_data = kernel::db::has_tables(&db).await?;
    db.close().await;
    if has_data && !replace {
        bail!(
            "the database already has tables: restore into an empty database, or pass --replace to overwrite it"
        );
    }
    let mode = if replace {
        RestoreMode::ReplaceExisting
    } else {
        RestoreMode::IntoEmpty
    };
    backup::restore(config, file, mode).await?;
    println!(
        "Restored {}. Start rsure to bring the schema up to date.",
        file.display()
    );
    Ok(())
}

fn password_or_stdin(password: Option<String>) -> anyhow::Result<String> {
    if let Some(password) = password {
        return Ok(password);
    }
    let mut line = String::new();
    std::io::stdin()
        .lock()
        .read_line(&mut line)
        .context("reading the password from standard input")?;
    let password = line.trim_end_matches(['\r', '\n']).to_string();
    if password.is_empty() {
        bail!("no password given: pass --password or write it on standard input");
    }
    Ok(password)
}

/// `rsure user create`: returns what to tell the operator.
pub async fn create_user(
    db: &Db,
    email: &str,
    password: &str,
    first_name: Option<&str>,
    last_name: Option<&str>,
) -> anyhow::Result<String> {
    let new = NewUser {
        first_name,
        last_name,
        ..NewUser::new(email, password)
    };
    let user = users::create_user(db, &new, chrono::Utc::now().naive_utc())
        .await
        .map_err(describe)?;
    Ok(format!(
        "Created {} user {} in family {}",
        user.role,
        user.email.as_deref().unwrap_or(email),
        user.family_id
    ))
}

/// `rsure user reset-password`.
pub async fn reset_password(db: &Db, email: &str, password: &str) -> anyhow::Result<String> {
    users::reset_password(db, email, password, kernel::auth::password::COST)
        .await
        .map_err(describe)?;
    Ok(format!(
        "Password of {} changed",
        kernel::models::normalize_email(email)
    ))
}

fn describe(error: CreateUserError) -> anyhow::Error {
    anyhow::anyhow!("{error}")
}
