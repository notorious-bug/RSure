//! Ported from Sure's `test/controllers/concerns/localize_test.rb`: the locale and time zone a
//! request runs in. The handler reports `i18n::current_locale()` and the zone.

use axum::Router;
use axum::body::Body;
use axum::extract::Extension;
use axum::http::{Request, header};
use axum::middleware::from_fn_with_state;
use axum::routing::get;
use axum_extra::extract::cookie::SignedCookieJar;
use chrono::Utc;
use http_body_util::BodyExt;
use kernel::AppState;
use kernel::auth::{cookie_key, session_cookie};
use kernel::i18n;
use kernel::localize::{RequestTimeZone, accept_language_top_locale, localize};
use kernel::models::Session;
use kernel::test_support::{self, TestDb, identify};
use tower::ServiceExt;

fn router(state: &AppState) -> Router {
    async fn report(Extension(zone): Extension<RequestTimeZone>) -> String {
        format!("{}|{}", i18n::current_locale(), zone.0.name())
    }
    Router::new()
        .route("/", get(report))
        .layer(from_fn_with_state(state.clone(), localize))
        .with_state(state.clone())
}

async fn fixture_db() -> (TestDb, AppState) {
    i18n::ensure_loaded();
    let db = test_support::test_db().await;
    test_support::fixtures(&db).await.unwrap();
    let state = test_support::app_state(&db);
    (db, state)
}

async fn sign_in(db: &TestDb, user: &str) -> String {
    let session = Session::create(db, identify(user), None, None, Utc::now().naive_utc())
        .await
        .unwrap();
    let jar =
        SignedCookieJar::new(cookie_key("test-secret-key-base")).add(session_cookie(session.id));
    let response = axum::response::IntoResponse::into_response(jar);
    let set_cookie = response.headers()[header::SET_COOKIE].to_str().unwrap();
    set_cookie.split(';').next().unwrap().to_string()
}

async fn get_page(
    state: &AppState,
    uri: &str,
    accept_language: Option<&str>,
    cookie: Option<&str>,
) -> String {
    let mut request = Request::get(uri);
    if let Some(value) = accept_language {
        request = request.header(header::ACCEPT_LANGUAGE, value);
    }
    if let Some(cookie) = cookie {
        request = request.header(header::COOKIE, cookie);
    }
    let response = router(state)
        .oneshot(request.body(Body::empty()).unwrap())
        .await
        .unwrap();
    String::from_utf8(
        response
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap()
}

async fn set_locales(db: &TestDb, user: Option<&str>, family: Option<&str>) {
    sqlx::query("UPDATE users SET locale = $2 WHERE id = $1")
        .bind(identify("family_admin"))
        .bind(user)
        .execute(&**db)
        .await
        .unwrap();
    sqlx::query("UPDATE families SET locale = $2 WHERE id = $1")
        .bind(identify("dylan_family"))
        .bind(family)
        .execute(&**db)
        .await
        .unwrap();
}

#[test]
fn accept_language_picks_by_q_value_then_order_and_matches_the_primary_language() {
    assert_eq!(accept_language_top_locale("fr-CA,fr;q=0.9"), Some("fr"));
    assert_eq!(
        accept_language_top_locale("xx;q=1, de;q=0.5, es;q=0.8"),
        Some("es")
    );
    assert_eq!(accept_language_top_locale("pt-br"), Some("pt-BR"));
    assert_eq!(accept_language_top_locale("zh_CN"), Some("zh-CN"));
    assert_eq!(accept_language_top_locale("ja-JP,ja;q=0.9"), None);
    assert_eq!(
        accept_language_top_locale("de;q=garbage, fr;q=0.5"),
        Some("de")
    );
    assert_eq!(accept_language_top_locale(""), None);
}

#[tokio::test]
async fn uses_accept_language_top_locale_when_supported() {
    let (_db, state) = fixture_db().await;

    let page = get_page(&state, "/", Some("fr-CA,fr;q=0.9"), None).await;

    assert!(page.starts_with("fr|"), "{page}");
}

#[tokio::test]
async fn falls_back_to_english_when_accept_language_is_unsupported() {
    let (_db, state) = fixture_db().await;

    let page = get_page(&state, "/", Some("ja-JP,ja;q=0.9"), None).await;

    assert!(page.starts_with("en|"), "{page}");
}

#[tokio::test]
async fn uses_accept_language_when_user_locale_is_not_set_and_saves_it() {
    let (db, state) = fixture_db().await;
    set_locales(&db, None, Some("ru")).await;
    let cookie = sign_in(&db, "family_admin").await;

    let page = get_page(&state, "/", Some("es-ES,es;q=0.9"), Some(&cookie)).await;

    assert!(page.starts_with("es|"), "{page}");
    let saved: Option<String> = sqlx::query_scalar("SELECT locale FROM users WHERE id = $1")
        .bind(identify("family_admin"))
        .fetch_one(&*db)
        .await
        .unwrap();
    assert_eq!(saved.as_deref(), Some("es"));
}

#[tokio::test]
async fn falls_back_to_family_locale_when_accept_language_is_unsupported() {
    let (db, state) = fixture_db().await;
    set_locales(&db, None, Some("ru")).await;
    let cookie = sign_in(&db, "family_admin").await;

    let page = get_page(&state, "/", Some("ja-JP,ja;q=0.9"), Some(&cookie)).await;

    assert!(page.starts_with("ru|"), "{page}");
}

#[tokio::test]
async fn respects_user_locale_override_even_when_accept_language_differs() {
    let (db, state) = fixture_db().await;
    set_locales(&db, Some("fr"), Some("ru")).await;
    let cookie = sign_in(&db, "family_admin").await;

    let page = get_page(&state, "/", Some("es-ES,es;q=0.9"), Some(&cookie)).await;

    assert!(page.starts_with("fr|"), "{page}");
}

#[tokio::test]
async fn switches_locale_when_locale_param_is_provided() {
    let (db, state) = fixture_db().await;
    set_locales(&db, None, Some("en")).await;
    let cookie = sign_in(&db, "family_admin").await;

    let page = get_page(&state, "/?locale=fr", None, Some(&cookie)).await;

    assert!(page.starts_with("fr|"), "{page}");
}

#[tokio::test]
async fn ignores_invalid_locale_param_and_uses_family_locale() {
    let (db, state) = fixture_db().await;
    set_locales(&db, None, Some("de")).await;
    let cookie = sign_in(&db, "family_admin").await;

    let page = get_page(&state, "/?locale=invalid_locale", None, Some(&cookie)).await;

    assert!(page.starts_with("de|"), "{page}");
}

#[tokio::test]
async fn the_request_runs_in_the_family_time_zone_or_utc_when_it_is_unrecognized() {
    let (db, state) = fixture_db().await;
    let cookie = sign_in(&db, "family_admin").await;
    sqlx::query("UPDATE families SET timezone = 'America/New_York' WHERE id = $1")
        .bind(identify("dylan_family"))
        .execute(&*db)
        .await
        .unwrap();
    let valid = get_page(&state, "/", None, Some(&cookie)).await;
    sqlx::query("UPDATE families SET timezone = 'Invalid/Timezone' WHERE id = $1")
        .bind(identify("dylan_family"))
        .execute(&*db)
        .await
        .unwrap();
    let invalid = get_page(&state, "/", None, Some(&cookie)).await;

    assert!(valid.ends_with("|America/New_York"), "{valid}");
    assert!(invalid.ends_with("|UTC"), "{invalid}");
}
