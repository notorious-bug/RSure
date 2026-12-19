use crate::{financial_sections, widgets};
use analytics::{income_statement::IncomeStatement, scope::FamilyScope};
use chrono::NaiveDate;
use kernel::error::AppError;
use kernel::period::Period;
use serde_json::Value;

#[derive(Debug, Clone)]
pub struct DashboardData {
    pub today: NaiveDate,
    pub first_name: String,
    pub has_accounts: bool,
    pub period: Period,
    pub query_params: Vec<(String, String)>,
    pub customizing: bool,
    pub two_column: bool,
    pub hidden_sections: Vec<String>,
    pub sections: Vec<DashboardSectionData>,
}

#[derive(Debug, Clone)]
pub struct DashboardSectionData {
    pub key: String,
    pub title_key: String,
    pub layout: DashboardSectionLayout,
    pub payload: Value,
    pub hidden: bool,
    pub visible: bool,
    pub collapsed: bool,
    pub autofocus: bool,
    pub height_px: u16,
    pub height_preset: String,
}

#[derive(Debug, Clone)]
pub struct DashboardSectionLayout {
    pub col_span: String,
    pub grow: bool,
    pub min_height: u16,
    pub width_toggle: bool,
}

#[derive(Clone, Copy)]
struct SectionDefinition {
    key: &'static str,
    title_key: &'static str,
    col_span: &'static str,
    grow: bool,
    min_height: u16,
    width_toggle: bool,
}

const SECTIONS: &[SectionDefinition] = &[
    SectionDefinition {
        key: "cashflow_sankey",
        title_key: "pages.dashboard.cashflow_sankey.title",
        col_span: "full",
        grow: false,
        min_height: 384,
        width_toggle: true,
    },
    SectionDefinition {
        key: "money_flow",
        title_key: "pages.dashboard.money_flow.title",
        col_span: "single",
        grow: false,
        min_height: 0,
        width_toggle: true,
    },
    SectionDefinition {
        key: "spending_trend",
        title_key: "pages.dashboard.spending_trend.title",
        col_span: "single",
        grow: true,
        min_height: 208,
        width_toggle: true,
    },
    SectionDefinition {
        key: "outflows_donut",
        title_key: "pages.dashboard.outflows_donut.title",
        col_span: "single",
        grow: false,
        min_height: 0,
        width_toggle: false,
    },
    SectionDefinition {
        key: "cashflow_donut",
        title_key: "pages.dashboard.cashflow_donut.title",
        col_span: "single",
        grow: false,
        min_height: 0,
        width_toggle: false,
    },
    SectionDefinition {
        key: "investment_summary",
        title_key: "pages.dashboard.investment_summary.title",
        col_span: "single",
        grow: false,
        min_height: 0,
        width_toggle: true,
    },
    SectionDefinition {
        key: "net_worth_chart",
        title_key: "pages.dashboard.net_worth_chart.title",
        col_span: "single",
        grow: true,
        min_height: 208,
        width_toggle: true,
    },
    SectionDefinition {
        key: "balance_sheet",
        title_key: "pages.dashboard.balance_sheet.title",
        col_span: "single",
        grow: false,
        min_height: 0,
        width_toggle: true,
    },
];

const HEIGHT_PRESETS: &[(&str, u16)] = &[("compact", 208), ("auto", 288), ("tall", 416)];

