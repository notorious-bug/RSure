//! Sure's `UI::Account::Chart` loan branch: the loan balance chart in the account page's chart card.
//! The card keeps its own figure and period picker; this module supplies the card's title and the
//! body below the trend line, which is the recorded balance, the schedule and the projection on one
//! axis, the projection's cards, and the legend. A loan without a schedule, or a payload that fails
//! to build, keeps the time-series chart every account has.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use kernel::AppState;
use kernel::db::Db;
use kernel::hooks::{AccountChartBody, AccountChartContext, Hooks};
use kernel::models::AccountableType;
use kernel::money::Money;
use kernel::period::{Period, Trend};
use rust_decimal::Decimal;
use uuid::Uuid;

use super::tabs;
use crate::engine::payoff_chart::{
    ChartPeriod, PayoffChart, PayoffChartError, PayoffChartPayload, WINDOW_KEYS, window_options,
};
use crate::loan::Loan;
use ui::html::escape;
use ui::i18n::{t, t_with};

pub fn register(hooks: &mut Hooks) {
    register_with(hooks, Arc::new(DatabasePayloads));
}

/// The boxed future of a payload build.
pub type PayloadFuture<'a> =
    Pin<Box<dyn Future<Output = Result<Option<PayoffChartPayload>, PayoffChartError>> + Send + 'a>>;

/// Where the chart card gets its payload. The page uses [`DatabasePayloads`]; a test registers its own
/// to count builds or make one fail, where Sure's tests stub `Loan::PayoffChart#payload`.
pub trait PayloadSource: Send + Sync + 'static {
    fn payload<'a>(&'a self, chart: &'a PayoffChart<'_>, db: &'a Db) -> PayloadFuture<'a>;
}

/// The payload `PayoffChart` builds from the database.
pub struct DatabasePayloads;

impl PayloadSource for DatabasePayloads {
    fn payload<'a>(&'a self, chart: &'a PayoffChart<'_>, db: &'a Db) -> PayloadFuture<'a> {
        Box::pin(chart.payload(db))
    }
}

/// `register` with the payload source the card reads.
pub fn register_with(hooks: &mut Hooks, source: Arc<dyn PayloadSource>) {
    hooks.set_account_chart_body(AccountableType::Loan, move |state, context| {
        let source = Arc::clone(&source);
        async move { render(source.as_ref(), state, context).await }
    });
}

/// The loan chart's body for the account page's chart card, or `None` for the time-series chart.
async fn render(
    source: &dyn PayloadSource,
    state: AppState,
    context: AccountChartContext,
) -> anyhow::Result<Option<AccountChartBody>> {
    let Some(loan) = tabs::load(
        &state.db,
        context.family_id,
        context.account_id,
        context.today,
    )
    .await?
    else {
        return Ok(None);
    };
    let window = window(&context.period);
    let locale = kernel::i18n::current_locale();
    // The Extra repayments tab's extra, when the request applies one, is the chart's extra line.
    let extra = tabs::extra_repayments::extra_from_query(
        &context.query,
        tabs::extra_repayments::currency_of(&loan),
    );
    let extra_projection = match extra.amount() {
        Some(amount) => {
            match loan.payoff_projection(context.today, Some(amount), extra.frequency()) {
                Ok(projection) => Some(projection),
                Err(error) => {
                    tracing::error!(%error, "loan extra projection failed");
                    return Ok(None);
                }
            }
        }
        None => None,
    };
    let mut chart = PayoffChart::new(&loan, context.today, &locale).with_period(&window);
    if let Some(projection) = extra_projection.as_ref() {
        chart = chart.with_extra_projection(projection);
    }
    let payload = match source.payload(&chart, &state.db).await {
        Ok(Some(payload)) => payload,
        Ok(None) => return Ok(None),
        Err(error) => {
            // The time-series chart stands in for a loan whose projection cannot be built.
            tracing::error!(%error, "loan payoff chart payload failed");
            return Ok(None);
        }
    };
    let periods = window_options(context.today)
        .into_iter()
        .map(|(key, label)| (key.to_string(), label))
        .collect();
    // A saved period the chart does not offer shows the whole life, so the picker reads All.
    let selected_period_key = match context.period.key() {
        Some(key) if WINDOW_KEYS.contains(&key) => None,
        _ => Some("all_time".to_string()),
    };
    let link_params = if extra.applied() {
        vec![
            ("tab".to_string(), "extra_repayments".to_string()),
            (
                "extra_payment[amount]".to_string(),
                extra.input().to_string(),
            ),
            (
                "extra_payment[frequency]".to_string(),
                extra.frequency().to_string(),
            ),
        ]
    } else {
        Vec::new()
    };
    Ok(Some(AccountChartBody {
        title: t("UI.account.chart.title.loan_remaining_balance"),
        html: body(context.account_id, &payload)?,
        periods: Some(periods),
        selected_period_key,
        link_params,
        change: change(&state.db, &loan, context.account_id).await?,
    }))
}

