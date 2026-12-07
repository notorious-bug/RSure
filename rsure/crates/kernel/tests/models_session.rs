//! Port of `test/models/session_test.rb`. "Today" is passed in rather than read from the clock.
//! The two tests that stub a concurrent touch or destroy of the session between the stale
//! query and the row lock are skipped: `Session::clean` is one `DELETE ... WHERE`, which
//! PostgreSQL re-evaluates on the locked row, so there is no window to stub.

use chrono::{Duration, NaiveDate, NaiveDateTime};
use kernel::models::{INACTIVITY_TIMEOUT, SESSION_TOUCH_INTERVAL, Session};
use kernel::test_support::{self, TestDb, identify};
use uuid::Uuid;

fn now() -> NaiveDateTime {
    NaiveDate::from_ymd_opt(2026, 12, 7)
        .unwrap()
        .and_hms_opt(10, 30, 0)
        .unwrap()
}

async fn fixture_db() -> TestDb {
    let db = test_support::test_db().await;
    test_support::fixtures_at(&db, now()).await.unwrap();
    db
}

async fn create(db: &TestDb) -> Session {
    Session::create(db, identify("family_admin"), None, None, now())
        .await
        .unwrap()
}

async fn set_updated_at(db: &TestDb, id: Uuid, at: NaiveDateTime) {
    sqlx::query("UPDATE sessions SET updated_at = $1 WHERE id = $2")
        .bind(at)
        .bind(id)
        .execute(&**db)
        .await
        .unwrap();
}

async fn exists(db: &TestDb, id: Uuid) -> bool {
    Session::find(db, id).await.unwrap().is_some()
}

#[tokio::test]
async fn clean_destroys_sessions_inactive_past_the_timeout() {
    let db = fixture_db().await;
    let stale = create(&db).await;
    set_updated_at(
        &db,
        stale.id,
        now() - INACTIVITY_TIMEOUT - Duration::days(1),
    )
    .await;
    let fresh = create(&db).await;

    let deleted = Session::clean(&db, now()).await.unwrap();

    // The fixture session is stamped with the fixtures' load time, so it is fresh too.
    assert_eq!(deleted, 1);
    assert!(!exists(&db, stale.id).await);
    assert!(exists(&db, fresh.id).await);
}

#[tokio::test]
async fn expired_is_true_once_past_the_inactivity_timeout() {
    let db = fixture_db().await;
    let session = create(&db).await;
    assert!(!session.expired(now()));

    set_updated_at(
        &db,
        session.id,
        now() - INACTIVITY_TIMEOUT - Duration::days(1),
    )
    .await;
    let session = Session::find(&db, session.id).await.unwrap().unwrap();

    assert!(session.expired(now()));
}