pub(crate) async fn build_dashboard_data(
    state: &kernel::AppState,
    current: &kernel::auth::CurrentUser,
    period: Period,
    mut query_params: Vec<(String, String)>,
) -> Result<DashboardData, AppError> {
    let preferences = current.user.preferences();
    let hidden_sections = preferences.dashboard_hidden_sections();
    let order = preferences.dashboard_section_order();
    let mut keys = Vec::with_capacity(SECTIONS.len());
    for key in order
        .iter()
        .map(String::as_str)
        .chain(SECTIONS.iter().map(|section| section.key))
    {
        if SECTIONS.iter().any(|section| section.key == key) && !keys.contains(&key) {
            keys.push(key);
        }
    }
    let customizing = query_params.iter().any(|(key, _)| key == "customize");
    let mut sections: Vec<DashboardSectionData> = keys
        .into_iter()
        .filter_map(|key| {
            let definition = SECTIONS.iter().find(|section| section.key == key)?;
            let height_preset = preferences
                .dashboard_section_height(key)
                .filter(|value| HEIGHT_PRESETS.iter().any(|(preset, _)| value == preset))
                .unwrap_or_else(|| "auto".to_string());
            let height_px = HEIGHT_PRESETS
                .iter()
                .find(|(preset, _)| *preset == height_preset)
                .map_or(288, |(_, height)| *height);
            let col_span = if definition.width_toggle {
                preferences
                    .dashboard_section_width(key)
                    .filter(|width| width == "single" || width == "full")
                    .unwrap_or_else(|| definition.col_span.to_string())
            } else {
                definition.col_span.to_string()
            };
            Some(DashboardSectionData {
                key: key.to_string(),
                title_key: definition.title_key.to_string(),
                layout: DashboardSectionLayout {
                    col_span,
                    grow: definition.grow,
                    min_height: definition.min_height,
                    width_toggle: definition.width_toggle,
                },
                payload: Value::Null,
                hidden: hidden_sections.iter().any(|hidden| hidden == key),
                visible: true,
                collapsed: preferences.dashboard_section_collapsed(key),
                autofocus: query_params.iter().any(|(name, changed)| {
                    matches!(name.as_str(), "hidden_section" | "shown_section") && changed == key
                }),
                height_px,
                height_preset,
            })
        })
        .collect();
    let has_accounts: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM accounts WHERE family_id = $1 AND status IN ('draft', 'active'))")
        .bind(current.family.id)
        .fetch_one(&state.db)
        .await?;
    if has_accounts {
        let visible: Vec<&str> = sections
            .iter()
            .filter(|section| !section.hidden)
            .map(|section| section.key.as_str())
            .collect();
        let financial = financial_sections::build(state, current, &period, &visible).await?;
        let today = current.family.local_date(chrono::Utc::now());
        let family = FamilyScope::load(&state.db, current.family.id, today).await?;
        let statement = IncomeStatement::new(state.db.clone(), family, None);
        let mut payloads =
            widgets::build(&statement, current, &period, &query_params, &visible).await?;
        payloads.insert("balance_sheet".into(), financial.balance_sheet);
        payloads.insert("net_worth_chart".into(), financial.net_worth_chart);
        payloads.insert("investment_summary".into(), financial.investment_summary);
        for section in &mut sections {
            if let Some(payload) = payloads.remove(&section.key) {
                section.visible = match section.key.as_str() {
                    "outflows_donut" => payload["categories"]
                        .as_array()
                        .is_some_and(|v| !v.is_empty()),
                    "investment_summary" => !payload.is_null(),
                    _ => true,
                };
                section.payload = payload;
            }
        }
    }
    resolve_spending_category_params(state, current, &sections, &mut query_params).await?;
    Ok(DashboardData {
        today: current.family.local_date(chrono::Utc::now()),
        first_name: current
            .user
            .first_name
            .as_ref()
            .map(ToString::to_string)
            .unwrap_or_default(),
        has_accounts,
        period,
        query_params,
        customizing,
        two_column: preferences.dashboard_two_column(),
        hidden_sections,
        sections,
    })
}

pub(crate) fn section_keys(saved_order: &[String]) -> Vec<String> {
    let mut keys = Vec::new();
    for key in saved_order
        .iter()
        .map(String::as_str)
        .chain(SECTIONS.iter().map(|section| section.key))
    {
        if section_is_supported(key) && !keys.iter().any(|existing| existing == key) {
            keys.push(key.to_owned());
        }
    }
    keys
}

pub(crate) fn section_is_supported(key: &str) -> bool {
    SECTIONS.iter().any(|section| section.key == key)
}

pub(crate) fn parse_date(value: Option<&String>) -> Option<NaiveDate> {
    let value = value?;
    if value.len() != 10
        || value.as_bytes().get(4) != Some(&b'-')
        || value.as_bytes().get(7) != Some(&b'-')
    {
        return None;
    }
    NaiveDate::parse_from_str(value, "%Y-%m-%d")
        .ok()
        .filter(|date| date.year() > 0)
}

use chrono::Datelike;

/// Carries the spending filter as the widget resolved it: a selection covering every category
/// with spending is the unfiltered state, so it is dropped rather than re-sent by every other
/// control, where it would pin today's list and leave out categories another month adds.
async fn resolve_spending_category_params(
    state: &kernel::AppState,
    current: &kernel::auth::CurrentUser,
    sections: &[DashboardSectionData],
    query_params: &mut Vec<(String, String)>,
) -> Result<(), AppError> {
    let is_filter = |key: &str| key.trim_end_matches("[]") == "spending_category_ids";
    if !query_params.iter().any(|(key, _)| is_filter(key)) {
        return Ok(());
    }
    let spending = sections
        .iter()
        .find(|section| section.key == "spending_trend" && !section.hidden)
        .filter(|section| !section.payload.is_null());
    let resolved: Option<Vec<String>> = match spending {
        Some(section) => section.payload["spending_trend_data"]["category_ids"]
            .as_array()
            .map(|ids| {
                ids.iter()
                    .filter_map(|id| id.as_str().map(str::to_owned))
                    .collect()
            }),
        None => widgets::resolve_category_ids(state, current, query_params, true).await?,
    };
    query_params.retain(|(key, _)| !is_filter(key));
    query_params.extend(
        resolved
            .into_iter()
            .flatten()
            .map(|id| ("spending_category_ids[]".to_owned(), id)),
    );
    Ok(())
}
