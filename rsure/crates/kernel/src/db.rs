//! Connection pool, start-up schema preparation and advisory locks.

use sqlx::Connection;
use sqlx::migrate::Migrator;
use sqlx::postgres::PgPoolOptions;

pub type Db = sqlx::PgPool;

/// The `schema_migrations` version of Sure at the commit RSure's baseline was dumped from.
pub const SURE_SCHEMA_VERSION: &str = "20261205005000";

const BASELINE: &str = include_str!("../../../schema/sure_6cc5d94.sql");

pub static MIGRATOR: Migrator = sqlx::migrate!("../../migrations");

#[derive(Debug, thiserror::Error)]
pub enum PrepareError {
    #[error("the database has tables but is not a Sure database (no schema_migrations table)")]
    NotSure,
    #[error(
        "unsupported Sure schema version {found}: RSure needs {expected}. \
         Migrate the database with Sure first, or restore a copy at that version"
    )]
    UnsupportedSchema { found: String, expected: String },
    #[error(transparent)]
    Sqlx(#[from] sqlx::Error),
    #[error(transparent)]
    Migrate(#[from] sqlx::migrate::MigrateError),
}

pub async fn connect(database_url: &str) -> Result<Db, sqlx::Error> {
    PgPoolOptions::new()
        .max_connections(10)
        .connect(database_url)
        .await
}

/// Brings the database to the schema RSure runs on: loads Sure's baseline into an empty
/// database, or checks a Sure database is at the supported version, then runs RSure's migrations.
pub async fn prepare(db: &Db) -> Result<(), PrepareError> {
    let tables: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM information_schema.tables \
         WHERE table_schema = 'public' AND table_type = 'BASE TABLE'",
    )
    .fetch_one(db)
    .await?;

    if tables == 0 {
        load_baseline(db).await?;
    } else {
        check_sure_version(db).await?;
    }

    MIGRATOR.run(db).await?;
    Ok(())
}

/// Loads Sure's schema into an empty database.
///
/// The dump empties `search_path` for the rest of its session, so it runs on a connection
/// of its own that is closed afterwards, never on a pooled one.
pub async fn load_baseline(db: &Db) -> Result<(), sqlx::Error> {
    let mut connection = sqlx::PgConnection::connect_with(&*db.connect_options()).await?;
    let result = sqlx::raw_sql(BASELINE).execute(&mut connection).await;
    let closed = connection.close().await;
    result?;
    closed
}

async fn check_sure_version(db: &Db) -> Result<(), PrepareError> {
    let has_table: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM information_schema.tables \
         WHERE table_schema = 'public' AND table_name = 'schema_migrations')",
    )
    .fetch_one(db)
    .await?;
    if !has_table {
        return Err(PrepareError::NotSure);
    }

    let found: Option<String> = sqlx::query_scalar("SELECT max(version) FROM schema_migrations")
        .fetch_one(db)
        .await?;
    match found.as_deref() {
        Some(SURE_SCHEMA_VERSION) => Ok(()),
        other => Err(PrepareError::UnsupportedSchema {
            found: other.unwrap_or("none").to_string(),
            expected: SURE_SCHEMA_VERSION.to_string(),
        }),
    }
}
