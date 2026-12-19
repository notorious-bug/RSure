//! Row structs, typed enums and family-scoped finders for the in-scope tables of Sure's schema.
//!
//! Rows are plain data: one `sqlx::FromRow` struct per table (`rows`), Sure's string enums
//! (`enums`), the delegated types `Accountable` and `Entryable` (`delegated`) and finders that
//! never return another family's rows (`finders`). Writes belong to the feature crates, which
//! must leave generated columns alone (`accounts.classification`, the `balances` start and end
//! columns). The kernel's own models carry their logic next to the row: `family`, `user`
//! (names, email and the `preferences` jsonb), `session`, `sync_record` and `settings`.

mod delegated;
mod enums;
mod family;
mod family_merchant;
mod finders;
mod invitation;
mod invite_code;
mod rails_zones;
mod rows;
mod session;
mod settings;
mod sync_record;
mod user;

pub use delegated::{Accountable, AccountableType, Entryable, EntryableType};
pub use enums::*;
pub use family::TimeZoneError;
pub use family_merchant::{COLORS as MERCHANT_COLORS, FamilyMerchant, NO_MERCHANT_FILTER_VALUE};
pub use invitation::{
    EXPIRES_AFTER_DAYS as INVITATION_EXPIRES_AFTER_DAYS, INVITATION_ROLES, Invitation,
    InvitationError, NewInvitation, emailable as invitations_emailable, valid_email,
};
pub use invite_code::InviteCode;
pub use rows::*;
pub use session::{INACTIVITY_TIMEOUT, SESSION_TOUCH_INTERVAL};
pub use settings::{ONBOARDING_STATES, PageCacheSetting, Settings};
pub use sync_record::{NewSync, STALE_AFTER, VISIBLE_FOR};
pub use user::{Preferences, SectionNamespace, UnknownSectionNamespace, normalize_email};
