//! Static files served by `ui`: fingerprinted URLs, content types and revalidation.

use axum::{
    body::Body,
    http::{Request, StatusCode, header},
};
use http_body_util::BodyExt;
use tower::ServiceExt;

async fn get(uri: &str) -> (StatusCode, axum::http::HeaderMap, String) {
    let response = ui::assets::router::<()>()
        .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        headers,
        String::from_utf8_lossy(&bytes).into_owned(),
    )
}

#[tokio::test]
async fn the_stylesheet_is_compiled_from_sures_tailwind_sources() {
    let url = ui::assets::asset_path("tailwind.css").unwrap();
    assert!(url.starts_with("/assets/tailwind-"), "{url}");
    let (status, headers, css) = get(&url).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE], "text/css");
    assert!(css.contains("@font-face"));
    // Pickr's stylesheet, imported by Sure's application.css.
    assert!(css.contains(".pcr-app"));
}

#[tokio::test]
async fn font_urls_in_the_stylesheet_point_at_fingerprinted_fonts() {
    let (_, _, css) = get(&ui::assets::asset_path("tailwind.css").unwrap()).await;
    assert!(!css.contains("url('./geist/") && !css.contains("url(./geist/"));
    let font = ui::assets::asset_path("geist/Geist[wght].woff2").unwrap();
    assert!(css.contains(&font), "{font} is not referenced");

    let (status, headers, _) = get(&font).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE], "font/woff2");
}

#[tokio::test]
async fn images_are_served_with_their_content_type() {
    let (status, headers, _) = get(&ui::assets::asset_path("logomark.svg").unwrap()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE], "image/svg+xml");
    let (_, headers, _) = get(&ui::assets::asset_path("logo-color.png").unwrap()).await;
    assert_eq!(headers[header::CONTENT_TYPE], "image/png");
}

#[tokio::test]
async fn a_stale_or_missing_digest_is_not_found() {
    assert_eq!(get("/assets/application.js").await.0, StatusCode::NOT_FOUND);
    assert_eq!(
        get("/assets/application-00000000.js").await.0,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn revalidation_answers_not_modified() {
    let url = ui::assets::asset_path("application.js").unwrap();
    let (_, headers, _) = get(&url).await;
    let etag = headers[header::ETAG].to_str().unwrap().to_string();
    let response = ui::assets::router::<()>()
        .oneshot(
            Request::builder()
                .uri(&url)
                .header(header::IF_NONE_MATCH, etag)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_MODIFIED);
    assert_eq!(
        response.headers()[header::CACHE_CONTROL],
        "public, max-age=31536000, immutable"
    );
}
