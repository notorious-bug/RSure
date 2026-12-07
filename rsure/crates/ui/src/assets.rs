//! Fingerprinted static files, embedded at build time (see `build.rs`), and Sure's
//! `AssetCacheControl` behaviour for them.

use std::{collections::HashMap, sync::LazyLock};

use axum::{
    Router,
    extract::{Path, Request},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::{Next, from_fn},
    response::{IntoResponse, Response},
    routing::get,
};

pub struct Asset {
    pub logical: &'static str,
    pub digest: &'static str,
    pub content_type: &'static str,
    pub bytes: &'static [u8],
}

include!(concat!(env!("OUT_DIR"), "/assets_gen.rs"));

const PREFIX: &str = "/assets/";
const IMMUTABLE: &str = "public, max-age=31536000, immutable";

fn fingerprinted(logical: &str, digest: &str) -> String {
    let (dir, name) = match logical.rfind('/') {
        Some(i) => (&logical[..=i], &logical[i + 1..]),
        None => ("", logical),
    };
    match name.rfind('.') {
        Some(i) if i > 0 => format!("{dir}{}-{digest}{}", &name[..i], &name[i..]),
        _ => format!("{dir}{name}-{digest}"),
    }
}

static BY_URL_PATH: LazyLock<HashMap<String, &'static Asset>> = LazyLock::new(|| {
    ASSETS
        .iter()
        .map(|a| (fingerprinted(a.logical, a.digest), a))
        .collect()
});

static BY_LOGICAL: LazyLock<HashMap<&'static str, &'static Asset>> =
    LazyLock::new(|| ASSETS.iter().map(|a| (a.logical, a)).collect());

/// The fingerprinted URL of an asset, such as `/assets/tailwind-1a2b3c4d.css`. `logical` is the
/// path below Sure's asset roots: `application.js`, `geist/Geist[wght].woff2`, `logomark.svg`.
pub fn asset_path(logical: &str) -> Option<String> {
    BY_LOGICAL
        .get(logical)
        .map(|a| format!("{PREFIX}{}", fingerprinted(a.logical, a.digest)))
}

/// Every asset as `(fingerprinted URL, bytes)`, for writing a static copy of the site.
pub fn all() -> impl Iterator<Item = (String, &'static [u8])> {
    ASSETS.iter().map(|a| {
        (
            format!("{PREFIX}{}", fingerprinted(a.logical, a.digest)),
            a.bytes,
        )
    })
}

/// The content of an asset, from its fingerprinted URL.
pub fn asset_bytes(url: &str) -> Option<&'static [u8]> {
    BY_URL_PATH.get(url.strip_prefix(PREFIX)?).map(|a| a.bytes)
}

/// The import map, as the JSON for `<script type="importmap">`.
pub fn importmap_json() -> &'static str {
    IMPORTMAP_JSON
}

/// URLs to `<link rel="modulepreload">`.
pub fn preload_urls() -> &'static [&'static str] {
    PRELOAD_URLS
}

/// `GET /assets/*` with the immutable cache header. Generic over the state so any router can mount it.
pub fn router<S: Clone + Send + Sync + 'static>() -> Router<S> {
    Router::new()
        .route("/assets/{*path}", get(serve))
        .layer(from_fn(asset_cache_control))
}

async fn serve(Path(path): Path<String>, headers: HeaderMap) -> Response {
    let Some(asset) = BY_URL_PATH.get(path.as_str()) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let etag = format!("\"{}\"", asset.digest);
    let not_modified = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.split(',').any(|t| t.trim() == etag || t.trim() == "*"));
    let status = if not_modified {
        StatusCode::NOT_MODIFIED
    } else {
        StatusCode::OK
    };
    let body = if not_modified { &[][..] } else { asset.bytes };
    (
        status,
        [
            (header::CONTENT_TYPE, asset.content_type.to_string()),
            (header::ETAG, etag),
        ],
        body,
    )
        .into_response()
}

/// Lets browsers keep a digest-stamped file under `/assets` for a year without revalidating.
/// Other responses keep whatever caching their handler chose.
pub async fn asset_cache_control(req: Request, next: Next) -> Response {
    let path = req.uri().path().to_string();
    let mut response = next.run(req).await;
    if matches!(response.status().as_u16(), 200 | 206 | 304) && digest_stamped_asset(&path) {
        let headers = response.headers_mut();
        headers.remove(header::CACHE_CONTROL);
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(IMMUTABLE));
    }
    response
}

// A static file server finds the file from the unescaped, cleaned path, so `/assets/%2e%2e/x`
// is served from outside /assets. Resolve the path the same way before trusting its prefix.
// A raw path outside /assets is skipped unparsed.
fn digest_stamped_asset(path_info: &str) -> bool {
    if !path_info.starts_with(PREFIX) {
        return false;
    }
    let Some(path) = unescape_path(path_info) else {
        return false;
    };
    if path.contains('\0') {
        return false;
    }
    let path = clean_path_info(&path);
    path.strip_prefix(PREFIX)
        .and_then(extract_digest)
        .is_some_and(|d| d.len() == 8 && d.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
}

fn unescape_path(path: &str) -> Option<String> {
    let bytes = path.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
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

fn clean_path_info(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split(['/', '\\']) {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    let mut cleaned = format!("/{}", parts.join("/"));
    if path.ends_with('/') && cleaned != "/" {
        cleaned.push('/');
    }
    cleaned
}

/// The digest Propshaft would read from a file name: 7 to 128 lowercase letters and digits between
/// a `-` and the extension. Accepts more than the eight hex characters Propshaft writes, such as
/// the 192x192 in an icon's name.
fn extract_digest(path: &str) -> Option<&str> {
    let name = path.rsplit('/').next()?;
    for (i, _) in name.match_indices('-') {
        let rest = &name[i + 1..];
        let (segment, ext) = rest.split_once('.')?;
        if (7..=128).contains(&segment.len())
            && segment
                .bytes()
                .all(|b| b.is_ascii_digit() || b.is_ascii_lowercase())
            && !ext.is_empty()
            && !ext.contains('.')
        {
            return Some(segment);
        }
    }
    None
}
