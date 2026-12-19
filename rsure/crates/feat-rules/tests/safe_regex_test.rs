//! `Rule::SafeRegexTest`.

mod common;

use common::*;
use feat_rules::safe_regex::{self, PatternError, error_for};

#[tokio::test]
async fn an_ordinary_pattern_is_accepted() {
    let db = fixture_db().await;
    assert_eq!(error_for(&db, r"^amzn\s+mktp").await.expect("probe"), None);
    assert_eq!(
        error_for(&db, "(coffee|tea) shop$").await.expect("probe"),
        None
    );
}

#[tokio::test]
async fn a_nested_quantifier_pattern_is_accepted_because_postgres_runs_it_in_linear_time() {
    let db = fixture_db().await;
    assert_eq!(error_for(&db, "(a+)+$").await.expect("probe"), None);

    let started = std::time::Instant::now();
    let matched: bool = sqlx::query_scalar("SELECT $1 ~* $2")
        .bind(format!("{}b", "a".repeat(30_000)))
        .bind("(a+)+$")
        .fetch_one(&*db)
        .await
        .expect("match");

    assert!(!matched);
    assert!(started.elapsed() < std::time::Duration::from_secs(1));
}

#[tokio::test]
async fn blank_and_whitespace_only_patterns_are_refused() {
    let db = fixture_db().await;
    assert_eq!(
        error_for(&db, "").await.expect("probe"),
        Some(PatternError::Blank)
    );
    assert_eq!(
        error_for(&db, "   ").await.expect("probe"),
        Some(PatternError::Blank)
    );
}

#[tokio::test]
async fn length_is_capped_at_the_boundary() {
    let db = fixture_db().await;
    let max = safe_regex::MAX_LENGTH;
    assert_eq!(error_for(&db, &"a".repeat(max)).await.expect("probe"), None);
    assert_eq!(
        error_for(&db, &"a".repeat(max + 1)).await.expect("probe"),
        Some(PatternError::TooLong)
    );
}

#[tokio::test]
async fn back_references_are_refused() {
    let db = fixture_db().await;
    assert_eq!(
        error_for(&db, r"(a*)*\1c").await.expect("probe"),
        Some(PatternError::Backreference)
    );
    assert_eq!(
        error_for(&db, r"(x)(y)\2").await.expect("probe"),
        Some(PatternError::Backreference)
    );
}

#[tokio::test]
async fn an_escaped_backslash_followed_by_a_digit_is_not_a_back_reference() {
    let db = fixture_db().await;
    assert_eq!(error_for(&db, r"a\\1").await.expect("probe"), None);
}

#[tokio::test]
async fn a_pattern_postgres_rejects_is_refused_at_save_time_not_at_run_time() {
    let db = fixture_db().await;
    assert_eq!(
        error_for(&db, "(").await.expect("probe"),
        Some(PatternError::Invalid)
    );
    assert_eq!(
        error_for(&db, "[a-").await.expect("probe"),
        Some(PatternError::Invalid)
    );
}

#[tokio::test]
async fn a_failed_probe_does_not_poison_the_connection() {
    let db = fixture_db().await;
    assert_eq!(
        error_for(&db, "(").await.expect("probe"),
        Some(PatternError::Invalid)
    );
    let one: i32 = sqlx::query_scalar("SELECT 1")
        .fetch_one(&*db)
        .await
        .expect("select");
    assert_eq!(one, 1);
}
