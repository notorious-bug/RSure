//! Ported from Sure's `test/controllers/pages_controller_test.rb`: the spending trend's category
//! filter, and how the other dashboard controls carry (or drop) its selection. Names follow the
//! Ruby tests.

mod dashboard_support;
mod settings_support;

use chrono::{Months, NaiveDate};
use dashboard_support::*;
use scraper::Html;
use uuid::Uuid;

const UNCATEGORIZED: &str = "__uncategorized__";

/// A dedicated account and two fully past months, so fixture transactions (dated relative to
/// today) stay out of the expected totals.
async fn setup(session: &DashboardSession) -> (Uuid, NaiveDate, NaiveDate) {
    let account = session.checking("Spending Filter Checking").await;
    (account, months_back(2), months_back(3))
}

fn url(month: NaiveDate, ids: &[String]) -> String {
    let mut url = format!("/?spending_month={month}");
    for id in ids {
        url.push_str(&format!("&spending_category_ids[]={id}"));
    }
    url
}

fn last_value(series: &serde_json::Value) -> f64 {
    series.as_array().unwrap().last().unwrap()["value"]
        .as_f64()
        .unwrap()
}

fn category_values(html: &str) -> Vec<String> {
    let document = Html::parse_document(html);
    select(
        &document,
        "#spending-trend-section input[name='spending_category_ids[]']",
    )
    .into_iter()
    .map(|input| input.value().attr("value").unwrap().to_owned())
    .collect()
}

fn filter_button_texts(html: &str) -> Vec<String> {
    let document = Html::parse_document(html);
    select(&document, "#spending-trend-section button")
        .into_iter()
        .map(text)
        .collect()
}

fn has_button(html: &str, label: &str) -> bool {
    filter_button_texts(html).iter().any(|text| text == label)
}

fn header_totals(html: &str) -> Vec<String> {
    let document = Html::parse_document(html);
    select(&document, "#spending-trend-section .text-lg")
        .into_iter()
        .map(text)
        .collect()
}

#[tokio::test]
async fn dashboard_spending_trend_category_filter_narrows_both_months_and_the_header_totals() {
    let session = DashboardSession::signed_in().await;
    let (account, selected, previous) = setup(&session).await;
    let food = session.category("Spending Filter Food", None).await;
    let rent = session.category("Spending Filter Rent", None).await;
    for (date, amount, category) in [
        (selected, 30, food),
        (selected.succ_opt().unwrap(), 500, rent),
        (previous, 20, food),
        (previous.succ_opt().unwrap(), 500, rent),
    ] {
        session
            .transaction_in(account, date, amount, Some(category))
            .await;
    }

    let html = session.page(&url(selected, &[food.to_string()])).await;

    let chart = spending_chart(&html);
    assert_eq!(30.0, last_value(&chart["current"]));
    assert_eq!(20.0, last_value(&chart["comparisons"][0]["series"]));
    assert_eq!(["$30.00", "$20.00"], header_totals(&html)[..]);
    assert!(html.contains("$10.00"));
    assert!(has_button(&html, "Filter categories (1)"));
}

#[tokio::test]
async fn dashboard_spending_trend_category_filter_includes_a_picked_parents_subcategories() {
    let session = DashboardSession::signed_in().await;
    let (account, selected, _) = setup(&session).await;
    let food = session.category("Spending Filter Food", None).await;
    let groceries = session
        .category("Spending Filter Groceries", Some(food))
        .await;
    let rent = session.category("Spending Filter Rent", None).await;
    for (amount, category) in [(10, food), (40, groceries), (500, rent)] {
        session
            .transaction_in(account, selected, amount, Some(category))
            .await;
    }

    let html = session.page(&url(selected, &[food.to_string()])).await;

    assert_eq!(50.0, last_value(&spending_chart(&html)["current"]));
    let document = Html::parse_document(&html);
    assert_eq!(
        1,
        select(
            &document,
            &format!(
                "#spending-trend-section input[name='spending_category_ids[]'][value='{groceries}'][checked]"
            )
        )
        .len()
    );
    // Food's only subcategory: Food itself isn't counted on top of it.
    assert!(has_button(&html, "Filter categories (1)"));

    // A subcategory on its own counts only itself.
    let html = session.page(&url(selected, &[groceries.to_string()])).await;
    assert_eq!(40.0, last_value(&spending_chart(&html)["current"]));
}

