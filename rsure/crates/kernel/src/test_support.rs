//! Fresh test databases and Sure's fixtures loaded with Rails fixture semantics.
//!
//! Every test gets its own database, created from a template that holds Sure's baseline
//! and RSure's migrations. The template is built once and reused by every test process
//! until the schema or a migration changes.

mod fixture_loader;
mod queries;

pub use fixture_loader::{fixtures_dir, identify};
pub use queries::capture_sql;

use std::ops::Deref;
use std::time::{SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{Connection, PgConnection};
use tokio::sync::OnceCell;

use crate::db::{self, Db};

/// The password of every fixture user that has one (`user_password_test` in `test/test_helper.rb`).
pub const USER_PASSWORD: &str = "maybetestpassword817983172";

const TEMPLATE_LOCK: i64 = 7_240_001;
const STALE_TEST_DATABASE_SECS: u64 = 3600;

/// Database names are generated in this module, never taken from input.
macro_rules! ddl {
    ($($t:tt)*) => {
        sqlx::query(sqlx::AssertSqlSafe(format!($($t)*)))
    };
}

static TEMPLATE: OnceCell<String> = OnceCell::const_new();

/// A database that exists for the length of one test and is dropped with it.
pub struct TestDb {
    pool: Db,
    name: String,
    admin: PgConnectOptions,
}

impl Deref for TestDb {
    type Target = Db;

    fn deref(&self) -> &Db {
        &self.pool
    }
}

impl Drop for TestDb {
    fn drop(&mut self) {
        let admin = self.admin.clone();
        let name = self.name.clone();
        let cleanup = std::thread::spawn(move || {
            let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                return;
            };
            runtime.block_on(async {
                // WITH (FORCE) disconnects the test's pool; closing the pool here would wait
                // on tasks of the test's own runtime, which this thread's caller is blocking.
                if let Ok(mut connection) = PgConnection::connect_with(&admin).await {
                    let _ = ddl!("DROP DATABASE IF EXISTS \"{name}\" WITH (FORCE)")
                        .execute(&mut connection)
                        .await;
                }
            });
        });
        let _ = cleanup.join();
    }
}

/// A database with Sure's baseline and RSure's migrations applied.
pub async fn test_db() -> TestDb {
    let template = TEMPLATE.get_or_init(build_template).await;
    create_database(Some(template)).await
}

/// Loads Sure's fixtures (`tests/fixtures/sure`) into the database.
pub async fn fixtures(db: &Db) -> anyhow::Result<()> {
    fixtures_at(db, chrono::Utc::now().naive_utc()).await
}

/// Like [`fixtures`], with the clock the ERB date expressions and default timestamps use.
pub async fn fixtures_at(db: &Db, now: chrono::NaiveDateTime) -> anyhow::Result<()> {
    fixture_loader::load(db, now).await
}

/// App state around the test's database, for handler and job tests.
pub fn app_state(db: &Db) -> crate::AppState {
    crate::AppState {
        db: db.clone(),
        config: std::sync::Arc::new(crate::config::Config {
            bind: "127.0.0.1:3000".parse().expect("a socket address"),
            database_url: String::new(),
            data_dir: ".".into(),
            backup_keep_days: 14,
            secret_key_base: "test-secret-key-base".to_string(),
            dev_autologin: false,
            encryption_primary_key: None,
            encryption_deterministic_key: None,
            encryption_key_derivation_salt: None,
        }),
        hooks: std::sync::Arc::new(crate::hooks::Hooks::default()),
        events: crate::events::Events::default(),
    }
}

/// An empty database, for tests of the start-up check itself.
pub async fn empty_db() -> TestDb {
    create_database(None).await
}

