use anyhow::{Context, Result};
use kernel::db::Db;
use sqlx::PgConnection;
use sure_copy::TABLES;

use super::{Check, Mismatch};

pub(crate) struct RowCounts;

impl Check for RowCounts {
    fn name(&self) -> &'static str {
        "row counts"
    }

    async fn run(&self, sure: &Db, rs: &Db) -> Result<Vec<Mismatch>> {
        let mut source = sure.begin().await?;
        let mut target = rs.begin().await?;
        for tx in [&mut source, &mut target] {
            sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
                .execute(&mut **tx)
                .await?;
        }
        let mut mismatches = Vec::new();
        for table in TABLES {
            let source_count = count(&mut source, table)
                .await
                .with_context(|| format!("counting Sure {table}"))?;
            let target_count = count(&mut target, table)
                .await
                .with_context(|| format!("counting RSure {table}"))?;
            if source_count != target_count {
                mismatches.push(Mismatch::values(
                    table,
                    "row count",
                    source_count,
                    target_count,
                ));
            }
        }
        Ok(mismatches)
    }
}

async fn count(connection: &mut PgConnection, table: &str) -> sqlx::Result<i64> {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT count(*) FROM public.{table}"
    )))
    .fetch_one(connection)
    .await
}
