//! Sure's `accounts#sparkline` and `accountable_sparklines#show`: the trend chart beside an account
//! or an account group. A request that already holds the current version gets 304 Not Modified. A
//! URL that carries the current version may be cached for a day.

use std::collections::HashMap;

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{Html as HtmlResponse, IntoResponse, Response};
use chrono::{NaiveDate, Utc};
use engine_balances::chart::ChartSeriesBuilder;
use engine_balances::chartable;
use engine_balances::normalizer::View;
use kernel::AppState;
use kernel::auth::CurrentUser;
use kernel::db::Db;
use kernel::i18n::current_locale;
use kernel::models::AccountableType;
use kernel::money::Money;
use kernel::period::{Period, Series};
use sha2::{Digest, Sha256};
use ui::html::escape;
use ui::partials::sparkline;
use uuid::Uuid;

use crate::accounts;
use crate::handlers::camel_case;

/// `GET /accounts/:id/sparkline`: the account's own balance trend over the default interval.
pub async fn account(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Response, kernel::AppError> {
    if accounts::find_for_family(&state.db, current.family.id, id)
        .await?
        .is_none()
    {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }

    let today = current.family.local_date(Utc::now());
    let locale = current_locale();
    let version = chartable::sparkline_version(&state.db, id, today, &locale).await?;
    let url_is_current = params.get("v") == Some(&version);
    if etag_matches(&headers, &version) {
        return Ok(respond(
            StatusCode::NOT_MODIFIED.into_response(),
            &version,
            url_is_current,
        ));
    }

    let period = Period::from_key("last_30_days", today).expect("preset key");
    let series = chartable::balance_series(&state.db, id, &period, View::Balance, None).await?;
    let html = frame(
        &format!("sparkline_account_{id}"),
        &format!("sparkline_chart_account_{id}"),
        "h-5",
        &series,
    );
    Ok(respond(
        HtmlResponse(html).into_response(),
        &version,
        url_is_current,
    ))
}

/// `GET /accountable_sparklines/:accountable_type`: the trend of every visible account of one type,
/// summed, over the last 30 days.
pub async fn accountable(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Path(accountable_type): Path<String>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Response, kernel::AppError> {
    let Some(kind) = AccountableType::parse(&camel_case(&accountable_type)) else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };

    let today = current.family.local_date(Utc::now());
    let locale = current_locale();
    let ids = group_account_ids(&state.db, current.family.id, kind).await?;

    let version = group_version(&state.db, kind, &ids, today, &locale).await?;
    let url_is_current = params.get("v") == Some(&version);
    if etag_matches(&headers, &version) {
        return Ok(respond(
            StatusCode::NOT_MODIFIED.into_response(),
            &version,
            url_is_current,
        ));
    }

    let frame_id = format!("{accountable_type}_sparkline");
    let html = if ids.is_empty() {
        format!(r#"<turbo-frame id="{frame_id}"></turbo-frame>"#)
    } else {
        let period = Period::from_key("last_30_days", today).expect("preset key");
        // Sure's families default to USD, the currency this series is summed in.
        let currency = current.family.currency.as_deref().unwrap_or("USD");
        let series = ChartSeriesBuilder::new(ids, currency, &period)
            .favorable_direction(chartable::favorable_direction(classification(kind)))
            .interval("1 day")
            .balance_series(&state.db)
            .await?;
        frame(
            &frame_id,
            &format!("sparkline_chart_{accountable_type}"),
            "h-3",
            &series,
        )
    };
    Ok(respond(
        HtmlResponse(html).into_response(),
        &version,
        url_is_current,
    ))
}

/// `Accountable#favorable_direction`'s classification: a rise is good for an asset, a fall for a
/// liability.
fn classification(kind: AccountableType) -> &'static str {
    match kind {
        AccountableType::CreditCard | AccountableType::Loan | AccountableType::OtherLiability => {
            "liability"
        }
        _ => "asset",
    }
}

/// The accounts a group's sparkline sums: the family's visible accounts of one type that are
/// included in reports. The sidebar's version for the group reads the same set.
pub(crate) async fn group_account_ids(
    db: &Db,
    family_id: Uuid,
    kind: AccountableType,
) -> sqlx::Result<Vec<Uuid>> {
    sqlx::query_scalar(
        "SELECT id FROM accounts WHERE family_id = $1 AND accountable_type = $2 \
           AND status IN ('draft', 'active') AND NOT exclude_from_reports ORDER BY id",
    )
    .bind(family_id)
    .bind(kind.as_str())
    .fetch_all(db)
    .await
}

/// Changes whenever the group's sparkline does: the versions of its accounts, the day and the
/// locale. Sure's `AccountableSparkline#cache_key` digests the same rows.
pub(crate) async fn group_version(
    db: &Db,
    kind: AccountableType,
    ids: &[Uuid],
    today: NaiveDate,
    locale: &str,
) -> sqlx::Result<String> {
    let versions = chartable::sparkline_versions(db, ids, today, locale).await?;
    let mut parts: Vec<String> = ids
        .iter()
        .map(|id| format!("{id}:{}", versions.get(id).map_or("", String::as_str)))
        .collect();
    parts.sort();
    let key = format!(
        "accountable_sparkline_{}_{}_{today}_{}_{locale}",
        kind.as_str(),
        chartable::SPARKLINE_CACHE_VERSION,
        parts.join(","),
    );
    Ok(Sha256::digest(key.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>()[..16]
        .to_string())
}

/// The sparkline frame: the chart, and the trend's percentage in its colour when the trend is finite.
fn frame(frame_id: &str, chart_id: &str, chart_height: &str, series: &Series<Money>) -> String {
    let chart = sparkline(&series.as_json().to_string(), chart_id, 1);
    let trend = series
        .trend()
        .filter(|trend| trend.percent().is_finite())
        .map(|trend| {
            format!(
                r#"<p style="color: {color}" class="font-mono text-right text-xs font-medium text-primary">{percent}</p>"#,
                color = trend.color(),
                percent = escape(&trend.percent_formatted()),
            )
        })
        .unwrap_or_default();
    format!(
        r#"<turbo-frame id="{frame_id}"><div class="flex items-center justify-end gap-1"><div class="w-8 {chart_height}">{chart}</div>{trend}</div></turbo-frame>"#
    )
}

/// Whether `If-None-Match` names `version`, as the strong or the weak ETag.
fn etag_matches(headers: &HeaderMap, version: &str) -> bool {
    let etag = format!("\"{version}\"");
    headers
        .get(header::IF_NONE_MATCH)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| {
            value
                .split(',')
                .map(str::trim)
                .any(|candidate| candidate == "*" || candidate.trim_start_matches("W/") == etag)
        })
}

/// Stamps the ETag and the cache policy a sparkline response is served with.
fn respond(mut response: Response, version: &str, url_is_current: bool) -> Response {
    let cache = if url_is_current {
        "max-age=86400, private"
    } else {
        "max-age=0, private, must-revalidate"
    };
    let headers = response.headers_mut();
    headers.insert(
        header::ETAG,
        HeaderValue::from_str(&format!("\"{version}\""))
            .expect("a hex digest is a valid header value"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    response
}

#[cfg(test)]
mod tests {
    use chrono::NaiveDate;
    use kernel::models::AccountableType;
    use kernel::money::Money;
    use kernel::period::Series;
    use kernel::test_support::{self, identify};

    use super::{frame, group_account_ids};

    /// Sure's `sparkline renders an empty series without a trend`: a series with no points draws
    /// its chart and no trend text. Sure's test stubs the account's series to be empty; the Rust
    /// account series always covers its period, so the empty branch is reached through the frame.
    #[test]
    fn sparkline_renders_an_empty_series_without_a_trend() {
        let day = NaiveDate::from_ymd_opt(2026, 12, 9).unwrap();
        let empty: Series<Money> = Series::new(day, day, "1 day", Vec::new(), "up");

        let html = frame("sparkline_account_x", "sparkline_chart_x", "h-5", &empty);

        assert!(
            html.contains(r#"turbo-frame id="sparkline_account_x""#),
            "{html}"
        );
        assert!(
            !html.contains(r#"class="font-mono"#),
            "no trend text: {html}"
        );
    }

    /// Sure's `included_in_reports scope excludes accounts marked as exclude_from_reports`: the
    /// group reads the accounts the `included_in_reports` predicate keeps, and leaves out the one
    /// the user excluded.
    #[tokio::test]
    async fn included_in_reports_scope_excludes_accounts_marked_as_exclude_from_reports() {
        let db = test_support::test_db().await;
        test_support::fixtures(&db).await.unwrap();
        let family = identify("dylan_family");
        let checking = identify("depository");
        let group = || group_account_ids(&db, family, AccountableType::Depository);

        assert!(group().await.unwrap().contains(&checking));

        sqlx::query("UPDATE accounts SET exclude_from_reports = true WHERE id = $1")
            .bind(checking)
            .execute(&*db)
            .await
            .unwrap();

        assert!(!group().await.unwrap().contains(&checking));
    }
}
