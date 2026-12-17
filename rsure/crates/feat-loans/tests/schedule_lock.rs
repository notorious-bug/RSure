//! The schedule lock of a loan (`Loan#with_schedule_lock`, `app/models/loan.rb`): one transaction
//! holds the account row and the loan row until it ends. These tests are not ports of Sure's
//! `test/models/loan/schedule_lock_test.rb`, which exercises provider writers that this crate does
//! not have yet.
mod common;

use common::*;
use feat_loans::store::begin_schedule_write;
use kernel::test_support::identify;

/// SQLSTATE 55P03: `lock_not_available`, raised by `NOWAIT` when another transaction holds the row.
const LOCK_NOT_AVAILABLE: &str = "55P03";

/// The SQLSTATE of the error a `NOWAIT` lock attempt raises, `None` when the lock was taken.
/// Any other failure is returned as its message so it cannot pass for a free row.
async fn nowait_lock_error(
    db: &kernel::db::Db,
    sql: &'static str,
    id: uuid::Uuid,
) -> Option<String> {
    let err = sqlx::query(sql).bind(id).execute(db).await.err()?;
    Some(match err.as_database_error().and_then(|e| e.code()) {
        Some(code) => code.into_owned(),
        None => err.to_string(),
    })
}

#[tokio::test]
async fn a_schedule_write_holds_the_account_and_loan_rows_until_it_ends() {
    let db = fixture_db().await;
    let account_id = identify("loan");
    let loan = load_loan(&db, dylan_family(), account_id).await;

    let tx = begin_schedule_write(&db, account_id, loan.id)
        .await
        .expect("the schedule lock is taken");

    assert_eq!(
        nowait_lock_error(
            &db,
            "SELECT id FROM accounts WHERE id = $1 FOR UPDATE NOWAIT",
            account_id
        )
        .await
        .as_deref(),
        Some(LOCK_NOT_AVAILABLE),
        "the account row is locked while the schedule write is open"
    );
    assert_eq!(
        nowait_lock_error(
            &db,
            "SELECT id FROM loans WHERE id = $1 FOR UPDATE NOWAIT",
            loan.id
        )
        .await
        .as_deref(),
        Some(LOCK_NOT_AVAILABLE),
        "the loan row is locked while the schedule write is open"
    );

    tx.rollback().await.expect("the schedule write rolls back");

    assert_eq!(
        nowait_lock_error(
            &db,
            "SELECT id FROM accounts WHERE id = $1 FOR UPDATE NOWAIT",
            account_id
        )
        .await,
        None,
        "the account row is free again once the write has ended"
    );
    assert_eq!(
        nowait_lock_error(
            &db,
            "SELECT id FROM loans WHERE id = $1 FOR UPDATE NOWAIT",
            loan.id
        )
        .await,
        None,
        "the loan row is free again once the write has ended"
    );
}
