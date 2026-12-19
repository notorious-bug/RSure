//! Ported from Sure's `test/controllers/pages_controller_test.rb`: customize mode, the controls that
//! keep each other's view state, and the top-holdings table of the investment summary. Names follow
//! the Ruby tests.

mod dashboard_support;
mod settings_support;

use chrono::Months;
use dashboard_support::*;
use kernel::test_support::identify;
use scraper::{ElementRef, Html, Selector};
use uuid::Uuid;

fn select<'a>(document: &'a Html, css: &str) -> Vec<ElementRef<'a>> {
    document
        .select(&Selector::parse(css).unwrap_or_else(|_| panic!("selector {css}")))
        .collect()
}

fn text(element: ElementRef<'_>) -> String {
    element.text().collect::<String>().trim().to_owned()
}

/// The query string of the first link matching `css`, as name and value pairs.
fn link_params(document: &Html, css: &str) -> Vec<(String, String)> {
    let link = select(document, css)
        .into_iter()
        .next()
        .unwrap_or_else(|| panic!("no link matches {css}"));
    let href = link.value().attr("href").expect("href");
    let query = href.split_once('?').map_or("", |(_, query)| query);
    query
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .map(|(key, value)| {
            let decode = |text: &str| text.replace("%5B", "[").replace("%5D", "]");
            (decode(key), decode(value))
        })
        .collect()
}

fn param<'a>(params: &'a [(String, String)], name: &str) -> Option<&'a str> {
    params
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
}

fn relative_month(months: u32) -> String {
    this_month()
        .checked_sub_months(Months::new(months))
        .unwrap()
        .to_string()
}

#[tokio::test]
async fn the_customize_button_is_an_icon_named_for_screen_readers() {
    let session = DashboardSession::signed_in().await;
    let document = Html::parse_document(&session.page("/").await);

    let links = select(&document, "a[href='/?customize=true']");

    assert_eq!(2, links.len());
    for link in links {
        assert_eq!(Some("Customize"), link.value().attr("aria-label"));
        assert_eq!("", text(link));
    }
}

#[tokio::test]
async fn customize_mode_offers_hiding_shown_sections_and_re_adding_hidden_ones() {
    let session = DashboardSession::signed_in().await;
    hide_sections(&session, &["net_worth_chart"]).await;

    let document = Html::parse_document(&session.page("/?customize=true").await);

    assert_eq!(
        1,
        select(
            &document,
            "section[data-section-key='balance_sheet'] form[action='/dashboard/sections/balance_sheet/hidden'] input[name='hidden'][value='true']"
        )
        .len()
    );
    assert_eq!(
        1,
        select(
            &document,
            "form[action='/dashboard/sections/net_worth_chart/hidden'] input[name='hidden'][value='false']"
        )
        .len()
    );
    assert!(
        select(&document, "button")
            .into_iter()
            .any(|button| text(button).contains("Net Worth")),
        "the hidden widget has a button named for it"
    );
}

#[tokio::test]
async fn customize_mode_carries_the_dashboards_view_params_through_its_links_and_buttons() {
    let session = DashboardSession::signed_in().await;
    let document = Html::parse_document(
        &session
            .page("/?customize=true&start_date=2026-08-01&end_date=2026-08-31&spending_month=2026-06-01")
            .await,
    );

    let done = select(
        &document,
        "a[href='/?start_date=2026-08-01&end_date=2026-08-31&spending_month=2026-06-01']",
    );
    assert!(done.iter().any(|link| text(*link) == "Done"));
    assert_eq!(
        1,
        select(
            &document,
            "form[action='/dashboard/sections/balance_sheet/hidden'] input[name='spending_month'][value='2026-06-01']"
        )
        .len()
    );
}

#[tokio::test]
async fn customize_mode_focuses_the_widget_that_was_just_added_back_or_its_re_add_button_once_hidden()
 {
    let session = DashboardSession::signed_in().await;
    hide_sections(&session, &["net_worth_chart"]).await;

    let document = Html::parse_document(
        &session
            .page("/?customize=true&hidden_section=net_worth_chart")
            .await,
    );
    assert_eq!(
        1,
        select(
            &document,
            "form[action='/dashboard/sections/net_worth_chart/hidden'] button[autofocus]"
        )
        .len()
    );

    let document = Html::parse_document(
        &session
            .page("/?customize=true&shown_section=balance_sheet")
            .await,
    );
    assert_eq!(
        1,
        select(
            &document,
            "section[data-section-key='balance_sheet'][autofocus]"
        )
        .len()
    );
}

