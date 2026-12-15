//! `Holding::Search`: filters over the holdings the caller may already see (`ScopedSearch`). Each
//! filter is optional; `None` leaves it off.

use chrono::NaiveDate;
use kernel::db::Db;
use kernel::models::Holding;
use uuid::Uuid;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HoldingSearch {
    pub account_id: Option<Uuid>,
    pub account_ids: Option<Vec<Uuid>>,
    pub security_id: Option<Uuid>,
    pub date: Option<NaiveDate>,
    pub start_date: Option<NaiveDate>,
    pub end_date: Option<NaiveDate>,
}

impl HoldingSearch {
    /// `holdings_scope`: the holdings of `scope` (the accounts the caller may see) that pass every
    /// filter. A search only narrows the scope it is given. Unordered.
    pub async fn holdings(&self, db: &Db, scope: &[Uuid]) -> sqlx::Result<Vec<Holding>> {
        sqlx::query_as(
            "SELECT * FROM holdings \
             WHERE account_id = ANY($1) \
               AND ($2::uuid IS NULL OR account_id = $2) \
               AND ($3::uuid[] IS NULL OR account_id = ANY($3)) \
               AND ($4::uuid IS NULL OR security_id = $4) \
               AND ($5::date IS NULL OR date = $5) \
               AND ($6::date IS NULL OR date >= $6) \
               AND ($7::date IS NULL OR date <= $7)",
        )
        .bind(scope)
        .bind(self.account_id)
        .bind(self.account_ids.clone())
        .bind(self.security_id)
        .bind(self.date)
        .bind(self.start_date)
        .bind(self.end_date)
        .fetch_all(db)
        .await
    }
}
