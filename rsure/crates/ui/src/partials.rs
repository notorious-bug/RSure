//! The partials under `app/views/shared/` as functions returning `Html`.

use kernel::{
    money::Money,
    period::{Amount, Direction, Trend},
};
use rust_decimal::Decimal;

use crate::{
    ds::{
        controls::{Segment, SegmentedControl, Tabs},
        pill::Pill,
    },
    html::{Attrs, Html, content_tag, escape, to_query},
    i18n::t,
    icons::{Icon, icon},
};

/// `shared/_badge`: a pill whose tone follows the string colour (`success`, `error`, `warning`),
/// optionally pulsing.
pub fn badge(color: Option<&str>, pulse: bool, label: &str) -> Html {
    let tone = match color {
        Some("success") => "success",
        Some("error") => "error",
        Some("warning") => "warning",
        _ => "neutral",
    };
    let pill = Pill::new()
        .label(label)
        .tone(tone)
        .marker(false)
        .show_dot(false)
        .render();
    if pulse {
        Html(format!(
            "<span class=\"animate-pulse inline-flex\">{pill}</span>"
        ))
    } else {
        pill
    }
}

/// `shared/_color_avatar`.
pub fn color_avatar(name: Option<&str>, color: &str) -> Html {
    let letter = name
        .and_then(|n| n.chars().next())
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_else(|| "?".into());
    Html(format!(
        "<span data-color-avatar-target=\"avatar\" class=\"w-8 h-8 flex items-center justify-center rounded-full\" style=\"background-color: color-mix(in srgb, {c} 5%, white); border-color: color-mix(in srgb, {c} 10%, white); color: {c}\">{}</span>",
        escape(&letter),
        c = escape(color)
    ))
}

/// `shared/_color_badge`.
pub fn color_badge(name: Option<&str>, color: &str) -> Html {
    Html(format!(
        "<span data-color-badge-target=\"badge\" class=\"border text-sm font-medium px-3 py-1 rounded-full inline-flex items-center gap-2\" style=\"background-color: color-mix(in oklab, {c} 10%, transparent); border-color: color-mix(in oklab, {c} 10%, transparent); color: {c}\"><span class=\"size-1.5 rounded-full\" style=\"background-color: currentColor;\"></span><span data-color-badge-target=\"name\">{}</span></span>",
        escape(name.unwrap_or("?")),
        c = escape(color)
    ))
}

/// `shared/_form_errors`: the sentence of a model's error messages.
pub fn form_errors(full_messages: &[String]) -> Html {
    Html(format!(
        "<div class=\"flex items-center gap-2\">{}<p class=\"text-destructive text-sm\">{}</p></div>",
        Icon::new("alert-circle")
            .size("sm")
            .color("destructive")
            .render(),
        escape(&to_sentence(full_messages))
    ))
}

/// `Array#to_sentence` with the English connectors.
pub fn to_sentence(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [a, b] => format!("{a} and {b}"),
        [rest @ .., last] => format!("{}, and {last}", rest.join(", ")),
    }
}

/// Ruby's `Float#to_s` for the numbers the progress circle prints.
fn ruby_f64(value: f64) -> String {
    let text = format!("{value}");
    if text.contains('.') || text.contains('e') {
        text
    } else {
        format!("{text}.0")
    }
}

/// `shared/_progress_circle`.
pub fn progress_circle(progress: f64, radius: u32, stroke: u32, color: Option<&str>) -> Html {
    let circumference = std::f64::consts::PI * 2.0 * radius as f64;
    let percent = progress.clamp(0.0, 100.0);
    let offset = (100.0 - percent) * circumference / 100.0;
    let center = radius as f64 + stroke as f64 / 2.0;
    let center = if center.fract() == 0.0 {
        format!("{}", center as i64)
    } else {
        ruby_f64(center)
    };
    let size = radius * 2 + stroke;
    Html(format!(
        "<svg width=\"{size}\" height=\"{size}\"><!-- Background Circle --><circle class=\"fill-transparent stroke-current text-gray-300\" r=\"{radius}\" cx=\"{center}\" cy=\"{center}\" stroke-width=\"{stroke}\"></circle><!-- Foreground Circle --><circle class=\"fill-transparent\" style=\"stroke: {}\" r=\"{radius}\" cx=\"{center}\" cy=\"{center}\" stroke-width=\"{stroke}\" stroke-dasharray=\"{}\" stroke-dashoffset=\"{}\" transform=\"rotate(-90, {center}, {center})\"></circle></svg>",
        escape(color.unwrap_or("var(--color-blue-500)")),
        ruby_f64(circumference),
        ruby_f64(offset),
    ))
}

