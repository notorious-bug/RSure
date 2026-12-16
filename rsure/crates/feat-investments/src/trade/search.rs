//! Filters for the trades the caller may already see, on their entry's account and date.
//! Port of `Trade::Search`.

use chrono::NaiveDate;
use kernel::db::Db;
use uuid::Uuid;

/// The filters of a trade search. Each `None` leaves that filter off.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TradeSearch {
    pub account_id: Option<Uuid>,
    pub account_ids: Option<Vec<Uuid>>,
    pub start_date: Option<NaiveDate>,
    pub end_date: Option<NaiveDate>,
}

impl TradeSearch {
    /// The entry ids in `scope` that pass every filter, ordered by id. The date range is inclusive
    /// at both ends, on the entry date.
    pub async fn trades_scope(&self, db: &Db, scope: &[Uuid]) -> sqlx::Result<Vec<Uuid>> {
        sqlx::query_scalar(
            "SELECT e.id FROM entries e \
             WHERE e.id = ANY($1) \
               AND ($2::uuid IS NULL OR e.account_id = $2) \
               AND ($3::uuid[] IS NULL OR e.account_id = ANY($3)) \
               AND ($4::date IS NULL OR e.date >= $4) \
               AND ($5::date IS NULL OR e.date <= $5) \
             ORDER BY e.id",
        )
        .bind(scope)
        .bind(self.account_id)
        .bind(self.account_ids.as_deref())
        .bind(self.start_date)
        .bind(self.end_date)
        .fetch_all(db)
        .await
    }
}
