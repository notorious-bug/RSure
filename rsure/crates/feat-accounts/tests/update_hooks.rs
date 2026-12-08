//! Editing an account fires an entry-changed hook when the edit writes a new current-balance anchor.

mod common;

use std::sync::{Arc, Mutex};

use axum::http::Method;
use common::SignedIn;
use kernel::hooks::{EntryChange, EntryChanged};
use kernel::test_support::identify;

/// An app whose entry-changed hook records every event it is fired.
async fn recording_app() -> (SignedIn, Arc<Mutex<Vec<EntryChanged>>>) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let recorder = seen.clone();
    let app = SignedIn::with_hooks(move |hooks| {
        let recorder = recorder.clone();
        hooks.on_entry_changed(move |_state, event| {
            let recorder = recorder.clone();
            async move {
                recorder.lock().unwrap().push(event);
                Ok(())
            }
        });
    })
    .await;
    (app, seen)
}

#[tokio::test]
async fn a_changed_balance_fires_an_entry_changed_for_the_new_anchor() {
    let (app, seen) = recording_app().await;
    let id = identify("depository");

    app.send(
        Method::PATCH,
        &format!("/depositories/{id}"),
        "account[name]=Checking&account[balance]=9876.54",
    )
    .await;

    let events = seen.lock().unwrap().clone();
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0].account_id, id);
    assert_eq!(events[0].family_id, identify("dylan_family"));
    assert!(matches!(events[0].change, EntryChange::Created));
}

#[tokio::test]
async fn an_update_that_keeps_the_balance_fires_nothing() {
    let (app, seen) = recording_app().await;
    let id = identify("depository");
    let balance: rust_decimal::Decimal =
        sqlx::query_scalar("SELECT balance FROM accounts WHERE id = $1")
            .bind(id)
            .fetch_one(&*app.db)
            .await
            .unwrap();

    app.send(
        Method::PATCH,
        &format!("/depositories/{id}"),
        &format!("account[name]=Checking&account[balance]={balance}"),
    )
    .await;

    assert!(seen.lock().unwrap().is_empty());
}