/// The change line: today's balance against the amount borrowed, whatever window is picked (Sure's
/// `UI::Account::Chart#trend` for a loan). A loan is a liability, so a fall is the favourable way.
async fn change(
    db: &Db,
    loan: &Loan,
    account: Uuid,
) -> anyhow::Result<Option<(Trend<Money>, String)>> {
    let Some(original) = loan.original_balance() else {
        return Ok(None);
    };
    let balance: Option<(Decimal, String)> =
        sqlx::query_as("SELECT balance, currency FROM accounts WHERE id = $1")
            .bind(account)
            .fetch_optional(db)
            .await?;
    let Some((balance, currency)) = balance else {
        return Ok(None);
    };
    let Ok(current) = Money::try_new(balance, &currency) else {
        return Ok(None);
    };
    Ok(Some((
        Trend::new(current, Some(original), Some("down")),
        t("UI.account.chart.loan.since_start"),
    )))
}

/// The chart's window: the requested period when the loan chart offers it, else the whole life
/// (Sure's `Loan::PayoffChart` window options, which a saved period outside them does not keep).
fn window(period: &Period) -> ChartPeriod {
    let key = period
        .key()
        .filter(|key| WINDOW_KEYS.contains(key))
        .unwrap_or("all_time");
    ChartPeriod::new(Some(key), period.start_date(), period.end_date())
}

/// The loan chart's body: the projection's cards, the mount, the legend and the description.
pub fn body(account: Uuid, payload: &PayoffChartPayload) -> anyhow::Result<String> {
    let currency = payload.currency.as_str();
    let cards = projection_cards(payload, currency);
    let data = serde_json::to_string(payload)?;
    let mount = format!(
        "<div class=\"h-64 px-4\">\
         <div id=\"loan_chart_account_{account}\" class=\"w-full h-full privacy-sensitive text-primary\" \
              data-controller=\"loan-payoff-chart\" \
              data-loan-payoff-chart-data-value=\"{data}\"></div>\
         </div>",
        data = escape(&data),
    );
    Ok(format!(
        "<div class=\"px-4 mb-2 grid grid-cols-2 gap-2\">{cards}</div>\
         {mount}\
         {legend}\
         <p class=\"sr-only privacy-sensitive\">{description}</p>",
        legend = legend(payload),
        description = escape(&payload.aria_description),
    ))
}

