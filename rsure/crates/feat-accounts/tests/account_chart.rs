//! Sure's account chart on the account page (`UI::Account::Chart`, `accounts#show`): the drag
//! range, the period links and the chart-view select, and which activity filters they keep.

mod common;

use axum::http::StatusCode;
use common::{SignedIn, body};
use kernel::test_support::identify;
use uuid::Uuid;

fn depository() -> Uuid {
    identify("depository")
}

fn investment() -> Uuid {
    identify("investment")
}

/// Decodes `%XX` escapes and `+` in a query component.
fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("00");
                out.push(u8::from_str_radix(hex, 16).unwrap_or(b'?'));
                i += 2;
            }
            byte => out.push(byte),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn unescape(text: &str) -> String {
    text.replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

/// The decoded query pairs of a URL.
fn query_pairs(url: &str) -> Vec<(String, String)> {
    let Some((_, query)) = url.split_once('?') else {
        return Vec::new();
    };
    query
        .split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            (percent_decode(key), percent_decode(value))
        })
        .collect()
}

/// The activity filters a URL carries: its `q[...]` params, named as the feed reads them
/// (`q[search]` reads as `search`, `q[categories][]` as `categories[]`).
fn activity_params(url: &str) -> Vec<(String, String)> {
    let mut params: Vec<(String, String)> = query_pairs(url)
        .into_iter()
        .filter_map(|(key, value)| {
            let rest = key.strip_prefix("q[")?;
            let (name, tail) = rest.split_once(']')?;
            Some((format!("{name}{tail}"), value))
        })
        .collect();
    // The feed's order of its params is not part of what a link means.
    params.sort();
    params
}

/// The opening tag of the element with `id`.
fn tag_with_id<'a>(html: &'a str, id: &str) -> &'a str {
    let marker = format!("id=\"{id}\"");
    let at = html
        .find(&marker)
        .unwrap_or_else(|| panic!("no element with id {id}"));
    let start = html[..at].rfind('<').expect("a tag opens before the id");
    let end = html[at..].find('>').map_or(html.len(), |end| at + end);
    &html[start..=end]
}

/// An attribute's unescaped value in an opening tag.
fn attr(tag: &str, name: &str) -> Option<String> {
    let marker = format!(" {name}=\"");
    let start = tag.find(&marker)? + marker.len();
    let end = tag[start..].find('"')? + start;
    Some(unescape(&tag[start..end]))
}

/// A period picker link: its href and whether it is the checked row.
#[derive(Debug)]
struct PeriodLink {
    href: String,
    checked: bool,
}

/// The period picker's `menuitemradio` links, in order.
fn period_links(html: &str) -> Vec<PeriodLink> {
    html.split("<a ")
        .skip(1)
        .filter_map(|chunk| {
            let tag = &chunk[..chunk.find('>')?];
            if !tag.contains("role=\"menuitemradio\"") {
                return None;
            }
            Some(PeriodLink {
                href: attr(tag, "href")?,
                checked: attr(tag, "aria-checked").as_deref() == Some("true"),
            })
        })
        .collect()
}

/// The chart-view select's form, from its opening tag to its close.
fn chart_view_form(html: &str) -> &str {
    let at = html
        .find("name=\"chart_view\"")
        .expect("the chart-view select");
    let start = html[..at]
        .rfind("<form")
        .expect("the select sits in a form");
    let end = html[at..]
        .find("</form>")
        .map_or(html.len(), |end| at + end);
    &html[start..end]
}

/// The chart-view form's hidden fields, as (name, value) pairs.
fn chart_view_hidden(html: &str) -> Vec<(String, String)> {
    chart_view_form(html)
        .split("<input ")
        .skip(1)
        .filter_map(|chunk| {
            let tag = &chunk[..chunk.find('>')?];
            if !tag.contains("type=\"hidden\"") {
                return None;
            }
            Some((attr(tag, "name")?, attr(tag, "value").unwrap_or_default()))
        })
        .collect()
}

async fn show(app: &SignedIn, id: Uuid, query: &str) -> String {
    let response = app.get(&format!("/accounts/{id}{query}")).await;
    assert_eq!(response.status(), StatusCode::OK);
    body(response).await
}

