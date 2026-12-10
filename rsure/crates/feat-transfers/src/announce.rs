//! `Entry#sync_account_later`'s hook side for transfer writes: the account sync is requested inside
//! the write's transaction, and `EntryChanged` tells listeners (the balance engine schedules a sync
//! for a future-dated leg) once it has committed.

use kernel::AppState;
use kernel::hooks::{EntryChange, EntryChanged};
use uuid::Uuid;

use crate::model;

/// Fires `EntryChanged` for both legs and the fee transactions of a committed transfer write.
/// A transfer that is gone, or a hook that fails, is ignored: the write already committed.
pub async fn entries_changed(
    state: &AppState,
    family_id: Uuid,
    transfer_id: Uuid,
    change: EntryChange,
) {
    let Ok(mut conn) = state.db.acquire().await else {
        return;
    };
    let Ok(view) = model::load(&mut conn, transfer_id).await else {
        return;
    };
    let legs = view
        .inflow
        .iter()
        .chain(view.outflow.iter())
        .chain(view.fees.iter());
    for leg in legs {
        let Some(date) = leg.entry.date else {
            continue;
        };
        let event = EntryChanged {
            family_id,
            account_id: leg.account.id,
            entry_id: leg.entry.id,
            change,
            date,
        };
        let _ = state.hooks.fire_entry_changed(state, event).await;
    }
}