#[tokio::test]
async fn dashboard_spending_trend_category_filter_offers_the_categories_the_chart_is_drawn_from() {
    let session = DashboardSession::signed_in().await;
    let (account, selected, previous) = setup(&session).await;
    let food = session.category("Spending Filter Food", None).await;
    let groceries = session
        .category("Spending Filter Groceries", Some(food))
        .await;
    let rent = session.category("Spending Filter Rent", None).await;
    let unused = session.category("Spending Filter Unused", None).await;
    let salary = session.category("Spending Filter Salary", None).await;
    session
        .transaction_in(account, selected, 40, Some(groceries))
        .await;
    session
        .transaction_in(account, previous, 500, Some(rent))
        .await;
    session.transaction_in(account, selected, 5, None).await;
    session
        .transaction_in(account, selected, -900, Some(salary))
        .await;

    let html = session.page(&url(selected, &[])).await;

    let offered = category_values(&html);
    // Spending in either month, plus the parent that keeps a subcategory's place in the list,
    // with Uncategorized first.
    assert_eq!(UNCATEGORIZED, offered[0]);
    for id in [groceries, food, rent] {
        assert!(offered.contains(&id.to_string()));
    }
    // Income and categories with no spending play no part in the chart.
    for id in [salary, unused] {
        assert!(!offered.contains(&id.to_string()));
    }
    let document = Html::parse_document(&html);
    assert!(
        select(
            &document,
            "#spending-trend-section input[name='spending_category_ids[]']:not([checked])"
        )
        .is_empty()
    );
    assert!(has_button(&html, "All categories"));
}

#[tokio::test]
async fn dashboard_spending_trend_treats_picking_every_offered_category_as_unfiltered() {
    let session = DashboardSession::signed_in().await;
    let (account, selected, previous) = setup(&session).await;
    let food = session.category("Spending Filter Food", None).await;
    session
        .transaction_in(account, selected, 30, Some(food))
        .await;
    session.transaction_in(account, previous, 5, None).await;

    let unfiltered = spending_chart(&session.page(&url(selected, &[])).await);
    let every_option = category_values(&session.page(&url(selected, &[])).await);

    let html = session.page(&url(selected, &every_option)).await;

    assert_eq!(unfiltered, spending_chart(&html));
    assert!(has_button(&html, "All categories"));
    // Nothing is pinned, so another month's categories aren't left out.
    let document = Html::parse_document(&html);
    let link = link_params(
        &document,
        &format!(
            "#spending-trend-section a[href*='spending_month={}']",
            selected.checked_sub_months(Months::new(1)).unwrap()
        ),
    );
    assert!(param_all(&link, "spending_category_ids[]").is_empty());
}

#[tokio::test]
async fn dashboard_spending_trend_filters_uncategorized_spending() {
    let session = DashboardSession::signed_in().await;
    let (account, selected, _) = setup(&session).await;
    let food = session.category("Spending Filter Food", None).await;
    session
        .transaction_in(account, selected, 30, Some(food))
        .await;
    session.transaction_in(account, selected, 5, None).await;

    let html = session
        .page(&url(selected, &[UNCATEGORIZED.to_owned()]))
        .await;

    assert_eq!(5.0, last_value(&spending_chart(&html)["current"]));
}

