//! Port of `test/models/invite_code_test.rb`.

use chrono::{NaiveDate, NaiveDateTime};
use kernel::models::InviteCode;
use kernel::test_support::{self, TestDb};

fn now() -> NaiveDateTime {
    NaiveDate::from_ymd_opt(2026, 12, 7)
        .unwrap()
        .and_hms_opt(10, 0, 0)
        .unwrap()
}

async fn count(db: &TestDb) -> usize {
    InviteCode::all(db).await.unwrap().len()
}

async fn claim(db: &TestDb, token: &str) -> bool {
    let mut conn = db.acquire().await.unwrap();
    InviteCode::claim(&mut conn, token).await.unwrap()
}

#[tokio::test]
async fn claim_destroys_the_invite_token() {
    let db = test_support::test_db().await;
    let code = InviteCode::generate(&db, now()).await.unwrap();
    assert_eq!(count(&db).await, 1);

    claim(&db, &code).await;

    assert_eq!(count(&db).await, 0);
}

#[tokio::test]
async fn claim_returns_true_if_valid() {
    let db = test_support::test_db().await;
    let code = InviteCode::generate(&db, now()).await.unwrap();

    assert!(claim(&db, &code).await);
}

#[tokio::test]
async fn claim_is_falsy_if_invalid() {
    let db = test_support::test_db().await;

    assert!(!claim(&db, "invalid").await);
}

#[tokio::test]
async fn generate_creates_a_new_invite_and_returns_its_token() {
    let db = test_support::test_db().await;

    let token = InviteCode::generate(&db, now()).await.unwrap();

    assert_eq!(count(&db).await, 1);
    assert_eq!(InviteCode::all(&db).await.unwrap()[0].token, token.as_str());
    assert_eq!(token.len(), 8);
    assert!(token.bytes().all(|b| b.is_ascii_hexdigit()));
}

#[tokio::test]
async fn claim_matches_the_token_in_any_case() {
    let db = test_support::test_db().await;
    let code = InviteCode::generate(&db, now()).await.unwrap();

    assert!(claim(&db, &code.to_uppercase()).await);
}
