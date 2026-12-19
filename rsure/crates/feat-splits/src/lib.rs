//! WS-45: transaction splits and attachments. See `rsure/plan/workstreams/WS-45-splits-attachments.md`
//! for the scope and the Sure files it ports.
//!
//! - `service`: `Entry#split!`, `split_once!`, `resplit!`, `unsplit_once!` as service functions.
//! - `references`: `Entry::SplitReferences`.
//! - `splits`: the split editor dialog and its actions.
//! - `attachments`: uploads, downloads and the attachments section, over `file-storage`.
//! - `sections`: the parts of the transaction page that belong to both.

pub mod attachments;
mod http;
pub mod references;
pub mod sections;
pub mod service;
mod splits;

use kernel::AppState;

pub fn routes() -> axum::Router<AppState> {
    axum::Router::new()
        .merge(splits::routes())
        .merge(attachments::routes())
}

pub fn register_jobs(_registry: &mut kernel::jobs::Registry) {}

pub fn register_hooks(_hooks: &mut kernel::hooks::Hooks) {}