fn admin_options() -> PgConnectOptions {
    let url = std::env::var("DATABASE_URL")
        .expect("DATABASE_URL must point at a PostgreSQL server where tests may create databases");
    url.parse()
        .expect("DATABASE_URL is not a valid PostgreSQL URL")
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

async fn create_database(template: Option<&str>) -> TestDb {
    let admin = admin_options();
    let name = format!(
        "rsure_test_{}_{}",
        now_secs(),
        &uuid::Uuid::new_v4().simple().to_string()[..12]
    );
    let statement = match template {
        Some(template) => format!("CREATE DATABASE \"{name}\" TEMPLATE \"{template}\""),
        None => format!("CREATE DATABASE \"{name}\""),
    };

    let mut connection = PgConnection::connect_with(&admin).await.unwrap();
    let mut attempts = 0;
    loop {
        match sqlx::query(sqlx::AssertSqlSafe(statement.clone()))
            .execute(&mut connection)
            .await
        {
            Ok(_) => break,
            // Another session is still connected to the template for a moment.
            Err(error)
                if attempts < 50 && error.to_string().contains("being accessed by other users") =>
            {
                attempts += 1;
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
            Err(error) => panic!("could not create test database: {error}"),
        }
    }
    let _ = connection.close().await;

    let pool = PgPoolOptions::new()
        .max_connections(4)
        .connect_with(admin.clone().database(&name))
        .await
        .unwrap();
    TestDb { pool, name, admin }
}

fn template_name() -> String {
    let mut hasher = Sha256::new();
    hasher.update(include_bytes!("../../../schema/sure_fcdf6bb.sql"));
    for migration in db::MIGRATOR.iter() {
        hasher.update(migration.version.to_be_bytes());
        hasher.update(&*migration.checksum);
    }
    let digest = hasher.finalize();
    let hex: String = digest.iter().take(6).map(|b| format!("{b:02x}")).collect();
    format!("rsure_template_{hex}")
}

async fn build_template() -> String {
    let admin = admin_options();
    let name = template_name();
    let building = format!("{name}_building");

    let mut connection = PgConnection::connect_with(&admin).await.unwrap();
    sqlx::query("SELECT pg_advisory_lock($1)")
        .bind(TEMPLATE_LOCK)
        .execute(&mut connection)
        .await
        .unwrap();

    let exists: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_database WHERE datname = $1)")
            .bind(&name)
            .fetch_one(&mut connection)
            .await
            .unwrap();
    if !exists {
        ddl!("DROP DATABASE IF EXISTS \"{building}\" WITH (FORCE)")
            .execute(&mut connection)
            .await
            .unwrap();
        ddl!("CREATE DATABASE \"{building}\"")
            .execute(&mut connection)
            .await
            .unwrap();
        let pool = PgPoolOptions::new()
            .max_connections(2)
            .connect_with(admin.clone().database(&building))
            .await
            .unwrap();
        db::prepare(&pool)
            .await
            .expect("could not prepare the template database");
        pool.close().await;
        // The rename publishes the template only once it is complete.
        ddl!("ALTER DATABASE \"{building}\" RENAME TO \"{name}\"")
            .execute(&mut connection)
            .await
            .unwrap();
    }

    sweep_old_databases(&mut connection, &name).await;
    let _ = sqlx::query("SELECT pg_advisory_unlock($1)")
        .bind(TEMPLATE_LOCK)
        .execute(&mut connection)
        .await;
    let _ = connection.close().await;
    name
}

/// Drops templates of older schemas and test databases that a crashed run left behind.
async fn sweep_old_databases(connection: &mut PgConnection, current_template: &str) {
    let names: Vec<String> = sqlx::query_scalar(
        "SELECT datname FROM pg_database WHERE datname LIKE 'rsure\\_template\\_%' OR datname LIKE 'rsure\\_test\\_%'",
    )
    .fetch_all(&mut *connection)
    .await
    .unwrap_or_default();
    let cutoff = now_secs().saturating_sub(STALE_TEST_DATABASE_SECS);
    for name in names {
        let stale = if let Some(rest) = name.strip_prefix("rsure_test_") {
            rest.split('_')
                .next()
                .and_then(|t| t.parse::<u64>().ok())
                .is_some_and(|t| t < cutoff)
        } else {
            name != current_template && !name.starts_with(&format!("{current_template}_"))
        };
        if stale {
            let _ = ddl!("DROP DATABASE IF EXISTS \"{name}\" WITH (FORCE)")
                .execute(&mut *connection)
                .await;
        }
    }
}
