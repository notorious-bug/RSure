//! Sure's `FeatureFlags` and the `FeatureGuardable` controller concern.

use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};

/// `FeatureFlags.db_sso_providers?`. An explicit `AUTH_PROVIDERS_SOURCE` wins; otherwise
/// production reads providers from YAML (so start-up tasks don't query tables before migrations
/// run) and other environments use the database in self-hosted mode.
pub fn db_sso_providers(
    auth_providers_source: Option<&str>,
    production: bool,
    self_hosted: bool,
) -> bool {
    if let Some(source) = auth_providers_source.filter(|s| !s.trim().is_empty()) {
        return source.to_lowercase() == "db";
    }
    if production {
        return false;
    }
    self_hosted
}

/// `FeatureFlags.intro_ui?` for the configured default layout.
pub fn intro_ui(default_layout: &str) -> bool {
    matches!(default_layout, "intro" | "dashboard")
}

/// `guard_feature`: answers `403 Forbidden` in plain text when the feature is off, naming the
/// `controller#action` the way Sure does. `Ok` lets the request continue.
pub fn guard_feature(enabled: bool, controller: &str, action: &str) -> Result<(), Response> {
    if enabled {
        return Ok(());
    }
    Err((
        StatusCode::FORBIDDEN,
        [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
        format!("Feature disabled: {controller}#{action}"),
    )
        .into_response())
}
