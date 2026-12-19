//! Ported from Sure's `test/controllers/pages_controller_test.rb`: the money flow widget's month and
//! account scoping, its drill-down links, and the cash flow rings' controls. Names follow the Ruby
//! tests.

mod dashboard_support;
mod settings_support;

use dashboard_support::*;
use scraper::Html;

fn money_flow_bars(html: &str) -> serde_json::Value {
    chart_data(html, "data-bar-chart-data-value")
}

/// The hrefs of the money flow's income and expense links.
fn drilldown_hrefs(html: &str) -> (String, String) {
    let document = Html::parse_document(html);
    let href = |kind: &str| {
        select(
            &document,
            &format!("a[href*='q%5Btypes%5D%5B%5D={kind}'][href*='q%5Bstatus%5D%5B%5D=confirmed']"),
        )
        .first()
        .and_then(|link| link.value().attr("href"))
        .unwrap_or_else(|| panic!("no {kind} link"))
        .to_owned()
    };
    (href("income"), href("expense"))
}

#[tokio::test]
async fn dashboard_renders_money_flow_widget() {
    let session = DashboardSession::signed_in().await;

    let html = session.page("/").await;

    let document = Html::parse_document(&html);
    assert!(!select(&document, "[data-controller='bar-chart']").is_empty());
}

#[tokio::test]
async fn dashboard_money_flow_widget_ignores_account_ids_not_accessible_to_the_current_user() {
    let session = DashboardSession::signed_in().await;
    let other = session.other_familys_account().await;
    session
        .transaction_in(other, months_back(0), 999, None)
        .await;
    let default_bars = money_flow_bars(&session.page("/").await);

    let html = session
        .page(&format!("/?money_flow_account_ids[]={other}"))
        .await;

    // An id outside the user's accessible accounts is dropped, so the widget falls back to its
    // unfiltered state rather than scoping to a foreign account or erroring.
    assert_eq!(default_bars, money_flow_bars(&html));
}

#[tokio::test]
async fn dashboard_money_flow_widget_excludes_accounts_ineligible_for_cashflow_totals_from_its_account_filter()
 {
    let session = DashboardSession::signed_in().await;
    let excluded = session.excluded_checking("Excluded From Reports").await;

    let html = session.page("/").await;

    let document = Html::parse_document(&html);
    assert!(
        select(
            &document,
            &format!("input[type='checkbox'][value='{excluded}']")
        )
        .is_empty()
    );
}

#[tokio::test]
async fn dashboard_money_flow_widget_ignores_account_ids_excluded_from_cashflow_totals() {
    let session = DashboardSession::signed_in().await;
    let excluded = session.excluded_checking("Excluded From Reports").await;
    session
        .transaction_in(excluded, months_back(0), 999, None)
        .await;
    let default_bars = money_flow_bars(&session.page("/").await);

    let html = session
        .page(&format!("/?money_flow_account_ids[]={excluded}"))
        .await;

    // Selecting only an account that is excluded from reports must fall back to the unfiltered
    // state instead of silently computing to zero.
    assert_eq!(default_bars, money_flow_bars(&html));
}

#[tokio::test]
async fn dashboard_clamps_a_future_money_flow_month_instead_of_erroring() {
    let session = DashboardSession::signed_in().await;
    let future = this_month() + chrono::Months::new(1);

    let html = session.page(&format!("/?money_flow_month={future}")).await;

    let bars = money_flow_bars(&html);
    assert_eq!(
        this_month().to_string(),
        bars.as_array().unwrap().last().unwrap()["date"]
    );
}

#[tokio::test]
async fn dashboard_money_flow_income_expense_links_exclude_pending_transactions() {
    let session = DashboardSession::signed_in().await;

    let (income, expense) = drilldown_hrefs(&session.page("/").await);

    assert!(income.contains("q%5Bstatus%5D%5B%5D=confirmed"));
    assert!(expense.contains("q%5Bstatus%5D%5B%5D=confirmed"));
}

#[tokio::test]
async fn dashboard_money_flow_income_expense_links_stay_scoped_to_eligible_accounts_by_default() {
    let session = DashboardSession::signed_in().await;
    let excluded = session.excluded_checking("Excluded From Reports").await;

    let (income, expense) = drilldown_hrefs(&session.page("/").await);

    // The default state must still pin the links to the eligible accounts backing the totals, not
    // the broader accessible set the transactions page defaults to.
    for href in [income, expense] {
        assert!(href.contains("q%5Baccount_ids%5D%5B%5D="), "{href}");
        assert!(!href.contains(&excluded.to_string()), "{href}");
    }
}