#[tokio::test]
async fn each_dashboard_control_keeps_the_other_widgets_months_and_filters() {
    let session = DashboardSession::signed_in().await;
    let account = identify("depository");
    // Relative months, so each stays inside the widgets' 12-month menus.
    let money_flow_month = relative_month(1);
    let spending_month = relative_month(2);
    let other_month = relative_month(3);
    let page = format!(
        "/?start_date=2026-08-01&end_date=2026-08-31&money_flow_month={money_flow_month}&money_flow_account_ids%5B%5D={account}&spending_month={spending_month}"
    );

    let document = Html::parse_document(&session.page(&page).await);

    // Applying money flow's account filter keeps the spending trend's month (and the custom
    // period); its own accounts come from the checkboxes.
    let hidden = |scope: &str, name: &str| {
        select(
            &document,
            &format!("{scope} form input[type='hidden'][name='{name}']"),
        )
        .into_iter()
        .map(|input| input.value().attr("value").unwrap_or_default().to_owned())
        .collect::<Vec<_>>()
    };
    assert_eq!(
        vec![spending_month.clone()],
        hidden("#money-flow-section", "spending_month")
    );
    assert_eq!(
        vec!["2026-08-01".to_owned()],
        hidden("#money-flow-section", "start_date")
    );
    assert!(hidden("#money-flow-section", "money_flow_account_ids[]").is_empty());

    // The form carries the widget's own month as a date, once.
    assert_eq!(
        vec![money_flow_month.clone()],
        hidden("#money-flow-section", "money_flow_month")
    );

    // Month links keep the other widget's state too.
    let money_flow_link = link_params(
        &document,
        &format!("#money-flow-section a[href*='money_flow_month={other_month}']"),
    );
    assert_eq!(
        Some(spending_month.as_str()),
        param(&money_flow_link, "spending_month")
    );
    let spending_link = link_params(
        &document,
        &format!("#spending-trend-section a[href*='spending_month={other_month}']"),
    );
    assert_eq!(
        Some(money_flow_month.as_str()),
        param(&spending_link, "money_flow_month")
    );
    assert!(
        spending_link
            .iter()
            .any(|(key, value)| key.starts_with("money_flow_account_ids")
                && *value == account.to_string())
    );

    // Picking a preset period keeps every widget's state but drops the custom range.
    let period_link = link_params(&document, "a[href*='period=last_90_days']");
    assert_eq!(
        Some(spending_month.as_str()),
        param(&period_link, "spending_month")
    );
    assert!(
        period_link
            .iter()
            .any(|(key, value)| key.starts_with("money_flow_account_ids")
                && *value == account.to_string())
    );
    assert_eq!(None, param(&period_link, "start_date"));
    assert_eq!(None, param(&period_link, "end_date"));
}

#[tokio::test]
async fn dashboard_widget_controls_advance_the_address_bar_so_their_state_survives_a_refresh() {
    let session = DashboardSession::signed_in().await;
    let document = Html::parse_document(&session.page("/").await);

    for css in [
        "#money-flow-section form[data-turbo-frame='dashboard_sections'][data-turbo-action='advance']",
        "#spending-trend-section a[href*='spending_month='][data-turbo-action='advance']",
        "#money-flow-section a[href*='money_flow_month='][data-turbo-action='advance']",
    ] {
        assert!(!select(&document, css).is_empty(), "{css}");
    }
}

async fn insert_holding_without_cost_basis(session: &DashboardSession) {
    let security: Uuid = sqlx::query_scalar(
        "INSERT INTO securities (ticker, name, kind, offline, created_at, updated_at) \
         VALUES ('NOCB', 'No cost basis', 'standard', false, now(), now()) RETURNING id",
    )
    .fetch_one(&*session.db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO holdings (account_id, security_id, date, qty, price, amount, currency, \
           created_at, updated_at) \
         VALUES ($1, $2, CURRENT_DATE, 1, 100, 100, 'USD', now(), now())",
    )
    .bind(identify("investment"))
    .bind(security)
    .execute(&*session.db)
    .await
    .unwrap();
}

