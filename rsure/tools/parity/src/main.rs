mod checks;

use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result, ensure};
use checks::{Check, Mismatch, feature, recompute, rows};
use chrono::NaiveDate;
use clap::{Parser, Subcommand, ValueEnum};
use kernel::db::Db;
use sqlx::postgres::PgPoolOptions;
use uuid::Uuid;

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Selection {
    Rows,
    Recompute,
    Ws12,
    Ws15,
    Ws22,
    Ws23,
    Ws24,
    Ws25,
}

#[derive(Parser)]
#[command(about = "Compare Sure and an RSure copy")]
struct Args {
    #[command(subcommand)]
    command: Option<Command>,

    /// Check to run. Repeat this option to select several checks.
    #[arg(long, value_enum, default_value = "rows")]
    check: Vec<Selection>,

    /// Family-local comparison date (required for dated checks).
    #[arg(long)]
    today: Option<NaiveDate>,

    /// File created by the Sure WS-15 Rails export.
    #[arg(long)]
    ws15_export: Option<PathBuf>,

    /// Include category amounts from the Sure WS-22 Rails export alongside rollover.
    #[arg(long)]
    ws22_export: Option<PathBuf>,

    /// File created by the Sure WS-25 Rails export.
    #[arg(long)]
    ws25_export: Option<PathBuf>,

    /// Confirm the exact dedicated, disposable database to recompute in.
    #[arg(long)]
    recompute_target: Option<String>,
}

#[derive(Subcommand)]
enum Command {
    /// Compare persisted IBKR data for both bundled Flex statements.
    Ws31 { sure: PathBuf, rsure: PathBuf },
    /// Compare dashboard sections and chart data from two HTML files.
    Dashboard { sure: PathBuf, rsure: PathBuf },
    /// Compare two directories of report, print and CSV captures for the same ledger.
    Reports { sure: PathBuf, rsure: PathBuf },
}

#[tokio::main]
async fn main() -> ExitCode {
    match run(Args::parse()).await {
        Ok(exit) => ExitCode::from(exit),
        Err(error) => {
            eprintln!("parity: {error:#}");
            ExitCode::from(2)
        }
    }
}

async fn connect(var: &str, read_only: bool) -> Result<Db> {
    let url = std::env::var(var).with_context(|| format!("set {var}"))?;
    PgPoolOptions::new()
        .after_connect(move |connection, _| {
            Box::pin(async move {
                if read_only {
                    sqlx::query("SET default_transaction_read_only = on")
                        .execute(connection)
                        .await?;
                }
                Ok(())
            })
        })
        .connect(&url)
        .await
        .with_context(|| format!("connecting with {var}"))
}

