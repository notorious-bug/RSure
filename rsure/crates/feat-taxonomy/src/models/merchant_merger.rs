//! Merging merchants into one (Sure's `Merchant::Merger`).

use kernel::db::Db;
use uuid::Uuid;

use super::Result;

/// Moves the family's transactions of each source to `target_id`, flags the moved entries as
/// user-modified so a provider sync keeps the merge, and deletes each family-owned source.
/// Returns how many sources were merged; sources equal to the target are skipped.
pub async fn merge(db: &Db, family_id: Uuid, target_id: Uuid, source_ids: &[Uuid]) -> Result<usize> {
    todo!()
}
