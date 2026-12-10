//! Sure's `RecurringTransaction::Search`: filters a family's series by status and account. Filters
//! narrow the scope they are given and never widen it.

use kernel::db::Db;
use kernel::models::{RecurringStatus, RecurringTransaction};
use uuid::Uuid;

/// The filters of a search. Unset filters match everything.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Search {
    pub status: Option<RecurringStatus>,
    pub account_id: Option<Uuid>,
}

impl Search {
    /// The series of `family_id` among `scope` (series ids) that match the filters.
    pub async fn recurring_transactions(
        &self,
        db: &Db,
        family_id: Uuid,
        scope: &[Uuid],
    ) -> sqlx::Result<Vec<RecurringTransaction>> {
        sqlx::query_as(
            "SELECT * FROM recurring_transactions \
             WHERE family_id = $1 \
               AND id = ANY($2) \
               AND ($3::text IS NULL OR status = $3) \
               AND ($4::uuid IS NULL OR account_id = $4)",
        )
        .bind(family_id)
        .bind(scope)
        .bind(self.status.map(RecurringStatus::as_str))
        .bind(self.account_id)
        .fetch_all(db)
        .await
    }
}
