//! The PWA routes: `/manifest.json`, the service worker and Sure's root `public/` files.

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use kernel::pwa;
use kernel::test_support;
use tower::ServiceExt;

async fn fetch(path: &str) -> (StatusCode, String, Vec<u8>) {
    let db = test_support::empty_db().await;
    let router = pwa::routes().with_state(test_support::app_state(&db));
    let response = router
        .oneshot(Request::get(path).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let content_type = response
        .headers()
        .get(header::CONTENT_TYPE)
        .map(|v| v.to_str().unwrap().to_string())
        .unwrap_or_default();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    (status, content_type, body.to_vec())
}

#[test]
fn the_manifest_is_json_with_the_product_name_and_sures_icons() {
    let json: serde_json::Value = serde_json::from_str(&pwa::manifest("Sure")).unwrap();

    assert_eq!(json["name"], "Sure");
    assert_eq!(json["short_name"], "Sure");
    assert_eq!(
        json["description"],
        "Sure is your personal finance assistant."
    );
    assert_eq!(json["start_url"], "/");
    assert_eq!(json["display"], "standalone");
    assert_eq!(json["icons"].as_array().unwrap().len(), 3);
    assert_eq!(json["icons"][2]["purpose"], "maskable");
    assert_eq!(json["theme_color"], "#F9F9F9");
}

#[test]
fn a_product_name_with_quotes_stays_valid_json() {
    let json: serde_json::Value = serde_json::from_str(&pwa::manifest(r#"My "Own" Sure"#)).unwrap();

    assert_eq!(json["name"], r#"My "Own" Sure"#);
}

#[tokio::test]
async fn manifest_json_and_manifest_both_serve_the_manifest() {
    for path in ["/manifest.json", "/manifest"] {
        let (status, content_type, body) = fetch(path).await;

        assert_eq!(status, StatusCode::OK, "{path}");
        assert!(content_type.starts_with("application/json"), "{path}");
        assert!(
            serde_json::from_slice::<serde_json::Value>(&body).is_ok(),
            "{path}"
        );
    }
}

#[tokio::test]
async fn the_service_worker_is_javascript_and_the_same_file_as_sures() {
    let (status, content_type, body) = fetch("/service-worker.js").await;

    assert_eq!(status, StatusCode::OK);
    assert!(content_type.starts_with("text/javascript"));
    let text = String::from_utf8(body).unwrap();
    assert!(text.contains("'/offline.html'"));
    assert_eq!(fetch("/service-worker").await.0, StatusCode::OK);
}

#[tokio::test]
async fn the_icons_the_manifest_names_and_the_offline_page_are_served() {
    for (path, content_type) in [
        ("/android-chrome-192x192.png", "image/png"),
        ("/logo-pwa.png", "image/png"),
        ("/logo-pwa-maskable.png", "image/png"),
        ("/apple-touch-icon.png", "image/png"),
        ("/favicon.ico", "image/x-icon"),
        ("/logo-offline.svg", "image/svg+xml"),
        ("/offline.html", "text/html; charset=utf-8"),
    ] {
        let (status, served_type, body) = fetch(path).await;

        assert_eq!(status, StatusCode::OK, "{path}");
        assert_eq!(served_type, content_type, "{path}");
        assert!(!body.is_empty(), "{path}");
    }
    let (_, _, png) = fetch("/logo-pwa.png").await;
    assert_eq!(&png[..4], b"\x89PNG");
}

#[tokio::test]
async fn other_paths_are_not_served() {
    assert_eq!(fetch("/secrets.txt").await.0, StatusCode::NOT_FOUND);
}