/// The projection's figures: the payoff date and the interest saved with the basis they compare on,
/// or the notice that the repayment does not clear the loan.
fn projection_cards(payload: &PayoffChartPayload, currency: &str) -> String {
    if let Some(date) = payload.projected_payoff_date {
        let projected = format!(
            "{}<span class=\"block text-xs text-secondary mt-1\">{}</span>",
            escape(&kernel::i18n::l_date(date, "long")),
            escape(&schedule_comparison(payload.months_saved.unwrap_or(0))),
        );
        let interest_saved = money_from_float(payload.interest_saved.unwrap_or(0.0), currency);
        format!(
            "{}{}<p class=\"col-span-2 text-xs text-secondary\">{}</p>",
            summary_card(&t("UI.account.chart.loan.projected_payoff"), &projected),
            summary_card(
                &t("UI.account.chart.loan.interest_saved"),
                &escape(&interest_saved.format()),
            ),
            escape(&t("UI.account.chart.loan.projection_basis")),
        )
    } else if !payload.projected.is_empty() {
        let balloon = money_from_float(payload.balloon.unwrap_or(0.0), currency);
        format!(
            "<p class=\"col-span-2 text-sm text-secondary\">{}</p>",
            escape(&t_with(
                "UI.account.chart.loan.not_converged",
                &[("balloon", &balloon.format() as &dyn std::fmt::Display)],
            )),
        )
    } else {
        String::new()
    }
}

/// `UI::Account::Chart#loan_schedule_comparison`: how many months sooner the projection pays off.
fn schedule_comparison(months: i64) -> String {
    if months == 0 {
        return t("UI.account.chart.loan.on_schedule");
    }
    let key = if months == 1 {
        "UI.account.chart.loan.months_saved.one"
    } else {
        "UI.account.chart.loan.months_saved.other"
    };
    t_with(key, &[("count", &months as &dyn std::fmt::Display)])
}

/// The legend: one entry per line the payload draws, and the two shares under the scheduled line.
fn legend(payload: &PayoffChartPayload) -> String {
    let visible = |series: &'static str| payload.visible.contains(&series);
    let mut items = String::new();
    let lines = [
        ("actual", &payload.labels.actual, "--color-success", false),
        (
            "scheduled",
            &payload.labels.scheduled,
            "--color-destructive",
            true,
        ),
        (
            "projected",
            &payload.labels.projected,
            "--color-success",
            true,
        ),
        (
            "extra",
            payload
                .labels
                .extra
                .as_ref()
                .unwrap_or(&payload.labels.projected),
            "--color-info",
            true,
        ),
    ];
    for (series, label, token, dashed) in lines {
        if !visible(series) || (series == "extra" && payload.labels.extra.is_none()) {
            continue;
        }
        items.push_str(&format!(
            "<li class=\"flex items-center gap-1.5\">\
             <span class=\"inline-block w-4 h-0 border-t-2 {dashed_class}\" \
                   style=\"border-color: var({token});\" aria-hidden=\"true\"></span>{label}</li>",
            dashed_class = if dashed { "border-dashed" } else { "" },
            label = escape(label),
        ));
    }
    if visible("scheduled") {
        items.push_str(&share_item(
            &payload.labels.interest_share,
            "--color-warning",
            true,
        ));
        items.push_str(&share_item(
            &payload.labels.principal_share,
            "--color-info",
            false,
        ));
    }
    format!(
        "<ul class=\"flex flex-wrap gap-x-4 gap-y-1 px-4 pt-2 pb-4 text-xs text-secondary\" \
             aria-label=\"{}\">{items}</ul>",
        escape(&t("UI.account.chart.loan.legend")),
    )
}

/// One share's legend entry: hatched for interest, a solid tint for principal, each bordered in its
/// own colour, as the chart shades them.
fn share_item(label: &str, token: &str, hatched: bool) -> String {
    let fill = if hatched {
        format!(
            "background: repeating-linear-gradient(45deg, var({token}) 0 1.5px, transparent 1.5px 4px);"
        )
    } else {
        format!("background: var({token}); opacity: 0.4;")
    };
    format!(
        "<li class=\"flex items-center gap-1.5\">\
         <span class=\"inline-block w-3 h-3 rounded-sm border\" \
               style=\"border-color: var({token}); {fill}\" aria-hidden=\"true\"></span>{}</li>",
        escape(label),
    )
}

fn summary_card(title: &str, content: &str) -> String {
    tabs::summary_card(title, content)
}

fn money_from_float(amount: f64, currency: &str) -> Money {
    let amount = Decimal::from_f64_retain(amount).unwrap_or_default();
    Money::new(amount, currency)
}
