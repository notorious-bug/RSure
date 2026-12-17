use axum::{
    Router,
    extract::{OriginalUri, State},
    response::Html,
    routing::{get, patch},
};
use chrono::{Datelike, Months, Utc};
use kernel::{AppError, AppState, auth::CurrentUser, i18n::l_date};
use ui::{
    i18n::{t, t_or, t_with},
    layouts::{Layout, Page},
};

use crate::{
    export, preferences, report_data,
    report_period::{PeriodType, month_end, quarter, span_end, year_start},
    request::ReportRequest,
    views::{self, ReportLink, ReportView},
};

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/reports", get(index))
        .route("/reports/print", get(print))
        .route("/reports/picker", get(picker))
        .route("/reports/update_preferences", patch(preferences::update))
}

async fn index(
    State(state): State<AppState>,
    current: CurrentUser,
    OriginalUri(uri): OriginalUri,
) -> Result<Html<String>, AppError> {
    let report =
        report_data::load(&state.db, &current, uri.query(), report_data::Output::Page).await?;
    let mut page = Page::new(views::render_report(&report)).title(&t("reports.index.title"));
    page.breadcrumbs = vec![
        (t_or("breadcrumbs.home", "Home"), Some("/".into())),
        (t("reports.index.title"), None),
    ];
    let layout = Layout::for_request(&state, &current).await.path("/reports");
    Ok(Html(layout.application(&page).0))
}

async fn print(
    State(state): State<AppState>,
    current: CurrentUser,
    OriginalUri(uri): OriginalUri,
) -> Result<Html<String>, AppError> {
    let report =
        report_data::load(&state.db, &current, uri.query(), report_data::Output::Print).await?;
    let page = Page::new(views::render_print(&report)).title(&t("reports.print.document_title"));
    let layout = Layout::for_request(&state, &current)
        .await
        .path("/reports/print");
    Ok(Html(layout.print(&page).0))
}

async fn picker(current: CurrentUser, OriginalUri(uri): OriginalUri) -> Html<String> {
    let today = current.family.local_date(Utc::now());
    let request = ReportRequest::parse(uri.query());
    let start = request.start.unwrap_or(today);
    let year = start.year();
    let mut view = ReportView {
        period_type: request.kind.key().into(),
        ..Default::default()
    };
    let picker_url = |first| request.url("/reports/picker", request.kind, Some(first), None);
    let link = |date, end, label, active| ReportLink {
        label,
        href: if date <= today {
            request.url("/reports", request.kind, Some(date), Some(end))
        } else {
            String::new()
        },
        active: active && date <= today,
    };
    match request.kind {
        PeriodType::Monthly | PeriodType::Quarterly => {
            view.picker_label = year.to_string();
            view.picker_previous_url = (year > 1).then(|| picker_url(year_start(year - 1)));
            view.picker_next_url = (year < today.year()).then(|| picker_url(year_start(year + 1)));
            if request.kind == PeriodType::Monthly {
                view.picker_links = (0..12)
                    .map(|offset| {
                        let date = year_start(year) + Months::new(offset);
                        link(
                            date,
                            month_end(date),
                            l_date(date, "%b"),
                            start.month() == date.month(),
                        )
                    })
                    .collect();
            } else {
                view.picker_links = (1..=4)
                    .map(|number| {
                        let date = year_start(year) + Months::new((number - 1) * 3);
                        let label = t_with(
                            "reports.index.period_picker.quarter",
                            &[
                                ("quarter", &number.to_string()),
                                ("year", &year.to_string()),
                            ],
                        );
                        link(date, span_end(date, 3), label, number == quarter(start))
                    })
                    .collect();
            }
        }
        PeriodType::Ytd => {
            let first = (year / 10) * 10;
            view.picker_label = format!("{first}–{}", first + 9);
            view.picker_previous_url = (first > 1).then(|| picker_url(year_start(first - 1)));
            view.picker_next_url =
                (first + 10 <= today.year()).then(|| picker_url(year_start(first + 10)));
            view.picker_links = (first.max(1)..=(first + 9).min(today.year()))
                .map(|selected| {
                    let date = year_start(selected);
                    let label = if selected == today.year() {
                        t_with(
                            "reports.index.period_picker.ytd",
                            &[("year", &selected.to_string())],
                        )
                    } else {
                        selected.to_string()
                    };
                    link(
                        date,
                        if selected == today.year() {
                            today
                        } else {
                            span_end(date, 12)
                        },
                        label,
                        selected == year,
                    )
                })
                .collect();
        }
        _ => {}
    }
    Html(views::render_picker(&view).0)
}

pub(crate) fn public_routes() -> Router<AppState> {
    Router::new()
        .route("/reports/export_transactions", get(export::download))
        .route("/reports/export_transactions.csv", get(export::download))
}