#[tokio::test]
async fn dashboard_spending_trend_month_links_keep_the_category_filter() {
    let session = DashboardSession::signed_in().await;
    let (account, selected, _) = setup(&session).await;
    let food = session.category("Spending Filter Food", None).await;
    let rent = session.category("Spending Filter Rent", None).await;
    session
        .transaction_in(account, selected, 30, Some(food))
        .await;
    session
        .transaction_in(account, selected, 500, Some(rent))
        .await;
    let other_month = selected.checked_sub_months(Months::new(1)).unwrap();

    let html = session.page(&url(selected, &[food.to_string()])).await;

    let document = Html::parse_document(&html);
    let link = link_params(
        &document,
        &format!("#spending-trend-section a[href*='spending_month={other_month}']"),
    );
    assert_eq!(
        vec![food.to_string()],
        param_all(&link, "spending_category_ids[]")
    );
    assert_eq!(
        1,
        select(
            &document,
            &format!(
                "#spending-trend-section form input[type='hidden'][name='spending_month'][value='{selected}']"
            )
        )
        .len()
    );

    // A picked category keeps its option (and the filter) in a month where it has no spending,
    // rather than the filter silently resetting.
    let html = session.page(&url(other_month, &[food.to_string()])).await;
    assert!(category_values(&html).contains(&food.to_string()));
    assert!(has_button(&html, "Filter categories (1)"));
}

#[tokio::test]
async fn dashboard_spending_trend_ignores_unknown_and_other_familys_category_ids() {
    let session = DashboardSession::signed_in().await;
    let (account, selected, _) = setup(&session).await;
    let food = session.category("Spending Filter Food", None).await;
    session
        .transaction_in(account, selected, 30, Some(food))
        .await;
    session.transaction_in(account, selected, 5, None).await;
    let other_family: Uuid = sqlx::query_scalar(
        "INSERT INTO families (name, currency, created_at, updated_at)
         VALUES ('Other Family', 'USD', NOW(), NOW()) RETURNING id",
    )
    .fetch_one(&*session.db)
    .await
    .unwrap();
    let other_category: Uuid = sqlx::query_scalar(
        "INSERT INTO categories (family_id, name, created_at, updated_at)
         VALUES ($1, 'Not mine', NOW(), NOW()) RETURNING id",
    )
    .bind(other_family)
    .fetch_one(&*session.db)
    .await
    .unwrap();
    let unfiltered = spending_chart(&session.page(&url(selected, &[])).await);

    let html = session
        .page(&url(
            selected,
            &[
                other_category.to_string(),
                "not-a-uuid".to_owned(),
                Uuid::new_v4().to_string(),
            ],
        ))
        .await;

    assert_eq!(unfiltered, spending_chart(&html));
    assert!(!category_values(&html).contains(&other_category.to_string()));
    assert!(has_button(&html, "All categories"));
}

#[tokio::test]
async fn dashboard_spending_trend_lists_a_category_group_whole_so_picking_one_subcategory_stays_narrow()
 {
    let session = DashboardSession::signed_in().await;
    let (account, selected, _) = setup(&session).await;
    let food = session.category("Spending Filter Food", None).await;
    let groceries = session
        .category("Spending Filter Groceries", Some(food))
        .await;
    let dining = session.category("Spending Filter Dining", Some(food)).await;
    session
        .transaction_in(account, selected, 40, Some(groceries))
        .await;

    // A sibling with no spending is still listed, so the parent/subcategory cascade sees every
    // child of Food...
    let html = session.page(&url(selected, &[])).await;
    assert!(category_values(&html).contains(&dining.to_string()));

    // ...and picking Groceries alone leaves Food (and so Dining) unpicked, instead of the cascade
    // checking Food and widening the filter.
    let html = session.page(&url(selected, &[groceries.to_string()])).await;
    let document = Html::parse_document(&html);
    let input = |id: Uuid, state: &str| {
        select(
            &document,
            &format!(
                "#spending-trend-section input[name='spending_category_ids[]'][value='{id}']{state}"
            ),
        )
        .len()
    };
    assert_eq!(1, input(groceries, "[checked]"));
    assert_eq!(1, input(food, ":not([checked])"));
    assert_eq!(1, input(dining, ":not([checked])"));
    assert!(has_button(&html, "Filter categories (1)"));
}

