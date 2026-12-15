mod postgres;

use std::process::Stdio;

use anyhow::{Context, Result, bail, ensure};
use clap::Parser;
use kernel::db::SURE_SCHEMA_VERSION;
use sqlx::{Connection, PgConnection};
use sure_copy::{COPY_LOCK, TABLES, TARGET_MARKER};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;

#[derive(Parser)]
#[command(about = "Copy Sure into a dedicated RSure PostgreSQL database")]
struct Args {
    /// Confirm the exact dedicated database name to replace.
    #[arg(long)]
    replace_target: String,

    /// Replace user-visible descriptions with sample labels in the copy.
    #[arg(long)]
    anonymise: bool,
}

#[tokio::main]
async fn main() -> std::process::ExitCode {
    if let Err(error) = run(Args::parse()).await {
        eprintln!("sure-copy: {error:#}");
        return std::process::ExitCode::FAILURE;
    }
    std::process::ExitCode::SUCCESS
}

async fn run(args: Args) -> Result<()> {
    let source = std::env::var("SURE_DATABASE_URL").context("set SURE_DATABASE_URL")?;
    let target = std::env::var("RSURE_DATABASE_URL").context("set RSURE_DATABASE_URL")?;
    let mut connection = PgConnection::connect(&source)
        .await
        .context("connecting to Sure")?;
    ensure!(
        !args.replace_target.is_empty(),
        "--replace-target requires a database name"
    );
    let mut dump = postgres::command("pg_dump", &source)?;
    let target_psql = postgres::command("psql", &target)?;

    check_client_version("pg_dump").await?;
    check_client_version("pg_restore").await?;
    check_client_version("psql").await?;

    let mut snapshot = connection.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *snapshot)
        .await?;
    sqlx::query("SELECT pg_advisory_xact_lock_shared($1)")
        .bind(COPY_LOCK)
        .execute(&mut *snapshot)
        .await?;
    let older = inspect_source(&mut snapshot).await?;
    let snapshot_id: String = sqlx::query_scalar("SELECT pg_export_snapshot()")
        .fetch_one(&mut *snapshot)
        .await?;

    let temp = tempfile::tempdir().context("creating a private temporary directory")?;
    let archive = temp.path().join("sure.dump");
    let status = dump
        .arg("--no-password")
        .arg("--format=custom")
        .arg("--snapshot")
        .arg(snapshot_id)
        .arg("--file")
        .arg(&archive)
        .status()
        .await
        .context("starting pg_dump")?;
    ensure!(status.success(), "pg_dump failed ({status})");
    restore(&archive, target_psql, &args).await?;
    snapshot.commit().await?;
    println!("Restored Sure into {}.", args.replace_target);
    if older {
        println!(
            "Run the reference Sure app's bin/rails db:migrate against this copy before starting RSure."
        );
    }
    Ok(())
}

async fn check_client_version(program: &str) -> Result<()> {
    let output = Command::new(program)
        .arg("--version")
        .output()
        .await
        .with_context(|| format!("starting {program}; install PostgreSQL 18 client tools"))?;
    let version = String::from_utf8_lossy(&output.stdout);
    let major = version
        .split_whitespace()
        .nth(2)
        .and_then(|version| version.split('.').next())
        .and_then(|major| major.parse::<u32>().ok());
    ensure!(
        output.status.success() && major.is_some_and(|major| major >= 18),
        "{program} must be version 18 or newer"
    );
    Ok(())
}

async fn inspect_source(connection: &mut PgConnection) -> Result<bool> {
    let versions: Vec<String> =
        sqlx::query_scalar("SELECT version FROM public.schema_migrations ORDER BY version")
            .fetch_all(&mut *connection)
            .await
            .context("reading Sure schema_migrations")?;
    ensure!(!versions.is_empty(), "Sure schema_migrations is empty");
    ensure!(
        versions.iter().all(|version| version.len() == 14
            && version.bytes().all(|byte| byte.is_ascii_digit())),
        "Sure schema_migrations contains an invalid version"
    );
    let extra: Vec<_> = versions
        .iter()
        .filter(|version| version.as_str() > SURE_SCHEMA_VERSION)
        .map(String::as_str)
        .collect();
    if !extra.is_empty() {
        bail!(
            "Sure is newer than baseline {SURE_SCHEMA_VERSION}, extra migrations: {}. Restore an older Sure backup or update the RSure baseline.",
            extra.join(", ")
        );
    }
    let older = !versions
        .iter()
        .any(|version| version == SURE_SCHEMA_VERSION);
    let (families, users): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM public.families), (SELECT count(*) FROM public.users)",
    )
    .fetch_one(&mut *connection)
    .await?;
    ensure!(
        families <= 1 && users <= 1,
        "RSure supports one household and user; the source has {families} families and {users} users"
    );

    println!("Sure row counts (schema {}):", versions.last().unwrap());
    for table in TABLES {
        let exists: bool = sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
            .bind(format!("public.{table}"))
            .fetch_one(&mut *connection)
            .await?;
        if older && !exists {
            println!("  {table}: absent before migration");
            continue;
        }
        let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT count(*) FROM public.{table}"
        )))
        .fetch_one(&mut *connection)
        .await
        .with_context(|| format!("counting {table}"))?;
        println!("  {table}: {count}");
    }
    inspect_precision(connection).await?;
    Ok(older)
}