/// The activity params the links of a non-preset (custom or checked) row carry.
fn custom_row(links: &[PeriodLink]) -> &PeriodLink {
    links
        .iter()
        .find(|link| {
            query_pairs(&link.href)
                .iter()
                .any(|(key, _)| key == "start_date")
        })
        .expect("the custom row")
}

fn preset_rows(links: &[PeriodLink]) -> Vec<&PeriodLink> {
    links
        .iter()
        .filter(|link| {
            !query_pairs(&link.href)
                .iter()
                .any(|(key, _)| key == "start_date")
        })
        .collect()
}

#[tokio::test]
async fn show_renders_the_balance_chart_as_drag_selectable_for_a_custom_date_range() {
    let app = SignedIn::new().await;

    let html = show(&app, depository(), "").await;

    let chart = tag_with_id(&html, "lineChart");
    assert_eq!(
        attr(chart, "data-time-series-chart-selectable-value").as_deref(),
        Some("true")
    );
}

#[tokio::test]
async fn show_honors_a_custom_start_date_end_date_range() {
    let app = SignedIn::new().await;

    let html = show(
        &app,
        depository(),
        "?start_date=2026-01-05&end_date=2026-02-10",
    )
    .await;

    // If the params were ignored, the user's default preset would be the checked row.
    let links = period_links(&html);
    assert!(preset_rows(&links).iter().all(|link| !link.checked));
    let custom = custom_row(&links);
    assert!(custom.checked);
    assert!(custom.href.contains("start_date=2026-01-05"));
}

#[tokio::test]
async fn show_s_period_links_keep_the_activity_filters_but_not_the_dates_of_the_range_they_replace()
{
    let app = SignedIn::new().await;

    let html = show(
        &app,
        depository(),
        "?start_date=2026-01-05&end_date=2026-02-10&q[start_date]=2026-01-05&q[end_date]=2026-02-10&q[search]=grocery",
    )
    .await;

    let links = period_links(&html);
    let preset = links
        .iter()
        .find(|link| link.href.contains("period=last_90_days"))
        .expect("the 90 day preset link");
    assert_eq!(
        activity_params(&preset.href),
        vec![("search".to_string(), "grocery".to_string())]
    );
}

#[tokio::test]
async fn show_s_chart_view_select_keeps_a_dragged_range_and_the_activity_filters() {
    let app = SignedIn::new().await;

    let html = show(
        &app,
        investment(),
        "?start_date=2026-01-05&end_date=2026-02-10&q[start_date]=2026-01-05&q[end_date]=2026-02-10&q[search]=grocery",
    )
    .await;

    let hidden = chart_view_hidden(&html);
    let find = |name: &str| {
        hidden
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.clone())
    };
    assert_eq!(find("start_date").as_deref(), Some("2026-01-05"));
    assert_eq!(find("end_date").as_deref(), Some("2026-02-10"));
    assert_eq!(find("q[start_date]").as_deref(), Some("2026-01-05"));
    assert_eq!(find("q[end_date]").as_deref(), Some("2026-02-10"));
    assert_eq!(find("q[search]").as_deref(), Some("grocery"));
}

#[tokio::test]
async fn show_s_chart_view_select_carries_no_range_for_a_preset_period() {
    let app = SignedIn::new().await;

    let html = show(&app, investment(), "?period=last_90_days").await;

    let names: Vec<String> = chart_view_hidden(&html)
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    assert!(!names.contains(&"start_date".to_string()), "{names:?}");
    assert!(!names.contains(&"end_date".to_string()), "{names:?}");
}

