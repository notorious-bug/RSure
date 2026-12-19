//! Ported from Sure's `test/controllers/pages_controller_test.rb`: the spending trend's axis,
//! folded previous months, compact date range and header comparisons for finished months. The
//! Ruby cases that freeze the clock inside the current month are not ported: the dashboard reads
//! the real date.

mod dashboard_support;
mod settings_support;

use chrono::{Datelike, Months, NaiveDate};
use dashboard_support::*;
use scraper::Html;

fn short(date: NaiveDate) -> String {
    date.format("%b %d").to_string()
}

fn month_end(date: NaiveDate) -> NaiveDate {
    date.checked_add_months(Months::new(1))
        .unwrap()
        .pred_opt()
        .unwrap()
}

fn days_in(month: NaiveDate) -> u32 {
    month_end(month).day()
}

/// A recent past month whose previous month is longer (February after January, say), so the
/// previous curve has days beyond the axis.
fn month_after_a_longer_one() -> NaiveDate {
    (1..=11)
        .map(months_back)
        .find(|month| days_in(month.checked_sub_months(Months::new(1)).unwrap()) > days_in(*month))
        .expect("a month shorter than its predecessor within a year")
}

fn header_totals(document: &Html) -> Vec<String> {
    select(document, "#spending-trend-section .text-lg")
        .into_iter()
        .map(text)
        .collect()
}

fn series_values(series: &serde_json::Value) -> Vec<f64> {
    series
        .as_array()
        .unwrap()
        .iter()
        .map(|point| point["value"].as_f64().unwrap())
        .collect()
}

#[tokio::test]
async fn dashboard_spending_trend_axis_labels_stay_inside_the_selected_month_when_the_previous_month_is_longer()
 {
    let session = DashboardSession::signed_in().await;
    let account = session.checking("Spending Trend Axis Checking").await;
    let selected = month_after_a_longer_one();
    let previous = selected.checked_sub_months(Months::new(1)).unwrap();
    session.transaction_in(account, selected, 10, None).await;
    session.transaction_in(account, previous, 10, None).await;

    let chart = spending_chart(&session.page(&format!("/?spending_month={selected}")).await);

    // The selected month always owns the axis, so no tick rolls into the previous month's dates.
    let days = u64::from(days_in(selected));
    assert_eq!(days, chart["days"].as_u64().unwrap());
    let expected: Vec<String> = (0..days)
        .map(|offset| short(selected + chrono::Days::new(offset)))
        .collect();
    let labels: Vec<String> = chart["axis_labels"]
        .as_array()
        .unwrap()
        .iter()
        .map(|label| label.as_str().unwrap().to_owned())
        .collect();
    assert_eq!(expected, labels);
}

#[tokio::test]
async fn dashboard_spending_trend_folds_a_longer_previous_month_into_the_final_axis_point_february()
{
    let session = DashboardSession::signed_in().await;
    let account = session.checking("Spending Trend Fold Feb Checking").await;
    let ymd = |year, month, day| NaiveDate::from_ymd_opt(year, month, day).unwrap();
    session
        .transaction_in(account, ymd(2026, 1, 15), 100, None)
        .await;
    session
        .transaction_in(account, ymd(2026, 1, 31), 40, None)
        .await;
    session
        .transaction_in(account, ymd(2026, 2, 10), 25, None)
        .await;

    let chart = spending_chart(&session.page("/?spending_month=2026-02-01").await);

    // January's curve is clipped to February's 28-day axis, with day 31's spend folded into the
    // final visible point so it still lands on the full-month total.
    let previous = &chart["comparisons"][0]["series"];
    assert_eq!(28, chart["days"]);
    assert_eq!(28, previous.as_array().unwrap().len());
    let last = previous.as_array().unwrap().last().unwrap();
    assert_eq!(140.0, last["value"].as_f64().unwrap());
    assert_eq!("2026-01-31", last["date"]);
    assert_eq!(
        short(ymd(2026, 1, 31)),
        last["date_formatted"].as_str().unwrap()
    );
    assert_eq!(25.0, *series_values(&chart["current"]).last().unwrap());
    let labels = chart["axis_labels"].as_array().unwrap();
    assert_eq!(28, labels.len());
    assert_eq!(
        short(ymd(2026, 2, 28)),
        labels.last().unwrap().as_str().unwrap()
    );
}

