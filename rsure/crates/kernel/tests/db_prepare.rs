//! Start-up check: what `db::prepare` leaves in the database, and what it refuses.

use kernel::db;
use kernel::test_support;

async fn table_exists(pool: &db::Db, name: &str) -> bool {
    sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT 1 FROM information_schema.tables WHERE table_schema = 'public' AND table_name = $1)",
    )
    .bind(name)
    .fetch_one(pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn prepare_loads_baseline_into_an_empty_database_and_runs_migrations() {
    let test_db = test_support::empty_db().await;

    db::prepare(&test_db).await.unwrap();

    assert!(table_exists(&test_db, "accounts").await);
    assert!(table_exists(&test_db, "rsure_jobs").await);
    let version: String = sqlx::query_scalar("SELECT max(version) FROM schema_migrations")
        .fetch_one(&*test_db)
        .await
        .unwrap();
    assert_eq!(version, "20261205005000");
    let migration: String = sqlx::query_scalar(
        "SELECT description FROM _sqlx_migrations WHERE version = 20261207000000",
    )
    .fetch_one(&*test_db)
    .await
    .unwrap();
    assert_eq!(migration, "ws00 rsure jobs");
}

#[tokio::test]
async fn prepare_runs_only_migrations_on_a_sure_database_at_the_supported_version() {
    let test_db = test_support::empty_db().await;
    db::load_baseline(&test_db).await.unwrap();
    sqlx::query("INSERT INTO families (name, created_at, updated_at) VALUES ('Restored copy', now(), now())")
        .execute(&*test_db)
        .await
        .unwrap();

    db::prepare(&test_db).await.unwrap();

    assert!(table_exists(&test_db, "rsure_jobs").await);
    let families: i64 =
        sqlx::query_scalar("SELECT count(*) FROM families WHERE name = 'Restored copy'")
            .fetch_one(&*test_db)
            .await
            .unwrap();
    assert_eq!(families, 1);
}

#[tokio::test]
async fn prepare_refuses_a_sure_database_at_another_version() {
    let test_db = test_support::empty_db().await;
    db::load_baseline(&test_db).await.unwrap();
    sqlx::query("INSERT INTO schema_migrations (version) VALUES ('20270101000000')")
        .execute(&*test_db)
        .await
        .unwrap();

    let error = db::prepare(&test_db).await.unwrap_err();

    assert!(error.to_string().contains("20270101000000"), "{error}");
    assert!(!table_exists(&test_db, "rsure_jobs").await);
}

#[tokio::test]
async fn prepare_refuses_a_database_that_is_not_sure_s() {
    let test_db = test_support::empty_db().await;
    sqlx::query("CREATE TABLE something_else (id int)")
        .execute(&*test_db)
        .await
        .unwrap();

    let error = db::prepare(&test_db).await.unwrap_err();

    assert!(error.to_string().contains("not a Sure database"), "{error}");
}
