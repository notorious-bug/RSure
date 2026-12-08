//! The sync toast slot: shown while a sync of the family is visible (`SyncStatusMonitor`). When it
//! completes, the stream `ui` registers replaces it with the refresh toast.

use kernel::hooks::Hooks;

pub fn register(hooks: &mut Hooks) {
    hooks.set_sync_toast(|state, context| async move {
        let now = chrono::Utc::now().naive_utc();
        if engine_balances::balance_sheet::family_syncing(&state.db, context.family_id, now).await?
        {
            Ok(ui::layouts::parts::sync_toast().0)
        } else {
            Ok(String::new())
        }
    });
}
