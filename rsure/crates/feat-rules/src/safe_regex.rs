//! Guards the `matches_regex` rule operator (Sure's `Rule::SafeRegex`).
//!
//! The pattern runs inside PostgreSQL (`~*`), whose matcher is not a backtracking engine, so
//! nested quantifiers stay linear. Two things are not safe and are closed here: back-references
//! (`\1` to `\9`) are refused, and a pattern PostgreSQL will not compile is probed once at save
//! so a saved rule cannot fail on every sync. Execution is bounded by a statement timeout.

use kernel::db::Db;

pub const MAX_LENGTH: usize = 200;
pub const PROBE_TIMEOUT_MS: u32 = 1_000;
pub const EXECUTION_TIMEOUT_MS: u32 = 5_000;

/// SQLSTATE of `query_canceled`, what a statement timeout raises.
const QUERY_CANCELED: &str = "57014";
/// SQLSTATE of `invalid_regular_expression`.
const INVALID_REGULAR_EXPRESSION: &str = "2201B";

/// Why a pattern is refused, as `Rule::SafeRegex.error_for` reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PatternError {
    Blank,
    TooLong,
    Backreference,
    Invalid,
    TooComplex,
}

impl PatternError {
    /// The suffix of the `regex_*` locale key the error is shown with.
    pub fn locale_key(self) -> &'static str {
        match self {
            PatternError::Blank => "blank",
            PatternError::TooLong => "too_long",
            PatternError::Backreference => "backreference",
            PatternError::Invalid => "invalid",
            PatternError::TooComplex => "too_complex",
        }
    }
}

/// The statement exceeded its time limit (`Rule::SafeRegex::TimeoutError`).
#[derive(Debug, thiserror::Error)]
#[error("regular expression exceeded {0} ms")]
pub struct TimeoutError(pub u32);

/// Whether the database cancelled the statement because of the timeout.
pub fn is_timeout(error: &sqlx::Error) -> bool {
    error
        .as_database_error()
        .and_then(|database| database.code())
        .is_some_and(|code| code == QUERY_CANCELED)
}

/// An escape is a backslash and the character after it. Reading them in pairs keeps an escaped
/// backslash followed by a digit (`\\1`) from reading as a back-reference.
fn has_backreference(pattern: &str) -> bool {
    let mut chars = pattern.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('1'..='9') => return true,
                Some(_) => {}
                None => break,
            }
        }
    }
    false
}

/// `Rule::SafeRegex.error_for`: `None` when the pattern is safe to store and run.
pub async fn error_for(db: &Db, pattern: &str) -> sqlx::Result<Option<PatternError>> {
    if pattern.trim().is_empty() {
        return Ok(Some(PatternError::Blank));
    }
    if pattern.chars().count() > MAX_LENGTH {
        return Ok(Some(PatternError::TooLong));
    }
    if has_backreference(pattern) {
        return Ok(Some(PatternError::Backreference));
    }
    compile_error(db, pattern).await
}

/// PostgreSQL compiles the pattern before it looks at the subject, so an empty subject is enough
/// to surface a pattern it rejects.
async fn compile_error(db: &Db, pattern: &str) -> sqlx::Result<Option<PatternError>> {
    let mut tx = db.begin().await?;
    sqlx::query("SELECT set_config('statement_timeout', $1, true)")
        .bind(PROBE_TIMEOUT_MS.to_string())
        .execute(&mut *tx)
        .await?;
    let probe = sqlx::query_scalar::<_, bool>("SELECT '' ~* $1")
        .bind(pattern)
        .fetch_one(&mut *tx)
        .await;
    match probe {
        Ok(_) => Ok(None),
        Err(error) if is_timeout(&error) => Ok(Some(PatternError::TooComplex)),
        Err(error)
            if error
                .as_database_error()
                .and_then(|database| database.code())
                .is_some_and(|code| code == INVALID_REGULAR_EXPRESSION) =>
        {
            Ok(Some(PatternError::Invalid))
        }
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::has_backreference;

    #[test]
    fn backreferences_are_read_in_escape_pairs() {
        assert!(has_backreference(r"(a)\1"));
        assert!(has_backreference(r"(a)(b)\2"));
        assert!(!has_backreference(r"\\1"));
        assert!(!has_backreference(r"\d+"));
        assert!(!has_backreference(r"abc\"));
    }
}