/// `shared/_text_tooltip`.
pub fn text_tooltip(text: &str) -> Html {
    Html(format!(
        "<div role=\"tooltip\" data-tooltip-target=\"tooltip\" class=\"tooltip bg-inverse text-sm px-1.5 py-1 rounded-md\"><div class=\"text-inverse font-normal max-w-[200px]\">{}</div></div>",
        escape(text)
    ))
}

/// `shared/_sparkline`: the `time-series-chart` host element. `series_json` is the series' JSON.
pub fn sparkline(series_json: &str, id: &str, stroke_width: u32) -> Html {
    let attrs = Attrs::new()
        .set("id", id)
        .set("class", "h-full w-full")
        .data("controller", "time-series-chart")
        .data("time-series-chart-data-value", series_json)
        .data("time-series-chart-stroke-width-value", stroke_width)
        .data("time-series-chart-use-labels-value", false)
        .data("time-series-chart-use-tooltip-value", false);
    content_tag("div", &attrs, &Html::default())
}

fn new_path(base: &str, params: &[(&str, Option<&str>)]) -> String {
    let params: Vec<(String, String)> = params
        .iter()
        .filter_map(|(k, v)| v.map(|v| (k.to_string(), v.to_string())))
        .collect();
    if params.is_empty() {
        base.to_string()
    } else {
        format!("{base}?{}", to_query(&params))
    }
}

/// `shared/_transaction_type_tabs`; `active_tab` is `expense`, `income` or `transfer`.
pub fn transaction_type_tabs(active_tab: &str, account_id: Option<&str>) -> Html {
    let segment = |icon_name: &str, label: &str, active: bool, href: String| {
        let content = Html(format!(
            "{}<span class=\"truncate\">{}</span>",
            icon(icon_name),
            escape(label)
        ));
        let mut segment = Segment::new_html(content)
            .href(&href)
            .class("min-w-0 gap-2")
            .data("turbo_frame", "modal");
        if active {
            segment = segment.active();
        }
        segment
    };
    let tab_data = |segment: Segment, nature: &str| {
        segment
            .data("action", "click->transaction-type-tabs#selectTab")
            .data("nature", nature)
            .data("transaction-type-tabs-target", "tab")
    };
    SegmentedControl::new()
        .full_width()
        .aria_label(&crate::i18n::t_or(
            "shared.transaction_tabs.aria",
            "Transaction type",
        ))
        .segment(tab_data(
            segment(
                "minus-circle",
                &t("shared.transaction_tabs.expense"),
                active_tab == "expense",
                new_path(
                    "/transactions/new",
                    &[("nature", Some("outflow")), ("account_id", account_id)],
                ),
            ),
            "outflow",
        ))
        .segment(tab_data(
            segment(
                "plus-circle",
                &t("shared.transaction_tabs.income"),
                active_tab == "income",
                new_path(
                    "/transactions/new",
                    &[("nature", Some("inflow")), ("account_id", account_id)],
                ),
            ),
            "inflow",
        ))
        .segment(segment(
            "arrow-right-left",
            &t("shared.transaction_tabs.transfer"),
            active_tab == "transfer",
            new_path("/transfers/new", &[("from_account_id", account_id)]),
        ))
        .render()
}

/// Inputs of `shared/_exchange_rate_tabs`. The two inputs are rendered by the caller.
#[derive(Clone, Debug)]
pub struct ExchangeRateTabs {
    pub controller_id: String,
    pub controller_key: String,
    pub help_text: String,
    pub convert_tab_label: String,
    pub calculate_rate_tab_label: String,
    pub destination_amount_label: String,
    pub exchange_rate_label: String,
    pub convert_input: Html,
    pub destination_input: Html,
}

