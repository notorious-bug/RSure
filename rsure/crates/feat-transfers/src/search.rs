//! Sure's `Transfer::Search` (and the same filter for `RejectedTransfer`). Both pair an inflow and
//! an outflow transaction, and the account and date filters match either leg.
//!
//! The legs are looked up correlated to each row's own two transactions, so the query reads only
//! the legs of the rows in scope; a free-standing entries subquery would read every family's legs
//! in the date range.

use chrono::NaiveDate;
use kernel::db::Db;
use kernel::models::TransferStatus;
use uuid::Uuid;

/// Which table the search runs over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Table {
    Transfers,
    RejectedTransfers,
}

impl Table {
    fn name(self) -> &'static str {
        match self {
            Table::Transfers => "transfers",
            Table::RejectedTransfers => "rejected_transfers",
        }
    }
}

/// The filters of a search. Unset filters match everything.
#[derive(Debug, Clone, Default)]
pub struct Search {
    /// Applies to transfers only; rejected transfers have no status.
    pub status: Option<TransferStatus>,
    pub account_id: Option<Uuid>,
    pub start_date: Option<NaiveDate>,
    pub end_date: Option<NaiveDate>,
}

impl Search {
    /// The ids of the rows of `table` that are in `scope` and match the filters.
    pub async fn ids(&self, db: &Db, table: Table, scope: &[Uuid]) -> sqlx::Result<Vec<Uuid>> {
        sqlx::query_scalar(sqlx::AssertSqlSafe(self.to_sql(table)))
            .bind(scope)
            .fetch_all(db)
            .await
    }

    /// The SQL behind [`Search::ids`]: `$1` is the scope. Filter values are inlined as literals;
    /// each is an enum string, a UUID or a date, none of which can carry SQL.
    pub fn to_sql(&self, table: Table) -> String {
        let t = table.name();
        let mut sql = format!(r#"SELECT "{t}"."id" FROM "{t}" WHERE "{t}"."id" = ANY($1)"#);
        if let (Table::Transfers, Some(status)) = (table, self.status) {
            sql.push_str(&format!(r#" AND "{t}"."status" = '{}'"#, status.as_str()));
        }
        if let Some(account_id) = self.account_id {
            sql.push_str(&format!(
                r#" AND EXISTS (SELECT 1 FROM "entries" WHERE "entries"."entryable_type" = 'Transaction' AND "entries"."account_id" = '{account_id}' AND "entries"."entryable_id" IN ("{t}"."inflow_transaction_id", "{t}"."outflow_transaction_id"))"#
            ));
        }
        if self.start_date.is_some() || self.end_date.is_some() {
            let mut dated = String::from(r#""entries"."entryable_type" = 'Transaction'"#);
            if let Some(start) = self.start_date {
                dated.push_str(&format!(r#" AND "entries"."date" >= '{start}'"#));
            }
            if let Some(end) = self.end_date {
                dated.push_str(&format!(r#" AND "entries"."date" <= '{end}'"#));
            }
            sql.push_str(&format!(
                r#" AND EXISTS (SELECT 1 FROM "entries" WHERE {dated} AND "entries"."entryable_id" IN ("{t}"."inflow_transaction_id", "{t}"."outflow_transaction_id"))"#
            ));
        }
        sql
    }
}