async fn run(args: Args) -> Result<u8> {
    if let Some(command) = args.command {
        match command {
            Command::Ws31 { sure, rsure } => {
                let differences = checks::ws31::compare(&sure, &rsure)?;
                return Ok(u8::from(report("WS-31 IBKR", differences) > 0));
            }
            Command::Dashboard { sure, rsure } => {
                checks::ws20::compare(&sure, &rsure)?;
                println!("Dashboard sections and chart data match");
            }
            Command::Reports { sure, rsure } => {
                checks::ws21::compare(&sure, &rsure)?;
                println!("Reports and CSVs match for all five periods");
            }
        }
        return Ok(0);
    }

    let selected = |check| args.check.contains(&check);
    ensure!(
        args.ws22_export.is_none() || selected(Selection::Ws22),
        "use --check ws22 with --ws22-export"
    );
    let dated = [
        Selection::Recompute,
        Selection::Ws12,
        Selection::Ws15,
        Selection::Ws22,
        Selection::Ws23,
        Selection::Ws24,
        Selection::Ws25,
    ]
    .into_iter()
    .any(selected);
    let date = if dated {
        Some(
            args.today
                .context("provide the family-local --today for dated checks")?,
        )
    } else {
        None
    };
    let export = if selected(Selection::Ws15) {
        Some(
            args.ws15_export
                .as_deref()
                .context("provide --ws15-export for WS-15")?,
        )
    } else {
        None
    };
    let loan_export = if selected(Selection::Ws25) {
        Some(
            args.ws25_export
                .as_deref()
                .context("provide --ws25-export for WS-25")?,
        )
    } else {
        None
    };
    let recompute_target = if selected(Selection::Recompute) {
        Some(
            args.recompute_target
                .as_deref()
                .context("provide --recompute-target for the disposable RSure copy")?,
        )
    } else {
        None
    };
    let sure = connect("SURE_DATABASE_URL", true).await?;
    let rs = connect("RSURE_DATABASE_URL", true).await?;
    let mut sure_guard = sure.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock_shared($1)")
        .bind(sure_copy::COPY_LOCK)
        .execute(&mut *sure_guard)
        .await?;
    {
        let mut target_guard = rs.begin().await?;
        let different: bool = sqlx::query_scalar("SELECT pg_try_advisory_xact_lock($1)")
            .bind(sure_copy::COPY_LOCK)
            .fetch_one(&mut *target_guard)
            .await?;
        ensure!(
            different,
            "the target is the source database or another copy operation is in progress"
        );
    }

    let mut total = 0;
    if selected(Selection::Rows) {
        total += report(
            rows::RowCounts.name(),
            rows::RowCounts.run(&sure, &rs).await?,
        );
    }
    if let Some(today) = date {
        if selected(Selection::Ws12) {
            let check = feature::BalanceOracle(today);
            total += report(check.name(), check.run(&sure, &rs).await?);
        }
        if let Some(export) = export {
            let check = feature::IncomeStatement { today, export };
            total += report(check.name(), check.run(&sure, &rs).await?);
        }
        if selected(Selection::Ws22) {
            let check = checks::ws22::Rollover(today);
            total += report(check.name(), check.run(&sure, &rs).await?);
        }
        if let Some(path) = args.ws22_export {
            let check = checks::ws22::Amounts(today, path);
            total += report(check.name(), check.run(&sure, &rs).await?);
        }
        if selected(Selection::Ws23) {
            let check = feature::Recurring(today);
            total += report(check.name(), check.run(&sure, &rs).await?);
        }
        if selected(Selection::Ws24) {
            let check = feature::Holdings(today);
            total += report(check.name(), check.run(&sure, &rs).await?);
        }
        if let Some(export) = loan_export {
            let check = feature::LoanSchedule { today, export };
            total += report(check.name(), check.run(&sure, &rs).await?);
        }
        if let Some(target) = recompute_target {
            // Close the read-only pool before the exclusive copy check.
            rs.close().await;
            let write_pool = connect("RSURE_DATABASE_URL", false).await?;
            let check = recompute::Recompute { target, today };
            total += report(check.name(), check.run(&sure, &write_pool).await?);
            println!("PENDING [WS-24] holdings were retained as input to the balance sync");
            return Ok(if total > 0 { 1 } else { 3 });
        }
    }
    Ok(u8::from(total > 0))
}

async fn family(sure: &Db, rs: &Db) -> Result<Option<Uuid>> {
    async fn sole(db: &Db) -> Result<Option<Uuid>> {
        let ids: Vec<Uuid> =
            sqlx::query_scalar("SELECT id FROM public.families ORDER BY id LIMIT 2")
                .fetch_all(db)
                .await?;
        ensure!(
            ids.len() < 2,
            "parity supports at most one Sure family per database"
        );
        Ok(ids.first().copied())
    }
    let source = sole(sure).await?;
    ensure!(
        source == sole(rs).await?,
        "Sure and RSure family IDs differ"
    );
    Ok(source)
}

fn report(check: &str, mismatches: Vec<Mismatch>) -> usize {
    if mismatches.is_empty() {
        println!("PASS [{check}]");
    } else {
        println!("FAIL [{check}] {} difference(s)", mismatches.len());
        for mismatch in &mismatches {
            println!("{mismatch}");
        }
    }
    mismatches.len()
}
