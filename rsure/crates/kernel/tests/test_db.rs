//! `test_support::test_db`: a prepared database per test, independent of the others.

use kernel::test_support;

#[tokio::test]
async fn each_test_db_is_prepared_and_isolated() {
    let first = test_support::test_db().await;
    let second = test_support::test_db().await;

    sqlx::query("SELECT count(*) FROM rsure_jobs")
        .fetch_one(&*first)
        .await
        .expect("RSure's migrations are applied");
    sqlx::query(
        "INSERT INTO families (name, created_at, updated_at) VALUES ('Only here', now(), now())",
    )
    .execute(&*first)
    .await
    .unwrap();

    let in_second: i64 = sqlx::query_scalar("SELECT count(*) FROM families")
        .fetch_one(&*second)
        .await
        .unwrap();
    assert_eq!(in_second, 0);
}