#[tokio::test]
async fn a_range_dragged_on_the_chart_also_sets_the_activity_feed_s_dates_and_drops_its_page() {
    let app = SignedIn::new().await;

    let html = show(&app, depository(), "").await;

    let chart = tag_with_id(&html, "lineChart");
    assert_eq!(
        attr(chart, "data-time-series-chart-linked-range-params-value").as_deref(),
        Some(r#"[["q[start_date]","q[end_date]"]]"#)
    );
    assert_eq!(
        attr(chart, "data-time-series-chart-reset-params-value").as_deref(),
        Some(r#"["page"]"#)
    );
}

#[tokio::test]
async fn preset_links_drop_activity_dates_a_drag_set_and_keep_the_other_activity_filters() {
    let app = SignedIn::new().await;

    let html = show(
        &app,
        depository(),
        "?start_date=2026-01-05&end_date=2026-02-10&q[start_date]=2026-01-05&q[end_date]=2026-02-10&q[search]=coffee",
    )
    .await;

    let links = period_links(&html);
    let presets = preset_rows(&links);
    assert!(!presets.is_empty());
    for link in presets {
        assert_eq!(
            activity_params(&link.href),
            vec![("search".to_string(), "coffee".to_string())],
            "{}",
            link.href
        );
    }
    assert_eq!(
        activity_params(&custom_row(&links).href),
        vec![
            ("end_date".to_string(), "2026-02-10".to_string()),
            ("search".to_string(), "coffee".to_string()),
            ("start_date".to_string(), "2026-01-05".to_string()),
        ]
    );
}

#[tokio::test]
async fn preset_links_keep_activity_dates_set_to_something_other_than_the_dragged_range() {
    let app = SignedIn::new().await;

    let html = show(
        &app,
        depository(),
        "?start_date=2026-01-05&end_date=2026-02-10&q[start_date]=2026-01-05&q[end_date]=2026-01-31",
    )
    .await;

    let links = period_links(&html);
    let presets = preset_rows(&links);
    assert!(!presets.is_empty());
    for link in presets {
        // The preset replaces the dragged range: its start date (the range's own) goes, and the
        // end date set by hand stays.
        assert_eq!(
            activity_params(&link.href),
            vec![("end_date".to_string(), "2026-01-31".to_string())],
            "{}",
            link.href
        );
    }
}

#[tokio::test]
async fn period_links_keep_array_activity_filters_from_the_permitted_params() {
    let app = SignedIn::new().await;

    let html = show(
        &app,
        depository(),
        "?start_date=2026-01-05&end_date=2026-02-10&q[start_date]=2026-01-05&q[end_date]=2026-02-10&q[categories][]=Food&q[categories][]=Rent",
    )
    .await;

    let links = period_links(&html);
    let presets = preset_rows(&links);
    assert!(!presets.is_empty());
    for link in presets {
        assert_eq!(
            activity_params(&link.href),
            vec![
                ("categories[]".to_string(), "Food".to_string()),
                ("categories[]".to_string(), "Rent".to_string()),
            ],
            "{}",
            link.href
        );
    }
}

#[tokio::test]
async fn preset_links_keep_activity_dates_while_a_preset_is_shown() {
    let app = SignedIn::new().await;

    let html = show(
        &app,
        depository(),
        "?period=last_30_days&q[start_date]=2026-01-05&q[end_date]=2026-02-10",
    )
    .await;

    let links = period_links(&html);
    assert!(
        links
            .iter()
            .all(|link| !link.href.contains("start_date=")
                || link.href.contains("q%5Bstart_date%5D")),
        "{links:?}"
    );
    let presets = preset_rows(&links);
    assert!(!presets.is_empty());
    for link in presets {
        assert_eq!(
            activity_params(&link.href),
            vec![
                ("end_date".to_string(), "2026-02-10".to_string()),
                ("start_date".to_string(), "2026-01-05".to_string()),
            ],
            "{}",
            link.href
        );
    }
}

#[tokio::test]
async fn a_non_loan_account_mounts_the_time_series_chart_and_no_loan_chart() {
    let app = SignedIn::new().await;

    let html = show(&app, depository(), "").await;

    assert!(!html.contains("data-controller=\"loan-payoff-chart\""));
    assert!(html.contains("data-controller=\"time-series-chart\""));
}

#[tokio::test]
async fn history_start_date_is_the_earliest_of_the_opening_anchor_entries_and_balances() {
    let app = SignedIn::new().await;
    let expected: Option<chrono::NaiveDate> = sqlx::query_scalar(
        "SELECT LEAST(\
           (SELECT MIN(e.date) FROM entries e JOIN valuations v ON v.id = e.entryable_id \
              AND e.entryable_type = 'Valuation' WHERE e.account_id = $1 AND v.kind = 'opening_anchor'),\
           (SELECT MIN(e.date) FROM entries e WHERE e.account_id = $1),\
           (SELECT MIN(b.date) FROM balances b WHERE b.account_id = $1))",
    )
    .bind(depository())
    .fetch_one(&*app.db)
    .await
    .unwrap();

    let actual = feat_accounts::history_start_date(&app.db, depository())
        .await
        .unwrap();

    assert_eq!(actual, expected);
}
