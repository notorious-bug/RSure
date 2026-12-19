//! Shared by the dashboard tests: a signed-in session on a fresh fixture database and the readers of
//! the charts, hidden sections and month helpers.
#![allow(dead_code)]

use axum::Router;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum_extra::extract::cookie::SignedCookieJar;
use chrono::{Datelike, Months, NaiveDate, Utc};
use kernel::auth::{SESSION_COOKIE, cookie_key, session_cookie};
use kernel::models::Session;
use kernel::test_support::{self, TestDb, identify};
use scraper::{Html, Selector};
use serde_json::Value;
use uuid::Uuid;

use crate::settings_support::{body, cookie, csrf, request};

pub struct DashboardSession {
    pub db: TestDb,
    pub router: Router,
    pub cookie: String,
}

impl DashboardSession {
    pub async fn signed_in() -> Self {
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
        let jar = SignedCookieJar::new(cookie_key(&state.config.secret_key_base))
            .add(session_cookie(session.id));
        let cookie = cookie(&jar.into_response(), SESSION_COOKIE);
        Self {
            db,
            router: app::app(state),
            cookie,
        }
    }

    pub async fn page(&self, path: &str) -> String {
        let response = request(&self.router, "GET", path, &self.cookie, "").await;
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        body(response).await
    }

    pub async fn checking(&self, name: &str) -> Uuid {
        sqlx::query_scalar(
            "WITH checking AS (
                INSERT INTO depositories (subtype, created_at, updated_at)
                VALUES ('checking', NOW(), NOW()) RETURNING id
             )
             INSERT INTO accounts (family_id, name, accountable_type, accountable_id,
                                   currency, balance, created_at, updated_at)
             SELECT $1, $2, 'Depository', checking.id, 'USD', 0, NOW(), NOW()
             FROM checking RETURNING id",
        )
        .bind(identify("dylan_family"))
        .bind(name)
        .fetch_one(&*self.db)
        .await
        .unwrap()
    }

    pub async fn transaction(&self, account: Uuid, date: NaiveDate, amount: i32, category: &str) {
        sqlx::query(
            "WITH inserted_transaction AS (
               INSERT INTO transactions (category_id, created_at, updated_at)
               VALUES ($1, NOW(), NOW()) RETURNING id
             )
             INSERT INTO entries (account_id, name, entryable_type, entryable_id, amount,
                                  date, currency, created_at, updated_at)
             SELECT $2, $3, 'Transaction', inserted_transaction.id, $4, $5, 'USD', NOW(), NOW()
             FROM inserted_transaction",
        )
        .bind(identify(category))
        .bind(account)
        .bind(category)
        .bind(amount)
        .bind(date)
        .execute(&*self.db)
        .await
        .unwrap();
    }
}

pub fn month_ago() -> NaiveDate {
    kernel::period::today_in("UTC")
        .with_day(1)
        .unwrap()
        .checked_sub_months(Months::new(1))
        .unwrap()
}

pub fn chart_data(html: &str, attribute: &str) -> Value {
    let document = Html::parse_document(html);
    let selector = Selector::parse(&format!("[{attribute}]")).unwrap();
    let json = document
        .select(&selector)
        .next()
        .unwrap_or_else(|| panic!("missing chart data attribute {attribute}"))
        .attr(attribute)
        .unwrap();
    serde_json::from_str(json)
        .unwrap_or_else(|error| panic!("invalid chart JSON in {attribute}: {error}"))
}

pub fn first_of_month(date: NaiveDate) -> NaiveDate {
    date.with_day(1).unwrap()
}

pub fn this_month() -> NaiveDate {
    first_of_month(kernel::period::today_in("UTC"))
}

pub fn months_back(months: u32) -> NaiveDate {
    this_month()
        .checked_sub_months(Months::new(months))
        .unwrap()
}

pub fn month_year(date: NaiveDate) -> String {
    date.format("%B %Y").to_string()
}

pub fn spending_chart(html: &str) -> Value {
    chart_data(html, "data-spending-chart-data-value")
}

pub async fn hide_sections(session: &DashboardSession, sections: &[&str]) {
    sqlx::query(
        "UPDATE users SET preferences = COALESCE(preferences, '{}'::jsonb) ||
                jsonb_build_object('hidden_sections', $2::text[]) WHERE id = $1",
    )
    .bind(identify("family_admin"))
    .bind(sections)
    .execute(&*session.db)
    .await
    .unwrap();
}

pub async fn hidden_sections(session: &DashboardSession) -> Vec<String> {
    let preferences: Value = sqlx::query_scalar("SELECT preferences FROM users WHERE id = $1")
        .bind(identify("family_admin"))
        .fetch_one(&*session.db)
        .await
        .unwrap();
    preferences["hidden_sections"]
        .as_array()
        .map(|sections| {
            sections
                .iter()
                .filter_map(|section| section.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

pub async fn patch_form(
    session: &DashboardSession,
    path: &str,
    fields: &str,
) -> axum::response::Response {
    let page = request(&session.router, "GET", "/", &session.cookie, "").await;
    let token = csrf(page).await;
    let form = format!("_method=patch&authenticity_token={token}&{fields}");
    request(&session.router, "POST", path, &session.cookie, &form).await
}