#[tokio::test]
async fn dashboard_controls_drop_a_spending_selection_that_covers_every_category() {
    let session = DashboardSession::signed_in().await;
    let (account, selected, previous) = setup(&session).await;
    let food = session.category("Spending Filter Food", None).await;
    session
        .transaction_in(account, selected, 30, Some(food))
        .await;
    session.transaction_in(account, previous, 5, None).await;

    let html = session
        .page(&url(
            selected,
            &[food.to_string(), UNCATEGORIZED.to_owned()],
        ))
        .await;

    // Every category with spending is picked, which is the unfiltered state, so no other control
    // re-sends today's list.
    let document = Html::parse_document(&html);
    assert!(
        select(
            &document,
            "input[type='hidden'][name='spending_category_ids[]']"
        )
        .is_empty()
    );
    let period = link_params(&document, "a[href*='period=last_90_days']");
    assert!(param_all(&period, "spending_category_ids[]").is_empty());
    let money_flow = link_params(
        &document,
        "#money-flow-section a[href*='money_flow_month=']",
    );
    assert!(param_all(&money_flow, "spending_category_ids[]").is_empty());
}

#[tokio::test]
async fn dashboard_drops_unknown_spending_category_ids_while_the_spending_widget_is_hidden() {
    let session = DashboardSession::signed_in().await;
    hide_sections(&session, &["spending_trend"]).await;
    let mine = session.category("Spending Filter Mine", None).await;

    let html = session
        .page(&format!(
            "/?spending_category_ids[]={}&spending_category_ids[]={mine}",
            Uuid::new_v4()
        ))
        .await;

    let document = Html::parse_document(&html);
    let period = link_params(&document, "a[href*='period=last_90_days']");
    assert_eq!(
        vec![mine.to_string()],
        param_all(&period, "spending_category_ids[]")
    );
}

#[tokio::test]
async fn hiding_the_spending_widget_drops_a_selection_that_covers_every_category() {
    let session = DashboardSession::signed_in().await;
    let (account, selected, previous) = setup(&session).await;
    let food = session.category("Spending Filter Food", None).await;
    session
        .transaction_in(account, selected, 30, Some(food))
        .await;
    session.transaction_in(account, previous, 5, None).await;

    let response = patch_form(
        &session,
        "/dashboard/sections/spending_trend/hidden",
        &format!(
            "hidden=true&spending_month={selected}&spending_category_ids%5B%5D={food}&spending_category_ids%5B%5D={UNCATEGORIZED}"
        ),
    )
    .await;

    let location = response
        .headers()
        .get("location")
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    assert!(!location.contains("spending_category_ids"), "{location}");
    assert!(location.contains(&format!("spending_month={selected}")));
    assert!(location.contains("hidden_section=spending_trend"));
}

#[tokio::test]
async fn customize_mode_carries_the_spending_trend_category_filter_through_its_links_and_buttons() {
    let session = DashboardSession::signed_in().await;
    let category = session.category("Spending Filter Food", None).await;

    let html = session
        .page(&format!(
            "/?customize=true&spending_month=2026-06-01&spending_category_ids[]={category}"
        ))
        .await;

    let document = Html::parse_document(&html);
    let done = select(&document, "a[href*='spending_category_ids']")
        .into_iter()
        .map(text)
        .collect::<Vec<_>>();
    assert!(done.iter().any(|text| text == "Done"), "{done:?}");
    assert_eq!(
        1,
        select(
            &document,
            &format!(
                "form[action='/dashboard/sections/balance_sheet/hidden'] input[name='spending_category_ids[]'][value='{category}']"
            )
        )
        .len()
    );
}
