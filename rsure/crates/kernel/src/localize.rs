//! Sure's `Localize` concern: which locale and time zone a request runs in.
//!
//! Locale order: `?locale=`, the user's locale, the browser's `Accept-Language`, the family's
//! locale, English. [`localize`] is a middleware that applies it with [`crate::i18n::scope`] and
//! leaves a [`RequestLocale`] and [`RequestTimeZone`] in the request extensions.

use axum::extract::{FromRequestParts, Request, State};
use axum::http::header::ACCEPT_LANGUAGE;
use axum::middleware::Next;
use axum::response::Response;
use chrono_tz::Tz;

use crate::AppState;
use crate::auth::CurrentUser;
use crate::i18n::{self, DEFAULT_LOCALE};

/// `LanguagesHelper::SUPPORTED_LOCALES`: the locales Sure ships complete translations for.
pub const SUPPORTED_LOCALES: [&str; 20] = [
    "en", "fr", "de", "es", "it", "tr", "nb", "ca", "ro", "ru", "pl", "pt-PT", "pt-BR", "zh-CN",
    "zh-TW", "nl", "hu", "vi", "uk", "id",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestLocale(pub String);

#[derive(Debug, Clone, Copy)]
pub struct RequestTimeZone(pub Tz);

fn available(locale: &str) -> bool {
    i18n::has_key(locale, "date.formats.default")
}

fn supported(locale: &str) -> Option<&'static str> {
    SUPPORTED_LOCALES
        .iter()
        .find(|s| s.eq_ignore_ascii_case(locale))
        .copied()
}

/// The first supported locale of an `Accept-Language` header, by `q` value and then header
/// order. `fr-CA` matches `fr`; `pt-br` matches `pt-BR`.
pub fn accept_language_top_locale(header: &str) -> Option<&'static str> {
    let mut entries: Vec<(f64, usize, String)> = header
        .split(',')
        .enumerate()
        .filter_map(|(index, entry)| {
            let mut parts = entry.split(';');
            let language = parts.next()?.trim();
            if language.is_empty() {
                return None;
            }
            let q = parts
                .filter_map(|p| p.trim().strip_prefix("q="))
                .find_map(|q| q.parse::<f64>().ok())
                .map_or(1.0, |q| q.clamp(0.0, 1.0));
            Some((q, index, language.replace('_', "-")))
        })
        .collect();
    entries.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    entries.iter().find_map(|(_, _, language)| {
        supported(language).or_else(|| supported(language.split('-').next().unwrap_or(language)))
    })
}

/// What a request says about its language, besides the signed-in user and family.
#[derive(Debug, Default)]
pub struct LocaleInputs<'a> {
    pub param: Option<&'a str>,
    pub user: Option<&'a str>,
    pub accept_language: Option<&'a str>,
    pub family: Option<&'a str>,
}

/// The chosen locale, and whether it came from `Accept-Language` (Sure then saves it as the
/// user's locale when they have none).
pub fn choose_locale(inputs: &LocaleInputs) -> (String, bool) {
    let from = |locale: Option<&str>| {
        locale
            .filter(|l| !l.trim().is_empty() && available(l))
            .map(str::to_string)
    };
    if let Some(locale) = from(inputs.param) {
        return (locale, false);
    }
    if let Some(locale) = from(inputs.user) {
        return (locale, false);
    }
    if let Some(locale) = inputs
        .accept_language
        .and_then(accept_language_top_locale)
        .filter(|l| available(l))
    {
        return (locale.to_string(), true);
    }
    if let Some(locale) = from(inputs.family) {
        return (locale, false);
    }
    (DEFAULT_LOCALE.to_string(), false)
}

/// The query parameters of a request, as `params[...]` sees them. Empty when malformed.
pub(crate) fn query_params(uri: &axum::http::Uri) -> std::collections::HashMap<String, String> {
    axum::extract::Query::<std::collections::HashMap<String, String>>::try_from_uri(uri)
        .map(|query| query.0)
        .unwrap_or_default()
}

/// Route layer: runs the request in its locale and time zone. Works with or without a signed-in
/// user, and leaves the resolved [`CurrentUser`] in the extensions for later extractors.
pub async fn localize(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let (mut parts, body) = request.into_parts();
    let current = CurrentUser::from_request_parts(&mut parts, &state)
        .await
        .ok();
    let param = query_params(&parts.uri).remove("locale");
    let accept_language = parts
        .headers
        .get(ACCEPT_LANGUAGE)
        .and_then(|value| value.to_str().ok());
    let (locale, detected) = choose_locale(&LocaleInputs {
        param: param.as_deref(),
        user: current.as_ref().and_then(|c| c.user.locale.as_deref()),
        accept_language,
        family: current.as_ref().and_then(|c| c.family.locale.as_deref()),
    });
    let user_has_no_locale = current
        .as_ref()
        .is_some_and(|c| c.user.locale.as_deref().is_none_or(str::is_empty));
    if let (true, true, Some(current)) = (detected, user_has_no_locale, current.as_ref())
        && let Err(error) =
            crate::models::User::set_locale(&state.db, current.user.id, &locale).await
    {
        tracing::warn!(%error, "could not save the detected locale");
    }

    let zone = current
        .as_ref()
        .map_or(Tz::UTC, |c| c.family.resolved_time_zone());
    if let Some(current) = current {
        if let Some(stored) = current.family.timezone.as_deref()
            && !stored.trim().is_empty()
            && zone == Tz::UTC
            && !stored.eq_ignore_ascii_case("utc")
        {
            tracing::warn!(family_id = %current.family.id, timezone = stored, "unrecognized family time zone, using UTC");
        }
        parts.extensions.insert(current);
    }
    parts.extensions.insert(RequestLocale(locale.clone()));
    parts.extensions.insert(RequestTimeZone(zone));
    i18n::scope(&locale, next.run(Request::from_parts(parts, body))).await
}
