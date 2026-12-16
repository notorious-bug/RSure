//! `Security::Price` (Sure's app/models/security/price.rb) and its search (Sure's
//! app/models/security/price/search.rb).
//!
//! `carried_forward` marks a close the importer filled by repeating an earlier price; a real quote
//! is `carried_forward: false`. `provisional` marks a recent carried-forward price the importer asks
//! the provider for again. Readers of real quotes filter on `carried_forward` alone.

use chrono::NaiveDate;
use kernel::db::Db;
use kernel::models::SecurityPrice;
use rust_decimal::Decimal;
use sqlx::{Postgres, QueryBuilder};
use uuid::Uuid;

use super::{FieldError, SecurityError};

/// The attributes `Security::Price.create!` is given.
#[derive(Debug, Clone, PartialEq)]
pub struct NewPrice {
    pub security_id: Uuid,
    pub date: NaiveDate,
    pub price: Decimal,
    pub currency: String,
    pub provisional: bool,
    pub carried_forward: bool,
}

/// `Security::Price.create!`: a price needs a date, a price and a currency, and one per security,
/// date and currency.
pub async fn create(db: &Db, new: NewPrice) -> Result<SecurityPrice, SecurityError> {
    let taken: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM security_prices \
         WHERE security_id = $1 AND date = $2 AND currency = $3)",
    )
    .bind(new.security_id)
    .bind(new.date)
    .bind(&new.currency)
    .fetch_one(db)
    .await?;
    if taken {
        return Err(SecurityError::Invalid(vec![FieldError {
            field: "date",
            message: "has already been taken".into(),
        }]));
    }

    let row = sqlx::query_as(
        "INSERT INTO security_prices (security_id, date, price, currency, provisional, carried_forward, \
           created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, now(), now()) RETURNING *",
    )
    .bind(new.security_id)
    .bind(new.date)
    .bind(new.price)
    .bind(&new.currency)
    .bind(new.provisional)
    .bind(new.carried_forward)
    .fetch_one(db)
    .await?;
    Ok(row)
}

/// `Security::Price::Search`: filters for the prices of the securities the caller may see. The
/// currency matches whatever its case.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PriceSearch {
    pub security_id: Option<Uuid>,
    pub currency: Option<String>,
    pub start_date: Option<NaiveDate>,
    pub end_date: Option<NaiveDate>,
    pub provisional: Option<bool>,
    pub carried_forward: Option<bool>,
}

/// `Security::Price::Search#security_prices_scope`. `scope` is the set of security ids the caller
/// may see; `None` means every security.
pub async fn prices(
    db: &Db,
    scope: Option<&[Uuid]>,
    filters: &PriceSearch,
) -> sqlx::Result<Vec<SecurityPrice>> {
    let mut query = QueryBuilder::<Postgres>::new("SELECT * FROM security_prices WHERE TRUE");
    if let Some(ids) = scope {
        query
            .push(" AND security_id = ANY(")
            .push_bind(ids.to_vec())
            .push(")");
    }
    if let Some(id) = filters.security_id {
        query.push(" AND security_id = ").push_bind(id);
    }
    if let Some(currency) = &filters.currency {
        query
            .push(" AND currency = ")
            .push_bind(currency.to_uppercase());
    }
    if let Some(start) = filters.start_date {
        query.push(" AND date >= ").push_bind(start);
    }
    if let Some(end) = filters.end_date {
        query.push(" AND date <= ").push_bind(end);
    }
    if let Some(provisional) = filters.provisional {
        query.push(" AND provisional = ").push_bind(provisional);
    }
    if let Some(carried) = filters.carried_forward {
        query.push(" AND carried_forward = ").push_bind(carried);
    }
    query.push(" ORDER BY id");
    query.build_query_as::<SecurityPrice>().fetch_all(db).await
}
