//! Connection pool, start-up schema preparation and advisory locks.

use sqlx::Connection;
use sqlx::migrate::Migrator;
use sqlx::postgres::PgPoolOptions;

pub type Db = sqlx::PgPool;

/// The `schema_migrations` version of Sure at the commit RSure's baseline was dumped from.
pub const SURE_SCHEMA_VERSION: &str = "20261209100000";

const BASELINE: &str = include_str!("../../../schema/sure_fcdf6bb.sql");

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
    if !has_tables(db).await? {
        load_baseline(db).await?;
    } else {
        check_sure_version(db).await?;
    }

    MIGRATOR.run(db).await?;
    Ok(())
}

/// Whether the database holds any table: a database without one is new, and has nothing to back up.
pub async fn has_tables(db: &Db) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM information_schema.tables \
         WHERE table_schema = 'public' AND table_type = 'BASE TABLE')",
    )
    .fetch_one(db)
    .await
}

/// Whether [`prepare`] would change the schema of a database that already has tables: RSure's
/// migrations that are not yet recorded as applied.
pub async fn migrations_pending(db: &Db) -> sqlx::Result<bool> {
    if !has_tables(db).await? {
        return Ok(false);
    }
    let recorded: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM information_schema.tables \
         WHERE table_schema = 'public' AND table_name = '_sqlx_migrations')",
    )
    .fetch_one(db)
    .await?;
    if !recorded {
        return Ok(!MIGRATOR.migrations.is_empty());
    }
    let applied: Vec<i64> = sqlx::query_scalar("SELECT version FROM _sqlx_migrations")
        .fetch_all(db)
        .await?;
    Ok(MIGRATOR
        .iter()
        .any(|migration| !applied.contains(&migration.version)))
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

/// Namespaces of Sure's `pg_advisory_xact_lock(namespace, hashtext(key))` calls.
pub mod lock_namespace {
    /// `Budget::RolloverCalculator::LOCK_NAMESPACE`, keyed by the rollover chain.
    pub const BUDGET_ROLLOVER: i32 = 1_920_231_276;
    /// `PageCache::PAGE_LOCK_NAMESPACE`, keyed by the page cache key.
    pub const PAGE_CACHE: i32 = 4015;
    /// `RecurringTransaction::Allocator::ENTRY_LOCK_NAMESPACE`.
    pub const RECURRING_ENTRY: i32 = 8311;
    /// `Rule::POSITION_LOCK_NAMESPACE`, keyed by the family id.
    pub const RULE_POSITION: i32 = 4013;
}

/// `User::FIRST_USER_ROLE_LOCK_KEY`, taken with the single-bigint form.
pub const FIRST_USER_ROLE_LOCK_KEY: i64 = 8_391_247;

/// `pg_advisory_xact_lock(namespace, hashtext(key))`, released when the transaction ends. Pass the
/// transaction as `&mut *tx`.
pub async fn advisory_xact_lock(
    tx: &mut sqlx::PgConnection,
    namespace: i32,
    key: &str,
) -> sqlx::Result<()> {
    sqlx::query("SELECT pg_advisory_xact_lock($1, hashtext($2))")
        .bind(namespace)
        .bind(key)
        .execute(tx)
        .await?;
    Ok(())
}

/// `pg_try_advisory_xact_lock(namespace, hashtext(key))`: whether the lock was taken.
pub async fn try_advisory_xact_lock(
    tx: &mut sqlx::PgConnection,
    namespace: i32,
    key: &str,
) -> sqlx::Result<bool> {
    sqlx::query_scalar("SELECT pg_try_advisory_xact_lock($1, hashtext($2))")
        .bind(namespace)
        .bind(key)
        .fetch_one(tx)
        .await
}

/// `pg_advisory_xact_lock(a, b)` with two integers, as `RecurringTransaction::Allocator` does.
pub async fn advisory_xact_lock_ints(
    tx: &mut sqlx::PgConnection,
    namespace: i32,
    id: i32,
) -> sqlx::Result<()> {
    sqlx::query("SELECT pg_advisory_xact_lock($1, $2)")
        .bind(namespace)
        .bind(id)
        .execute(tx)
        .await?;
    Ok(())
}

/// `pg_advisory_xact_lock(key)` with one bigint.
pub async fn advisory_xact_lock_bigint(tx: &mut sqlx::PgConnection, key: i64) -> sqlx::Result<()> {
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(key)
        .execute(tx)
        .await?;
    Ok(())
}

/// `pg_try_advisory_xact_lock(key)` with one bigint: whether the lock was taken.
pub async fn try_advisory_xact_lock_bigint(
    tx: &mut sqlx::PgConnection,
    key: i64,
) -> sqlx::Result<bool> {
    sqlx::query_scalar("SELECT pg_try_advisory_xact_lock($1)")
        .bind(key)
        .fetch_one(tx)
        .await
}

/// The bigint key Sure derives from a text, `Digest::SHA1.hexdigest(text).to_i(16) % (2**63)`
/// (`Goal.whole_account_claim_lock_key`, `lock_auto_match_transfers!`): the low 63 bits of the
/// digest.
pub fn digest_lock_key(text: &str) -> i64 {
    use sha1::{Digest, Sha1};
    let digest = Sha1::digest(text.as_bytes());
    let low: [u8; 8] = digest[12..20]
        .try_into()
        .expect("a SHA-1 digest has 20 bytes");
    (u64::from_be_bytes(low) & (i64::MAX as u64)) as i64
}
