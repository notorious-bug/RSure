//! `Security::Split` (Sure's app/models/security/split.rb): the model's validations, the uniqueness
//! of an ex-date per security, and the factor between two dates. The exact ratio and the scaling of
//! quantities are in `engine::split`.

use chrono::NaiveDate;
use kernel::db::Db;
use kernel::models::SecuritySplit;
use uuid::Uuid;

use super::{FieldError, SecurityError};
use crate::engine::split::{Ratio, SplitError, validate_terms};

/// The attributes `Security::Split.create!` is given.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewSplit {
    pub security_id: Uuid,
    pub ex_date: NaiveDate,
    pub numerator: i32,
    pub denominator: i32,
    pub source: String,
}

/// The model's validations, without the uniqueness check: presence, positive integer terms, and
/// a share count that changes. `validate` adds the ex-date uniqueness the database also enforces.
fn term_errors(new: &NewSplit) -> Vec<FieldError> {
    let mut errors = Vec::new();
    if new.source.trim().is_empty() {
        errors.push(FieldError {
            field: "source",
            message: "can't be blank".into(),
        });
    }
    match validate_terms(i64::from(new.numerator), i64::from(new.denominator)) {
        Ok(_) => {}
        Err(SplitError::NumeratorNotPositive) => errors.push(FieldError {
            field: "numerator",
            message: "must be greater than 0".into(),
        }),
        Err(SplitError::DenominatorNotPositive) => errors.push(FieldError {
            field: "denominator",
            message: "must be greater than 0".into(),
        }),
        Err(SplitError::ChangesShareCount { numerator }) => errors.push(FieldError {
            field: "denominator",
            message: format!("must be other than {numerator}"),
        }),
        Err(_) => {}
    }
    errors
}

/// `valid?` on a new split: the term rules and whether the security already has this ex-date.
pub async fn validate(db: &Db, new: &NewSplit) -> sqlx::Result<Vec<FieldError>> {
    let mut errors = term_errors(new);
    let taken: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM security_splits WHERE security_id = $1 AND ex_date = $2)",
    )
    .bind(new.security_id)
    .bind(new.ex_date)
    .fetch_one(db)
    .await?;
    if taken {
        errors.push(FieldError {
            field: "ex_date",
            message: "has already been taken".into(),
        });
    }
    Ok(errors)
}

/// `Security::Split.create!`.
pub async fn create(db: &Db, new: NewSplit) -> Result<SecuritySplit, SecurityError> {
    let errors = validate(db, &new).await?;
    if !errors.is_empty() {
        return Err(SecurityError::Invalid(errors));
    }
    let row = sqlx::query_as(
        "INSERT INTO security_splits (security_id, ex_date, numerator, denominator, source, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, now(), now()) RETURNING *",
    )
    .bind(new.security_id)
    .bind(new.ex_date)
    .bind(new.numerator)
    .bind(new.denominator)
    .bind(&new.source)
    .fetch_one(db)
    .await?;
    Ok(row)
}

/// `Security#split_factor_between(from, to)`: the product of the ratios of the splits that go ex
/// after `from` and on or before `to`. One when there are none.
pub async fn factor_between(
    db: &Db,
    security_id: Uuid,
    from: NaiveDate,
    to: NaiveDate,
) -> sqlx::Result<Ratio> {
    let terms: Vec<(i32, i32)> = sqlx::query_as(
        "SELECT numerator, denominator FROM security_splits \
         WHERE security_id = $1 AND ex_date > $2 AND ex_date <= $3 ORDER BY ex_date, id",
    )
    .bind(security_id)
    .bind(from)
    .bind(to)
    .fetch_all(db)
    .await?;
    let factor = terms
        .into_iter()
        .fold(Ratio::ONE, |factor, (numerator, denominator)| {
            let ratio = Ratio::new(i64::from(numerator), i64::from(denominator))
                .expect("security_splits terms are positive");
            factor * ratio
        });
    Ok(factor)
}
