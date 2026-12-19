//! The portfolio hub's figure sections (Sure's `portfolios/_kpi_card`, `_kpi_row`, `_performance`,
//! `_index_chart`, `_value_chart` and `_account_filter`, and the hint helpers of
//! `PortfoliosHelper`). The figures are read by the handler; this only formats them.

use analytics::portfolio::performance::Performance;
use chrono::NaiveDate;
use kernel::i18n::l_date;
use kernel::money::Money;
use kernel::period::{Period, Series, Trend};
use rust_decimal::Decimal;
use ui::ds::alert::Alert;
use ui::ds::overlays::{Menu, MenuItem, Trigger};
use ui::html::{Attrs, Html, escape};
use ui::i18n::{t, t_with};
use ui::icons::Icon;
use ui::partials::trend_change_money;
use uuid::Uuid;

use crate::portfolio::page::{Kpis, Returns};
use crate::web::holdings::views::percent;

/// One account the filter offers.
pub struct FilterAccount {
    pub id: Uuid,
    pub name: String,
}

/// What a KPI card shows: the three value types the card knows. None everywhere reads as "no
/// data": a missing figure is not a zero.
pub enum Figure<'a> {
    Money(Option<&'a Money>),
    Trend(Option<&'a Trend<Money>>),
    /// A fraction, where 0.21 means 21%.
    Rate(Option<Decimal>),
}

/// `portfolios/_kpi_card`.
pub fn kpi_card(icon: &str, label: &str, figure: Figure<'_>, hint: Option<&str>) -> Html {
    let body = match figure {
        Figure::Money(Some(money)) => format!(
            "<p class=\"text-xl font-semibold text-primary privacy-sensitive\">{}</p>",
            escape(&money.format())
        ),
        Figure::Rate(Some(rate)) => format!(
            "<p class=\"text-xl font-semibold text-primary privacy-sensitive\">{}</p>",
            escape(&percent(rate * Decimal::ONE_HUNDRED, 2))
        ),
        Figure::Trend(Some(trend)) => {
            let change = if trend.direction() == kernel::period::Direction::Flat {
                String::new()
            } else {
                format!(
                    " <span class=\"text-base font-normal\">({})</span>",
                    escape(&trend.percent_formatted())
                )
            };
            format!(
                "<p class=\"text-xl font-semibold privacy-sensitive\" style=\"color: {}\">{}{change}</p>",
                trend.color(),
                escape(&trend.value().format())
            )
        }
        _ => format!(
            "<p class=\"text-xl font-semibold text-secondary\">{}</p>",
            escape(&t("portfolios.kpi_row.no_data"))
        ),
    };
    let hint = hint
        .filter(|hint| !hint.is_empty())
        .map(|hint| {
            format!(
                "<p class=\"text-xs text-secondary mt-1\">{}</p>",
                escape(hint)
            )
        })
        .unwrap_or_default();
    Html(format!(
        "<div class=\"bg-container-inset rounded-lg p-4\">\
         <div class=\"flex items-center gap-2 mb-3\">{icon}<span class=\"text-sm text-secondary\">{label}</span></div>\
         {body}{hint}</div>",
        icon = Icon::new(icon).size("sm").render().0,
        label = escape(label),
    ))
}

/// `kpi_hint`: ordinarily just `label`; when an account has been withheld for want of an exchange
/// rate, or because units it transferred out had no price, it also says so, because a partial
/// figure that does not announce itself reads as a whole one.
pub fn kpi_hint(label: &str, unconvertible: usize, unpriced: usize) -> String {
    let mut parts = vec![label.to_string()];
    if unconvertible > 0 {
        parts.push(t_with(
            "portfolios.kpi_row.unconvertible_accounts",
            &[("count", &unconvertible)],
        ));
    }
    if unpriced > 0 {
        parts.push(t_with(
            "portfolios.kpi_row.unpriced_journal_accounts",
            &[("count", &unpriced)],
        ));
    }
    parts.join(" · ")
}

/// `kpi_day_change_hint`: only when some positions are left out of the day change.
pub fn kpi_day_change_hint((covered, total): (usize, usize)) -> Option<String> {
    (covered < total).then(|| {
        t_with(
            "portfolios.kpi_row.day_change_partial",
            &[("covered", &covered), ("total", &total)],
        )
    })
}

/// `kpi_unrealized_hint`: only when a position is left out of the unrealised P&L, for want of a
/// cost basis or of an exchange rate.
pub fn kpi_unrealized_hint(missing_cost_basis: usize, unconvertible: usize) -> Option<String> {
    let mut parts = Vec::new();
    if missing_cost_basis > 0 {
        parts.push(t_with(
            "portfolios.kpi_row.unrealized_missing_cost_basis",
            &[("count", &missing_cost_basis)],
        ));
    }
    if unconvertible > 0 {
        parts.push(t_with(
            "portfolios.kpi_row.unrealized_unconvertible",
            &[("count", &unconvertible)],
        ));
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

/// `portfolios/_kpi_row`: the six numbers that answer "how is the portfolio doing".
pub fn kpi_row(kpis: &Kpis, period: &Period, as_of: NaiveDate) -> Html {
    let comparison = period.comparison_label();
    let as_of_hint = kpi_hint(
        &t_with(
            "portfolios.kpi_row.as_of",
            &[("date", &l_date(as_of, "long"))],
        ),
        kpis.value_unconvertible,
        0,
    );
    let cards = [
        kpi_card(
            "briefcase",
            &t("portfolios.kpi_row.value"),
            Figure::Money(kpis.value.as_ref()),
            Some(&as_of_hint),
        ),
        kpi_card(
            "activity",
            &t("portfolios.kpi_row.day_change"),
            Figure::Trend(kpis.day_change.as_ref()),
            kpi_day_change_hint(kpis.day_change_coverage).as_deref(),
        ),
        kpi_card(
            "trending-up",
            &t("portfolios.kpi_row.unrealized_pnl"),
            Figure::Trend(kpis.unrealized.as_ref()),
            kpi_unrealized_hint(
                kpis.unrealized_missing_cost_basis,
                kpis.unrealized_unconvertible,
            )
            .as_deref(),
        ),
        // An account with no rate into the family currency is left out of this figure rather than
        // converted at parity, and so is one whose opening is unknown for an unpriced transfer
        // out, so the hint says how many were.
        kpi_card(
            "bar-chart-2",
            &t("portfolios.kpi_row.period_return"),
            Figure::Trend(kpis.period_return.as_ref()),
            Some(&kpi_hint(
                &comparison,
                kpis.period_return_unconvertible,
                kpis.period_return_unpriced,
            )),
        ),
        kpi_card(
            "wallet",
            &t("portfolios.kpi_row.net_contributions"),
            Figure::Money(kpis.net_contributions.as_ref()),
            Some(&comparison),
        ),
        kpi_card(
            "coins",
            &t("portfolios.kpi_row.income"),
            Figure::Money(kpis.income.as_ref()),
            Some(&t("portfolios.kpi_row.income_hint")),
        ),
    ];
    Html(format!(
        "<div class=\"grid grid-cols-1 md:grid-cols-2 lg:grid-cols-3 gap-4\">{}</div>",
        cards.map(|card| card.0).concat()
    ))
}

/// `portfolios/_performance`: what the portfolio returned over the period, as rates rather than
/// amounts. A figure withheld is not a figure of zero, so every missing one says "no data" and the
/// note above the cards says why some are missing.
pub fn performance(performance: &Performance, returns: &Returns) -> Html {
    let mut incomplete = String::new();
    if performance.rate_missing() || !performance.suppressed_dates().is_empty() {
        let mut items = String::new();
        if performance.rate_missing() {
            items.push_str(&format!(
                "<li>{}</li>",
                escape(&t("portfolios.performance.rate_missing"))
            ));
        }
        let suppressed = performance.suppressed_dates().len();
        if suppressed > 0 {
            items.push_str(&format!(
                "<li>{}</li>",
                escape(&t_with(
                    "portfolios.performance.suppressed_days",
                    &[("count", &suppressed)],
                ))
            ));
        }
        let alert = Alert::new()
            .title(&t("portfolios.performance.incomplete_title"))
            .variant("warning")
            .content(Html(format!(
                "<ul class=\"text-xs text-secondary space-y-1\">{items}</ul>"
            )))
            .render();
        incomplete = format!("<div class=\"px-4\">{}</div>", alert.0);
    }

    // Time-weighted only when every account's flows are known. A valuation-tracked account's
    // deposits chain as return, so with one in scope the same figure is a change in value and is
    // labelled as one.
    let known = performance.flows_known();
    let ambiguous = performance
        .money_weighted_return_ambiguous()
        .then(|| t("portfolios.performance.mwr_ambiguous_hint"));
    let join = |parts: Vec<String>| parts.join(" ");
    let cards = [
        kpi_card(
            "trending-up",
            &t(if known {
                "portfolios.performance.twr"
            } else {
                "portfolios.performance.value_return"
            }),
            Figure::Rate(returns.twr),
            Some(&t(if known {
                "portfolios.performance.twr_hint"
            } else {
                "portfolios.performance.value_return_hint"
            })),
        ),
        kpi_card(
            "calendar",
            &t(if known {
                "portfolios.performance.annualized_twr"
            } else {
                "portfolios.performance.annualized_value_return"
            }),
            Figure::Rate(returns.annualized_twr),
            Some(&t("portfolios.performance.annualized_hint")),
        ),
        // Withheld entirely for a valuation-only scope: without trade or transfer records the
        // external flows are unknown, and an XIRR over them would be a fabrication. Flows that
        // change sign more than once can fit more than one rate; the figure is still shown, and
        // both cards say it may be one of several.
        kpi_card(
            "user",
            &t("portfolios.performance.mwr"),
            Figure::Rate(returns.mwr),
            Some(&join(
                [
                    Some(t("portfolios.performance.mwr_hint")),
                    ambiguous.clone(),
                ]
                .into_iter()
                .flatten()
                .collect(),
            )),
        ),
        kpi_card(
            "calendar-clock",
            &t("portfolios.performance.annualized_mwr"),
            Figure::Rate(returns.annualized_mwr),
            Some(&join(
                [
                    Some(t("portfolios.performance.annualized_hint")),
                    ambiguous.filter(|_| returns.annualized_mwr.is_some()),
                ]
                .into_iter()
                .flatten()
                .collect(),
            )),
        ),
        kpi_card(
            "activity",
            &t("portfolios.performance.volatility"),
            Figure::Rate(returns.volatility),
            Some(&t("portfolios.performance.volatility_hint")),
        ),
        kpi_card(
            "trending-down",
            &t("portfolios.performance.max_drawdown"),
            Figure::Rate(returns.max_drawdown),
            Some(&t("portfolios.performance.max_drawdown_hint")),
        ),
    ];
    Html(format!(
        "<div id=\"portfolio-performance\" class=\"space-y-4\">{incomplete}\
         <div class=\"grid grid-cols-1 md:grid-cols-2 lg:grid-cols-3 gap-4\">{}</div></div>",
        cards.map(|card| card.0).concat()
    ))
}

/// `portfolios/_index_chart`: the return as a line with the effect of deposits removed, rebased on
/// 100 at the start of the period. The numbers are index levels, not money.
pub fn index_chart(series: &Series<Decimal>, flows_known: bool) -> Html {
    Html(format!(
        "<div id=\"portfolio-index-chart\"><div class=\"space-y-2 px-4\">\
         <p class=\"text-sm text-secondary\">{explainer}</p></div>\
         <div id=\"portfolioIndexChart\" class=\"w-full h-52 privacy-sensitive\" \
         data-controller=\"time-series-chart\" data-time-series-chart-data-value=\"{data}\"></div></div>",
        explainer = escape(&t(if flows_known {
            "portfolios.index_chart.explainer"
        } else {
            "portfolios.index_chart.explainer_value_return"
        })),
        data = escape(&series.as_json().to_string()),
    ))
}

/// `portfolios/_value_chart`: the portfolio value as of the last point, and the chart. Without a
/// figure there is nothing to date; the chart area says why.
pub fn value_chart(series: &Series<Money>, period: &Period, as_of: NaiveDate) -> Html {
    let mut out = String::from("<div id=\"portfolio-value-chart\">");
    if let Some(trend) = series.trend() {
        let date = series.values().last().map_or(as_of, |point| point.date);
        out.push_str(&format!(
            "<div class=\"space-y-2 px-4\">\
             <p class=\"text-primary -space-x-0.5 text-3xl font-medium privacy-sensitive\">{value}</p>{change}\
             <p class=\"text-xs text-secondary\">{as_of}</p></div>",
            value = escape(&trend.current().format()),
            change = trend_change_money(&trend, Some(&period.comparison_label())).0,
            as_of = escape(&t_with(
                "portfolios.value_chart.as_of",
                &[("date", &l_date(date, "long"))],
            )),
        ));
    }
    if series.values().len() >= 2 {
        out.push_str(&format!(
            "<div id=\"portfolioValueChart\" class=\"w-full h-52 privacy-sensitive\" \
             data-controller=\"time-series-chart\" data-time-series-chart-data-value=\"{}\"></div>",
            escape(&series.as_json().to_string())
        ));
    } else {
        out.push_str(&format!(
            "<div class=\"w-full flex items-center justify-center py-10\">\
             <p class=\"text-secondary text-sm\">{}</p></div>",
            escape(&t("portfolios.value_chart.no_data"))
        ));
    }
    out.push_str("</div>");
    Html(out)
}

/// `portfolios/_account_filter`: narrows every section to one account. Built like the period
/// picker: a flat list of links that re-render the sections frame and advance the address bar, so a
/// refresh or a shared link keeps the filter. `href` builds an option's link; None is "all accounts".
pub fn account_filter(
    accounts: &[FilterAccount],
    selected: Option<Uuid>,
    frame: &str,
    href: impl Fn(Option<Uuid>) -> String,
) -> Html {
    let selected_label = selected
        .and_then(|id| accounts.iter().find(|account| account.id == id))
        .map_or_else(|| t("portfolios.account_filter.all"), |a| a.name.clone());
    let trigger = Trigger::Custom {
        attrs: Attrs::new()
            .set("type", "button")
            .set("class", "inline-flex items-center gap-1.5 bg-container border border-secondary font-medium rounded-lg pl-3 pr-2 py-2 text-sm cursor-pointer text-primary hover:bg-container-inset-hover focus:outline-hidden focus:ring-0")
            .aria(
                "label",
                t_with(
                    "portfolios.account_filter.aria_label",
                    &[("account", &selected_label)],
                ),
            ),
        content: Html(format!(
            "<span class=\"whitespace-nowrap truncate max-w-48\">{}</span>{}",
            escape(&selected_label),
            Icon::new("chevron-down").size("sm").render().0
        )),
    };
    let mut menu = Menu::new()
        .variant("button")
        .placement("bottom-end")
        .max_height("18rem")
        .button(trigger);
    let options = std::iter::once((None, t("portfolios.account_filter.all"))).chain(
        accounts
            .iter()
            .map(|account| (Some(account.id), account.name.clone())),
    );
    for (id, name) in options {
        let item_selected = id == selected;
        menu = menu.item(
            MenuItem::new("link")
                .text(&name)
                .href(&href(id))
                .frame(frame)
                .selected(item_selected)
                .data(
                    "turbo_action",
                    if item_selected { "replace" } else { "advance" },
                ),
        );
    }
    menu.render()
}