#[tokio::test]
async fn dashboard_money_flow_income_expense_links_omit_account_ids_when_the_default_selection_matches_all_accessible_accounts()
 {
    let session = DashboardSession::signed_in().await;

    let (income, expense) = drilldown_hrefs(&session.page("/").await);

    // With nothing to scope down from the transactions page's own default, the link skips
    // enumerating every account id so the URL stays short.
    assert!(!income.contains("q%5Baccount_ids%5D"), "{income}");
    assert!(!expense.contains("q%5Baccount_ids%5D"), "{expense}");
}

#[tokio::test]
async fn dashboard_money_flow_income_expense_links_keep_account_ids_when_a_subset_of_accounts_is_explicitly_selected()
 {
    let session = DashboardSession::signed_in().await;
    let account = session.checking("Money Flow Subset Checking").await;

    let (income, expense) = drilldown_hrefs(
        &session
            .page(&format!("/?money_flow_account_ids[]={account}"))
            .await,
    );

    // A deliberate, narrower selection never matches the full accessible set, so the links keep
    // scoping to it instead of falling back to "all accounts".
    for href in [income, expense] {
        assert!(
            href.contains(&format!("q%5Baccount_ids%5D%5B%5D={account}")),
            "{href}"
        );
        assert_eq!(1, href.matches("q%5Baccount_ids%5D%5B%5D=").count());
    }
}

#[tokio::test]
async fn the_cash_flow_rings_controls_keep_the_other_widgets_months_and_filters_and_vice_versa() {
    let session = DashboardSession::signed_in().await;
    let account = session.checking("Cashflow Controls Checking").await;
    let category = session.category("Cashflow Controls Food", None).await;
    session
        .transaction_in(account, months_back(1), 10, Some(category))
        .await;
    session
        .transaction_in(account, months_back(1), 10, None)
        .await;
    let money_flow_month = months_back(1);
    let cashflow_month = months_back(2);
    let other_month = months_back(3);

    let html = session
        .page(&format!(
            "/?money_flow_month={money_flow_month}&money_flow_account_ids[]={account}&spending_category_ids[]={category}&cashflow_month={cashflow_month}&cashflow_account_ids[]={account}"
        ))
        .await;

    let document = Html::parse_document(&html);
    let hidden = |section: &str, name: &str, value: &str| {
        select(
            &document,
            &format!("#{section} form input[type='hidden'][name='{name}'][value='{value}']"),
        )
        .len()
    };
    let hidden_any = |section: &str, name: &str| {
        select(
            &document,
            &format!("#{section} form input[type='hidden'][name='{name}']"),
        )
        .len()
    };
    assert_eq!(
        1,
        hidden(
            "cashflow-donut-section",
            "money_flow_month",
            &money_flow_month.to_string()
        )
    );
    assert_eq!(
        1,
        hidden(
            "cashflow-donut-section",
            "money_flow_account_ids[]",
            &account.to_string()
        )
    );
    assert_eq!(
        0,
        hidden_any("cashflow-donut-section", "cashflow_account_ids[]")
    );
    assert_eq!(
        1,
        hidden(
            "money-flow-section",
            "cashflow_month",
            &cashflow_month.to_string()
        )
    );
    assert_eq!(
        1,
        hidden(
            "money-flow-section",
            "cashflow_account_ids[]",
            &account.to_string()
        )
    );
    let link = link_params(
        &document,
        &format!("#cashflow-donut-section a[href*='cashflow_month={other_month}']"),
    );
    assert_eq!(
        Some(money_flow_month.to_string().as_str()),
        param(&link, "money_flow_month")
    );
    assert_eq!(
        vec![account.to_string()],
        param_all(&link, "cashflow_account_ids[]")
    );
}

fn rings(html: &str) -> (Vec<serde_json::Value>, Vec<serde_json::Value>) {
    let rings = chart_data(html, "data-donut-chart-rings-value");
    let ring = |index: usize| rings[index].as_array().unwrap().clone();
    (ring(0), ring(1))
}

fn sum(ring: &[serde_json::Value], key: &str) -> f64 {
    ring.iter()
        .map(|segment| segment[key].as_f64().unwrap())
        .sum()
}

fn fixture_id(name: &str) -> String {
    kernel::test_support::identify(name).to_string()
}