async fn inspect_precision(connection: &mut PgConnection) -> Result<()> {
    let columns: Vec<(String, String)> = sqlx::query_as(
        "SELECT c.relname, a.attname
           FROM pg_class c JOIN pg_namespace n ON c.relnamespace = n.oid
           JOIN pg_attribute a ON c.oid = a.attrelid
          WHERE n.nspname = 'public' AND c.relkind IN ('r', 'p')
            AND a.attnum > 0 AND NOT a.attisdropped
            AND format_type(a.atttypid, a.atttypmod) IN ('numeric(34,18)', 'numeric')
          ORDER BY c.relname, a.attname",
    )
    .fetch_all(&mut *connection)
    .await?;
    println!("Numeric precision (maximum significant digits):");
    let mut problems = Vec::new();
    for (table, column) in columns {
        let ident = |name: &str| format!("\"{}\"", name.replace('"', "\"\""));
        let field = ident(&column);
        let sql = format!(
            "WITH numbers AS (
                 SELECT CASE WHEN {field}::text NOT IN ('NaN','Infinity','-Infinity')
                             THEN regexp_replace(replace(trim_scale(abs({field}))::text, '.', ''), '^0+', '')
                        END AS coefficient,
                        CASE WHEN {field}::text NOT IN ('NaN','Infinity','-Infinity')
                             THEN scale(trim_scale({field})) END AS scale,
                        {field} IS NOT NULL AS present
                   FROM public.{}
             )
             SELECT max(CASE WHEN coefficient IS NOT NULL
                             THEN greatest(1, length(rtrim(coefficient, '0'))) END),
                    coalesce(bool_or(present AND (coefficient IS NULL OR scale > 28
                      OR length(coefficient) > 29
                      OR (length(coefficient) = 29
                          AND coefficient COLLATE \"C\" > '79228162514264337593543950335'))), false)
               FROM numbers",
            ident(&table),
        );
        let (digits, unrepresentable): (Option<i32>, bool) =
            sqlx::query_as(sqlx::AssertSqlSafe(sql))
                .fetch_one(&mut *connection)
                .await
                .with_context(|| format!("checking precision in {table}.{column}"))?;
        println!("  {table}.{column}: {}", digits.unwrap_or_default());
        if digits.is_some_and(|digits| digits > 28) || unrepresentable {
            problems.push(format!("{table}.{column}"));
        }
    }
    ensure!(
        problems.is_empty(),
        "numeric values exceed the supported precision or rust_decimal range in {}",
        problems.join(", ")
    );
    Ok(())
}

async fn restore(archive: &std::path::Path, mut target: Command, args: &Args) -> Result<()> {
    let mut restore = Command::new("pg_restore")
        .args(["--clean", "--if-exists", "--no-owner", "--no-privileges"])
        .arg("--file=-")
        .arg(archive)
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .context("starting pg_restore")?;

    let mut psql = target
        .args([
            "--no-psqlrc",
            "--no-password",
            "--quiet",
            "--set=ON_ERROR_STOP=1",
        ])
        .arg(format!("--set=expected_target={}", args.replace_target))
        .arg(format!("--set=copy_marker={TARGET_MARKER}"))
        .arg(format!("--set=copy_lock={COPY_LOCK}"))
        .args(["--file=-", "--output=/dev/null"])
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .context("starting target psql")?;
    let output = psql.stderr.take().context("opening psql diagnostics")?;
    // Restore diagnostics can contain the failed COPY row. Keep only the guard's fixed errors.
    let diagnostic = tokio::spawn(async move {
        let mut reader = BufReader::new(output).lines();
        while let Ok(Some(line)) = reader.next_line().await {
            if let Some((_, message)) = line.split_once("ERROR:  ") {
                match message {
                    "The target connection points to a different database than --replace-target"
                    | "The target is the source database or another copy operation is in progress"
                    | "RSure requires a PostgreSQL 18 or newer target"
                    | "Connect to the target as its database owner"
                    | "Disconnect other clients from the target before replacing it"
                    | "Refusing to replace a nonempty target that was not created by sure-copy"
                    | "A target with logical subscriptions cannot be replaced" => {
                        eprintln!("{message}");
                    }
                    _ => {}
                }
            }
        }
    });

    let mut input = psql.stdin.take().context("opening target stdin")?;
    let result: Result<()> = async {
        input.write_all(include_bytes!("target.sql")).await?;
        tokio::io::copy(
            &mut restore.stdout.take().context("opening pg_restore output")?,
            &mut input,
        )
        .await?;
        let status = restore.wait().await?;
        ensure!(status.success(), "pg_restore failed ({status})");
        if args.anonymise {
            input.write_all(include_bytes!("anonymise.sql")).await?;
        }
        input
            .write_all(b"\nCOMMENT ON DATABASE :\"expected_target\" IS :'copy_marker';\nCOMMIT;\n")
            .await?;
        Ok(())
    }
    .await;
    drop(input);
    let status = psql.wait().await?;
    diagnostic.await?;
    ensure!(
        status.success(),
        "target restore failed ({status}); verify the database name, ownership, marker and server/client versions"
    );
    result?;
    Ok(())
}
