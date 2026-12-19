//! WS-43 slice A: household members, invitations, invite codes and roles. See
//! `rsure/plan/workstreams/WS-43-household.md` for the scope and the Sure files it ports.
//!
//! - `invitations`: invite one person or many, remove an invitation, and the page its link opens.
//! - `invite_codes`: a super admin's single-use sign-up codes.
//! - `profile`: the members list on the profile page and removing a member.
//! - `service`: the actions behind them, with the emailed invitation and the bulk batch.
//!
//! The models (`kernel::models::Invitation`, `InviteCode`) and the registration that joins a
//! family live in `kernel` and `feat-settings`, so sign-up needs nothing from this crate.

mod http;
mod invitations;
mod invite_codes;
mod profile;
pub mod service;

use kernel::AppState;

/// Routes that need a signed-in user.
pub fn routes() -> axum::Router<AppState> {
    axum::Router::new()
        .merge(invitations::routes())
        .merge(invite_codes::routes())
        .merge(profile::routes())
}

/// The page an invitation link opens, which needs no session.
pub fn public_routes() -> axum::Router<AppState> {
    invitations::public_routes()
}

pub fn register_jobs(_registry: &mut kernel::jobs::Registry) {}

pub fn register_hooks(hooks: &mut kernel::hooks::Hooks) {
    hooks.add_profile_section(profile::section);
}