#[tokio::test]
async fn dashboard_renders_the_cash_flow_rings_with_unspent_income_as_a_muted_track_on_the_outflows_ring()
 {
    let session = DashboardSession::signed_in().await;
    let account = session.checking("Rings Checking").await;
    let today = kernel::period::today_in("UTC");
    session
        .transaction(account, today, -100_000, "income")
        .await;
    session
        .transaction(account, today, 100, "food_and_drink")
        .await;
    session.transaction_in(account, today, 50, None).await;

    let html = session.page("/").await;

    let document = Html::parse_document(&html);
    assert_eq!(1, select(&document, "#cashflow-donut-section").len());
    assert_eq!(1, select(&document, "#segment_unused").len());
    assert!(select(&document, "#segment_overage").is_empty());
    let default_content = select(
        &document,
        "#cashflow-donut-section [data-donut-chart-target='defaultContent']",
    );
    let default_content = text(default_content[0]);
    assert!(
        default_content.contains("Spent") && default_content.contains("left"),
        "{default_content}"
    );
    let (inflows, outflows) = rings(&html);
    assert!(
        inflows
            .iter()
            .any(|s| s["id"] == format!("income_{}", fixture_id("income")))
    );
    // Synthetic categories use their invariant key, not a localized name.
    assert!(outflows.iter().any(|s| s["id"] == "expense_uncategorized"));
    let last = outflows.last().unwrap();
    assert_eq!("unused", last["id"]);
    assert!(last["filter_value"].is_null());
    assert!((sum(&inflows, "amount") - sum(&outflows, "amount")).abs() < 0.01);
    // Percentages are shares of the common ring, so each ring's sum to 100.
    assert!((sum(&inflows, "percentage") - 100.0).abs() < 1.0);
    assert!((sum(&outflows, "percentage") - 100.0).abs() < 1.0);
}

#[tokio::test]
async fn dashboard_renders_the_cash_flow_rings_with_overspend_as_an_overage_slice_on_the_inflows_ring()
 {
    let session = DashboardSession::signed_in().await;
    let account = session.checking("Rings Overspend Checking").await;
    let today = kernel::period::today_in("UTC");
    session.transaction(account, today, -100, "income").await;
    session
        .transaction(account, today, 100_000, "food_and_drink")
        .await;

    let html = session.page("/").await;

    let document = Html::parse_document(&html);
    assert_eq!(1, select(&document, "#segment_overage").len());
    assert!(select(&document, "#segment_unused").is_empty());
    let default_content = select(
        &document,
        "#cashflow-donut-section [data-donut-chart-target='defaultContent']",
    );
    assert!(text(default_content[0]).contains("over"));
    let (inflows, outflows) = rings(&html);
    assert_eq!("overage", inflows.last().unwrap()["id"]);
    assert!((sum(&inflows, "amount") - sum(&outflows, "amount")).abs() < 0.01);
}

#[tokio::test]
async fn the_cash_flow_rings_drill_downs_only_list_confirmed_transactions_like_the_ring_amounts() {
    let session = DashboardSession::signed_in().await;
    let account = session.checking("Rings Drilldown Checking").await;
    let today = kernel::period::today_in("UTC");
    session.transaction(account, today, -1_000, "income").await;
    session
        .transaction(account, today, 100, "food_and_drink")
        .await;

    let html = session.page("/").await;

    let document = Html::parse_document(&html);
    assert!(
        !select(
            &document,
            "#cashflow-donut-section a[href*='q%5Bcategories%5D%5B%5D='][href*='q%5Bstatus%5D%5B%5D=confirmed']"
        )
        .is_empty()
    );
    assert_eq!(
        1,
        select(
            &document,
            "#cashflow-donut-section [data-donut-chart-statuses-value='[\"confirmed\"]']"
        )
        .len()
    );
}

#[tokio::test]
async fn dashboard_keeps_the_cash_flow_rings_controls_when_the_selection_has_no_data() {
    let session = DashboardSession::signed_in().await;
    let empty = session.checking("Rings Empty Checking").await;

    let html = session
        .page(&format!("/?cashflow_account_ids[]={empty}"))
        .await;

    let document = Html::parse_document(&html);
    assert!(
        select(
            &document,
            "#cashflow-donut-section [data-controller='donut-chart']"
        )
        .is_empty()
    );
    assert!(
        html.contains("No cash flow for this month"),
        "no-data text missing"
    );
    assert!(
        !select(
            &document,
            "#cashflow-donut-section form input[name='cashflow_account_ids[]']"
        )
        .is_empty()
    );
}

#[tokio::test]
async fn dashboard_renders_sankey_chart_with_subcategories() {
    let session = DashboardSession::signed_in().await;
    let account = session.checking("Sankey Checking").await;
    let shopping = session.category("Shopping", None).await;
    let groceries = session.category("Groceries", Some(shopping)).await;
    let today = kernel::period::today_in("UTC");
    session
        .transaction_in(account, today, 100, Some(shopping))
        .await;
    session
        .transaction_in(account, today, 50, Some(groceries))
        .await;

    let html = session.page("/").await;

    let document = Html::parse_document(&html);
    assert!(!select(&document, "[data-controller='sankey-chart']").is_empty());
}
