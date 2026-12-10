//! Shared test setup: a fresh database with Sure's fixtures, today-relative dates.
#![allow(dead_code)]

use chrono::{Duration, NaiveDate, Utc};
use kernel::db::Db;
use kernel::test_support::{self, TestDb, identify};
use uuid::Uuid;

/// `Date.current`: the real date, so fixture ERB dates and test dates agree.
pub fn today() -> NaiveDate {
    Utc::now().date_naive()
}

/// `n.days.ago.to_date`.
pub fn days_ago(days: i64) -> NaiveDate {
    today() - Duration::days(days)
}

/// `n.days.from_now.to_date`.
pub fn days_from_now(days: i64) -> NaiveDate {
    today() + Duration::days(days)
}

/// The id of a fixture label, as `accounts(:depository)`.
pub fn label(name: &str) -> Uuid {
    identify(name)
}

pub fn dylan_family() -> Uuid {
    label("dylan_family")
}

/// A fresh database with Sure's fixtures and the locale files loaded.
pub async fn fixture_db() -> TestDb {
    kernel::i18n::ensure_loaded();
    let db = test_support::test_db().await;
    test_support::fixtures(&db).await.expect("fixtures load");
    db
}

/// An empty (no fixtures) migrated database, for tests that build their own rows.
pub async fn empty_db() -> TestDb {
    kernel::i18n::ensure_loaded();
    test_support::test_db().await
}

pub fn db_ref(db: &TestDb) -> &Db {
    db
}
