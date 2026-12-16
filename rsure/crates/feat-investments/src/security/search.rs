//! `Security::Search` (Sure's app/models/security/search.rb): filters for the securities the caller
//! may already see. Ticker and MIC match whatever their case. The scope is the set of security ids
//! the caller may see; `None` means every security.

use kernel::db::Db;
use kernel::models::Security as Row;
use sqlx::{Postgres, QueryBuilder};
use uuid::Uuid;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SecuritySearch {
    pub ticker: Option<String>,
    pub exchange_operating_mic: Option<String>,
    pub kind: Option<String>,
    pub offline: Option<bool>,
}

/// `Security::Search#securities_scope`.
pub async fn securities(
    db: &Db,
    scope: Option<&[Uuid]>,
    filters: &SecuritySearch,
) -> sqlx::Result<Vec<Row>> {
    let mut query = QueryBuilder::<Postgres>::new("SELECT * FROM securities WHERE TRUE");
    if let Some(ids) = scope {
        query
            .push(" AND id = ANY(")
            .push_bind(ids.to_vec())
            .push(")");
    }
    if let Some(ticker) = &filters.ticker {
        query
            .push(" AND LOWER(securities.ticker) = ")
            .push_bind(ticker.to_lowercase());
    }
    if let Some(mic) = &filters.exchange_operating_mic {
        query
            .push(" AND exchange_operating_mic = ")
            .push_bind(mic.to_uppercase());
    }
    if let Some(kind) = &filters.kind {
        query.push(" AND kind = ").push_bind(kind.clone());
    }
    if let Some(offline) = filters.offline {
        query.push(" AND offline = ").push_bind(offline);
    }
    query.push(" ORDER BY id");
    query.build_query_as::<Row>().fetch_all(db).await
}

/// The combobox's search over the local table, in place of Sure's provider search: the securities
/// whose ticker or name contains `query` (any case), of `country_code` when one is given. A blank
/// query finds none. At most 25 rows, by ticker.
pub async fn search_local(
    db: &Db,
    query: &str,
    country_code: Option<&str>,
) -> sqlx::Result<Vec<Row>> {
    let query = query.trim();
    if query.is_empty() {
        return Ok(Vec::new());
    }
    // LIKE's wildcards in the query match themselves, with the default backslash escape.
    let escaped = query
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_");
    let pattern = format!("%{escaped}%");
    let mut sql = QueryBuilder::<Postgres>::new("SELECT * FROM securities WHERE (ticker ILIKE ");
    sql.push_bind(pattern.clone())
        .push(" OR name ILIKE ")
        .push_bind(pattern)
        .push(")");
    if let Some(country) = country_code {
        sql.push(" AND country_code = ")
            .push_bind(country.to_uppercase());
    }
    sql.push(" ORDER BY ticker, id LIMIT 25");
    sql.build_query_as::<Row>().fetch_all(db).await
}