impl ExchangeRateTabs {
    pub fn render(&self) -> Html {
        let id = &self.controller_id;
        let convert = Html(format!(
            "<div class=\"space-y-2 mb-3\">{}<div class=\"flex items-center justify-between p-2 bg-container-inset rounded text-sm\"><span class=\"text-secondary\">{}</span><span class=\"font-medium text-primary\" data-{id}-target=\"convertDestinationDisplay\">-</span></div></div>",
            self.convert_input,
            escape(&self.destination_amount_label),
        ));
        let calculate = Html(format!(
            "<div class=\"space-y-2 mb-3\"><div class=\"form-field\"><div class=\"form-field__body\"><label class=\"form-field__label\" for=\"{}_destination_amount\">{}</label>{}</div></div><div class=\"flex items-center justify-between p-2 bg-container-inset rounded text-sm\"><span class=\"text-secondary\">{}</span><span class=\"font-medium text-primary\" data-{id}-target=\"calculateRateDisplay\">-</span></div></div>",
            escape(&self.controller_key),
            escape(&self.destination_amount_label),
            self.destination_input,
            escape(&self.exchange_rate_label),
        ));
        let tabs = Tabs::new("convert")
            .button("convert", &self.convert_tab_label)
            .button("calculateRate", &self.calculate_rate_tab_label)
            .panel("convert", convert)
            .panel("calculateRate", calculate)
            .render();
        Html(format!(
            "<div class=\"hidden px-1 pt-2\" data-action=\"click-&gt;{id}#onExchangeRateTabClick\" data-{id}-target=\"exchangeRateContainer\"><p class=\"text-xs text-secondary mb-2\">{}</p>{tabs}</div>",
            escape(&self.help_text)
        ))
    }
}

fn comparison_suffix(comparison_label: Option<&str>) -> Option<String> {
    comparison_label
        .filter(|l| !l.is_empty())
        .map(|l| format!(" {l}"))
}

/// `shared/_trend_change`, with `value_text` formatting the change (money or a plain number).
pub fn trend_change<T: Amount>(
    trend: &Trend<T>,
    comparison_label: Option<&str>,
    value_text: impl Fn(T) -> String,
) -> Html {
    let color = trend.color();
    let suffix = comparison_suffix(comparison_label);
    if trend.direction() == Direction::Flat {
        return Html(format!(
            "<p class=\"text-sm privacy-sensitive\" style=\"color: {color}\">{}{}</p>",
            escape(&t("shared.trend_change.no_change")),
            escape(suffix.as_deref().unwrap_or(""))
        ));
    }
    let percent = if trend.percent().is_infinite() {
        String::new()
    } else {
        format!(
            "<span class=\"font-mono\">({}{})</span>",
            Icon::new(trend.icon())
                .size("sm")
                .color("current")
                .class("mb-0.5 inline")
                .render(),
            escape(&trend.percent_formatted())
        )
    };
    Html(format!(
        "<p class=\"text-sm privacy-sensitive\" style=\"color: {color}\"><span class=\"font-mono\">{}</span>{percent}<span class=\"text-secondary\">{}</span></p>",
        escape(&value_text(trend.value())),
        escape(suffix.as_deref().unwrap_or(""))
    ))
}

pub fn trend_change_money(trend: &Trend<Money>, comparison_label: Option<&str>) -> Html {
    trend_change(trend, comparison_label, |m| m.format())
}

/// A plain-number trend, rounded to two places.
pub fn trend_change_number(trend: &Trend<Decimal>, comparison_label: Option<&str>) -> Html {
    trend_change(trend, comparison_label, |d| {
        d.round_dp(2).normalize().to_string()
    })
}

/// `shared/_trend_figure`: the signed amount, its percentage, and an optional note.
pub fn trend_figure(trend: &Trend<Money>, note: Option<&str>, note_data: &Attrs) -> Html {
    let color = trend.color();
    let percent = trend.percent();
    let percent_text = if percent.is_finite() {
        format!("{percent:.1}%")
    } else {
        trend.percent_formatted()
    };
    let note = note
        .filter(|n| !n.is_empty())
        .map(|n| {
            format!(
                "<p class=\"text-xs text-secondary\"{note_data}>{}</p>",
                escape(n)
            )
        })
        .unwrap_or_default();
    Html(format!(
        "<p class=\"privacy-sensitive\" style=\"color: {color};\">{}</p><p class=\"text-xs privacy-sensitive\" style=\"color: {color};\" data-trend-percent=\"true\">({})</p>{note}",
        escape(&trend.value().format()),
        escape(&percent_text)
    ))
}
