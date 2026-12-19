//! The transactions a rule matches (Sure's `Rule#matching_scope` and its readers).
//!
//! The resource is the family's visible transactions: those on a draft or active account, leaving
//! out the parents of a split, from the rule's effective date on. Each condition adds a boolean
//! expression (see `filters`); all of them must hold.

use chrono::NaiveDate;
use kernel::db::Db;
use sqlx::{Postgres, QueryBuilder};
use uuid::Uuid;

use crate::filters::{self, ConditionError};
use crate::model::RuleDef;
use crate::safe_regex::{self, TimeoutError};

#[derive(Debug, thiserror::Error)]
pub enum MatchError {
    #[error("Rule::SafeRegex::TimeoutError: {0}")]
    Timeout(#[from] TimeoutError),
    #[error("Rule::ConditionFilter::UnsupportedOperatorError: {0}")]
    Condition(#[from] ConditionError),
    #[error("ActiveRecord::StatementInvalid: {0}")]
    Db(#[from] sqlx::Error),
}

impl MatchError {
    /// The class Sure would name in a failed run's message.
    pub fn is_timeout(&self) -> bool {
        matches!(self, MatchError::Timeout(_))
    }
}

/// The ids of the family's transactions the rule matches. `within` limits the scope to those
/// transactions before any pattern is resolved, so an immediate run does not scan the whole
/// family.
pub async fn matching_ids(
    db: &Db,
    def: &RuleDef,
    within: Option<&[Uuid]>,
) -> Result<Vec<Uuid>, MatchError> {
    let mut qb = base_query(def.rule.family_id, def.rule.effective_date, within);
    for node in &def.conditions {
        qb.push(" AND ");
        filters::push_condition(&mut qb, &node.condition, &node.subs)?;
    }

    // A pattern is the one condition whose cost the database cannot bound by itself, so its
    // matches are resolved under a statement timeout.
    if !def.uses_regex() {
        return Ok(qb.build_query_scalar().fetch_all(db).await?);
    }
    let mut tx = db.begin().await?;
    sqlx::query("SELECT set_config('statement_timeout', $1, true)")
        .bind(safe_regex::EXECUTION_TIMEOUT_MS.to_string())
        .execute(&mut *tx)
        .await?;
    match qb.build_query_scalar().fetch_all(&mut *tx).await {
        Ok(ids) => Ok(ids),
        Err(error) if safe_regex::is_timeout(&error) => {
            Err(TimeoutError(safe_regex::EXECUTION_TIMEOUT_MS).into())
        }
        Err(error) => Err(error.into()),
    }
}

fn base_query(
    family_id: Uuid,
    effective_date: Option<NaiveDate>,
    within: Option<&[Uuid]>,
) -> QueryBuilder<Postgres> {
    let mut qb = QueryBuilder::new(
        "SELECT transactions.id FROM transactions \
         JOIN entries ON entries.entryable_type = 'Transaction' AND entries.entryable_id = transactions.id \
         JOIN accounts ON accounts.id = entries.account_id \
         LEFT JOIN categories ON categories.id = transactions.category_id \
         LEFT JOIN merchants ON merchants.id = transactions.merchant_id \
         WHERE accounts.family_id = ",
    );
    qb.push_bind(family_id);
    qb.push(
        " AND accounts.status IN ('draft', 'active') \
         AND NOT EXISTS (SELECT 1 FROM entries ce WHERE ce.parent_entry_id = entries.id)",
    );
    if let Some(date) = effective_date {
        qb.push(" AND entries.date >= ").push_bind(date);
    }
    if let Some(ids) = within {
        qb.push(" AND transactions.id = ANY(")
            .push_bind(ids.to_vec())
            .push(")");
    }
    qb
}

/// `Rule#affected_resource_count`: a pattern that times out reads as zero here; the failure
/// surfaces where the rule actually runs.
pub async fn affected_resource_count(db: &Db, def: &RuleDef) -> Result<i64, MatchError> {
    match matching_ids(db, def, None).await {
        Ok(ids) => Ok(ids.len() as i64),
        Err(MatchError::Timeout(_)) => Ok(0),
        Err(error) => Err(error),
    }
}

/// `Rule.total_affected_resource_count`: unique transactions matched by any of the rules.
pub async fn total_affected_resource_count(db: &Db, defs: &[RuleDef]) -> Result<i64, MatchError> {
    let mut seen = std::collections::HashSet::new();
    for def in defs {
        match matching_ids(db, def, None).await {
            Ok(ids) => seen.extend(ids),
            Err(MatchError::Timeout(_)) => continue,
            Err(error) => return Err(error),
        }
    }
    Ok(seen.len() as i64)
}

/// `Rule#matches_transaction?`: a pattern that times out matches nothing here, as it does when
/// the rule runs.
pub async fn matches_transaction(
    db: &Db,
    def: &RuleDef,
    transaction_id: Uuid,
) -> Result<bool, MatchError> {
    match matching_ids(db, def, Some(&[transaction_id])).await {
        Ok(ids) => Ok(!ids.is_empty()),
        Err(MatchError::Timeout(_)) => Ok(false),
        Err(error) => Err(error),
    }
}
