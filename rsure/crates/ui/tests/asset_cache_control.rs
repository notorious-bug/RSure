//! Port of Sure's `test/middleware/asset_cache_control_test.rb`.
//!
//! Rails serves a `public/` folder through `ActionDispatch::Static`. The fake
//! `static_files` handler below plays that part: it unescapes and cleans the
//! request path to find a file, answers 304 and 206 for conditional and range
//! requests, and sends only the configured headers.

use axum::{
    Router,
    body::Body,
    http::{HeaderMap, HeaderValue, Request, StatusCode, header},
    middleware::from_fn,
    response::{IntoResponse, Response},
};
use tower::ServiceExt;

const IMMUTABLE: &str = "public, max-age=31536000, immutable";
const ASSET: &str = "/assets/application-c1203551.js";

const FILES: &[&str] = &[
    "/assets/application-c1203551.js",
    "/assets/.manifest.json",
    "/offline.html",
    // Matches the digest pattern, but sits outside /assets.
    "/android-chrome-192x192.png",
    // A digest-shaped name outside /assets.
    "/logo-0a1b2c3d.svg",
    // Read as digests by a loose extractor; real digests are eight hex characters.
    "/assets/icon-192x192.png",
    "/assets/splash-1024x768.png",
    "/assets/build-1234567.js",
];

