mod settings_support;

use axum::Router;
use axum::http::{StatusCode, header};
use axum::response::IntoResponse;
use axum_extra::extract::cookie::SignedCookieJar;
use chrono::{Datelike, Months, NaiveDate, Utc};
use kernel::auth::{SESSION_COOKIE, cookie_key, session_cookie};
use kernel::models::Session;
use kernel::test_support::{self, TestDb, identify};
use scraper::{Html, Selector};
use serde_json::Value;
use settings_support::{body, cookie, csrf, request};
use uuid::Uuid;

struct DashboardSession {
    db: TestDb,
    router: Router,
    cookie: String,
}

impl DashboardSession {
    async fn signed_in() -> Self {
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

    async fn page(&self, path: &str) -> String {
        let response = request(&self.router, "GET", path, &self.cookie, "").await;
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        body(response).await
    }

    async fn checking(&self, name: &str) -> Uuid {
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

    async fn transaction(&self, account: Uuid, date: NaiveDate, amount: i32, category: &str) {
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

fn month_ago() -> NaiveDate {
    kernel::period::today_in("UTC")
        .with_day(1)
        .unwrap()
        .checked_sub_months(Months::new(1))
        .unwrap()
}

fn chart_data(html: &str, attribute: &str) -> Value {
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

#[tokio::test]
async fn dashboard_renders_the_net_worth_chart_as_drag_selectable() {
    let session = DashboardSession::signed_in().await;
    let html = session.page("/").await;
    let chart = Selector::parse(
        "#netWorthChart[data-time-series-chart-selectable-value='true'][draggable='false']",
    )
    .unwrap();
    assert!(Html::parse_document(&html).select(&chart).next().is_some());
}

#[tokio::test]
async fn dashboard_scopes_money_flow_widget_to_selected_month_and_accounts() {
    let session = DashboardSession::signed_in().await;
    let account = session.checking("Money Flow Test Checking").await;
    let month = month_ago();
    session
        .transaction(account, month, 50, "food_and_drink")
        .await;
    session.transaction(account, month, -200, "income").await;
    session
        .transaction(identify("depository"), month, 999, "food_and_drink")
        .await;

    let html = session
        .page(&format!(
            "/?money_flow_month={month}&money_flow_account_ids%5B%5D={account}"
        ))
        .await;
    let bars = chart_data(&html, "data-bar-chart-data-value");
    let bars = bars.as_array().unwrap();
    assert_eq!(bars.len(), 6);
    let bar = bars.iter().find(|bar| bar["highlighted"] == true).unwrap();
    assert_eq!(bar["date"], month.to_string());
    assert_eq!(bar["expense"].as_f64(), Some(50.0));
    assert_eq!(bar["income"].as_f64(), Some(200.0));
}

#[tokio::test]
async fn dashboard_scopes_cash_flow_rings_to_selected_month_and_accounts() {
    let session = DashboardSession::signed_in().await;
    let selected = session.checking("Rings Test Checking").await;
    let other = session.checking("Rings Other Checking").await;
    let month = month_ago();
    session.transaction(selected, month, -3_000, "income").await;
    session
        .transaction(selected, month, 500, "food_and_drink")
        .await;
    session.transaction(other, month, 999, "one").await;
    session
        .transaction(selected, kernel::period::today_in("UTC"), 777, "one")
        .await;
    let html = session
        .page(&format!(
            "/?cashflow_month={month}&cashflow_account_ids%5B%5D={selected}"
        ))
        .await;
    let rings = chart_data(&html, "data-donut-chart-rings-value");
    let inflows = rings[0].as_array().unwrap();
    let outflows = rings[1].as_array().unwrap();
    let income = format!("income_{}", identify("income"));
    let groceries = format!("expense_{}", identify("food_and_drink"));
    let other = format!("expense_{}", identify("one"));
    let amount = |segments: &[Value], id: &str| {
        segments
            .iter()
            .find(|segment| segment["id"] == id)
            .and_then(|segment| segment["amount"].as_f64())
    };
    assert_eq!(amount(inflows, &income), Some(3_000.0));
    assert_eq!(amount(outflows, &groceries), Some(500.0));
    assert_eq!(amount(outflows, &other), None);
    assert_eq!(amount(outflows, "unused"), Some(2_500.0));
    assert_eq!(outflows.last().unwrap()["filter_value"], Value::Null);
}

#[tokio::test]
async fn update_section_hidden_keeps_view_params_and_focuses_the_changed_widget() {
    let session = DashboardSession::signed_in().await;
    let dashboard = request(&session.router, "GET", "/", &session.cookie, "").await;
    let token = csrf(dashboard).await;
    let endpoint = "/dashboard/sections/net_worth_chart/hidden";
    let account = identify("depository");
    let month = month_ago();
    for (hidden, marker) in [(true, "hidden_section"), (false, "shown_section")] {
        let form = format!(
            "_method=patch&authenticity_token={token}&hidden={hidden}&money_flow_month={month}&money_flow_account_ids%5B%5D={account}"
        );
        let response = request(&session.router, "POST", endpoint, &session.cookie, &form).await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        let destination = response.headers()[header::LOCATION].to_str().unwrap();
        assert!(!destination.contains("authenticity_token"));
        assert!(!destination.contains("_method"));
        for part in [
            "customize=true".to_owned(),
            format!("{marker}=net_worth_chart"),
            format!("money_flow_month={month}"),
            format!("money_flow_account_ids%5B%5D={account}"),
        ] {
            assert!(
                destination.contains(&part),
                "missing {part} in {destination}"
            );
        }
        let html = session.page(destination).await;
        assert_eq!(
            html.contains("data-section-key=\"net_worth_chart\""),
            !hidden
        );
        assert!(
            html.contains("autofocus"),
            "missing focus marker at {destination}"
        );
    }
}

#[tokio::test]
async fn dashboard_investment_summary_shows_top_holdings_only_when_present() {
    let session = DashboardSession::signed_in().await;
    let html = session.page("/").await;
    assert!(html.contains("id=\"investment-summary\""));
    assert!(html.contains("aria-label=\"Top holdings\""));
    assert!(html.contains("scope=\"row\""));

    sqlx::query("DELETE FROM holdings WHERE account_id = $1")
        .bind(identify("investment"))
        .execute(&*session.db)
        .await
        .unwrap();
    let html = session.page("/").await;
    assert!(html.contains("id=\"investment-summary\""));
    assert!(!html.contains("aria-label=\"Top holdings\""));
}

#[tokio::test]
async fn dashboard_points_to_customize_when_every_widget_is_hidden() {
    let session = DashboardSession::signed_in().await;
    let sections = [
        "cashflow_sankey",
        "money_flow",
        "spending_trend",
        "outflows_donut",
        "cashflow_donut",
        "investment_summary",
        "net_worth_chart",
        "balance_sheet",
    ];
    sqlx::query(
        "UPDATE users SET preferences = COALESCE(preferences, '{}'::jsonb) ||
                jsonb_build_object('hidden_sections', $2::text[]) WHERE id = $1",
    )
    .bind(identify("family_admin"))
    .bind(&sections[..])
    .execute(&*session.db)
    .await
    .unwrap();

    let html = session.page("/").await;
    assert!(!html.contains("data-section-key="));
    assert!(html.contains("Every widget is hidden"));
    assert!(html.contains("/?customize=true"));
}

#[tokio::test]
async fn dashboard_shows_missing_and_outdated_exchange_rates_for_visible_accounts() {
    let session = DashboardSession::signed_in().await;
    let krw = session.checking("KRW Savings").await;
    let jpy = session.checking("JPY Savings").await;
    sqlx::query(
        "UPDATE accounts SET currency = CASE WHEN id = $1 THEN 'KRW' ELSE 'JPY' END
                 WHERE id IN ($1, $2)",
    )
    .bind(krw)
    .bind(jpy)
    .execute(&*session.db)
    .await
    .unwrap();
    let today = kernel::period::today_in("UTC");
    sqlx::query("INSERT INTO exchange_rates (from_currency, to_currency, date, rate, created_at, updated_at)
                 VALUES ('JPY', 'USD', $1, 0.0067, NOW(), NOW())")
        .bind(today - chrono::Days::new(30))
        .execute(&*session.db)
        .await
        .unwrap();

    let html = session.page("/").await;
    assert!(html.contains("data-testid=\"missing-exchange-rates\""));
    assert!(html.contains("No exchange rate from KRW to USD is stored yet"));
    assert!(html.contains("data-testid=\"stale-exchange-rates\""));
    assert!(html.contains("The latest exchange rate to USD is out of date: JPY from"));

    sqlx::query("INSERT INTO exchange_rates (from_currency, to_currency, date, rate, created_at, updated_at)
                 VALUES ('JPY', 'USD', $1, 0.0066, NOW(), NOW()),
                        ('KRW', 'USD', $1, 0.0007, NOW(), NOW())")
        .bind(today)
        .execute(&*session.db)
        .await
        .unwrap();
    let html = session.page("/").await;
    assert!(!html.contains("data-testid=\"missing-exchange-rates\""));
    assert!(!html.contains("data-testid=\"stale-exchange-rates\""));
}

#[tokio::test]
async fn dashboard_spending_trend_accumulates_selected_month_against_previous_month() {
    let session = DashboardSession::signed_in().await;
    let account = session.checking("Spending Trend Test Checking").await;
    let month = month_ago().checked_sub_months(Months::new(1)).unwrap();
    let previous_month = month.checked_sub_months(Months::new(1)).unwrap();
    session
        .transaction(account, month, 50, "food_and_drink")
        .await;
    session
        .transaction(account, month.succ_opt().unwrap(), 25, "food_and_drink")
        .await;
    session
        .transaction(account, previous_month, 200, "food_and_drink")
        .await;

    let html = session.page(&format!("/?spending_month={month}")).await;
    let chart = chart_data(&html, "data-spending-chart-data-value");
    let current = chart["current"].as_array().unwrap();
    let previous = chart["comparisons"][0]["series"].as_array().unwrap();
    let days = |start: NaiveDate| {
        start
            .checked_add_months(Months::new(1))
            .unwrap()
            .pred_opt()
            .unwrap()
            .day()
    };
    assert_eq!(current.len(), days(month) as usize);
    assert_eq!(current.last().unwrap()["value"].as_f64(), Some(75.0));
    assert_eq!(previous.last().unwrap()["value"].as_f64(), Some(200.0));
    assert_eq!(
        previous.len(),
        days(previous_month).min(days(month)) as usize
    );
    assert_eq!(chart["days"], days(month));
    assert_eq!(chart["current_days"], days(month));
}

#[tokio::test]
async fn dashboard_cash_flow_requires_the_current_users_preview_opt_in() {
    let session = DashboardSession::signed_in().await;
    sqlx::query(
        "UPDATE users
         SET preferences = COALESCE(preferences, '{}'::jsonb) ||
                           jsonb_build_object('preview_features_enabled', id = $1)
         WHERE id = $1 OR id = $2",
    )
    .bind(identify("family_member"))
    .bind(identify("family_admin"))
    .execute(&*session.db)
    .await
    .unwrap();

    let response = request(
        &session.router,
        "GET",
        "/dashboard/cash_flow?start_date=2024-02-01&end_date=2024-02-29",
        &session.cookie,
        "",
    )
    .await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(response.headers()[header::LOCATION], "/");
}

#[tokio::test]
async fn dashboard_cash_flow_groups_the_graph_by_category_or_account() {
    let session = DashboardSession::signed_in().await;
    enable_cash_flow_preview(&session.db).await;
    let account = session.checking("Preview cash flow checking").await;
    let date = NaiveDate::from_ymd_opt(2024, 2, 1).unwrap();
    session.transaction(account, date, -200, "income").await;
    session
        .transaction(account, date, 12, "food_and_drink")
        .await;
    for (group, basis) in [
        ("", "net_by_category"),
        ("&group_by=account", "net_by_account"),
    ] {
        let response = request(
            &session.router,
            "GET",
            &format!("/dashboard/cash_flow?start_date=2024-02-01&end_date=2024-02-29{group}"),
            &session.cookie,
            "",
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers()[header::CACHE_CONTROL],
            "private, no-store"
        );
        let graph: Value = serde_json::from_str(&body(response).await).unwrap();
        assert_eq!(graph["sankey"]["basis"], basis);
        assert_eq!(graph["sankey"]["spending"], "12.0");
        assert_eq!(graph["period"]["start_date"], "2024-02-01");
        assert_eq!(graph["period"]["end_date"], "2024-02-29");
    }
}

#[tokio::test]
async fn dashboard_cash_flow_rejects_invalid_periods_and_unknown_groupings() {
    let session = DashboardSession::signed_in().await;
    enable_cash_flow_preview(&session.db).await;
    for (query, error) in [
        ("", "invalid_period"),
        ("?start_date=2024-01-01", "invalid_period"),
        (
            "?start_date=2024-02-30&end_date=2024-03-01",
            "invalid_period",
        ),
        ("?start_date=2024-2-1&end_date=2024-03-01", "invalid_period"),
        (
            "?start_date=2024-03-01&end_date=2024-02-01",
            "invalid_period",
        ),
        (
            "?start_date%5B%5D=2024-01-01&end_date=2024-03-01",
            "invalid_period",
        ),
        (
            "?start_date=2024-02-01&end_date=2024-02-29&group_by=merchant",
            "invalid_group_by",
        ),
    ] {
        let response = request(
            &session.router,
            "GET",
            &format!("/dashboard/cash_flow{query}"),
            &session.cookie,
            "",
        )
        .await;
        assert_eq!(
            response.status(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "{query}"
        );
        let data: Value = serde_json::from_str(&body(response).await).unwrap();
        assert_eq!(data["error"], error, "{query}");
    }
}

async fn enable_cash_flow_preview(db: &TestDb) {
    sqlx::query(
        "UPDATE users
         SET preferences = COALESCE(preferences, '{}'::jsonb) ||
                           '{\"preview_features_enabled\": true}'::jsonb
         WHERE id = $1",
    )
    .bind(identify("family_admin"))
    .execute(&**db)
    .await
    .unwrap();
}

#[tokio::test]
async fn dashboard_preferences_persist_layout_and_keep_hidden_widget_order() {
    use axum::body::Body;
    use axum::http::Request;
    use serde_json::json;
    use tower::ServiceExt;

    let session = DashboardSession::signed_in().await;
    let admin = identify("family_admin");
    sqlx::query(
        "UPDATE users
         SET preferences = COALESCE(preferences, '{}'::jsonb) ||
                           jsonb_build_object('hidden_sections', ARRAY['money_flow'])
         WHERE id = $1",
    )
    .bind(admin)
    .execute(&*session.db)
    .await
    .unwrap();

    let page = request(&session.router, "GET", "/", &session.cookie, "").await;
    let token = csrf(page).await;
    let preferences = json!({
        "section_order": ["cashflow_sankey", "outflows_donut", "net_worth_chart", "balance_sheet",
                          "cashflow_donut", "spending_trend", "investment_summary"],
        "dashboard_section_layout": {
            "net_worth_chart": {"height": "compact"},
            "cashflow_sankey": {"col_span": "single"}
        },
        "cashflow_sankey_group_by": "account"
    });
    let response = session
        .router
        .clone()
        .oneshot(
            Request::patch("/dashboard/preferences")
                .header(header::COOKIE, &session.cookie)
                .header(header::CONTENT_TYPE, "application/json")
                .header("X-CSRF-Token", token)
                .body(Body::from(json!({"preferences": preferences}).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let stored: Value = sqlx::query_scalar("SELECT preferences FROM users WHERE id = $1")
        .bind(admin)
        .fetch_one(&*session.db)
        .await
        .unwrap();
    assert_eq!(
        stored["dashboard_section_layout"],
        preferences["dashboard_section_layout"]
    );
    assert_eq!(stored["cashflow_sankey_group_by"], "account");
    let order = stored["section_order"].as_array().unwrap();
    assert_eq!(order.first().unwrap(), "cashflow_sankey");
    assert_eq!(order[4], "money_flow");
    assert_eq!(order.iter().filter(|key| **key == "money_flow").count(), 1);
}

#[tokio::test]
async fn dashboard_preview_opt_in_keeps_the_legacy_sankey_payload() {
    let session = DashboardSession::signed_in().await;
    let before = session.page("/").await;
    assert!(!before.contains("id=\"cashflow_preview_enabled\""));
    assert!(!before.contains("id=\"cashflow-preview\""));
    let legacy = chart_data(&before, "data-sankey-chart-data-value");

    enable_cash_flow_preview(&session.db).await;
    let available = session.page("/").await;
    assert!(available.contains("id=\"cashflow_preview_enabled\""));
    assert!(!available.contains("id=\"cashflow-preview\""));
    let page = request(&session.router, "GET", "/", &session.cookie, "").await;
    let token = csrf(page).await;
    let response = request(
        &session.router,
        "POST",
        "/dashboard/preferences",
        &session.cookie,
        &format!(
            "_method=patch&authenticity_token={token}&preferences[cashflow_preview_enabled]=true"
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(response.headers()[header::LOCATION], "/");
    let enabled = session.page("/").await;
    assert!(enabled.contains("id=\"cashflow-preview\""));
    assert!(enabled.contains("data-controller=\"preview-sankey-chart\""));
    assert!(!enabled.contains("Translation missing:"));
    assert_eq!(chart_data(&enabled, "data-sankey-chart-data-value"), legacy);
}

// Ported from Sure's `test/controllers/pages_controller_test.rb`; names follow the Ruby tests.

fn first_of_month(date: NaiveDate) -> NaiveDate {
    date.with_day(1).unwrap()
}

fn this_month() -> NaiveDate {
    first_of_month(kernel::period::today_in("UTC"))
}

fn months_back(months: u32) -> NaiveDate {
    this_month()
        .checked_sub_months(Months::new(months))
        .unwrap()
}

fn month_year(date: NaiveDate) -> String {
    date.format("%B %Y").to_string()
}

fn spending_chart(html: &str) -> Value {
    chart_data(html, "data-spending-chart-data-value")
}

async fn hide_sections(session: &DashboardSession, sections: &[&str]) {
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

async fn hidden_sections(session: &DashboardSession) -> Vec<String> {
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

async fn patch_form(
    session: &DashboardSession,
    path: &str,
    fields: &str,
) -> axum::response::Response {
    let page = request(&session.router, "GET", "/", &session.cookie, "").await;
    let token = csrf(page).await;
    let form = format!("_method=patch&authenticity_token={token}&{fields}");
    request(&session.router, "POST", path, &session.cookie, &form).await
}

#[tokio::test]
async fn dashboard() {
    let session = DashboardSession::signed_in().await;
    session.page("/").await;
}

#[tokio::test]
async fn dashboard_leaves_hidden_sections_out() {
    let session = DashboardSession::signed_in().await;
    hide_sections(&session, &["net_worth_chart"]).await;

    let html = session.page("/").await;

    assert!(!html.contains("data-section-key=\"net_worth_chart\""));
    assert!(html.contains("data-section-key=\"balance_sheet\""));
    assert!(!html.contains("/dashboard/sections/balance_sheet/hidden"));
}

#[tokio::test]
async fn update_section_hidden_hides_and_re_adds_a_section() {
    let session = DashboardSession::signed_in().await;
    let endpoint = "/dashboard/sections/net_worth_chart/hidden";

    let response = patch_form(&session, endpoint, "hidden=true").await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let location = response.headers()[header::LOCATION].to_str().unwrap();
    assert!(location.contains("customize=true"), "{location}");
    assert!(
        location.contains("hidden_section=net_worth_chart"),
        "{location}"
    );
    assert_eq!(hidden_sections(&session).await, ["net_worth_chart"]);

    let response = patch_form(&session, endpoint, "hidden=false").await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let location = response.headers()[header::LOCATION].to_str().unwrap();
    assert!(
        location.contains("shown_section=net_worth_chart"),
        "{location}"
    );
    assert!(hidden_sections(&session).await.is_empty());
}

#[tokio::test]
async fn update_section_hidden_rejects_unknown_sections() {
    let session = DashboardSession::signed_in().await;

    let response = patch_form(
        &session,
        "/dashboard/sections/not_a_widget/hidden",
        "hidden=true",
    )
    .await;

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert!(hidden_sections(&session).await.is_empty());
}

#[tokio::test]
async fn update_preferences_ignores_malformed_dashboard_section_layout_without_erroring() {
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    let session = DashboardSession::signed_in().await;
    let page = request(&session.router, "GET", "/", &session.cookie, "").await;
    let token = csrf(page).await;
    let before: Value = sqlx::query_scalar("SELECT preferences FROM users WHERE id = $1")
        .bind(identify("family_admin"))
        .fetch_one(&*session.db)
        .await
        .unwrap();

    let response = session
        .router
        .clone()
        .oneshot(
            Request::patch("/dashboard/preferences")
                .header(header::COOKIE, &session.cookie)
                .header(header::CONTENT_TYPE, "application/json")
                .header("X-CSRF-Token", token)
                .body(Body::from(
                    r#"{"preferences":{"dashboard_section_layout":"not-a-hash"}}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let after: Value = sqlx::query_scalar("SELECT preferences FROM users WHERE id = $1")
        .bind(identify("family_admin"))
        .fetch_one(&*session.db)
        .await
        .unwrap();
    assert_eq!(
        before["dashboard_section_layout"],
        after["dashboard_section_layout"]
    );
}

#[tokio::test]
async fn dashboard_renders_spending_trend_widget() {
    let session = DashboardSession::signed_in().await;
    let html = session.page("/").await;
    assert!(html.contains("id=\"spending-trend-section\""));
}

#[tokio::test]
async fn dashboard_spending_trend_widget_caps_an_in_progress_month_at_today() {
    let session = DashboardSession::signed_in().await;
    let account = session.checking("Spending Trend Current Checking").await;
    let today = kernel::period::today_in("UTC");
    session
        .transaction(account, today, 10, "food_and_drink")
        .await;

    let html = session
        .page(&format!("/?spending_month={}", this_month()))
        .await;

    let chart = spending_chart(&html);
    assert_eq!(
        chart["current"].as_array().unwrap().len(),
        today.day() as usize
    );
    assert!(chart["days"].as_u64().unwrap() >= u64::from(today.day()));
}

#[tokio::test]
async fn dashboard_spending_trend_widget_clamps_invalid_and_future_month_params() {
    let session = DashboardSession::signed_in().await;
    let account = session.checking("Spending Trend Clamp Checking").await;
    session
        .transaction(
            account,
            kernel::period::today_in("UTC"),
            10,
            "food_and_drink",
        )
        .await;

    session.page("/?spending_month=not-a-date").await;
    let future = this_month().checked_add_months(Months::new(2)).unwrap();
    let html = session.page(&format!("/?spending_month={future}")).await;

    let chart = spending_chart(&html);
    assert_eq!(chart["current"][0]["date"], this_month().to_string());
}

#[tokio::test]
async fn dashboard_spending_trend_names_the_compared_month_in_the_comparison_header() {
    let session = DashboardSession::signed_in().await;
    let account = session.checking("Spending Trend Label Checking").await;
    let selected = months_back(2);
    let previous = months_back(3);
    session
        .transaction(account, selected, 10, "food_and_drink")
        .await;

    let html = session.page(&format!("/?spending_month={selected}")).await;

    let label = month_year(previous);
    assert_eq!(
        spending_chart(&html)["comparisons"][0]["label"],
        label.as_str()
    );
    assert!(html.contains(&format!(">{label}<")), "header names {label}");
}

#[tokio::test]
async fn dashboard_spending_trend_compares_against_the_previous_month_by_default() {
    let session = DashboardSession::signed_in().await;
    let account = session.checking("Spending Trend Default Checking").await;
    let selected = months_back(2);
    session
        .transaction(account, selected, 10, "food_and_drink")
        .await;

    let html = session.page(&format!("/?spending_month={selected}")).await;

    assert_eq!(
        spending_chart(&html)["comparisons"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn dashboard_spending_trend_overlays_the_last_n_months_on_the_chart() {
    let session = DashboardSession::signed_in().await;
    let account = session.checking("Spending Trend Overlay Checking").await;
    let selected = months_back(4);
    for (back, amount) in [(0, 10), (1, 20), (2, 30), (3, 40)] {
        let date = selected.checked_sub_months(Months::new(back)).unwrap();
        session
            .transaction(account, date, amount, "food_and_drink")
            .await;
    }

    let html = session
        .page(&format!(
            "/?spending_month={selected}&spending_compare_months=3"
        ))
        .await;

    let chart = spending_chart(&html);
    let comparisons = chart["comparisons"].as_array().unwrap();
    let labels: Vec<String> = (1..=3)
        .map(|back| month_year(selected.checked_sub_months(Months::new(back)).unwrap()))
        .collect();
    let actual: Vec<&str> = comparisons
        .iter()
        .map(|c| c["label"].as_str().unwrap())
        .collect();
    assert_eq!(actual, labels);
    let last: Vec<f64> = comparisons
        .iter()
        .map(|c| {
            c["series"].as_array().unwrap().last().unwrap()["value"]
                .as_f64()
                .unwrap()
        })
        .collect();
    assert_eq!(last, [20.0, 30.0, 40.0]);
}

#[tokio::test]
async fn dashboard_spending_trend_falls_back_to_the_previous_month_for_invalid_compare_values() {
    let session = DashboardSession::signed_in().await;
    let account = session
        .checking("Spending Trend Invalid Compare Checking")
        .await;
    let selected = months_back(2);
    session
        .transaction(account, selected, 10, "food_and_drink")
        .await;

    for value in ["0", "6", "-1", "abc", "2.5"] {
        let html = session
            .page(&format!(
                "/?spending_month={selected}&spending_compare_months={value}"
            ))
            .await;
        assert_eq!(
            spending_chart(&html)["comparisons"]
                .as_array()
                .unwrap()
                .len(),
            1,
            "for {value:?}"
        );
    }
}
