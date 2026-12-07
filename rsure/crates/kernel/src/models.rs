//! Row structs, typed enums and family-scoped finders for the in-scope tables of Sure's schema.
//!
//! Rows are plain data: one `sqlx::FromRow` struct per table (`rows`), Sure's string enums
//! (`enums`), the delegated types `Accountable` and `Entryable` (`delegated`) and finders that
//! never return another family's rows (`finders`). Writes belong to the feature crates, which
//! must leave generated columns alone (`accounts.classification`, the `balances` start and end
//! columns).

mod delegated;
mod enums;
mod family;
mod finders;
mod rails_zones;
mod rows;
mod user;

pub use delegated::{Accountable, AccountableType, Entryable, EntryableType};
pub use enums::*;
pub use family::TimeZoneError;
pub use rows::*;
pub use user::{Preferences, SectionNamespace, UnknownSectionNamespace, normalize_email};
