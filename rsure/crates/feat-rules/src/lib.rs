//! WS-48: rules, rule groups, conditions, actions and rule runs. See
//! `rsure/plan/workstreams/WS-48-rules.md` for the scope and the Sure files it ports.
//!
//! Layout (one module per Sure class):
//! - `model`: rows and loaders of `Rule`, `Rule::Condition`, `Rule::Action`, `RuleGroup`, `RuleRun`.
//! - `filters`, `matching`, `safe_regex`: the condition filters, the SQL that finds the matching
//!   transactions, and the regular expression guard.
//! - `executors`, `runner`: the action executors (with `Enrichable`'s lock rules) and
//!   `Rule::Runner`.
//! - `save`, `groups`, `layout`, `params`: creating and editing rules and groups, `Rule::Layout`,
//!   and Rails-style nested form parameters.
//! - `jobs`: the four jobs and the calls that enqueue them.
//! - `web`: the pages.

pub mod executors;
pub mod filters;
pub mod groups;
pub mod jobs;
pub mod layout;
pub mod matching;
pub mod merchants;
pub mod model;
pub mod params;
pub mod runner;
pub mod safe_regex;
pub mod save;
mod web;

pub use jobs::apply_immediately_later;
pub use merchants::replace_merchant_references;
pub use save::create_from_grouping;

use kernel::AppState;

pub fn routes() -> axum::Router<AppState> {
    web::routes()
}

pub fn register_jobs(registry: &mut kernel::jobs::Registry) {
    jobs::register(registry);
}

/// Sure runs the rules after every family sync (`Family::Syncer#perform_post_sync`), and for the
/// transactions a person has just created or changed.
pub fn register_hooks(hooks: &mut kernel::hooks::Hooks) {
    hooks.on_family_synced(|state, event| async move {
        jobs::enqueue_apply_rules(&state.db, event.family_id).await?;
        Ok(())
    });
    hooks.on_entry_changed(|state, event| async move {
        if event.change == kernel::hooks::EntryChange::Deleted {
            return Ok(());
        }
        let transaction_id: Option<Uuid> = sqlx::query_scalar(
            "SELECT entryable_id FROM entries WHERE id = $1 AND entryable_type = 'Transaction'",
        )
        .bind(event.entry_id)
        .fetch_optional(&state.db)
        .await?;
        if let Some(transaction_id) = transaction_id {
            jobs::apply_immediately_later(&state.db, event.family_id, &[transaction_id]).await;
        }
        Ok(())
    });
}

use uuid::Uuid;
