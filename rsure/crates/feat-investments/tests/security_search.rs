//! Port of Sure's test/models/security/search_test.rb.

mod common;

use common::fixture_db;
use feat_investments::security::search::{SecuritySearch, securities};
use feat_investments::security::{NewSecurity, create};
use kernel::db::Db;
use kernel::models::Security as Row;
use uuid::Uuid;

struct Fixture {
    listed: Row,
    offline: Row,
    cash: Row,
    scope: Vec<Uuid>,
}

async fn setup(db: &Db) -> Fixture {
    let listed = create(
        db,
        NewSecurity {
            ticker: "SRCHA".into(),
            name: Some("Listed".into()),
            exchange_operating_mic: Some("XNAS".into()),
            kind: Some("standard".into()),
            offline: false,
        },
    )
    .await
    .unwrap();
    let offline = create(
        db,
        NewSecurity {
            ticker: "SRCHB".into(),
            name: Some("Offline".into()),
            exchange_operating_mic: Some("XLON".into()),
            kind: Some("standard".into()),
            offline: true,
        },
    )
    .await
    .unwrap();
    let cash = create(
        db,
        NewSecurity {
            ticker: "SRCHC".into(),
            name: Some("Cash".into()),
            exchange_operating_mic: None,
            kind: Some("cash".into()),
            offline: false,
        },
    )
    .await
    .unwrap();
    let scope = vec![listed.id, offline.id, cash.id];
    Fixture {
        listed,
        offline,
        cash,
        scope,
    }
}

async fn found(db: &Db, scope: &[Uuid], filters: SecuritySearch) -> Vec<Uuid> {
    let mut ids: Vec<Uuid> = securities(db, Some(scope), &filters)
        .await
        .unwrap()
        .into_iter()
        .map(|s| s.id)
        .collect();
    ids.sort();
    ids
}

fn sorted(mut ids: Vec<Uuid>) -> Vec<Uuid> {
    ids.sort();
    ids
}

/// Sure: test/models/security/search_test.rb: "with no filters returns the scope it is given"
#[tokio::test]
async fn with_no_filters_returns_the_scope_it_is_given() {
    let db = fixture_db().await;
    let f = setup(&db).await;

    assert_eq!(
        sorted(f.scope.clone()),
        found(&db, &f.scope, SecuritySearch::default()).await
    );
}

/// Sure: test/models/security/search_test.rb: "matches the ticker whatever its case"
#[tokio::test]
async fn matches_the_ticker_whatever_its_case() {
    let db = fixture_db().await;
    let f = setup(&db).await;

    let filters = SecuritySearch {
        ticker: Some("srcha".into()),
        ..Default::default()
    };
    assert_eq!(vec![f.listed.id], found(&db, &f.scope, filters).await);
}

/// Sure: test/models/security/search_test.rb: "matches the exchange operating MIC whatever its case"
#[tokio::test]
async fn matches_the_exchange_operating_mic_whatever_its_case() {
    let db = fixture_db().await;
    let f = setup(&db).await;

    let filters = SecuritySearch {
        exchange_operating_mic: Some("xlon".into()),
        ..Default::default()
    };
    assert_eq!(vec![f.offline.id], found(&db, &f.scope, filters).await);
}

/// Sure: test/models/security/search_test.rb: "filters by kind"
#[tokio::test]
async fn filters_by_kind() {
    let db = fixture_db().await;
    let f = setup(&db).await;

    let filters = SecuritySearch {
        kind: Some("cash".into()),
        ..Default::default()
    };
    assert_eq!(vec![f.cash.id], found(&db, &f.scope, filters).await);
}

/// Sure: test/models/security/search_test.rb: "filters by offline status, false included"
#[tokio::test]
async fn filters_by_offline_status_false_included() {
    let db = fixture_db().await;
    let f = setup(&db).await;

    let offline = SecuritySearch {
        offline: Some(true),
        ..Default::default()
    };
    assert_eq!(vec![f.offline.id], found(&db, &f.scope, offline).await);

    let online = SecuritySearch {
        offline: Some(false),
        ..Default::default()
    };
    assert_eq!(
        sorted(vec![f.listed.id, f.cash.id]),
        found(&db, &f.scope, online).await
    );
}

/// Sure: test/models/security/search_test.rb: "never reaches securities outside the scope it is given"
#[tokio::test]
async fn never_reaches_securities_outside_the_scope_it_is_given() {
    let db = fixture_db().await;
    let f = setup(&db).await;
    let outside = create(
        &db,
        NewSecurity {
            ticker: "SRCHA".into(),
            name: Some("Elsewhere".into()),
            exchange_operating_mic: Some("XNYS".into()),
            kind: None,
            offline: false,
        },
    )
    .await
    .unwrap();

    let filters = SecuritySearch {
        ticker: Some("SRCHA".into()),
        ..Default::default()
    };
    let result = found(&db, &f.scope, filters).await;

    assert!(!result.contains(&outside.id));
}
