//! The income plan (`bills/paycheck.html.erb`, `GET /bills?view=paycheck`): the income schedule, a
//! warning when the cash cannot reach the next payday, then one surface holding every upcoming pay
//! period in turn. The planner's figures are the source of each number here; the helpers in
//! `helper` split the plan into its periods and bridge.

use kernel::AppError;
use kernel::auth::CurrentUser;
use kernel::db::Db;
use kernel::i18n::{l_date, t, t_with};
use kernel::models::{RecurringOccurrence, RecurringTransaction};
use ui::ds::link::Link;
use ui::ds::simple::EmptyState;
use ui::html::{Html, escape};
use uuid::Uuid;

use super::controller::{family_currency, internal, load_rules};
use super::data;
use super::helper::{self, paycheck_plan_sections};
use super::overview;
use super::partials;
use super::paycheck_bridge;
use super::paycheck_income::{self, IncomeSeries};
use super::paycheck_period;
use super::row::Row;
use crate::engine::occurrence_generator::Clock;
use crate::engine::paycheck_planner::{PaycheckPlanner, Period};

/// The periods the page plans across (`plan` with its default `periods_limit: 3`).
pub const PLAN_PERIODS: usize = 3;

/// `GET /bills?view=paycheck`.
pub async fn page(
    db: &Db,
    current: &CurrentUser,
    query: &[(String, String)],
    clock: Clock,
) -> Result<Html, AppError> {
    let _ = query;
    let family = current.family.id;
    let currency = family_currency(current);
    let today = clock.today;

    let mut planner = PaycheckPlanner::new(db, &current.family, today);
    // An empty plan (no periods to spread anything across) renders as no plan.
    let plan: Option<Vec<Period>> = planner
        .plan(PLAN_PERIODS)
        .await
        .map_err(internal)?
        .filter(|periods| !periods.is_empty());
    let plan_unconvertible = planner.unconvertible_count();

    let income_series: Vec<RecurringTransaction> = sqlx::query_as(
        "SELECT * FROM recurring_transactions \
         WHERE family_id = $1 AND bill_type = 'income' AND status NOT IN ('suggested', 'ended') \
         ORDER BY name",
    )
    .bind(family)
    .fetch_all(db)
    .await
    .map_err(internal)?;

    let next_occurrences: Vec<RecurringOccurrence> = planner
        .next_income_by_series()
        .await
        .map_err(internal)?
        .into_values()
        .collect();
    let next_rows = rows_of(db, family, next_occurrences, today, &currency).await?;

    let mut incomes = Vec::with_capacity(income_series.len());
    for series in income_series {
        let rules = load_rules(db, series.id).await?;
        let merchant_name = merchant_name(db, series.merchant_id).await?;
        let next = next_rows
            .iter()
            .find(|row| row.series.id == series.id)
            .cloned();
        incomes.push(IncomeSeries {
            series,
            merchant_name,
            rules,
            next,
        });
    }
    let headline = next_income_headline(&next_rows, &currency);

    let mut body = partials::view_switcher("paycheck");
    if !incomes.is_empty() {
        body.push_str(&paycheck_income::render(&incomes, headline.as_deref()));
    }

    match &plan {
        None => {
            let action = Link::new()
                .text(&t("bills.paycheck.empty.action"))
                .icon("plus")
                .variant("primary")
                .href("/recurring_transactions/new?income=true")
                .frame("modal")
                .render();
            let state = EmptyState::new("calendar-clock", &t("bills.paycheck.empty.title"))
                .description(&t("bills.paycheck.empty.description"))
                .action(Html(format!(
                    "<div class=\"flex flex-wrap items-center justify-center gap-2\">{}</div>",
                    action.0
                )))
                .render();
            body.push_str(&card(&state.0));
        }
        Some(periods) if periods.iter().all(|period| period.items.is_empty()) => {
            let last = periods.last().map_or(today, |period| period.ends_on);
            let state = EmptyState::new("circle-check", &t("bills.paycheck.all_clear.title"))
                .description(&t_with(
                    "bills.paycheck.all_clear.description",
                    &[("date", &l_date(last, "long"))],
                ))
                .render();
            body.push_str(&card(&state.0));
        }
        Some(periods) => {
            let sections = paycheck_plan_sections(periods);
            if let Some(period) = sections.shortfall {
                body.push_str(&paycheck_bridge::shortfall(period, &currency));
            } else if let Some(period) = sections.bridge_note {
                body.push_str(&paycheck_bridge::render(period, &currency, today));
            }

            let last_index = sections.periods.len().saturating_sub(1);
            let mut timeline = String::new();
            for (index, period) in sections.periods.iter().enumerate() {
                timeline.push_str(&paycheck_period::render(
                    period,
                    &currency,
                    index == 0,
                    index == last_index,
                    today,
                ));
            }
            body.push_str(&format!(
                "<div class=\"bg-container rounded-xl shadow-border-xs\">{timeline}</div>"
            ));

            if plan_unconvertible > 0 {
                body.push_str(&format!(
                    "<p class=\"text-xs text-secondary\">{}</p>",
                    escape(&t_with(
                        "bills.paycheck.unconvertible",
                        &[("count", &plan_unconvertible)]
                    ))
                ));
            }
        }
    }

    Ok(Html(format!(
        "<div class=\"space-y-4 pb-6 lg:pb-12\">{body}</div>"
    )))
}

/// A card around one state of the page.
fn card(inner: &str) -> String {
    format!("<div class=\"bg-container rounded-xl shadow-border-xs p-4\">{inner}</div>")
}

/// The rows of the next arrivals, through the bills' row builder.
async fn rows_of(
    db: &Db,
    family: Uuid,
    occurrences: Vec<RecurringOccurrence>,
    today: chrono::NaiveDate,
    currency: &str,
) -> Result<Vec<Row>, AppError> {
    data::rows_for(db, family, occurrences, today, currency)
        .await
        .map_err(internal)
}

/// The merchant's name, the fallback for a series with no typed name.
async fn merchant_name(db: &Db, merchant: Option<Uuid>) -> Result<Option<String>, AppError> {
    let Some(id) = merchant else {
        return Ok(None);
    };
    sqlx::query_scalar("SELECT name FROM merchants WHERE id = $1")
        .bind(id)
        .fetch_optional(db)
        .await
        .map_err(internal)
}

/// `@next_income`: the arrivals on the first income date and their total, as the income line.
/// `None` when no declared income has an arrival.
fn next_income_headline(next_rows: &[Row], currency: &str) -> Option<String> {
    let first = next_rows.iter().map(|row| row.occurrence.due_on).min()?;
    let same_day: Vec<&Row> = next_rows
        .iter()
        .filter(|row| row.occurrence.due_on == first)
        .collect();
    let (total, _) = overview::total_of(&same_day, currency, |row| row.converted_expected);
    let total = total.map(|money| ui::helpers::format_money(Some(&money)).unwrap_or_default());
    let single = match same_day.as_slice() {
        [only] => Some((only.display_name(), helper::frequency_label(only))),
        _ => None,
    };
    Some(helper::paycheck_income_headline(
        single
            .as_ref()
            .map(|(name, cadence)| (name.as_str(), cadence.as_str())),
        same_day.len(),
        first,
        total.as_deref(),
    ))
}
