//! Sure's `accounts_controller_test` for the account page shell: its turbo frame and stream, the
//! reconciliation indicator, the breadcrumbs, the scheduled balance tooltip, and the tabs.

mod common;

use axum::http::StatusCode;
use common::{SignedIn, body};
use kernel::hooks::{AccountTab, Hooks};
use kernel::models::AccountableType;
use kernel::test_support::identify;
use rust_decimal::Decimal;
use uuid::Uuid;

fn depository() -> Uuid {
    identify("depository")
}

fn account_path(id: Uuid) -> String {
    format!("/accounts/{id}")
}

/// The breadcrumb trail of a page: from its `data-breadcrumbs` element to the end of that element.
fn breadcrumbs(html: &str) -> &str {
    let start = html.find("data-breadcrumbs").expect("a breadcrumb trail");
    let rest = &html[start..];
    &rest[..rest
        .find("</div>")
        .map_or(rest.len(), |end| end + "</div>".len())]
}

/// Adds a transaction of `amount` on the account, `days` after today (negative for the past).
async fn add_transaction(app: &SignedIn, account: Uuid, name: &str, amount: i64, days: i32) {
    let transaction_id = Uuid::new_v4();
    sqlx::query("INSERT INTO transactions (id, created_at, updated_at) VALUES ($1, now(), now())")
        .bind(transaction_id)
        .execute(&*app.db)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO entries (id, account_id, amount, currency, date, name, entryable_type, \
             entryable_id, created_at, updated_at) \
         VALUES ($1, $2, $3, 'USD', CURRENT_DATE + $4::int, $5, 'Transaction', $6, now(), now())",
    )
    .bind(Uuid::new_v4())
    .bind(account)
    .bind(Decimal::from(amount))
    .bind(days)
    .bind(name)
    .bind(transaction_id)
    .execute(&*app.db)
    .await
    .unwrap();
}

async fn enable_manual_reconciliation(app: &SignedIn) {
    sqlx::query("UPDATE families SET manual_reconciliation = true WHERE id = $1")
        .bind(identify("dylan_family"))
        .execute(&*app.db)
        .await
        .unwrap();
}