#[tokio::test]
async fn find_active_by_cookie_returns_nil_for_a_blank_cookie() {
    let db = fixture_db().await;

    assert!(
        Session::find_active_by_cookie(&db, None, now())
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        Session::find_active_by_cookie(&db, Some(""), now())
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn find_active_by_cookie_returns_nil_for_an_unknown_session_id() {
    let db = fixture_db().await;

    let unknown = Uuid::new_v4().to_string();

    assert!(
        Session::find_active_by_cookie(&db, Some(&unknown), now())
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        Session::find_active_by_cookie(&db, Some("not-a-uuid"), now())
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn find_active_by_cookie_returns_the_session_when_active() {
    let db = fixture_db().await;
    let session = create(&db).await;

    let found = Session::find_active_by_cookie(&db, Some(&session.id.to_string()), now())
        .await
        .unwrap();

    assert_eq!(found.map(|s| s.id), Some(session.id));
}

#[tokio::test]
async fn find_active_by_cookie_destroys_and_returns_nil_for_an_expired_session() {
    let db = fixture_db().await;
    let session = create(&db).await;
    set_updated_at(
        &db,
        session.id,
        now() - INACTIVITY_TIMEOUT - Duration::days(1),
    )
    .await;

    let found = Session::find_active_by_cookie(&db, Some(&session.id.to_string()), now())
        .await
        .unwrap();

    assert!(found.is_none());
    assert!(!exists(&db, session.id).await);
}

#[tokio::test]
async fn find_active_by_cookie_destroys_and_returns_nil_when_the_user_is_inactive() {
    let db = fixture_db().await;
    let session = create(&db).await;
    sqlx::query("UPDATE users SET active = false WHERE id = $1")
        .bind(identify("family_admin"))
        .execute(&*db)
        .await
        .unwrap();

    let found = Session::find_active_by_cookie(&db, Some(&session.id.to_string()), now())
        .await
        .unwrap();

    assert!(found.is_none());
    assert!(!exists(&db, session.id).await);
}

#[tokio::test]
async fn find_active_by_cookie_refreshes_updated_at_once_past_the_touch_interval() {
    let db = fixture_db().await;
    let session = create(&db).await;
    set_updated_at(
        &db,
        session.id,
        now() - SESSION_TOUCH_INTERVAL - Duration::minutes(1),
    )
    .await;

    Session::find_active_by_cookie(&db, Some(&session.id.to_string()), now())
        .await
        .unwrap();

    let reloaded = Session::find(&db, session.id).await.unwrap().unwrap();
    assert!(reloaded.updated_at > now() - SESSION_TOUCH_INTERVAL);
}

#[tokio::test]
async fn find_active_by_cookie_does_not_touch_a_recently_active_session() {
    let db = fixture_db().await;
    let session = create(&db).await;
    let recent = now() - SESSION_TOUCH_INTERVAL + Duration::minutes(1);
    set_updated_at(&db, session.id, recent).await;

    Session::find_active_by_cookie(&db, Some(&session.id.to_string()), now())
        .await
        .unwrap();

    let reloaded = Session::find(&db, session.id).await.unwrap().unwrap();
    assert_eq!(reloaded.updated_at, recent);
}

#[tokio::test]
async fn set_preferred_tab_only_persists_allowlisted_keys() {
    let db = fixture_db().await;
    let session = create(&db).await;

    Session::set_preferred_tab(&db, session.id, "account_sidebar_tab", "asset")
        .await
        .unwrap();
    let session = Session::find(&db, session.id).await.unwrap().unwrap();
    assert_eq!(
        session.preferred_tab("account_sidebar_tab"),
        Some("asset".into())
    );

    Session::set_preferred_tab(&db, session.id, "some_arbitrary_key", "evil")
        .await
        .unwrap();
    let session = Session::find(&db, session.id).await.unwrap().unwrap();
    assert_eq!(session.preferred_tab("some_arbitrary_key"), None);
}

#[tokio::test]
async fn creating_a_session_records_the_login_and_counts_it_on_the_user() {
    let db = fixture_db().await;
    let before: i32 = sqlx::query_scalar("SELECT sessions_count FROM users WHERE id = $1")
        .bind(identify("family_admin"))
        .fetch_one(&*db)
        .await
        .unwrap();

    let session = Session::create(
        &db,
        identify("family_admin"),
        Some("Mozilla/5.0"),
        Some("203.0.113.9"),
        now(),
    )
    .await
    .unwrap();

    let (count, last_login): (i32, Option<NaiveDateTime>) =
        sqlx::query_as("SELECT sessions_count, last_login_at FROM users WHERE id = $1")
            .bind(identify("family_admin"))
            .fetch_one(&*db)
            .await
            .unwrap();
    assert_eq!(count, before + 1);
    assert_eq!(last_login, Some(now()));
    assert_eq!(session.user_agent.as_deref(), Some("Mozilla/5.0"));
    assert_eq!(session.ip_address.as_deref(), Some("203.0.113.9"));
    // Python: hashlib.sha256(b"203.0.113.9").hexdigest()
    assert_eq!(
        session.ip_address_digest.as_deref(),
        Some("d861b7e91033ebc1c1e8e7af3929010158b3241b54ca87ef73e79c32f26400ec")
    );

    Session::destroy(&db, session.id).await.unwrap();
    let after: i32 = sqlx::query_scalar("SELECT sessions_count FROM users WHERE id = $1")
        .bind(identify("family_admin"))
        .fetch_one(&*db)
        .await
        .unwrap();
    assert_eq!(after, before);
}
