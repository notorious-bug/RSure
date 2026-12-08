//! Sure's `accounts_controller_test` sidebar sparkline cases: each sidebar sparkline URL carries
//! the version its endpoint answers with, so the browser may reuse it for a day, and the version
//! moves with the balances and with the day.

mod common;

use axum::http::{StatusCode, header};
use chrono::{DateTime, Duration, NaiveDate, Utc};
use common::SignedIn;
use feat_accounts::render_sidebar_at;
use kernel::hooks::LayoutContext;
use kernel::test_support::identify;
use rust_decimal::Decimal;

/// The sidebar of the fixture family as it reads at `now`.
async fn sidebar_at(app: &SignedIn, now: DateTime<Utc>) -> String {
    let context = LayoutContext {
        family_id: common::family_id(),
        user_id: identify("family_admin"),
        mobile: false,
    };
    render_sidebar_at(app.state.clone(), context, now)
        .await
        .expect("the sidebar renders")
}

/// The `src` of the turbo frame `frame_id` in `html`, which names a sparkline URL.
fn frame_src(html: &str, frame_id: &str) -> String {
    let marker = format!(r#"<turbo-frame id="{frame_id}" src=""#);
    let start = html
        .find(&marker)
        .unwrap_or_else(|| panic!("no sparkline frame {frame_id} in the sidebar"))
        + marker.len();
    let length = html[start..].find('"').expect("the src is quoted");
    html[start..start + length].to_string()
}

/// The sidebar's sparkline URLs for the depository account and its group.
fn depository_srcs(html: &str) -> (String, String) {
    let account = identify("depository");
    (
        frame_src(html, &format!("sparkline_account_{account}")),
        frame_src(html, "depository_sparkline"),
    )
}

#[tokio::test]
async fn sidebar_sparkline_urls_carry_a_version_the_browser_may_reuse() {
    let app = SignedIn::new().await;
    let html = sidebar_at(&app, Utc::now()).await;

    let (account_src, group_src) = depository_srcs(&html);
    for src in [account_src, group_src] {
        let (_, version) = src.rsplit_once("?v=").expect("the URL carries a version");
        assert_eq!(version.len(), 16, "{src}");
        assert!(version.chars().all(|c| c.is_ascii_hexdigit()), "{src}");

        let response = app.get(&src).await;

        assert_eq!(response.status(), StatusCode::OK, "{src}");
        assert!(
            response.headers()[header::CACHE_CONTROL]
                .to_str()
                .unwrap()
                .contains("max-age=86400"),
            "{src}"
        );
    }
}

#[tokio::test]
async fn a_sidebar_sparkline_url_changes_when_the_balances_do() {
    let app = SignedIn::new().await;
    let now = Utc::now();
    let (before, _) = depository_srcs(&sidebar_at(&app, now).await);

    // A balance written a minute later, dated 40 days back.
    let date: NaiveDate = now.date_naive() - Duration::days(40);
    sqlx::query(
        "INSERT INTO balances (account_id, date, currency, balance, cash_balance, \
           start_cash_balance, start_non_cash_balance, cash_inflows, cash_outflows, \
           non_cash_inflows, non_cash_outflows, cash_adjustments, non_cash_adjustments, \
           net_market_flows, flows_factor, created_at, updated_at) \
         VALUES ($1, $2, 'USD', $3, $3, 0, 0, $3, 0, 0, 0, 0, 0, 0, 1, now(), now() + interval '1 minute')",
    )
    .bind(identify("depository"))
    .bind(date)
    .bind(Decimal::ONE)
    .execute(&*app.db)
    .await
    .unwrap();

    let (after, _) = depository_srcs(&sidebar_at(&app, now + Duration::minutes(1)).await);
    assert_ne!(before, after);
}

#[tokio::test]
async fn sidebar_sparkline_urls_change_the_next_day() {
    let app = SignedIn::new().await;
    let now = Utc::now();
    let before = depository_srcs(&sidebar_at(&app, now).await);

    let tomorrow = depository_srcs(&sidebar_at(&app, now + Duration::days(1)).await);

    assert_ne!(before.0, tomorrow.0);
    assert_ne!(before.1, tomorrow.1);
}