fn percent_decode(path: &str) -> Option<String> {
    let bytes = path.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = std::str::from_utf8(bytes.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn clean(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    format!("/{}", parts.join("/"))
}

fn static_files(configured: Vec<(&'static str, &'static str)>) -> Router {
    Router::new().fallback(move |req: Request<Body>| {
        let configured = configured.clone();
        async move {
            let Some(path) = percent_decode(req.uri().path()) else {
                return StatusCode::NOT_FOUND.into_response();
            };
            let path = clean(&path);
            if !FILES.contains(&path.as_str()) {
                return (StatusCode::NOT_FOUND, "Not found").into_response();
            }
            let status = if req.headers().contains_key(header::IF_MODIFIED_SINCE) {
                StatusCode::NOT_MODIFIED
            } else if req.headers().contains_key(header::RANGE) {
                StatusCode::PARTIAL_CONTENT
            } else {
                StatusCode::OK
            };
            let mut response = Response::new(Body::from("export default 1;\n"));
            *response.status_mut() = status;
            response.headers_mut().insert(
                header::LAST_MODIFIED,
                HeaderValue::from_static("Mon, 07 Dec 2026 00:00:00 GMT"),
            );
            for (name, value) in configured {
                response.headers_mut().append(
                    axum::http::HeaderName::from_static(name),
                    HeaderValue::from_static(value),
                );
            }
            response
        }
    })
}

async fn serve(
    path: &str,
    configured: Vec<(&'static str, &'static str)>,
    extra: &[(header::HeaderName, &str)],
) -> (StatusCode, HeaderMap) {
    let app = static_files(configured).layer(from_fn(ui::assets::asset_cache_control));
    let mut builder = Request::builder().uri(path);
    for (name, value) in extra {
        builder = builder.header(name, *value);
    }
    let response = app
        .oneshot(builder.body(Body::empty()).unwrap())
        .await
        .unwrap();
    (response.status(), response.headers().clone())
}

fn cache_control_values(headers: &HeaderMap) -> Vec<String> {
    headers
        .get_all(header::CACHE_CONTROL)
        .iter()
        .map(|v| v.to_str().unwrap().to_string())
        .collect()
}

const CONFIGURED: (&str, &str) = ("cache-control", "public, max-age=3600");

#[tokio::test]
async fn the_middleware_wraps_the_public_file_server() {
    // The real asset routes of `ui` send the immutable header for a stamped asset.
    let logical = "application.js";
    let url = ui::assets::asset_path(logical).expect("application.js is an asset");
    let app = ui::assets::router::<()>();
    let response = app
        .oneshot(Request::builder().uri(&url).body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(cache_control_values(response.headers()), [IMMUTABLE]);
}

#[tokio::test]
async fn a_digest_stamped_asset_is_cached_for_a_year_as_immutable() {
    let (_status, headers) = serve(ASSET, vec![], &[]).await;
    assert_eq!(cache_control_values(&headers), [IMMUTABLE]);
}

#[tokio::test]
async fn the_immutable_header_replaces_a_configured_one_instead_of_adding_a_second() {
    let (_status, headers) = serve(ASSET, vec![CONFIGURED], &[]).await;
    assert_eq!(cache_control_values(&headers), [IMMUTABLE]);
}

#[tokio::test]
async fn revalidated_and_partial_asset_responses_keep_the_immutable_header() {
    let (_, first) = serve(ASSET, vec![], &[]).await;
    let last_modified = first.get(header::LAST_MODIFIED).unwrap().to_str().unwrap();

    let (status, headers) =
        serve(ASSET, vec![], &[(header::IF_MODIFIED_SINCE, last_modified)]).await;
    assert_eq!(status, StatusCode::NOT_MODIFIED);
    assert_eq!(cache_control_values(&headers), [IMMUTABLE]);

    let (status, headers) = serve(ASSET, vec![], &[(header::RANGE, "bytes=0-9")]).await;
    assert_eq!(status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(cache_control_values(&headers), [IMMUTABLE]);
}

#[tokio::test]
async fn files_that_are_not_digest_stamped_assets_keep_the_public_file_servers_caching() {
    for path in [
        "/assets/.manifest.json",
        "/offline.html",
        "/android-chrome-192x192.png",
        "/assets/icon-192x192.png",
        "/assets/splash-1024x768.png",
        "/assets/build-1234567.js",
    ] {
        let (status, headers) = serve(path, vec![CONFIGURED], &[]).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        assert_eq!(
            cache_control_values(&headers),
            ["public, max-age=3600"],
            "{path}"
        );
    }
}

#[tokio::test]
async fn a_path_that_escapes_assets_keeps_the_public_file_servers_caching() {
    for path in [
        "/assets/%2e%2e/android-chrome-192x192.png",
        "/assets/%2e%2e/logo-0a1b2c3d.svg",
    ] {
        let (status, headers) = serve(path, vec![CONFIGURED], &[]).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        assert_eq!(
            cache_control_values(&headers),
            ["public, max-age=3600"],
            "{path}"
        );
    }
}

#[tokio::test]
async fn a_path_that_resolves_into_assets_through_dot_segments_is_cached_as_immutable() {
    let (_status, headers) = serve("/assets/x/../application-c1203551.js", vec![], &[]).await;
    assert_eq!(cache_control_values(&headers), [IMMUTABLE]);
}

#[tokio::test]
async fn a_path_with_an_invalid_escape_keeps_the_apps_response() {
    let app = Router::new()
        .fallback(|| async { ([(header::CACHE_CONTROL, "no-store")], "ok") })
        .layer(from_fn(ui::assets::asset_cache_control));
    for path in ["/x/%ff", "/assets/%ff-c1203551.js"] {
        let response = app
            .clone()
            .oneshot(Request::builder().uri(path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        assert_eq!(
            cache_control_values(response.headers()),
            ["no-store"],
            "{path}"
        );
    }
}

#[tokio::test]
async fn a_response_outside_assets_keeps_the_apps_header() {
    let app = Router::new()
        .fallback(|| async { ([(header::CACHE_CONTROL, "no-store")], "ok") })
        .layer(from_fn(ui::assets::asset_cache_control));
    let response = app
        .oneshot(
            Request::builder()
                .uri("/accounts")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(cache_control_values(response.headers()), ["no-store"]);
}

#[tokio::test]
async fn an_encoded_assets_prefix_keeps_the_public_file_servers_caching() {
    let (status, headers) = serve("/%61ssets/application-c1203551.js", vec![CONFIGURED], &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(cache_control_values(&headers), ["public, max-age=3600"]);
}

#[tokio::test]
async fn a_missing_asset_is_not_cached() {
    let (status, headers) = serve("/assets/missing-00000000.js", vec![], &[]).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(cache_control_values(&headers).is_empty());
}
