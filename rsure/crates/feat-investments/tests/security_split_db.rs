//! Port of the database-backed cases of Sure's test/models/security/split_test.rb. The pure ones
//! (validation and the exact ratio) are in `security_split.rs`.

mod common;

use chrono::{Duration, NaiveDate};
use common::fixture_db;
use feat_investments::engine::split::Ratio;
use feat_investments::security as sec;
use feat_investments::security::split::{self, NewSplit};
use kernel::db::Db;
use kernel::models::SecuritySplit;
use uuid::Uuid;

async fn new_security(db: &Db, ticker: &str) -> Uuid {
    sec::create(
        db,
        sec::NewSecurity {
            ticker: ticker.into(),
            name: Some(format!("{ticker} name")),
            ..Default::default()
        },
    )
    .await
    .unwrap()
    .id
}

fn ex_date() -> NaiveDate {
    NaiveDate::from_ymd_opt(2025, 6, 10).unwrap()
}

async fn split(
    db: &Db,
    security_id: Uuid,
    ex: NaiveDate,
    numerator: i32,
    denominator: i32,
) -> SecuritySplit {
    split::create(
        db,
        NewSplit {
            security_id,
            ex_date: ex,
            numerator,
            denominator,
            source: "manual".into(),
        },
    )
    .await
    .unwrap()
}

/// Sure: test/models/security/split_test.rb: "one split per security per ex-date"
#[tokio::test]
async fn one_split_per_security_per_ex_date() {
    let db = fixture_db().await;
    let security = new_security(&db, "SPLT").await;
    split(&db, security, ex_date(), 2, 1).await;

    let duplicate = NewSplit {
        security_id: security,
        ex_date: ex_date(),
        numerator: 3,
        denominator: 1,
        source: "manual".into(),
    };
    assert!(!split::validate(&db, &duplicate).await.unwrap().is_empty());
    let duplicate_on_db = split::create(&db, duplicate).await.unwrap_err();
    assert_eq!(
        duplicate_on_db.errors_on("ex_date"),
        ["has already been taken"]
    );

    let other = new_security(&db, "OTHR").await;
    let other_split = NewSplit {
        security_id: other,
        ex_date: ex_date(),
        numerator: 3,
        denominator: 1,
        source: "manual".into(),
    };
    assert!(split::validate(&db, &other_split).await.unwrap().is_empty());
}

/// Sure: test/models/security/split_test.rb: "the database refuses a zero term that bypasses the model"
#[tokio::test]
async fn the_database_refuses_a_zero_term_that_bypasses_the_model() {
    let db = fixture_db().await;
    let security = new_security(&db, "SPLT").await;
    let created = split(&db, security, ex_date(), 2, 1).await;

    let result = sqlx::query("UPDATE security_splits SET denominator = 0 WHERE id = $1")
        .bind(created.id)
        .execute(&*db)
        .await;
    assert!(result.is_err());
}

/// Sure: test/models/security/split_test.rb: "deleting the security deletes its splits"
#[tokio::test]
async fn deleting_the_security_deletes_its_splits() {
    let db = fixture_db().await;
    let security = new_security(&db, "SPLT").await;
    split(&db, security, ex_date(), 2, 1).await;

    let before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM security_splits")
        .fetch_one(&*db)
        .await
        .unwrap();
    sec::destroy(&db, security).await.unwrap();
    let after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM security_splits")
        .fetch_one(&*db)
        .await
        .unwrap();

    assert_eq!(before - 1, after);
}

/// Sure: test/models/security/split_test.rb: "the split factor between two dates takes the splits after the first and on or before the second"
#[tokio::test]
async fn the_split_factor_between_two_dates_takes_the_splits_after_the_first_and_on_or_before_the_second()
 {
    let db = fixture_db().await;
    let security = new_security(&db, "SPLT").await;
    split(&db, security, ex_date(), 2, 1).await;
    split(&db, security, ex_date() + Duration::days(30), 3, 1).await;

    assert_eq!(
        factor(
            &db,
            security,
            ex_date() - Duration::days(10),
            ex_date() - Duration::days(1)
        )
        .await,
        Ratio::new(1, 1).unwrap()
    );
    assert_eq!(
        factor(&db, security, ex_date() - Duration::days(1), ex_date()).await,
        Ratio::new(2, 1).unwrap()
    );
    assert_eq!(
        factor(&db, security, ex_date(), ex_date() + Duration::days(29)).await,
        Ratio::new(1, 1).unwrap()
    );
    assert_eq!(
        factor(
            &db,
            security,
            ex_date() - Duration::days(1),
            ex_date() + Duration::days(30)
        )
        .await,
        Ratio::new(6, 1).unwrap()
    );
}

async fn factor(db: &Db, security: Uuid, from: NaiveDate, to: NaiveDate) -> Ratio {
    split::factor_between(db, security, from, to).await.unwrap()
}
