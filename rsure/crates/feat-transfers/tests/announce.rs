//! `Entry#sync_account_later` for transfer writes: `EntryChanged` fires for both legs.

mod common_c;

use std::sync::{Arc, Mutex};

use common_c::*;
use feat_transfers::announce;
use kernel::AppState;
use kernel::hooks::{EntryChange, EntryChanged, Hooks};
use kernel::test_support;

#[tokio::test]
async fn entries_changed_fires_for_both_legs_of_the_transfer() {
    let db = fixture_db().await;
    let events: Arc<Mutex<Vec<EntryChanged>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = events.clone();
    let mut hooks = Hooks::default();
    hooks.on_entry_changed(move |_state, event| {
        let sink = sink.clone();
        async move {
            sink.lock().unwrap().push(event);
            Ok(())
        }
    });
    let state = AppState {
        hooks: Arc::new(hooks),
        ..test_support::app_state(&db)
    };

    announce::entries_changed(
        &state,
        dylan_family(),
        fixture_transfer(),
        EntryChange::Updated,
    )
    .await;

    let events = events.lock().unwrap();
    assert_eq!(events.len(), 2);
    assert!(events.iter().all(|e| e.change == EntryChange::Updated));
    assert_ne!(events[0].account_id, events[1].account_id);
}