#[tokio::test]
async fn dashboard_spending_trend_folds_a_longer_previous_month_into_the_final_axis_point_30_day_month()
 {
    let session = DashboardSession::signed_in().await;
    let account = session.checking("Spending Trend Fold Jun Checking").await;
    let ymd = |month, day| NaiveDate::from_ymd_opt(2026, month, day).unwrap();
    session.transaction_in(account, ymd(5, 10), 90, None).await;
    session.transaction_in(account, ymd(5, 31), 60, None).await;
    session.transaction_in(account, ymd(6, 5), 15, None).await;

    let chart = spending_chart(&session.page("/?spending_month=2026-06-01").await);

    let previous = &chart["comparisons"][0]["series"];
    assert_eq!(30, chart["days"]);
    assert_eq!(30, previous.as_array().unwrap().len());
    assert_eq!(150.0, *series_values(previous).last().unwrap());
    let labels = chart["axis_labels"].as_array().unwrap();
    assert_eq!(short(ymd(6, 30)), labels.last().unwrap().as_str().unwrap());
}

#[tokio::test]
async fn dashboard_spending_trend_renders_a_compact_date_range_for_mobile() {
    let session = DashboardSession::signed_in().await;
    let account = session.checking("Spending Trend Range Checking").await;
    let selected = months_back(2);
    session.transaction_in(account, selected, 10, None).await;

    let html = session.page(&format!("/?spending_month={selected}")).await;

    // Full form for wide viewports, compact form for narrow ones.
    let document = Html::parse_document(&html);
    let long = |date: NaiveDate| date.format("%B %d, %Y").to_string();
    let wide = select(
        &document,
        "#spending-trend-section p[class*='hidden sm:block']",
    );
    assert_eq!(
        format!("{} to {}", long(selected), long(month_end(selected))),
        text(wide[0])
    );
    let narrow = select(&document, "#spending-trend-section p.sm\\:hidden");
    assert_eq!(
        format!(
            "{} - {}, {}",
            short(selected),
            days_in(selected),
            selected.year()
        ),
        text(narrow[0])
    );
}

#[tokio::test]
async fn dashboard_spending_trend_header_compares_complete_months_once_the_month_is_over() {
    let session = DashboardSession::signed_in().await;
    let account = session.checking("Spending Trend Past Checking").await;
    let selected = months_back(2);
    let previous = months_back(3);
    session.transaction_in(account, selected, 50, None).await;
    session.transaction_in(account, previous, 111, None).await;
    session
        .transaction_in(account, month_end(previous), 999, None)
        .await;

    let html = session.page(&format!("/?spending_month={selected}")).await;

    // A month that has fully elapsed is still compared whole-to-whole...
    let document = Html::parse_document(&html);
    assert_eq!("$1,110.00", header_totals(&document)[1]);
    // ...and the header does not claim to be comparing a partial range.
    let days = days_in(selected);
    assert!(
        select(&document, "#spending-trend-section span")
            .into_iter()
            .all(|span| text(span) != format!("(1-{days})"))
    );
}

#[tokio::test]
async fn dashboard_spending_trend_header_compares_complete_months_when_the_selected_month_is_the_shorter_one()
 {
    let session = DashboardSession::signed_in().await;
    let account = session
        .checking("Spending Trend Short Month Checking")
        .await;
    let selected = month_after_a_longer_one();
    let previous = selected.checked_sub_months(Months::new(1)).unwrap();
    session.transaction_in(account, selected, 50, None).await;
    session.transaction_in(account, previous, 111, None).await;
    session
        .transaction_in(account, month_end(previous), 999, None)
        .await;

    let html = session.page(&format!("/?spending_month={selected}")).await;

    // Both months are over, so both are compared whole: the selected month being shorter must not
    // truncate the previous month's total.
    let chart = spending_chart(&html);
    let series = &chart["comparisons"][0]["series"];
    let last = series.as_array().unwrap().last().unwrap();
    assert_eq!(
        month_end(previous).to_string(),
        last["date"].as_str().unwrap()
    );
    assert_eq!(1110.0, last["value"].as_f64().unwrap());
    let document = Html::parse_document(&html);
    assert_eq!("$1,110.00", header_totals(&document)[1]);
    let days = days_in(selected);
    assert!(
        select(&document, "#spending-trend-section span")
            .into_iter()
            .all(|span| text(span) != format!("(1-{days})"))
    );
}
