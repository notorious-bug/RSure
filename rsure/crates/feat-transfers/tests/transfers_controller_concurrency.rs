//! Port of Sure's `test/controllers/transfers_controller_concurrency_test.rb`.
//!
//! Skipped, with the reason per test:
//! - "a fee saved while Auto Match displaces the guess is refused cleanly": needs a second
//!   connection running the auto matcher's own transaction, held uncommitted while the fee request
//!   waits on the row lock. The matcher opens its transaction internally, so there is no seam to
//!   hold it open from a test yet.
//! - "a fee edit gives up when the transfer stays locked past the timeout": needs the edit lock
//!   timeout to be configurable (Sure stubs `Transfer.edit_lock_timeout` to 200ms). RSure's
//!   `model::EDIT_LOCK_TIMEOUT` is a constant (5s), so the test would wait for the full timeout.

mod common_c;

use axum::http::Method;
use common_c::*;
use kernel::db::Db;

/// `SHOW lock_timeout` on a pooled connection.
async fn lock_timeout(db: &Db) -> String {
    sqlx::query_scalar("SHOW lock_timeout")
        .fetch_one(db)
        .await
        .expect("setting read")
}

#[tokio::test]
async fn a_saved_edit_leaves_the_connections_lock_timeout_as_it_was() {
    let app = SignedIn::admin().await;
    let legs = fixture_legs();
    let before = lock_timeout(&app.db).await;

    let response = app
        .send(
            Method::PATCH,
            &format!("/transfers/{}", legs.transfer),
            &form(&[("transfer[notes]", "Bank fee")]),
        )
        .await;

    assert_eq!(status(&response), axum::http::StatusCode::FOUND);
    let notes: Option<String> = sqlx::query_scalar("SELECT notes FROM transfers WHERE id = $1")
        .bind(legs.transfer)
        .fetch_one(&*app.db)
        .await
        .expect("transfer");
    assert_eq!(notes.as_deref(), Some("Bank fee"));
    assert_eq!(lock_timeout(&app.db).await, before);
}
