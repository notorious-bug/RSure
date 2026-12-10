//! Sure's `accounts#sparkline` and `accountable_sparklines#show`: the small trend charts, answered
//! with an ETag and, when the URL carries the current version, a day's browser cache.

mod common;

use axum::http::{StatusCode, header};
use common::{SignedIn, body};
use kernel::test_support::identify;
use uuid::Uuid;

/// The ETag of `path` without its quotes, which is also the version a URL carries as `v`.
async fn version_of(app: &SignedIn, path: &str) -> String {
    let response = app.get(path).await;
    assert_eq!(response.status(), StatusCode::OK);
    response.headers()[header::ETAG]
        .to_str()
        .unwrap()
        .trim_matches('"')
        .to_string()
}

#[tokio::test]
async fn an_account_sparkline_is_a_chart_frame_with_its_version_as_the_etag() {
    let app = SignedIn::new().await;
    let id = identify("depository");
    let path = format!("/accounts/{id}/sparkline");

    let response = app.get(&path).await;

    assert_eq!(response.status(), StatusCode::OK);
    let etag = response.headers()[header::ETAG].to_str().unwrap();
    assert!(etag.starts_with('"'), "{etag}");
    let html = body(response).await;
    assert!(
        html.contains(&format!(r#"turbo-frame id="sparkline_account_{id}""#)),
        "{html}"
    );
    assert!(
        html.contains(r#"data-controller="time-series-chart""#),
        "{html}"
    );
}

#[tokio::test]
async fn a_repeated_request_with_the_etag_is_not_modified() {
    let app = SignedIn::new().await;
    let id = identify("depository");
    let path = format!("/accounts/{id}/sparkline");
    let version = version_of(&app, &path).await;
    let etag = format!("\"{version}\"");

    let response = app
        .get_with(&path, &[(header::IF_NONE_MATCH, etag.as_str())])
        .await;

    assert_eq!(response.status(), StatusCode::NOT_MODIFIED);
}

#[tokio::test]
async fn a_url_carrying_the_current_version_is_cached_for_a_day() {
    let app = SignedIn::new().await;
    let id = identify("depository");
    let path = format!("/accounts/{id}/sparkline");
    let version = version_of(&app, &path).await;

    let response = app.get(&format!("{path}?v={version}")).await;

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()[header::CACHE_CONTROL],
        "max-age=86400, private"
    );
}

#[tokio::test]
async fn an_account_outside_the_family_has_no_sparkline() {
    let app = SignedIn::new().await;

    let response = app
        .get(&format!("/accounts/{}/sparkline", Uuid::new_v4()))
        .await;

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn the_accountable_sparkline_is_a_frame_named_for_its_type() {
    let app = SignedIn::new().await;

    let response = app.get("/accountable_sparklines/depository").await;

    assert_eq!(response.status(), StatusCode::OK);
    assert!(response.headers().contains_key(header::ETAG));
    let html = body(response).await;
    assert!(
        html.contains(r#"turbo-frame id="depository_sparkline""#),
        "{html}"
    );
}

#[tokio::test]
async fn an_unknown_accountable_type_has_no_sparkline() {
    let app = SignedIn::new().await;

    let response = app.get("/accountable_sparklines/spaceship").await;

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn showing_a_sparkline_does_not_start_a_sync() {
    let app = SignedIn::new().await;
    let syncs = || async {
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM syncs")
            .fetch_one(&*app.db)
            .await
            .unwrap()
    };
    let before = syncs().await;

    let response = app.get("/accountable_sparklines/depository").await;
    assert_eq!(response.status(), StatusCode::OK);

    assert_eq!(syncs().await, before);
}

/// Sure's `sparkline skips accounts excluded from reports`: once every depository account is
/// excluded from reports, the group has nothing to chart and its trend disappears.
#[tokio::test]
async fn the_accountable_sparkline_skips_accounts_excluded_from_reports() {
    let app = SignedIn::new().await;
    let fetch = || async { body(app.get("/accountable_sparklines/depository").await).await };
    let before = fetch().await;
    assert!(
        before.contains("<p "),
        "the fixture group has a trend: {before}"
    );

    sqlx::query(
        "UPDATE accounts SET exclude_from_reports = true \
         WHERE family_id = $1 AND accountable_type = 'Depository'",
    )
    .bind(common::family_id())
    .execute(&*app.db)
    .await
    .unwrap();

    let after = fetch().await;
    assert!(!after.contains("<p "), "no trend once excluded: {after}");
}

#[tokio::test]
async fn an_empty_group_renders_an_empty_frame_without_a_trend() {
    let app = SignedIn::with_empty_family().await;

    let response = app.get("/accountable_sparklines/depository").await;

    assert_eq!(response.status(), StatusCode::OK);
    let html = body(response).await;
    assert!(
        html.contains(r#"turbo-frame id="depository_sparkline""#),
        "{html}"
    );
    assert!(
        !html.contains("<p "),
        "no trend text for an empty group: {html}"
    );
}

#[tokio::test]
async fn sparkline_does_not_trigger_auto_sync() {
    let app = SignedIn::new().await;
    let id = identify("depository");
    let syncs = || async {
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM syncs")
            .fetch_one(&*app.db)
            .await
            .unwrap()
    };
    sqlx::query("DELETE FROM syncs")
        .execute(&*app.db)
        .await
        .unwrap();

    let response = app.get(&format!("/accounts/{id}/sparkline")).await;

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(syncs().await, 0);
}
