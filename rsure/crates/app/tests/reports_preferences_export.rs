mod settings_support;

use axum::Router;
use axum::http::{StatusCode, header};
use axum::response::IntoResponse;
use axum::{body::Body, http::Request, response::Response};
use axum_extra::extract::cookie::SignedCookieJar;
use chrono::Utc;
use kernel::auth::{SESSION_COOKIE, cookie_key, session_cookie};
use kernel::models::Session;
use kernel::test_support::{self, TestDb, identify};
use scraper::{Html, Selector};
use serde_json::{Value, json};
use settings_support::{body, cookie, csrf, request};
use tower::ServiceExt;

struct ReportSession {
    db: TestDb,
    router: Router,
    cookie: String,
}

impl ReportSession {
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

    async fn get(&self, path: &str) -> Response {
        request(&self.router, "GET", path, &self.cookie, "").await
    }

    async fn stored(&self) -> Value {
        sqlx::query_scalar("SELECT coalesce(preferences, '{}'::jsonb) FROM users WHERE id=$1")
            .bind(identify("family_admin"))
            .fetch_one(&*self.db)
            .await
            .unwrap()
    }

    async fn patch(&self, token: &str, data: Value) -> StatusCode {
        self.router
            .clone()
            .oneshot(
                Request::builder()
                    .method("PATCH")
                    .uri("/reports/update_preferences")
                    .header(header::COOKIE, &self.cookie)
                    .header(header::CONTENT_TYPE, "application/json")
                    .header("x-csrf-token", token)
                    .body(Body::from(json!({"preferences":data}).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap()
            .status()
    }

    async fn key(&self, user: &str, key: &str, scopes: Value) {
        sqlx::query(
            "INSERT INTO api_keys (display_key,user_id,scopes,created_at,updated_at)
                    VALUES ($1,$2,$3,now(),now())",
        )
        .bind(key)
        .bind(identify(user))
        .bind(scopes)
        .execute(&*self.db)
        .await
        .unwrap();
    }

    async fn export(&self, key: &str, cookie: &str) -> Response {
        self.router
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/reports/export_transactions.csv?period_type=all_time")
                    .header(header::COOKIE, cookie)
                    .header("X-Api-Key", key)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap()
    }
}

#[tokio::test]
async fn the_reports_preferences_endpoint_stores_order_and_collapse_under_the_reports_keys() {
    let s = ReportSession::signed_in().await;
    let token = csrf(s.get("/reports").await).await;
    assert_eq!(
        s.patch(
            &token,
            json!({"reports_collapsed_sections":{"net_worth":true}})
        )
        .await,
        StatusCode::OK
    );
    let order = json!(["net_worth", "transactions_breakdown"]);
    let updates = json!({"reports_section_order":order,"reports_collapsed_sections":{"transactions_breakdown":false}});
    assert_eq!(s.patch(&token, updates).await, StatusCode::OK);
    let saved = s.stored().await;
    assert_eq!(saved["reports_section_order"], order);
    assert_eq!(
        saved["reports_collapsed_sections"],
        json!({"net_worth":true,"transactions_breakdown":false})
    );
    let html = Html::parse_document(&body(s.get("/reports").await).await);
    let keys = html
        .select(&Selector::parse("section[data-section-key]").unwrap())
        .filter_map(|s| s.attr("data-section-key"))
        .take(2)
        .collect::<Vec<_>>();
    assert_eq!(keys, ["net_worth", "transactions_breakdown"]);
    for selector in [
        "[data-controller~=sortable-list][data-sortable-list-url-value='/reports/update_preferences'][data-sortable-list-param-value='preferences.reports_section_order'][aria-label]",
        "[data-section-key=net_worth][data-reports-section-collapsed-value=true] > details:not([open])",
        "[data-section-key=transactions_breakdown][data-reports-section-collapsed-value=false] > details[open]",
        "[data-section-key=net_worth] > details > summary h2",
    ] {
        assert!(
            html.select(&Selector::parse(selector).unwrap())
                .next()
                .is_some(),
            "{selector}"
        );
    }
}

#[tokio::test]
async fn scalar_order_and_collapse_do_not_overwrite_preferences_and_non_object_bodies_are_refused()
{
    let s = ReportSession::signed_in().await;
    let token = csrf(s.get("/reports").await).await;
    let valid = json!({"reports_collapsed_sections":{"net_worth":true},"reports_section_order":["net_worth"]});
    assert_eq!(s.patch(&token, valid).await, StatusCode::OK);
    let before = s.stored().await;
    for invalid in [
        json!({"reports_section_order":"x"}),
        json!({"reports_collapsed_sections":"net_worth"}),
    ] {
        assert_eq!(s.patch(&token, invalid).await, StatusCode::OK);
        assert_eq!(s.stored().await, before);
    }
    assert_eq!(s.patch(&token, json!("x")).await, StatusCode::BAD_REQUEST);
    assert_eq!(s.stored().await, before);
    assert_eq!(s.get("/reports").await.status(), StatusCode::OK);
}

#[tokio::test]
async fn the_reports_preferences_endpoint_stores_an_offered_biggest_expenses_limit_only() {
    let s = ReportSession::signed_in().await;
    let token = csrf(s.get("/reports").await).await;
    for limit in [json!(25), json!(7), json!("abc")] {
        assert_eq!(
            s.patch(&token, json!({"reports_biggest_expenses_limit":limit}))
                .await,
            StatusCode::OK
        );
        assert_eq!(s.stored().await["reports_biggest_expenses_limit"], 25);
    }
}

#[tokio::test]
async fn export_transactions_without_api_key_uses_session_auth_and_swaps_reversed_dates() {
    let s = ReportSession::signed_in().await;
    let path =
        "/reports/export_transactions?period_type=custom&start_date=2026-03-31&end_date=2026-01-01";
    let response = s.get(path).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CONTENT_TYPE], "text/csv");
    assert!(
        response.headers()[header::CONTENT_DISPOSITION]
            .to_str()
            .unwrap()
            .contains("20260101_to_20260331")
    );
    assert!(
        body(response)
            .await
            .starts_with("\"Category\",\"Jan 2026\",\"Feb 2026\",\"Mar 2026\"")
    );
    assert_ne!(
        request(&s.router, "GET", path, "", "").await.status(),
        StatusCode::OK
    );
}

#[tokio::test]
async fn export_transactions_with_api_key_authentication_does_not_inherit_the_web_session() {
    let s = ReportSession::signed_in().await;
    s.key("family_admin", "report-reader", json!(["read"]))
        .await;
    s.key("empty", "report-other", json!(["read_write"])).await;
    let csv = s.export("report-reader", "").await;
    assert_eq!(csv.status(), StatusCode::OK);
    assert_eq!(csv.headers()[header::CONTENT_TYPE], "text/csv");
    let own = body(csv).await;
    assert!(own.contains("Category"));
    let other = s.export("report-other", &s.cookie).await;
    assert_eq!(other.status(), StatusCode::OK);
    let other = body(other).await;
    assert_ne!(own, other);
    assert_eq!(other, body(s.export("report-other", "").await).await);
    assert_eq!(
        own,
        body(
            s.get("/reports/export_transactions.csv?period_type=all_time&api_key=report-reader")
                .await
        )
        .await
    );
}

#[tokio::test]
async fn export_transactions_rejects_invalid_expired_revoked_and_deactivated_keys() {
    let s = ReportSession::signed_in().await;
    s.key("family_admin", "no-read", json!([])).await;
    assert_eq!(
        s.export("no-read", "").await.status(),
        StatusCode::FORBIDDEN
    );
    for key in ["expired", "revoked", "inactive"] {
        s.key("empty", key, json!(["read"])).await;
    }
    sqlx::query(
        "UPDATE api_keys SET expires_at=now()-interval '1 day' WHERE display_key='expired'",
    )
    .execute(&*s.db)
    .await
    .unwrap();
    sqlx::query("UPDATE api_keys SET revoked_at=now() WHERE display_key='revoked'")
        .execute(&*s.db)
        .await
        .unwrap();
    for key in ["expired", "revoked", "invalid"] {
        let response = s.export(key, &s.cookie).await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        assert!(body(response).await.contains("Invalid or expired API key"));
    }
    sqlx::query("UPDATE users SET active=false WHERE id=$1")
        .bind(identify("empty"))
        .execute(&*s.db)
        .await
        .unwrap();
    assert_eq!(
        s.export("inactive", &s.cookie).await.status(),
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn export_transactions_keeps_only_the_selected_tags_and_excludes_tax_advantaged_accounts() {
    let s = ReportSession::signed_in().await;
    for (name, subtype, amount, tagged) in [
        ("=SUM(A1)", "brokerage", 42, true),
        ("@income", "brokerage", -500, true),
        ("Meals, \"travel\"", "brokerage", 20, false),
        ("Retirement", "401k", -200, true),
        ("Nothing", "brokerage", 0, true),
    ] {
        sqlx::query(
            "WITH investment AS (
                INSERT INTO investments(subtype,created_at,updated_at)
                VALUES ($1,now(),now()) RETURNING id
             ), account AS (
                INSERT INTO accounts(family_id,name,accountable_type,accountable_id,currency,balance,
                                     cash_balance,status,created_at,updated_at)
                SELECT $2,$3,'Investment',id,'USD',0,0,'active',now(),now() FROM investment RETURNING id
             ), category AS (
                INSERT INTO categories(family_id,name,created_at,updated_at)
                VALUES ($2,$3,now(),now()) RETURNING id
             ), tx AS (
                INSERT INTO transactions(category_id,kind,created_at,updated_at)
                SELECT id,'standard',now(),now() FROM category RETURNING id
             ), tag AS (
                INSERT INTO taggings(tag_id,taggable_type,taggable_id,created_at,updated_at)
                SELECT $4,'Transaction',id,now(),now() FROM tx WHERE $5
             )
             INSERT INTO entries(account_id,name,entryable_type,entryable_id,amount,date,currency,created_at,updated_at)
             SELECT account.id,$3,'Transaction',tx.id,$6,'2021-03-15','USD',now(),now() FROM account,tx")
            .bind(subtype).bind(identify("dylan_family")).bind(name)
            .bind(identify("one")).bind(tagged).bind(amount).execute(&*s.db).await.unwrap();
    }
    let path = "/reports/export_transactions.csv?period_type=custom&start_date=2021-03-01&end_date=2021-03-31";
    let all = body(s.get(path).await).await;
    assert!(all.contains("\"Meals, \"\"travel\"\"\""), "{all}");
    let tagged = body(
        s.get(&format!("{path}&filter_tag_ids[]={}", identify("one")))
            .await,
    )
    .await;
    assert!(!tagged.contains("Meals"), "{tagged}");
    for csv in [&all, &tagged] {
        assert!(csv.contains("\"'=SUM(A1)\""), "{csv}");
        assert!(csv.contains("\"'@income\""), "{csv}");
        assert!(
            !csv.contains("Retirement") && !csv.contains("Nothing"),
            "{csv}"
        );
    }
}

const DISPOSAL_PERIOD: &str =
    "/reports?period_type=custom&start_date=2021-03-01&end_date=2021-03-31";

impl ReportSession {
    async fn sale(&self, price_currency: &str) {
        sqlx::query("WITH brokerage AS (
            INSERT INTO investments(subtype,created_at,updated_at)
            VALUES ('brokerage',now(),now()) RETURNING id
        ), account AS (
            INSERT INTO accounts(family_id,name,accountable_type,accountable_id,currency,balance,
                                 cash_balance,status,created_at,updated_at)
            SELECT $1,'Foreign brokerage','Investment',id,'JPY',750000,0,'active',now(),now()
            FROM brokerage RETURNING id
        ), security AS (
            INSERT INTO securities(ticker,name,created_at,updated_at)
            VALUES ('FOREIGN21','Foreign stock',now(),now()) RETURNING id
        ), position AS (
            INSERT INTO holdings(account_id,security_id,date,currency,qty,price,amount,cost_basis,created_at,updated_at)
            SELECT account.id,security.id,'2021-03-15','JPY',5,150000,750000,100000,now(),now()
            FROM account,security
        ), sale AS (
            INSERT INTO trades(security_id,qty,price,currency,created_at,updated_at)
            SELECT id,-2,150000,$2,now(),now() FROM security RETURNING id
        )
        INSERT INTO entries(account_id,name,entryable_type,entryable_id,amount,date,currency,created_at,updated_at)
        SELECT account.id,'Foreign sale','Trade',sale.id,-300000,'2021-03-15',$2,now(),now() FROM account,sale")
        .bind(identify("dylan_family")).bind(price_currency).execute(&*self.db).await.unwrap();
        sqlx::query(
            "DELETE FROM exchange_rates WHERE from_currency='JPY' AND to_currency='USD'
                       OR from_currency='EUR' AND to_currency='JPY'",
        )
        .execute(&*self.db)
        .await
        .unwrap();
    }

    async fn disposal_page(&self) -> Html {
        let response = self.get(DISPOSAL_PERIOD).await;
        assert_eq!(response.status(), StatusCode::OK);
        Html::parse_document(&body(response).await)
    }
}

fn gain_text(page: &Html, selector: &str) -> String {
    page.select(&Selector::parse(selector).unwrap())
        .map(|node| node.text().collect::<String>())
        .find(|line| line.contains("FOREIGN21"))
        .expect("foreign holding or sale")
}

const SALE_LINE: &str = "[data-testid='realized-gain-line']";
const HOLDING_LINE: &str =
    "[data-section-key='investment_performance'] div.pl-2:not([data-testid])";

#[tokio::test]
async fn unconverted_gains_show_missing_rates_then_convert_per_holding_and_sale() {
    let s = ReportSession::signed_in().await;
    s.sale("JPY").await;
    let page = s.disposal_page().await;
    for selector in [SALE_LINE, HOLDING_LINE] {
        let line = gain_text(&page, selector);
        assert!(line.contains('-') && !line.contains('$'), "{line}");
    }
    let notice = Selector::parse("[data-testid='unconverted-gains-note']").unwrap();
    assert!(page.select(&notice).any(|n| {
        n.text()
            .collect::<String>()
            .contains("no exchange rate to USD")
    }));
    let warning = Selector::parse("[data-testid='missing-exchange-rates']").unwrap();
    assert!(
        page.select(&warning)
            .any(|n| n.text().collect::<String>().contains("JPY"))
    );
    sqlx::query(
        "INSERT INTO exchange_rates(from_currency,to_currency,date,rate,created_at,updated_at)
         VALUES ('JPY','USD','2021-03-15',0.0067,now(),now())",
    )
    .execute(&*s.db)
    .await
    .unwrap();
    let page = s.disposal_page().await;
    assert!(gain_text(&page, HOLDING_LINE).contains("$1,675.00"));
    assert!(gain_text(&page, SALE_LINE).contains("$670.00"));
}

#[tokio::test]
async fn sale_proceeds_require_the_exact_rate_into_the_positions_currency() {
    let s = ReportSession::signed_in().await;
    s.sale("EUR").await;
    sqlx::query(
        "INSERT INTO exchange_rates(from_currency,to_currency,date,rate,created_at,updated_at)
        VALUES ('JPY','USD','2021-03-15',0.0067,now(),now()),
               ('EUR','JPY','2021-03-14',1,now(),now())",
    )
    .execute(&*s.db)
    .await
    .unwrap();
    let page = s.disposal_page().await;
    assert!(!gain_text(&page, SALE_LINE).contains('$'));
    assert!(
        page.select(&Selector::parse("[data-testid='unconverted-gains-note']").unwrap())
            .any(|n| n
                .text()
                .collect::<String>()
                .contains("1 gain is not included"))
    );
    sqlx::query(
        "INSERT INTO exchange_rates(from_currency,to_currency,date,rate,created_at,updated_at)
        VALUES ('EUR','JPY','2021-03-15',0.8,now(),now())",
    )
    .execute(&*s.db)
    .await
    .unwrap();
    let page = s.disposal_page().await;
    assert!(gain_text(&page, SALE_LINE).contains("$268.00"));
}
