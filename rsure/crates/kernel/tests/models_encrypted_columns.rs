//! The encrypted columns of `users` and `sessions` (`encrypts` in Sure's models): written as
//! Rails writes them, read back from Rails' output, and still readable as legacy plaintext.

use chrono::NaiveDate;
use kernel::encryption::{self, Encryption};
use kernel::models::{Session, User};
use kernel::test_support::{self, TestDb, identify};

const SECRET_KEY_BASE: &str = "test-secret-key-base-for-rsure-0123456789";

/// `EncryptedAttributeType#serialize("Alice@Example.COM")` of a deterministic, downcased scheme.
const RUBY_ALICE_EMAIL: &str = r#"{"p":"DiUoU7etiP5/vaA422oOHXo=","h":{"iv":"bnCaMcxvbz9L/z0F","at":"IVgVzxflzTSvsa3EQzjqSw=="}}"#;
/// The same for "Jürgen", non-deterministic.
const RUBY_JURGEN: &str =
    r#"{"p":"3ZMAjhdsSg==","h":{"iv":"PXBXmq5IRShtNZkz","at":"f4VhDJkfHX7QPO60bMeTMQ=="}}"#;

async fn fixture_db() -> TestDb {
    encryption::install(Some(Encryption::from_secret_key_base(SECRET_KEY_BASE)));
    let db = test_support::test_db().await;
    test_support::fixtures(&db).await.unwrap();
    db
}

async fn stored(db: &TestDb, column: &str, id: uuid::Uuid) -> Option<String> {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT {column} FROM users WHERE id = $1"
    )))
    .bind(id)
    .fetch_one(&**db)
    .await
    .unwrap()
}

#[tokio::test]
async fn email_is_stored_exactly_as_rails_stores_it() {
    let db = fixture_db().await;
    let id = identify("family_admin");

    User::update_email(&db, id, "  Alice@Example.COM ")
        .await
        .unwrap();

    assert_eq!(
        stored(&db, "email", id).await.as_deref(),
        Some(RUBY_ALICE_EMAIL)
    );
}

#[tokio::test]
async fn email_encrypted_by_rails_is_found_and_read() {
    let db = fixture_db().await;
    let id = identify("family_admin");
    sqlx::query("UPDATE users SET email = $1 WHERE id = $2")
        .bind(RUBY_ALICE_EMAIL)
        .bind(id)
        .execute(&*db)
        .await
        .unwrap();

    let user = User::find_by_email(&db, "ALICE@example.com")
        .await
        .unwrap()
        .unwrap();

    assert_eq!(user.id, id);
    assert_eq!(user.email.as_deref(), Some("alice@example.com"));
}

#[tokio::test]
async fn login_finds_a_user_whose_email_is_still_plaintext() {
    let db = fixture_db().await;
    let id = identify("family_admin");
    sqlx::query("UPDATE users SET email = 'legacy@example.com' WHERE id = $1")
        .bind(id)
        .execute(&*db)
        .await
        .unwrap();

    let user = User::find_by_email(&db, "Legacy@Example.com")
        .await
        .unwrap()
        .unwrap();

    assert_eq!(user.id, id);
    assert_eq!(user.email.as_deref(), Some("legacy@example.com"));
}

#[tokio::test]
async fn names_are_stored_encrypted_and_read_back() {
    let db = fixture_db().await;
    let id = identify("family_admin");

    User::update_names(&db, id, Some("Jürgen"), Some("Müller"))
        .await
        .unwrap();

    let first = stored(&db, "first_name", id).await.unwrap();
    assert!(Encryption::is_encrypted(&first));
    assert_ne!(first, "Jürgen");
    let user = User::find(&db, identify("empty"), id).await.unwrap();
    assert!(user.is_none(), "another family's user stays hidden");
    let user = sqlx::query_as::<_, User>("SELECT * FROM users WHERE id = $1")
        .bind(id)
        .fetch_one(&*db)
        .await
        .unwrap();
    assert_eq!(user.first_name.as_deref(), Some("Jürgen"));
    assert_eq!(user.last_name.as_deref(), Some("Müller"));
}

#[tokio::test]
async fn names_encrypted_by_rails_are_read() {
    let db = fixture_db().await;
    let id = identify("family_admin");
    sqlx::query("UPDATE users SET first_name = $1 WHERE id = $2")
        .bind(RUBY_JURGEN)
        .bind(id)
        .execute(&*db)
        .await
        .unwrap();

    let user = sqlx::query_as::<_, User>("SELECT * FROM users WHERE id = $1")
        .bind(id)
        .fetch_one(&*db)
        .await
        .unwrap();

    assert_eq!(user.first_name.as_deref(), Some("Jürgen"));
}

#[tokio::test]
async fn session_user_agent_is_stored_encrypted_and_read_back() {
    let db = fixture_db().await;
    let now = NaiveDate::from_ymd_opt(2026, 12, 7)
        .unwrap()
        .and_hms_opt(10, 0, 0)
        .unwrap();

    let session = Session::create(
        &db,
        identify("family_admin"),
        Some("Mozilla/5.0 Test"),
        None,
        now,
    )
    .await
    .unwrap();

    let raw: Option<String> = sqlx::query_scalar("SELECT user_agent FROM sessions WHERE id = $1")
        .bind(session.id)
        .fetch_one(&*db)
        .await
        .unwrap();
    assert!(Encryption::is_encrypted(&raw.unwrap()));
    let found = Session::find(&db, session.id).await.unwrap().unwrap();
    assert_eq!(found.user_agent.as_deref(), Some("Mozilla/5.0 Test"));
}