#[tokio::test]
async fn the_phone_only_weight_and_return_lines_are_labelled_with_a_dash_when_there_is_no_return() {
    let session = DashboardSession::signed_in().await;
    insert_holding_without_cost_basis(&session).await;

    let document = Html::parse_document(&session.page("/").await);

    let rows = select(
        &document,
        "#investment-summary [aria-label='Top holdings'] tbody tr",
    );
    assert!(!rows.is_empty());
    let selector = |css: &str| Selector::parse(css).unwrap();
    for row in &rows {
        let labelled = |css: &str, label: &str| {
            row.select(&selector(css))
                .filter(|node| text(*node) == label)
                .count()
        };
        assert_eq!(
            1,
            row.select(&selector("th span.sr-only")).count(),
            "{}",
            row.html()
        );
        assert_eq!(
            1,
            row.select(&selector("td p span.sr-only")).count(),
            "{}",
            row.html()
        );
        assert_eq!(1, labelled("th span.sr-only", "Weight"));
        assert_eq!(1, labelled("td p span.sr-only", "Return"));
    }
    let no_trend = rows
        .iter()
        .find(|row| text(**row).contains("NOCB"))
        .expect("the holding without a cost basis is among the top holdings");
    let dash: String = no_trend
        .select(&selector("td p span:not(.sr-only)"))
        .map(text)
        .collect();
    assert_eq!("-", dash);
}

async fn net_cash_account_ids(session: &DashboardSession) -> serde_json::Value {
    let preferences: serde_json::Value =
        sqlx::query_scalar("SELECT preferences FROM users WHERE id = $1")
            .bind(identify("family_admin"))
            .fetch_one(&*session.db)
            .await
            .unwrap();
    preferences["net_cash_account_ids"].clone()
}

#[tokio::test]
async fn balance_sheet_net_cash_saves_the_accounts_the_user_picks_including_none() {
    let session = DashboardSession::signed_in().await;
    let depository = identify("depository");
    let credit_card = identify("credit_card");
    let connected = identify("connected");
    let field = "preferences%5Bnet_cash_account_ids%5D%5B%5D";

    patch_form(
        &session,
        "/dashboard/preferences",
        &format!("{field}=&{field}={depository}&{field}={credit_card}"),
    )
    .await;
    assert_eq!(
        serde_json::json!([depository.to_string(), credit_card.to_string()]),
        net_cash_account_ids(&session).await
    );

    let document = Html::parse_document(&session.page("/").await);
    assert_eq!(
        1,
        select(
            &document,
            &format!("#net-cash input[type='checkbox'][checked][value='{depository}']")
        )
        .len()
    );
    assert_eq!(
        0,
        select(
            &document,
            &format!("#net-cash input[type='checkbox'][checked][value='{connected}']")
        )
        .len()
    );

    patch_form(&session, "/dashboard/preferences", &format!("{field}=")).await;
    assert_eq!(serde_json::json!([]), net_cash_account_ids(&session).await);
}

#[tokio::test]
async fn net_cash_counts_checking_cash_and_credit_cards_until_the_user_picks() {
    let session = DashboardSession::signed_in().await;

    let document = Html::parse_document(&session.page("/").await);

    let line = select(&document, "#net-cash");
    assert_eq!(1, line.len());
    let checked = select(&document, "#net-cash input[type='checkbox'][checked]");
    assert!(!checked.is_empty(), "the default selection is not empty");
    for input in checked {
        let id = input.value().attr("value").unwrap();
        let (kind, subtype): (String, Option<String>) = sqlx::query_as(
            "SELECT a.accountable_type, d.subtype FROM accounts a \
             LEFT JOIN depositories d ON a.accountable_type = 'Depository' AND d.id = a.accountable_id \
             WHERE a.id = $1::uuid",
        )
        .bind(id)
        .fetch_one(&*session.db)
        .await
        .unwrap();
        assert!(
            kind == "CreditCard" || matches!(subtype.as_deref(), Some("checking" | "cash") | None),
            "{kind} {subtype:?} is not part of the default net cash"
        );
    }
}
