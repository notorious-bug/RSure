//! The Ruby oracle comparison, run by hand: loads Sure's fixtures into the `oracle` database next
//! to the one `DATABASE_URL` names, syncs every account with this engine, and keeps the result in
//! the `rust_balances` table. Sure's own materializer is then run over the same database and the
//! two are compared in SQL.
//!
//! `cargo test -p engine-balances --test oracle -- --ignored`

use chrono::Utc;
use kernel::test_support::{app_state, fixtures_at};

#[tokio::test]
#[ignore = "needs an `oracle` database and the Ruby side of the comparison"]
async fn sync_the_fixture_accounts_and_keep_the_balances_for_the_oracle() {
    let base = std::env::var("DATABASE_URL").expect("DATABASE_URL");
    let url = format!(
        "{}/oracle",
        base.rsplit_once('/').expect("a database URL").0
    );
    let db = sqlx::PgPool::connect(&url).await.unwrap();
    let now = Utc::now();
    fixtures_at(&db, now.naive_utc()).await.unwrap();

    let state = app_state(&db);
    let accounts = engine_balances::parity::account_ids(&db, None)
        .await
        .unwrap();
    for account in &accounts {
        let sync = kernel::sync::request(&db, *account, None)
            .await
            .unwrap()
            .sync_id;
        engine_balances::syncer::perform_at(&state, sync, now)
            .await
            .unwrap();
    }

    sqlx::query("DROP TABLE IF EXISTS rust_balances")
        .execute(&db)
        .await
        .unwrap();
    sqlx::query("CREATE TABLE rust_balances AS SELECT * FROM balances")
        .execute(&db)
        .await
        .unwrap();
    sqlx::query("DROP TABLE IF EXISTS rust_accounts")
        .execute(&db)
        .await
        .unwrap();
    sqlx::query("CREATE TABLE rust_accounts AS SELECT id, balance, cash_balance FROM accounts")
        .execute(&db)
        .await
        .unwrap();
    eprintln!("synced {} accounts", accounts.len());
}

/// The `ws12` parity check proper: after Sure has materialized the `oracle` database, a fresh
/// calculation of every account must agree with the rows Sure stored.
#[tokio::test]
#[ignore = "run after Sure's materializer has written the `oracle` database"]
async fn a_fresh_calculation_agrees_with_the_balances_sure_stored() {
    let base = std::env::var("DATABASE_URL").expect("DATABASE_URL");
    let url = format!(
        "{}/oracle",
        base.rsplit_once('/').expect("a database URL").0
    );
    let db = sqlx::PgPool::connect(&url).await.unwrap();

    let mut all = Vec::new();
    for account in engine_balances::parity::account_ids(&db, None)
        .await
        .unwrap()
    {
        let differences =
            engine_balances::parity::compare_account(&db, account, Utc::now().date_naive())
                .await
                .unwrap();
        if !differences.is_empty() {
            all.push((account, differences));
        }
    }

    assert!(all.is_empty(), "{all:#?}");
}
