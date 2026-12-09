//! Category, tag and merchant rows and their operations (Sure's models).
//!
//! The row structs live in `kernel::models`. Operations are free functions that take the pool
//! and the family id, because Rust does not allow inherent impls on another crate's types. Every
//! query is scoped to the family it is given.

pub mod category;
pub mod category_merger;
pub mod category_search;
pub mod merchant;
pub mod merchant_merger;
pub mod tag;
pub mod tagging;

mod error;

pub use error::{Result, TaxonomyError, ValidationError};

/// Sure's `/\A#[0-9A-Fa-f]{6}\z/` color format.
pub(crate) fn is_hex_color(color: &str) -> bool {
    color.len() == 7 && color.starts_with('#') && color[1..].chars().all(|c| c.is_ascii_hexdigit())
}

/// SQL selecting the ids of the transactions that belong to a family, through their entry and
/// account. Bind the family id as `$1`.
pub(crate) const FAMILY_TRANSACTION_IDS_SQL: &str = "SELECT t.id FROM transactions t \
    JOIN entries e ON e.entryable_type = 'Transaction' AND e.entryable_id = t.id \
    JOIN accounts a ON a.id = e.account_id WHERE a.family_id = $1";

/// The ids to merge from `source_ids`: each once, and never the target itself.
pub(crate) fn unique_sources(source_ids: &[uuid::Uuid], target_id: uuid::Uuid) -> Vec<uuid::Uuid> {
    let mut unique = Vec::new();
    for &id in source_ids {
        if id != target_id && !unique.contains(&id) {
            unique.push(id);
        }
    }
    unique
}