#[tokio::test]
async fn should_get_show() {
    let app = SignedIn::new().await;

    let response = app.get(&account_path(depository())).await;

    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn show_has_no_account_status_for_a_healthy_account() {
    let app = SignedIn::new().await;

    let html = body(app.get(&account_path(depository())).await).await;

    assert!(
        !html.contains("data-testid=\"account-health-status\""),
        "{html}"
    );
}

#[tokio::test]
async fn account_reconciliation_indicator_renders_only_on_the_account_page() {
    let app = SignedIn::new().await;
    let needs_attention = ui::i18n::t("accounts.reconciliation_indicator.needs_attention");
    add_transaction(&app, depository(), "Unreconciled", 10, 0).await;

    let html = body(app.get(&account_path(depository())).await).await;
    assert!(!html.contains(&needs_attention), "{html}");

    enable_manual_reconciliation(&app).await;

    let html = body(app.get(&account_path(depository())).await).await;
    assert_eq!(html.matches(&needs_attention).count(), 1, "{html}");

    let html = body(app.get("/accounts").await).await;
    assert!(!html.contains(&needs_attention), "{html}");
}

#[tokio::test]
async fn show_links_the_accounts_crumb_back_to_the_accounts_list() {
    let app = SignedIn::new().await;

    let html = body(app.get(&account_path(depository())).await).await;

    let crumbs = breadcrumbs(&html);
    assert!(crumbs.contains("href=\"/accounts\""), "{crumbs}");
    assert!(crumbs.contains(">Accounts</a>"), "{crumbs}");
    assert!(
        crumbs.ends_with("Checking Account</span></div>"),
        "{crumbs}"
    );
}

#[tokio::test]
async fn the_accounts_list_itself_stays_the_unlinked_current_crumb() {
    let app = SignedIn::new().await;

    let html = body(app.get("/accounts").await).await;

    let crumbs = breadcrumbs(&html);
    assert!(!crumbs.contains("href=\"/accounts\""), "{crumbs}");
    assert!(crumbs.ends_with(">Accounts</span></div>"), "{crumbs}");
}

#[tokio::test]
async fn show_renders_the_scheduled_balance_tooltip_when_a_scheduled_transaction_exists() {
    let app = SignedIn::new().await;
    add_transaction(&app, depository(), "Scheduled", 200, 3).await;

    let html = body(app.get(&account_path(depository())).await).await;

    assert!(html.contains("data-controller=\"DS--tooltip\""), "{html}");
    assert!(
        html.contains("Your balance once all scheduled transactions have posted"),
        "{html}"
    );
}

#[tokio::test]
async fn show_has_no_scheduled_balance_tooltip_without_scheduled_entries() {
    let app = SignedIn::new().await;

    let html = body(app.get(&account_path(depository())).await).await;

    assert!(
        !html.contains("Your balance once all scheduled transactions have posted"),
        "{html}"
    );
}

#[tokio::test]
async fn the_page_is_one_turbo_frame_named_for_the_account_and_subscribes_to_its_stream() {
    let app = SignedIn::new().await;

    let html = body(app.get(&account_path(depository())).await).await;

    assert!(
        html.contains(&format!(
            "<turbo-frame id=\"container_account_{}\">",
            depository()
        )),
        "{html}"
    );
    assert!(
        html.contains("<turbo-stream-source src=\"/streams/"),
        "{html}"
    );
}

#[tokio::test]
async fn the_chart_frame_mounts_the_balance_series() {
    let app = SignedIn::new().await;

    let html = body(app.get(&account_path(depository())).await).await;

    assert!(
        html.contains(&format!("id=\"chart_account_{}\"", depository())),
        "{html}"
    );
    assert!(html.contains(">Balance</p>"), "{html}");
    // The depository fixture has balances, so its series mounts the time-series chart.
    assert!(html.contains("id=\"lineChart\""), "{html}");
    assert!(!html.contains("No data available"), "{html}");
}

#[tokio::test]
async fn a_single_tab_renders_without_a_tab_bar() {
    let app = SignedIn::with_hooks(|hooks: &mut Hooks| {
        hooks.add_account_tab(
            &[AccountableType::Depository],
            AccountTab::new("only", "accounts.show.tabs.activity", 1, |_s, _c| async {
                Ok("<p>only body</p>".to_string())
            }),
        );
    })
    .await;

    let html = body(app.get(&account_path(depository())).await).await;

    assert!(html.contains("only body"), "{html}");
    assert!(!html.contains("role=\"tablist\""), "{html}");
    assert!(html.contains("data-testid=\"account-details\""), "{html}");
}

#[tokio::test]
async fn several_tabs_render_as_the_design_system_tabs_with_the_tab_param() {
    let app = SignedIn::with_hooks(|hooks: &mut Hooks| {
        hooks.add_account_tab(
            &[AccountableType::Depository],
            AccountTab::new("ledger", "accounts.show.tabs.activity", 1, |_s, _c| async {
                Ok("<p>ledger body</p>".to_string())
            }),
        );
        hooks.add_account_tab(
            &[AccountableType::Depository],
            AccountTab::new("other", "accounts.show.tabs.activity", 2, |_s, _c| async {
                Ok("<p>other body</p>".to_string())
            }),
        );
    })
    .await;

    let html = body(app.get(&account_path(depository())).await).await;

    assert!(html.contains("data-controller=\"DS--tabs\""), "{html}");
    assert!(
        html.contains("data-DS--tabs-url-param-key-value=\"tab\""),
        "{html}"
    );
    assert!(
        html.contains("ledger body") && html.contains("other body"),
        "{html}"
    );
}
