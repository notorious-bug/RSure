//! Ported from Sure's `test/controllers/concerns/periodable_test.rb`, over HTTP. The handler
//! reports the `RequestPeriod` as `key|start|end`.

use axum::Router;
use axum::body::Body;
use axum::http::{Request, header};
use axum::routing::get;
use axum_extra::extract::cookie::SignedCookieJar;
use chrono::{Duration, NaiveDate, Utc};
use http_body_util::BodyExt;
use kernel::AppState;
use kernel::auth::{cookie_key, session_cookie};
use kernel::models::Session;
use kernel::periodable::RequestPeriod;
use kernel::test_support::{self, TestDb, identify};
use tower::ServiceExt;

async fn report(RequestPeriod(period): RequestPeriod) -> String {
    format!(
        "{}|{}|{}",
        period.key().unwrap_or("custom"),
        period.start_date(),
        period.end_date()
    )
}

struct Harness {
    db: TestDb,
    state: AppState,
    cookie: String,
}

async fn harness() -> Harness {
    let db = test_support::test_db().await;
    test_support::fixtures(&db).await.unwrap();
    let state = test_support::app_state(&db);
    let session = Session::create(
        &db,
        identify("family_admin"),
        None,
        None,
        Utc::now().naive_utc(),
    )
    .await
    .unwrap();
    let jar =
        SignedCookieJar::new(cookie_key("test-secret-key-base")).add(session_cookie(session.id));
    let response = axum::response::IntoResponse::into_response(jar);
    let cookie = response.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    Harness { db, state, cookie }
}

impl Harness {
    async fn get(&self, query: &str) -> String {
        let router = Router::new()
            .route("/", get(report))
            .with_state(self.state.clone());
        let response = router
            .oneshot(
                Request::get(format!("/?{query}"))
                    .header(header::COOKIE, &self.cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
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

    async fn default_period(&self) -> String {
        sqlx::query_scalar("SELECT default_period FROM users WHERE id = $1")
            .bind(identify("family_admin"))
            .fetch_one(&*self.db)
            .await
            .unwrap()
    }

    async fn set_default_period(&self, key: &str) {
        sqlx::query("UPDATE users SET default_period = $2 WHERE id = $1")
            .bind(identify("family_admin"))
            .bind(key)
            .execute(&*self.db)
            .await
            .unwrap();
    }
}

fn days_ago(days: i64) -> NaiveDate {
    Utc::now().date_naive() - Duration::days(days)
}

#[tokio::test]
async fn start_date_and_end_date_params_build_a_custom_period() {
    let h = harness().await;
    let (start, end) = (days_ago(15), days_ago(5));

    let page = h.get(&format!("start_date={start}&end_date={end}")).await;

    assert_eq!(page, format!("custom|{start}|{end}"));
}

#[tokio::test]
async fn invalid_start_date_or_end_date_falls_back_to_last_30_days() {
    let h = harness().await;

    let page = h
        .get(&format!("start_date=not-a-date&end_date={}", days_ago(5)))
        .await;

    assert!(page.starts_with("last_30_days|"), "{page}");
}

#[tokio::test]
async fn start_date_and_end_date_range_where_start_is_after_end_falls_back_to_last_30_days() {
    let h = harness().await;

    let page = h
        .get(&format!(
            "start_date={}&end_date={}",
            days_ago(5),
            days_ago(15)
        ))
        .await;

    assert!(page.starts_with("last_30_days|"), "{page}");
}

#[tokio::test]
async fn start_date_without_end_date_is_ignored_and_the_users_default_period_wins() {
    let h = harness().await;
    h.set_default_period("last_7_days").await;

    let page = h.get(&format!("start_date={}", days_ago(15))).await;

    assert!(page.starts_with("last_7_days|"), "{page}");
}

#[tokio::test]
async fn start_date_and_end_date_do_not_persist_as_the_users_default_period() {
    let h = harness().await;
    h.set_default_period("last_7_days").await;

    h.get(&format!(
        "start_date={}&end_date={}",
        days_ago(15),
        days_ago(5)
    ))
    .await;

    assert_eq!(h.default_period().await, "last_7_days");
}

#[tokio::test]
async fn start_date_and_end_date_take_precedence_over_a_period_param() {
    let h = harness().await;
    let (start, end) = (days_ago(15), days_ago(5));

    let page = h
        .get(&format!(
            "period=last_7_days&start_date={start}&end_date={end}"
        ))
        .await;

    assert_eq!(page, format!("custom|{start}|{end}"));
}

#[tokio::test]
async fn a_valid_period_param_is_saved_as_the_default_and_an_unknown_one_is_not() {
    let h = harness().await;

    let page = h.get("period=last_7_days").await;
    assert!(page.starts_with("last_7_days|"), "{page}");
    assert_eq!(h.default_period().await, "last_7_days");

    let page = h.get("period=bogus").await;
    assert!(page.starts_with("last_30_days|"), "{page}");
    assert_eq!(h.default_period().await, "last_7_days");
}

#[tokio::test]
async fn the_default_period_applies_when_no_params_are_given() {
    let h = harness().await;
    h.set_default_period("last_90_days").await;

    let page = h.get("").await;

    assert!(page.starts_with("last_90_days|"), "{page}");
}

#[tokio::test]
async fn all_time_starts_a_month_before_the_first_activity() {
    let h = harness().await;
    let first: Option<NaiveDate> = sqlx::query_scalar(
        "SELECT MIN(e.date) FROM entries e JOIN accounts a ON a.id = e.account_id \
         WHERE a.family_id = $1 AND e.entryable_type IN ('Transaction', 'Trade')",
    )
    .bind(identify("dylan_family"))
    .fetch_one(&*h.db)
    .await
    .unwrap();
    let first = first.expect("fixtures have transactions");

    let page = h.get("period=all_time").await;

    let start: NaiveDate = page.split('|').nth(1).unwrap().parse().unwrap();
    assert!(page.starts_with("all_time|"), "{page}");
    assert!(
        start < first && first - start <= Duration::days(31),
        "{page} vs {first}"
    );
}
