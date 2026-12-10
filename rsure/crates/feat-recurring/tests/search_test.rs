//! Port of Sure's `test/models/recurring_transaction/search_test.rb`.

mod common;
#[path = "common/t2_small.rs"]
mod t2;

use common::{dylan_family, fixture_db, label};
use feat_recurring::engine::search::Search;
use kernel::models::RecurringStatus;

#[tokio::test]
async fn returns_the_whole_scope_when_no_filter_is_set() {
    let db = fixture_db().await;
    let scope = t2::family_series_ids(&db, dylan_family()).await;

    let mut results: Vec<_> = Search::default()
        .recurring_transactions(&db, dylan_family(), &scope)
        .await
        .expect("search runs")
        .into_iter()
        .map(|series| series.id)
        .collect();
    results.sort();

    assert_eq!(results, scope);
}

#[tokio::test]
async fn status_keeps_series_in_that_status() {
    let db = fixture_db().await;
    let scope = t2::family_series_ids(&db, dylan_family()).await;

    let results = Search {
        status: Some(RecurringStatus::Inactive),
        account_id: None,
    }
    .recurring_transactions(&db, dylan_family(), &scope)
    .await
    .expect("search runs");

    assert_eq!(
        results.iter().map(|series| series.id).collect::<Vec<_>>(),
        vec![label("inactive_subscription")]
    );
}

#[tokio::test]
async fn account_id_keeps_series_on_that_account() {
    let db = fixture_db().await;
    let scope = t2::family_series_ids(&db, dylan_family()).await;

    let results = Search {
        status: None,
        account_id: Some(label("depository")),
    }
    .recurring_transactions(&db, dylan_family(), &scope)
    .await
    .expect("search runs");

    assert_eq!(
        results.iter().map(|series| series.id).collect::<Vec<_>>(),
        vec![label("netflix_subscription")]
    );
}

#[tokio::test]
async fn never_widens_the_scope_it_is_given() {
    let db = fixture_db().await;
    let netflix = label("netflix_subscription");
    let narrowed: Vec<_> = t2::family_series_ids(&db, dylan_family())
        .await
        .into_iter()
        .filter(|id| *id != netflix)
        .collect();

    let results = Search {
        status: None,
        account_id: Some(label("depository")),
    }
    .recurring_transactions(&db, dylan_family(), &narrowed)
    .await
    .expect("search runs");

    assert!(results.is_empty());
}
