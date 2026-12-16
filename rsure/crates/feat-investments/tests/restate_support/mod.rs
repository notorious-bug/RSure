//! What the restate tests need to stand in for Sure's Mocha expectations on `Account#lock!` and
//! `Balance::Materializer`: the account's row lock held from another connection while a request
//! waits on it, and a restatement that fails in the database.
//!
//! Sure checks the order of lock, change and restatement with a Mocha sequence. Here the order is
//! observed in Postgres: while the account lock is held elsewhere, a request that took the lock
//! first has written nothing, so every row it would change is still free to lock, and it makes its
//! change only once the lock is released.
#![allow(dead_code)]

use std::time::Duration;

use kernel::db::Db;
use sqlx::{Connection, PgConnection, Postgres, Transaction};
use uuid::Uuid;

/// The account row, locked `FOR UPDATE` in a transaction on a connection of its own (not the
/// pool's), as `account.with_lock` holds it for a sync.
pub struct HeldLock {
    connection: PgConnection,
}

impl HeldLock {
    pub async fn take(db: &Db, account: Uuid) -> HeldLock {
        let mut connection = PgConnection::connect_with(&db.connect_options())
            .await
            .expect("a connection for the lock holder");
        sqlx::query("BEGIN").execute(&mut connection).await.unwrap();
        sqlx::query("SELECT id FROM accounts WHERE id = $1 FOR UPDATE")
            .bind(account)
            .fetch_one(&mut connection)
            .await
            .expect("the account lock");
        HeldLock { connection }
    }

    /// Runs `statement` (with `$1` bound to `id`) in the lock holder's transaction, as a request
    /// that commits while another waits for the account.
    pub async fn execute(&mut self, statement: &str, id: Uuid) {
        sqlx::query(sqlx::AssertSqlSafe(statement.to_string()))
            .bind(id)
            .execute(&mut self.connection)
            .await
            .expect("the lock holder's write");
    }

    /// Commits, which lets the waiting request take the lock.
    pub async fn release(mut self) {
        sqlx::query("COMMIT")
            .execute(&mut self.connection)
            .await
            .unwrap();
    }
}

/// Waits until a backend of this database is waiting on a lock, which is the request waiting for
/// the account. Bounded: a request that never reaches the lock fails the test.
pub async fn wait_until_blocked(db: &Db) {
    for _ in 0..500 {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity \
             WHERE datname = current_database() AND wait_event_type = 'Lock' \
               AND pid <> pg_backend_pid()",
        )
        .fetch_one(db)
        .await
        .unwrap();
        if waiting > 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("no request waited for the account lock");
}

/// Whether every row of `table` matching `condition` (bound to `id`) can be locked at once without
/// waiting, which is false while another transaction has written to or locked one of them.
pub async fn rows_free(db: &Db, table: &str, condition: &str, id: Uuid) -> bool {
    let mut tx: Transaction<'_, Postgres> = db.begin().await.unwrap();
    let result = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT 1 FROM {table} WHERE {condition} FOR UPDATE NOWAIT"
    )))
    .bind(id)
    .fetch_all(&mut *tx)
    .await;
    let _ = tx.rollback().await;
    match result {
        Ok(_) => true,
        Err(sqlx::Error::Database(error)) if error.code().as_deref() == Some("55P03") => false,
        Err(error) => panic!("unexpected error probing {table}: {error}"),
    }
}

/// Makes a restatement fail: a holding row written without its security changing raises, and so
/// does a new one. A remap or a reset changes the security of every row it writes, and a lot edit
/// writes no holding, so only the restatement that follows them hits this. Stands in for Mocha's
/// `materialize_balances.raises(...)`.
pub async fn fail_restatements(db: &Db) {
    for statement in [
        "CREATE FUNCTION fail_restatement() RETURNS trigger LANGUAGE plpgsql AS $$ \
         BEGIN \
           IF TG_OP = 'INSERT' OR NEW.security_id = OLD.security_id THEN \
             RAISE EXCEPTION 'restatement failed'; \
           END IF; \
           RETURN NEW; \
         END $$",
        "CREATE TRIGGER fail_restatement BEFORE INSERT OR UPDATE ON holdings \
         FOR EACH ROW EXECUTE FUNCTION fail_restatement()",
    ] {
        sqlx::query(statement).execute(db).await.unwrap();
    }
}
