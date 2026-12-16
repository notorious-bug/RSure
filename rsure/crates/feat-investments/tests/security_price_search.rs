//! Port of Sure's test/models/security/price/search_test.rb.

mod common;

use chrono::NaiveDate;
use common::fixture_db;
use feat_investments::security::NewSecurity;
use feat_investments::security::create as create_security;
use feat_investments::security::price::{NewPrice, PriceSearch, create as create_price, prices};
use kernel::db::Db;
use kernel::models::SecurityPrice;
use rust_decimal_macros::dec;
use uuid::Uuid;

struct Fixture {
    security: Uuid,
    other_security: Uuid,
    early: SecurityPrice,
    late: SecurityPrice,
    carried: SecurityPrice,
    eur: SecurityPrice,
    scope: Vec<Uuid>,
}

#[allow(clippy::too_many_arguments)]
async fn price(
    db: &Db,
    security_id: Uuid,
    date: NaiveDate,
    amount: rust_decimal::Decimal,
    currency: &str,
    provisional: bool,
    carried_forward: bool,
) -> SecurityPrice {
    create_price(
        db,
        NewPrice {
            security_id,
            date,
            price: amount,
            currency: currency.into(),
            provisional,
            carried_forward,
        },
    )
    .await
    .unwrap()
}

async fn setup(db: &Db) -> Fixture {
    let security = create_security(
        db,
        NewSecurity {
            ticker: "PSRCH".into(),
            name: Some("Priced".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap()
    .id;
    let other_security = create_security(
        db,
        NewSecurity {
            ticker: "PSRCH2".into(),
            name: Some("Also priced".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap()
    .id;

    let early = price(
        db,
        security,
        NaiveDate::from_ymd_opt(2024, 1, 10).unwrap(),
        dec!(10),
        "USD",
        false,
        false,
    )
    .await;
    let late = price(
        db,
        security,
        NaiveDate::from_ymd_opt(2024, 1, 20).unwrap(),
        dec!(11),
        "USD",
        true,
        false,
    )
    .await;
    let carried = price(
        db,
        security,
        NaiveDate::from_ymd_opt(2024, 1, 21).unwrap(),
        dec!(11),
        "USD",
        false,
        true,
    )
    .await;
    let eur = price(
        db,
        other_security,
        NaiveDate::from_ymd_opt(2024, 1, 20).unwrap(),
        dec!(9),
        "EUR",
        false,
        false,
    )
    .await;

    Fixture {
        security,
        other_security,
        early,
        late,
        carried,
        eur,
        scope: vec![security, other_security],
    }
}

async fn found(db: &Db, scope: &[Uuid], filters: PriceSearch) -> Vec<Uuid> {
    let mut ids: Vec<Uuid> = prices(db, Some(scope), &filters)
        .await
        .unwrap()
        .into_iter()
        .map(|p| p.id)
        .collect();
    ids.sort();
    ids
}

fn sorted(mut ids: Vec<Uuid>) -> Vec<Uuid> {
    ids.sort();
    ids
}

/// Sure: test/models/security/price/search_test.rb: "with no filters returns the scope it is given"
#[tokio::test]
async fn with_no_filters_returns_the_scope_it_is_given() {
    let db = fixture_db().await;
    let f = setup(&db).await;

    assert_eq!(
        sorted(vec![f.early.id, f.late.id, f.carried.id, f.eur.id]),
        found(&db, &f.scope, PriceSearch::default()).await
    );
}

/// Sure: test/models/security/price/search_test.rb: "filters by security"
#[tokio::test]
async fn filters_by_security() {
    let db = fixture_db().await;
    let f = setup(&db).await;

    let filters = PriceSearch {
        security_id: Some(f.other_security),
        ..Default::default()
    };
    assert_eq!(vec![f.eur.id], found(&db, &f.scope, filters).await);
}

/// Sure: test/models/security/price/search_test.rb: "matches the currency whatever its case"
#[tokio::test]
async fn matches_the_currency_whatever_its_case() {
    let db = fixture_db().await;
    let f = setup(&db).await;

    let filters = PriceSearch {
        currency: Some("eur".into()),
        ..Default::default()
    };
    assert_eq!(vec![f.eur.id], found(&db, &f.scope, filters).await);
}

/// Sure: test/models/security/price/search_test.rb: "filters by an inclusive date range"
#[tokio::test]
async fn filters_by_an_inclusive_date_range() {
    let db = fixture_db().await;
    let f = setup(&db).await;

    let range = PriceSearch {
        start_date: NaiveDate::from_ymd_opt(2024, 1, 10),
        end_date: NaiveDate::from_ymd_opt(2024, 1, 20),
        security_id: Some(f.security),
        ..Default::default()
    };

    assert_eq!(
        sorted(vec![f.early.id, f.late.id]),
        found(&db, &f.scope, range).await
    );
}

/// Sure: test/models/security/price/search_test.rb: "filters by provisional and carried_forward, false included"
#[tokio::test]
async fn filters_by_provisional_and_carried_forward_false_included() {
    let db = fixture_db().await;
    let f = setup(&db).await;

    let provisional = PriceSearch {
        provisional: Some(true),
        ..Default::default()
    };
    assert_eq!(vec![f.late.id], found(&db, &f.scope, provisional).await);

    let carried = PriceSearch {
        carried_forward: Some(true),
        ..Default::default()
    };
    assert_eq!(vec![f.carried.id], found(&db, &f.scope, carried).await);

    let not_carried = PriceSearch {
        carried_forward: Some(false),
        ..Default::default()
    };
    assert_eq!(
        sorted(vec![f.early.id, f.late.id, f.eur.id]),
        found(&db, &f.scope, not_carried).await
    );

    let not_provisional = PriceSearch {
        provisional: Some(false),
        ..Default::default()
    };
    assert!(
        !found(&db, &f.scope, not_provisional)
            .await
            .contains(&f.late.id)
    );
}

/// Sure: test/models/security/price/search_test.rb: "never reaches prices outside the scope it is given"
#[tokio::test]
async fn never_reaches_prices_outside_the_scope_it_is_given() {
    let db = fixture_db().await;
    let f = setup(&db).await;

    let filters = PriceSearch {
        security_id: Some(f.other_security),
        ..Default::default()
    };
    assert!(found(&db, &[f.security], filters).await.is_empty());
}
