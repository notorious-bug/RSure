//! The `rsure` command line: `serve`, `user create` and `user reset-password`.

use std::io::BufRead;
use std::path::PathBuf;

use anyhow::{Context, bail};
use clap::{Parser, Subcommand};
use kernel::auth::users::{self, CreateUserError, NewUser};
use kernel::config::Config;
use kernel::db::Db;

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
    /// Manages users.
    User {
        #[command(subcommand)]
        command: UserCommand,
    },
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
    let config = Config::load(cli.config.as_deref(), &|name| std::env::var(name).ok())?;
    match cli.command {
        Command::Serve => crate::server::serve(config).await,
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
