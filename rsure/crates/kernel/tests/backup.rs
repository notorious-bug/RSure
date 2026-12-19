//! Backup retention, the pending-migration check that triggers the start-up backup, and the
//! settings the `pg_dump` and `pg_restore` runs depend on.

use std::time::{Duration, SystemTime};

use kernel::backup::{self, BackupError, Reason, RestoreMode};
use kernel::config::Config;
use kernel::{db, test_support};

fn config_in(dir: &std::path::Path, database_url: &str) -> Config {
    let state =
        test_support::app_state(&sqlx::PgPool::connect_lazy("postgres://x@localhost/x").unwrap());
    Config {
        data_dir: dir.to_path_buf(),
        database_url: database_url.to_string(),
        ..(*state.config).clone()
    }
}

fn scratch_dir() -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("rsure-backup-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(dir.join("backups")).unwrap();
    dir
}

fn touch(path: &std::path::Path, age_days: u64) {
    let file = std::fs::File::create(path).unwrap();
    file.set_modified(SystemTime::now() - Duration::from_secs(age_days * 86_400))
        .unwrap();
}

#[tokio::test]
async fn prune_deletes_only_old_backups() {
    let dir = scratch_dir();
    let backups = dir.join("backups");
    touch(&backups.join("rsure-20260101-030000-nightly.dump"), 20);
    touch(&backups.join("rsure-20261215-030000-nightly.dump"), 3);
    touch(&backups.join("notes.txt"), 400);
    let config = config_in(&dir, "postgres://x@localhost/x");

    let removed = backup::prune(&config, 14).await.unwrap();

    assert_eq!(removed, 1);
    assert!(!backups.join("rsure-20260101-030000-nightly.dump").exists());
    assert!(backups.join("rsure-20261215-030000-nightly.dump").exists());
    assert!(backups.join("notes.txt").exists());
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn list_returns_dumps_newest_first_and_skips_other_files() {
    let dir = scratch_dir();
    let backups = dir.join("backups");
    touch(&backups.join("rsure-20260101-030000-nightly.dump"), 20);
    touch(&backups.join("rsure-20261215-030000-manual.dump"), 3);
    touch(
        &backups.join("rsure-20261216-030000-nightly.dump.partial"),
        0,
    );
    touch(&backups.join("notes.txt"), 1);
    let config = config_in(&dir, "postgres://x@localhost/x");

    let files = backup::list(&config).await.unwrap();

    let names: Vec<_> = files
        .iter()
        .map(|file| file.path.file_name().unwrap().to_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "rsure-20261215-030000-manual.dump",
            "rsure-20260101-030000-nightly.dump"
        ]
    );
    assert_eq!(files[0].size, 0);
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn list_without_a_backups_directory_is_empty() {
    let dir = std::env::temp_dir().join(format!("rsure-backup-{}", uuid::Uuid::new_v4()));
    let config = config_in(&dir, "postgres://x@localhost/x");

    assert!(backup::list(&config).await.unwrap().is_empty());
}

#[tokio::test]
async fn prune_with_zero_days_keeps_everything() {
    let dir = scratch_dir();
    touch(&dir.join("backups/rsure-20200101-030000-nightly.dump"), 900);
    let config = config_in(&dir, "postgres://x@localhost/x");

    assert_eq!(backup::prune(&config, 0).await.unwrap(), 0);
    assert!(
        dir.join("backups/rsure-20200101-030000-nightly.dump")
            .exists()
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn a_database_url_that_is_not_postgres_is_refused_before_anything_runs() {
    let dir = scratch_dir();
    let config = config_in(&dir, "mysql://x@localhost/x");

    let created = backup::create(&config, Reason::Manual, chrono::Utc::now().naive_utc()).await;
    let restored = backup::restore(&config, &dir, RestoreMode::IntoEmpty).await;

    assert!(matches!(created, Err(BackupError::InvalidUrl)));
    assert!(restored.is_err());
    let leftovers = std::fs::read_dir(dir.join("backups")).unwrap().count();
    assert_eq!(leftovers, 0, "a failed dump leaves no file behind");
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn a_new_database_has_nothing_to_back_up() {
    let empty = test_support::empty_db().await;

    assert!(!db::has_tables(&empty).await.unwrap());
    assert!(!db::migrations_pending(&empty).await.unwrap());
}

#[tokio::test]
async fn migrations_are_pending_until_prepare_has_run_them() {
    let test_db = test_support::test_db().await;
    assert!(!db::migrations_pending(&test_db).await.unwrap());

    sqlx::query(
        "DELETE FROM _sqlx_migrations WHERE version = (SELECT max(version) FROM _sqlx_migrations)",
    )
    .execute(&*test_db)
    .await
    .unwrap();
    assert!(db::migrations_pending(&test_db).await.unwrap());

    sqlx::query("DROP TABLE _sqlx_migrations")
        .execute(&*test_db)
        .await
        .unwrap();
    assert!(db::migrations_pending(&test_db).await.unwrap());
}
