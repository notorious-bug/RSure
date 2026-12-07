//! The progressive web app files Sure serves: `/manifest.json`, `/service-worker.js` and the
//! icons, offline page and other files from Sure's `public/` that browsers ask for at the root.
//! They are embedded, so the binary has no files to deploy next to it.

use axum::Router;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;

use crate::AppState;

const SERVICE_WORKER: &str = include_str!("../assets/pwa/service-worker.js");

/// Files at the site root, served as they are.
const PUBLIC_FILES: [(&str, &str, &[u8]); 13] = [
    (
        "/android-chrome-192x192.png",
        "image/png",
        include_bytes!("../assets/pwa/android-chrome-192x192.png"),
    ),
    (
        "/android-chrome-512x512.png",
        "image/png",
        include_bytes!("../assets/pwa/android-chrome-512x512.png"),
    ),
    (
        "/apple-touch-icon.png",
        "image/png",
        include_bytes!("../assets/pwa/apple-touch-icon.png"),
    ),
    (
        "/browserconfig.xml",
        "application/xml",
        include_bytes!("../assets/pwa/browserconfig.xml"),
    ),
    (
        "/favicon-16x16.png",
        "image/png",
        include_bytes!("../assets/pwa/favicon-16x16.png"),
    ),
    (
        "/favicon-32x32.png",
        "image/png",
        include_bytes!("../assets/pwa/favicon-32x32.png"),
    ),
    (
        "/favicon.ico",
        "image/x-icon",
        include_bytes!("../assets/pwa/favicon.ico"),
    ),
    (
        "/logo-offline.svg",
        "image/svg+xml",
        include_bytes!("../assets/pwa/logo-offline.svg"),
    ),
    (
        "/logo-pwa-maskable.png",
        "image/png",
        include_bytes!("../assets/pwa/logo-pwa-maskable.png"),
    ),
    (
        "/logo-pwa.png",
        "image/png",
        include_bytes!("../assets/pwa/logo-pwa.png"),
    ),
    (
        "/mstile-150x150.png",
        "image/png",
        include_bytes!("../assets/pwa/mstile-150x150.png"),
    ),
    (
        "/offline.html",
        "text/html; charset=utf-8",
        include_bytes!("../assets/pwa/offline.html"),
    ),
    (
        "/safari-pinned-tab.svg",
        "image/svg+xml",
        include_bytes!("../assets/pwa/safari-pinned-tab.svg"),
    ),
];

const ROBOTS: &[u8] = include_bytes!("../assets/pwa/robots.txt");

/// `app/views/pwa/manifest.json.erb` for this product name.
pub fn manifest(product_name: &str) -> String {
    let name = serde_json::to_string(product_name).expect("a string serializes");
    let description = serde_json::to_string(&format!(
        "{product_name} is your personal finance assistant."
    ))
    .expect("a string serializes");
    format!(
        r##"{{
  "name": {name},
  "short_name": {name},
  "icons": [
    {{
      "src": "/android-chrome-192x192.png",
      "type": "image/png",
      "sizes": "192x192"
    }},
    {{
      "src": "/logo-pwa.png",
      "type": "image/png",
      "sizes": "512x512"
    }},
    {{
      "src": "/logo-pwa-maskable.png",
      "type": "image/png",
      "sizes": "512x512",
      "purpose": "maskable"
    }}
  ],
  "start_url": "/",
  "display": "standalone",
  "scope": "/",
  "orientation": "any",
  "description": {description},
  "theme_color": "#F9F9F9",
  "background_color": "#F9F9F9"
}}
"##
    )
}

fn product_name() -> String {
    std::env::var("PRODUCT_NAME")
        .ok()
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "Sure".to_string())
}

async fn manifest_json() -> Response {
    (
        [(header::CONTENT_TYPE, "application/json; charset=utf-8")],
        manifest(&product_name()),
    )
        .into_response()
}

async fn service_worker() -> Response {
    (
        [
            (header::CONTENT_TYPE, "text/javascript; charset=utf-8"),
            // The worker must be able to control the whole site and be re-checked on each visit.
            (header::CACHE_CONTROL, "no-cache"),
        ],
        SERVICE_WORKER,
    )
        .into_response()
}

fn file(content_type: &'static str, bytes: &'static [u8]) -> Response {
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, content_type),
            (header::CACHE_CONTROL, "public, max-age=3600"),
        ],
        bytes,
    )
        .into_response()
}

/// `GET /manifest`, `/manifest.json`, `/service-worker`, `/service-worker.js` and the root files.
pub fn routes() -> Router<AppState> {
    let mut router = Router::new()
        .route("/manifest", get(manifest_json))
        .route("/manifest.json", get(manifest_json))
        .route("/service-worker", get(service_worker))
        .route("/service-worker.js", get(service_worker))
        .route("/robots.txt", get(|| async { file("text/plain", ROBOTS) }));
    for (path, content_type, bytes) in PUBLIC_FILES {
        router = router.route(path, get(move || async move { file(content_type, bytes) }));
    }
    router
}
