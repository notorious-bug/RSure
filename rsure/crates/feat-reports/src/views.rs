//! Presentation models and templates for the Reports page and print view.

use askama::Template;
use chrono::NaiveDate;
use ui::{
    ds::{
        disclosure::{Disclosure, disclosure_chevron},
        link::Link,
        table::{Column, Table},
    },
    html::{Html, escape},
    i18n::{t, t_with},
    icons::Icon,
};

#[derive(Clone, Debug, Default)]
pub struct ReportView {
    pub period_type: String,
    pub start_date: NaiveDate,
    pub end_date: NaiveDate,
    pub period_label: String,
    pub tabs: Vec<ReportLink>,
    pub previous_url: Option<String>,
    pub next_url: Option<String>,
    pub today_url: String,
    pub picker_url: String,
    pub print_url: String,
    pub export_url: String,
    pub query_params: Vec<(String, String)>,
    pub has_transactions: bool,
    pub exchange_rate_notes: Html,
    pub savings_rate: i64,
    pub summary: Vec<Metric>,
    pub monthly_trends: Option<TableView>,
    pub sections: Vec<ReportSection>,
    pub family_name: String,
    pub generated_date: NaiveDate,
    pub tags: Vec<FilterOption>,
    pub picker_links: Vec<ReportLink>,
    pub picker_previous_url: Option<String>,
    pub picker_next_url: Option<String>,
    pub picker_label: String,
    pub filters: Vec<FilterField>,
    pub alert: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct ReportLink {
    pub label: String,
    pub href: String,
    pub active: bool,
}

#[derive(Clone, Debug, Default)]
pub struct FilterOption {
    pub parent_id: Option<String>,
    pub value: String,
    pub label: String,
    pub checked: bool,
}

#[derive(Clone, Debug, Default)]
pub struct FilterField {
    pub name: String,
    pub label: String,
    pub value: String,
    pub kind: String,
    pub options: Vec<FilterOption>,
}

#[derive(Clone, Debug, Default)]
pub struct Metric {
    pub label: String,
    pub value: String,
    pub change: Option<String>,
    pub tone: String,
    pub description: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct ReportSection {
    pub key: String,
    pub title: String,
    pub collapsed: bool,
    pub body: SectionBody,
}

#[derive(Clone, Debug)]
pub enum SectionBody {
    NetWorth {
        metrics: Vec<Metric>,
        chart: Option<ChartView>,
        assets: TableView,
        liabilities: TableView,
    },
    Trends {
        monthly: TableView,
        trend: Option<TrendView>,
        averages: Vec<Metric>,
    },
    Breakdown {
        tables: Vec<TableView>,
        trend: Option<TrendView>,
    },
    BiggestExpenses {
        table: TableView,
        limits: Vec<ReportLink>,
    },
    Budget {
        items: Vec<BudgetItem>,
    },
    Investments {
        metrics: Vec<Metric>,
        tables: Vec<TableView>,
        gains: Vec<GainView>,
    },
    InvestmentFlows {
        metrics: Vec<Metric>,
    },
    Spending {
        summary: String,
        chart: Option<ChartView>,
        changes: Vec<SpendingChange>,
        comparable: bool,
    },
}

impl Default for SectionBody {
    fn default() -> Self {
        Self::Breakdown {
            tables: Vec::new(),
            trend: None,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct GainView {
    pub treatment: String,
    pub label: String,
    pub total: String,
    pub unrealized: String,
    pub realized: String,
    pub notice: Option<String>,
    pub realized_taxable: bool,
    pub holdings: Vec<GainItem>,
    pub sales: Vec<GainItem>,
}

#[derive(Clone, Debug, Default)]
pub struct GainItem {
    pub ticker: String,
    pub amount: String,
    pub tone: String,
    pub date: String,
}

#[derive(Clone, Debug, Default)]
pub struct TrendView {
    pub options: Vec<FilterOption>,
    pub granularity: Vec<ReportLink>,
    pub chart: Option<ChartView>,
    pub table: Option<TableView>,
}

#[derive(Clone, Debug, Default)]
pub struct TableView {
    pub total: String,
    pub title: String,
    pub headers: Vec<String>,
    pub rows: Vec<TableRow>,
    pub sort_url: Option<String>,
    pub count_sort_url: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct TableRow {
    pub print_trend: Option<(NaiveDate, rust_decimal::Decimal, rust_decimal::Decimal)>,
    pub cells: Vec<String>,
    pub href: Option<String>,
    pub indented: bool,
    pub entry_count: usize,
    pub category_icon: Option<String>,
    pub category_color: Option<String>,
    pub id: Option<String>,
    pub badge: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct ChartView {
    pub controller: String,
    pub data: String,
    pub labels: String,
}

#[derive(Clone, Debug, Default)]
pub struct BudgetItem {
    pub name: String,
    pub spent: String,
    pub budgeted: String,
    pub remaining: String,
    pub percent: f64,
}

#[derive(Clone, Debug, Default)]
pub struct SpendingChange {
    pub name: String,
    pub change: String,
    pub href: String,
    pub width: f64,
    pub negative: bool,
}

#[derive(Template)]
#[template(path = "reports/index.html")]
struct IndexTemplate<'a> {
    report: &'a ReportView,
    title: String,
    subtitle: String,
    print_label: String,
    print_icon: Html,
    tabs: Html,
    filter_controls: Html,
    body: Html,
}

#[derive(Template)]
#[template(path = "reports/section.html")]
struct SectionTemplate<'a> {
    section: &'a ReportSection,
    disclosure: Html,
    aria_label: String,
}

#[derive(Template)]
#[template(path = "reports/metrics.html")]
struct MetricsTemplate<'a> {
    cards: Vec<SummaryCard<'a>>,
}

struct SummaryCard<'a> {
    metric: &'a Metric,
    icon: Html,
    change_icon: Html,
    budget_bar: Html,
}

#[derive(Template)]
#[template(path = "reports/picker.html")]
struct PickerTemplate<'a> {
    label: &'a str,
    grid_columns: &'static str,
    previous: Html,
    next: Html,
    options: Vec<Html>,
}

#[derive(Template)]
#[template(path = "reports/print.html")]
struct PrintTemplate<'a> {
    report: &'a ReportView,
    title: String,
    generated: String,
    summary_title: String,
    summary: Html,
    sections: Html,
    period: String,
    footer: String,
}

fn render_template(template: impl Template) -> Html {
    Html::raw(template.render().expect("Reports template rendering"))
}

fn icon_link(href: &str, icon: &str, label: &str) -> Html {
    let (key, shortcut) = if icon == "chevron-left" {
        ("ArrowLeft", "←")
    } else {
        ("ArrowRight", "→")
    };
    let tooltip = t_with(
        "reports.index.shortcut_hint",
        &[("action", &label), ("key", &shortcut)],
    );
    let trigger = Link::new()
        .variant("icon")
        .icon(icon)
        .href(href)
        .aria("label", label)
        .aria("keyshortcuts", key)
        .attr("data-controller", "hotkey")
        .attr("data-hotkey", key)
        .render();
    Html::raw(format!(
        "<span class=\"relative group inline-flex\">{}<span role=\"tooltip\" class=\"hidden group-hover:block group-focus-within:block absolute z-10 whitespace-nowrap rounded-md bg-inverse text-inverse px-2 py-1 text-xs top-full\">{}</span></span>",
        trigger.0,
        escape(&tooltip)
    ))
}

fn render_metrics(metrics: &[Metric]) -> Html {
    let icons = ["trending-up", "trending-down", "piggy-bank", "gauge"];
    let cards = metrics.iter().enumerate().map(|(index, metric)| {
        let icon = Icon::new(icons.get(index).copied().unwrap_or("gauge")).class("w-5 h-5").render();
        let change_icon = metric.change.as_ref().map_or_else(Html::default, |change| {
            let arrow = if change.starts_with('-') { "arrow-down" } else { "arrow-up" };
            Icon::new(arrow).class(&format!("w-4 h-4 {}", metric.tone)).render()
        });
        let budget_bar = if index == 3 && metric.description.is_some() {
            let percent = metric.value.trim_end_matches('%').parse::<f64>().unwrap_or_default();
            let tone = if percent >= 100.0 { "bg-destructive" } else if percent >= 80.0 { "bg-warning" } else { "bg-success" };
            Html::raw(format!("<div class=\"space-y-1.5\"><div class=\"h-2 bg-surface-inset rounded-full overflow-hidden\"><div class=\"h-full {tone} rounded-full transition-all\" style=\"width: {}%\"></div></div></div>", percent.clamp(0.0, 100.0)))
        } else { Html::default() };
        SummaryCard { metric, icon, change_icon, budget_bar }
    }).collect();
    render_template(MetricsTemplate { cards })
}

fn render_stat_cards(metrics: &[Metric], kind: &str) -> Html {
    let (grid, icons, surface): (&str, &[&str], &str) = match kind {
        "net_worth" => ("grid-cols-1 @4xl:grid-cols-3", &[], "bg-surface-inset"),
        "investments" => (
            "grid-cols-1 @lg:grid-cols-2 @3xl:grid-cols-3 @6xl:grid-cols-5",
            &[
                "briefcase",
                "trending-up",
                "bar-chart-2",
                "arrow-down-to-line",
                "arrow-up-from-line",
            ],
            "bg-container-inset",
        ),
        "flows" => (
            "grid-cols-1 @4xl:grid-cols-3",
            &["trending-up", "trending-down", "arrow-right-left"],
            "bg-container border border-primary",
        ),
        _ => ("grid-cols-1 @2xl:grid-cols-3", &[], "bg-surface-inset"),
    };
    let mut out = format!("<div class=\"@container\"><div class=\"grid {grid} gap-4\">");
    for (index, metric) in metrics.iter().enumerate() {
        out.push_str(&format!("<div class=\"{surface} rounded-lg p-4\">"));
        if let Some(icon) = icons.get(index) {
            out.push_str(&format!("<div class=\"flex items-center gap-2 mb-3\">{}<span class=\"text-sm text-secondary\">{}</span></div>",
                Icon::new(*icon).size("sm").render().0, escape(&metric.label)));
        } else {
            out.push_str(&format!(
                "<p class=\"text-sm text-secondary mb-2\">{}</p>",
                escape(&metric.label)
            ));
        }
        let size = if kind == "net_worth" {
            "text-2xl"
        } else {
            "text-xl"
        };
        let tone = if metric.tone.is_empty() {
            "text-primary"
        } else {
            &metric.tone
        };
        if kind == "net_worth" && index == 2 {
            if let Some((assets, liabilities)) = metric.value.split_once(" - ") {
                out.push_str(&format!(
                    "<div class=\"flex items-baseline gap-2 flex-wrap\"><span class=\"text-lg font-semibold text-primary whitespace-nowrap privacy-sensitive\">{}</span><span class=\"text-xs text-subdued shrink-0\">-</span><span class=\"text-lg font-semibold text-primary whitespace-nowrap privacy-sensitive\">{}</span></div>",
                    escape(assets), escape(liabilities)
                ));
            }
        } else {
            out.push_str(&format!(
                "<p class=\"{size} font-semibold whitespace-nowrap privacy-sensitive {tone}\">{}</p>",
                escape(&metric.value)
            ));
        }
        if let Some(change) = &metric.change {
            out.push_str(&format!(
                "<p class=\"text-xs {tone} whitespace-nowrap\">{}</p>",
                escape(change)
            ));
        }
        if let Some(description) = &metric.description {
            out.push_str(&format!(
                "<p class=\"text-xs text-secondary mt-1\">{}</p>",
                escape(description)
            ));
        }
        out.push_str("</div>");
    }
    out.push_str("</div></div>");
    Html::raw(out)
}

fn render_groups(table: &TableView, empty_key: &str) -> Html {
    if table.rows.is_empty() {
        return Html::raw(format!(
            "<div class=\"min-w-0 rounded-xl bg-container-inset p-4\"><p class=\"text-xs uppercase font-medium text-secondary mb-2\">{}</p><p class=\"text-sm text-subdued\">{}</p></div>",
            escape(&table.title),
            escape(&t(empty_key))
        ));
    }
    let name = Column::new(&table.title, |row: &TableRow, _| {
        Html::text(row.cells.first().map(String::as_str).unwrap_or(""))
    });
    let amount = Column::new(
        &t("reports.transactions_breakdown.table.amount"),
        |row: &TableRow, _| Html::text(row.cells.get(1).map(String::as_str).unwrap_or("")),
    )
    .numeric()
    .class("font-medium privacy-sensitive");
    Table::new(table.rows.clone())
        .inset()
        .label(&table.title)
        .column(name)
        .column(amount)
        .render()
}

fn render_gains(gains: &[GainView]) -> Html {
    if gains.is_empty() {
        return Html::default();
    }
    let key = "reports.investment_performance";
    let label = |field: &str| t(&format!("{key}.{field}"));
    let mut out = format!(
        "<div class=\"space-y-3\"><h4 class=\"text-lg font-medium\">{}</h4><div class=\"flex flex-wrap gap-4\">",
        escape(&label("gains_by_tax_treatment"))
    );
    for gain in gains {
        let pill = ui::ds::pill::Pill::new()
            .label(&gain.label)
            .tone("neutral")
            .marker(false)
            .render();
        out.push_str(&format!("<div data-testid=\"tax-treatment-gains\" class=\"bg-container-inset rounded-lg p-4 space-y-3 flex-1 min-w-64\"><div class=\"flex flex-wrap items-center justify-between gap-x-3 gap-y-2\">{}<span class=\"text-sm font-semibold text-primary whitespace-nowrap privacy-sensitive\">{}</span></div><div class=\"space-y-2 text-sm\">", pill.0, escape(&gain.total)));
        for (field, amount) in [
            ("unrealized_gains", &gain.unrealized),
            ("realized_gains", &gain.realized),
        ] {
            out.push_str(&format!("<div class=\"flex justify-between\"><span class=\"text-secondary\">{}</span><span class=\"text-primary whitespace-nowrap privacy-sensitive\">{}</span></div>", escape(&label(field)), escape(amount)));
        }
        out.push_str("</div>");
        if let Some(notice) = &gain.notice {
            out.push_str(&format!("<p data-testid=\"unconverted-gains-note\" class=\"text-xs text-secondary flex items-center gap-1\">{}{}</p>", Icon::new("info").size("sm").render().0, escape(notice)));
        }
        if gain.realized_taxable {
            out.push_str(&format!(
                "<p class=\"text-xs text-warning flex items-center gap-1\">{}{}</p>",
                Icon::new("alert-triangle").size("sm").render().0,
                escape(&label("taxable_realized_note"))
            ));
        }
        let counts = t_with(
            &format!("{key}.holdings_count"),
            &[("count", &gain.holdings.len())],
        );
        let sales = t_with(
            &format!("{key}.sells_count"),
            &[("count", &gain.sales.len())],
        );
        let summary = Html::raw(format!(
            "<span class=\"flex items-center gap-1 text-xs text-secondary hover:text-primary\">{}{} ({}, {})</span>",
            disclosure_chevron().0,
            escape(&label("view_details")),
            escape(&counts),
            escape(&sales)
        ));
        let mut detail = String::from("<div class=\"space-y-2 text-xs\">");
        for (field, items) in [("holdings", &gain.holdings), ("sell_trades", &gain.sales)] {
            if items.is_empty() {
                continue;
            }
            detail.push_str(&format!(
                "<div class=\"space-y-1\"><p class=\"text-secondary font-medium\">{}</p>",
                escape(&label(field))
            ));
            for item in items.iter().take(5) {
                let attrs = ui::html::Attrs::new()
                    .set("class", "flex justify-between pl-2")
                    .set("title", &item.date)
                    .data_opt(
                        "testid",
                        (field == "sell_trades").then_some("realized-gain-line"),
                    );
                let values = Html::raw(format!(
                    "<span class=\"text-primary\">{}</span><span class=\"whitespace-nowrap {}\">{}</span>",
                    escape(&item.ticker),
                    escape(&item.tone),
                    escape(&item.amount)
                ));
                detail.push_str(&ui::html::content_tag("div", &attrs, &values).0);
            }
            if items.len() > 5 {
                let more = t_with(&format!("{key}.and_more"), &[("count", &(items.len() - 5))]);
                detail.push_str(&format!(
                    "<p class=\"text-secondary pl-2\">{}</p>",
                    escape(&more)
                ));
            }
            detail.push_str("</div>");
        }
        detail.push_str("</div>");
        out.push_str(
            &Disclosure::new()
                .variant("inline")
                .summary_content(summary)
                .content(Html::raw(detail))
                .render()
                .0,
        );
        out.push_str("</div>");
    }
    out.push_str("</div></div>");
    Html::raw(out)
}

fn render_monthly(table: &TableView) -> Html {
    let title = t("reports.trends.monthly_breakdown");
    let mut component = Table::new(table.rows.clone()).inset().label(&title);
    for (index, field) in ["month", "income", "expenses", "net", "savings_rate"]
        .iter()
        .enumerate()
    {
        let header = t(&format!("reports.trends.{field}"));
        let column = Column::new(&header, move |row: &TableRow, _| {
            let text = row.cells.get(index).map(String::as_str).unwrap_or("");
            if index == 0 {
                let text = Html::text(text);
                let link = match &row.href {
                    Some(href) => ui::html::link_to(
                        href,
                        &ui::html::Attrs::new().data("turbo_frame", "_top"),
                        &text,
                    ),
                    None => text,
                };
                if let Some(badge) = &row.badge {
                    Html::raw(format!(
                        "{} <span class=\"text-xs text-subdued\">({})</span>",
                        link.0,
                        escape(badge)
                    ))
                } else {
                    link
                }
            } else if index >= 3 {
                let tone = if text.contains('-') {
                    "text-destructive"
                } else {
                    "text-success"
                };
                Html::raw(format!("<span class=\"{tone}\">{}</span>", escape(text)))
            } else {
                Html::text(text)
            }
        });
        component = component.column(if index > 0 {
            column.numeric().class("privacy-sensitive")
        } else {
            column
        });
    }
    let heading = format!(
        "<h3 class=\"text-lg font-medium mb-4\">{}</h3>",
        escape(&title)
    );
    if table.rows.is_empty() {
        Html::raw(format!(
            "{heading}<p class=\"text-center py-8 text-subdued\">{}</p>",
            escape(&t("reports.trends.no_data"))
        ))
    } else {
        Html::raw(format!("{heading}{}", component.render().0))
    }
}

fn render_holdings(table: &TableView) -> Html {
    let holding = Column::new(
        &t("reports.investment_performance.holding"),
        |row: &TableRow, _| {
            let name = row.cells.first().map(String::as_str).unwrap_or("");
            let (ticker, name) = name.split_once(" · ").unwrap_or((name, ""));
            let initials: String = ticker.chars().take(2).collect();
            Html::raw(format!(
                "<div class=\"flex items-center gap-3\"><div class=\"w-8 h-8 rounded-full bg-container-inset flex items-center justify-center text-xs font-medium text-secondary\">{}</div><div><p class=\"font-medium text-primary\">{}</p><p class=\"text-xs text-secondary\">{}</p></div></div>",
                escape(&initials),
                escape(ticker),
                escape(name)
            ))
        },
    );
    let mut component = Table::new(table.rows.clone())
        .inset()
        .label(&table.title)
        .column(holding);
    for (index, header) in table.headers.iter().enumerate().skip(1) {
        component = component.column(
            Column::new(header, move |row: &TableRow, _| {
                Html::text(row.cells.get(index).map(String::as_str).unwrap_or(""))
            })
            .numeric()
            .class("privacy-sensitive"),
        );
    }
    Html::raw(format!(
        "<div class=\"space-y-3\"><h4 class=\"text-lg font-medium\">{}</h4>{}</div>",
        escape(&table.title),
        component.render().0
    ))
}

fn render_investment_accounts(table: &TableView) -> Html {
    let mut out = format!(
        "<div class=\"space-y-3\"><h4 class=\"text-lg font-medium\">{}</h4><div class=\"grid grid-cols-1 @2xl:grid-cols-2 @5xl:grid-cols-3 gap-3\">",
        escape(&table.title)
    );
    for row in &table.rows {
        let name = row.cells.first().map(String::as_str).unwrap_or("");
        let value = row.cells.get(1).map(String::as_str).unwrap_or("");
        let content = Html::raw(format!(
            "<div class=\"bg-container-inset rounded-lg p-4\"><p class=\"text-sm text-secondary\">{}</p><p class=\"text-xl font-semibold text-primary privacy-sensitive\">{}</p></div>",
            escape(name),
            escape(value)
        ));
        if let Some(href) = &row.href {
            out.push_str(&ui::html::link_to(href, &ui::html::Attrs::new(), &content).0);
        } else {
            out.push_str(&content.0);
        }
    }
    out.push_str("</div></div>");
    Html::raw(out)
}

fn render_breakdown_table(table: &TableView) -> Html {
    let (title, total) = table
        .title
        .split_once(": ")
        .unwrap_or((&table.title, &table.total));
    let income = title == t("reports.transactions_breakdown.table.income");
    let color = if income {
        "text-success"
    } else {
        "text-primary"
    };
    let icon = if income {
        "trending-up"
    } else {
        "trending-down"
    };
    let mut out = format!(
        "<div><div class=\"text-large mb-4 flex items-center gap-2 text-lg\">{}<span>{}:</span><span class=\"font-medium text-secondary {color} whitespace-nowrap privacy-sensitive\">{}</span></div>",
        Icon::new(icon).class("w-5 h-5").render().0,
        escape(title),
        escape(total)
    );
    let name = Column::new(
        &t("reports.transactions_breakdown.table.category"),
        |row: &TableRow, _| {
            let name = row.cells.first().map(String::as_str).unwrap_or("");
            let mut content = format!(
                "<div class=\"flex items-center gap-2 {}\">",
                if row.indented { "pl-3" } else { "" }
            );
            if row.indented {
                content.push_str(&format!(
                    "<span class=\"text-subdued\">{}</span>",
                    Icon::new("corner-down-right").render().0
                ));
            }
            let marker = ui::ds::simple::FilledIcon::new()
                .variant("text")
                .text(name)
                .size("md")
                .rounded();
            let marker = if let Some(color) = &row.category_color {
                marker.hex_color(color)
            } else {
                marker
            };
            let marker = if let Some(icon) = &row.category_icon {
                marker.icon(icon)
            } else {
                marker
            };
            content.push_str(&marker.render().0);
            content.push_str(&format!(
                "<span class=\"font-medium text-primary{}\">{}</span>",
                if row.href.is_some() {
                    " hover:underline"
                } else {
                    ""
                },
                escape(name)
            ));
            if let Some(badge) = &row.badge {
                content.push_str(&format!(
                    "<span class=\"text-xs text-subdued whitespace-nowrap\">{}</span>",
                    escape(badge)
                ));
            }
            content.push_str("</div>");
            if let Some(href) = &row.href {
                ui::html::link_to(
                    href,
                    &ui::html::Attrs::new()
                        .data("turbo_frame", "_top")
                        .data("turbo_prefetch", "false"),
                    &Html::raw(content),
                )
            } else {
                Html::raw(content)
            }
        },
    );
    let mut component = Table::new(table.rows.clone())
        .inset()
        .label(title)
        .row_opts(|row| {
            ui::html::Attrs::new().data_opt(
                "category",
                row.id.as_ref().map(|id| format!("category-{id}")),
            )
        })
        .column(name);
    for (index, header) in table.headers.iter().enumerate().skip(1) {
        let column = Column::new(header, move |row: &TableRow, _| {
            Html::text(row.cells.get(index).map(String::as_str).unwrap_or(""))
        })
        .numeric()
        .class(if index == 1 { color } else { "text-secondary" });
        component = component.column(column);
    }
    let mut rendered = component.render().0;
    if let (Some(url), Some(header)) = (&table.sort_url, table.headers.get(1)) {
        let header_text = escape(header);
        let link = ui::html::link_to(
            url,
            &ui::html::Attrs::new()
                .set("class", "inline-flex items-center gap-1 hover:text-primary"),
            &Html::text(header),
        );
        rendered = rendered.replacen(
            &format!(">{header_text}</th>"),
            &format!(">{}</th>", link.0),
            1,
        );
    }
    out.push_str(&rendered);
    out.push_str("</div>");
    Html::raw(out)
}

fn render_chart(chart: &ChartView) -> Html {
    let labels = escape(&chart.labels);
    let data = escape(&chart.data);
    Html::raw(match chart.controller.as_str() {
        "net-worth-chart" => format!(
            "<div id=\"reportsNetWorthChart\" class=\"w-full h-72 privacy-sensitive\" data-controller=\"net-worth-chart\" data-net-worth-chart-data-value=\"{data}\" data-net-worth-chart-assets-label-value=\"{}\" data-net-worth-chart-liabilities-label-value=\"{}\"></div>",
            escape(&t("reports.net_worth.total_assets")),
            escape(&t("reports.net_worth.total_liabilities"))
        ),
        "multi-series-chart" => format!(
            "<div class=\"w-full h-72 privacy-sensitive\" data-controller=\"multi-series-chart\" data-multi-series-chart-data-value=\"{data}\" data-multi-series-chart-currency-value=\"{labels}\"></div>"
        ),
        "spending-treemap" => format!(
            "<div class=\"privacy-sensitive\" role=\"group\" aria-labelledby=\"spending-treemap-title\" data-controller=\"spending-treemap\" data-spending-treemap-tree-value=\"{data}\" data-spending-treemap-labels-value=\"{labels}\"><div class=\"h-90 @3xl:h-110 w-full\" data-spending-treemap-target=\"chart\"></div><div class=\"flex flex-wrap items-center gap-x-3 gap-y-1 mt-3 text-xs text-secondary\" data-spending-treemap-target=\"legend\"></div></div>"
        ),
        _ => String::new(),
    })
}

fn render_trend(trend: &TrendView, report: &ReportView) -> Html {
    let preview = ui::ds::pill::Pill::new()
        .label(&t("shared.preview"))
        .render();
    let mut out = format!(
        "<div class=\"@container space-y-4\"><div class=\"flex items-start justify-between gap-3 flex-wrap mb-3\"><div class=\"space-y-1\"><div class=\"flex items-center gap-2\"><h3 class=\"text-lg font-medium\">{}</h3>{}</div><p class=\"text-sm text-secondary\">{}</p>",
        escape(&t("reports.trends.category_trend.title")),
        preview.0,
        escape(&t("reports.trends.category_trend.subtitle"))
    );
    let tags: Vec<_> = report.tags.iter().filter(|tag| tag.checked).collect();
    if !tags.is_empty() {
        out.push_str(&format!("<div class=\"flex flex-wrap items-center gap-2 pt-1\" data-testid=\"category-trend-tags\"><span class=\"text-xs text-secondary\">{}</span>", escape(&t("reports.trends.category_trend.filtered_by_tags"))));
        for tag in tags {
            out.push_str(
                &ui::ds::pill::Pill::new()
                    .label(&tag.label)
                    .tone("neutral")
                    .marker(true)
                    .render()
                    .0,
            );
        }
        out.push_str("</div>");
    }
    out.push_str("</div><div class=\"flex items-center gap-2 flex-wrap\">");
    let selected = trend.options.iter().filter(|option| option.checked).count();
    let label = if selected == 0 {
        t("reports.trends.category_trend.select")
    } else {
        t_with(
            "reports.trends.category_trend.selected",
            &[("count", &selected)],
        )
    };
    out.push_str(&format!("<details class=\"relative\"><summary class=\"cursor-pointer rounded-lg border border-secondary px-3 py-2 text-sm\">{}</summary><form action=\"/reports\" method=\"get\" class=\"absolute z-10 bg-container rounded-lg shadow-border-xs p-3 space-y-2\" data-controller=\"list-filter category-filter\">", escape(&label)));
    for (name, value) in &report.query_params {
        if name != "trend_category_ids[]" {
            out.push_str(&ui::html::hidden_field_tag(name, value).0);
        }
    }
    out.push_str(&format!("<input type=\"search\" aria-label=\"{}\" placeholder=\"{}\" data-list-filter-target=\"input\" data-action=\"input->list-filter#filter\">", escape(&t("reports.trends.category_trend.search")), escape(&t("reports.trends.category_trend.search"))));
    out.push_str(
        "<div class=\"my-2 max-h-64 overflow-y-auto space-y-1\" data-list-filter-target=\"list\">",
    );
    for option in &trend.options {
        out.push_str(&format!("<label class=\"filterable-item flex items-center gap-2 text-sm\" data-filter-name=\"{}\"><input type=\"checkbox\" name=\"trend_category_ids[]\" value=\"{}\" data-category-filter-target=\"checkbox\" data-action=\"change->category-filter#toggle\" data-category-id=\"{}\" data-parent-id=\"{}\" {}>{}</label>", escape(&option.label), escape(&option.value), escape(&option.value), escape(option.parent_id.as_deref().unwrap_or("")), if option.checked { "checked" } else { "" }, escape(&option.label)));
    }
    out.push_str(&format!("</div><button type=\"submit\" class=\"rounded-lg bg-inverse text-inverse px-3 py-2\">{}</button></form></details>", escape(&t("reports.trends.category_trend.apply"))));
    out.push_str(
        &render_segments(
            &trend.granularity,
            &t("reports.trends.category_trend.granularity_aria"),
        )
        .0,
    );
    out.push_str("</div></div>");
    if let Some(chart) = &trend.chart {
        out.push_str("<div class=\"rounded-xl bg-container-inset p-4\"><div class=\"flex flex-wrap gap-x-4 gap-y-1 text-xs text-secondary mb-3\">");
        if let Ok(data) = serde_json::from_str::<serde_json::Value>(&chart.data)
            && let Some(series) = data.get("series").and_then(|value| value.as_array())
        {
            for item in series {
                let name = item
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default();
                let color = item
                    .get("color")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default();
                let color = if color.starts_with('#')
                    && color[1..].chars().all(|c| c.is_ascii_hexdigit())
                {
                    color
                } else {
                    "currentColor"
                };
                out.push_str(&format!("<span class=\"inline-flex items-center gap-1.5\"><span class=\"h-2 w-2 rounded-full\" style=\"background-color: {color}\"></span>{}</span>", escape(name)));
            }
        }
        out.push_str("</div>");
        out.push_str(&render_chart(chart).0);
        if let Some(table) = &trend.table {
            let content = render_trend_table(table);
            out.push_str(
                &Disclosure::new()
                    .variant("inline")
                    .align("left")
                    .title(&t("reports.trends.category_trend.data_table"))
                    .body_class(Some("mt-3"))
                    .content(content)
                    .render()
                    .0,
            );
        }
        out.push_str("</div>");
    } else {
        out.push_str(&format!(
            "<p class=\"rounded-xl bg-container-inset p-4 text-sm text-secondary\">{}</p>",
            escape(&t(if selected > 0 {
                "reports.trends.category_trend.no_data"
            } else {
                "reports.trends.category_trend.prompt"
            }))
        ));
    }
    out.push_str("</div>");
    Html::raw(out)
}

fn render_trend_table(table: &TableView) -> Html {
    let mut out = format!(
        "<div class=\"overflow-x-auto privacy-sensitive\" role=\"region\" tabindex=\"0\" aria-label=\"{}\"><table class=\"w-full text-xs\"><caption class=\"sr-only\">{}</caption><thead><tr>",
        escape(&table.title),
        escape(&table.title)
    );
    for (index, header) in table.headers.iter().enumerate() {
        out.push_str(&format!(
            "<th scope=\"col\" class=\"py-1 {} font-medium text-secondary\">{}</th>",
            if index == 0 {
                "pr-3 text-left"
            } else {
                "pl-3 text-right"
            },
            escape(header)
        ));
    }
    out.push_str("</tr></thead><tbody>");
    for row in &table.rows {
        out.push_str("<tr>");
        for (index, cell) in row.cells.iter().enumerate() {
            if index == 0 {
                out.push_str(&format!("<th scope=\"row\" class=\"py-1 pr-3 text-left font-normal text-secondary whitespace-nowrap\">{}</th>", escape(cell)));
            } else {
                out.push_str(&format!(
                    "<td class=\"py-1 pl-3 text-right text-primary whitespace-nowrap\">{}</td>",
                    escape(cell)
                ));
            }
        }
        out.push_str("</tr>");
    }
    out.push_str("</tbody></table></div>");
    Html::raw(out)
}

fn render_limits(limits: &[ReportLink]) -> Html {
    use ui::ds::controls::{Segment, SegmentedControl};
    let mut control = SegmentedControl::new().aria_label(&t("reports.biggest_expenses.limit_aria"));
    for limit in limits {
        let segment = Segment::new(&limit.label)
            .attr("data-action", "click->reports-section#savePreferenceValue")
            .attr(
                "data-reports-section-key-param",
                "reports_biggest_expenses_limit",
            )
            .attr("data-reports-section-value-param", &limit.label);
        control = control.segment(if limit.active {
            segment.active()
        } else {
            segment
        });
    }
    control.render()
}

fn render_expenses(table: &TableView) -> Html {
    let name = Column::new(
        &t("reports.biggest_expenses.table.name"),
        |row: &TableRow, _| {
            let cell = |i| row.cells.get(i).map(String::as_str).unwrap_or("");
            let label = Html::text(cell(0));
            let link = if let Some(href) = &row.href {
                ui::html::link_to(
                    href,
                    &ui::html::Attrs::new()
                        .data("turbo_frame", "drawer")
                        .data("turbo_prefetch", "false")
                        .set("class", "font-medium text-primary hover:underline"),
                    &label,
                )
            } else {
                label
            };
            let badge = row
                .badge
                .as_ref()
                .map(|text| {
                    format!(
                        "<span class=\"text-xs text-warning\">{}</span>",
                        escape(text)
                    )
                })
                .unwrap_or_default();
            Html::raw(format!(
                "<div class=\"space-y-0.5\"><div class=\"flex flex-wrap items-center gap-x-2 gap-y-1\">{}{}</div><div class=\"text-xs text-subdued\">{}</div></div>",
                link.0,
                badge,
                escape(&match row.cells.get(4) {
                    Some(date) => format!("{date} · {}", cell(1)),
                    None => cell(1).to_owned(),
                })
            ))
        },
    );
    let category = Column::new(
        &t("reports.biggest_expenses.table.category"),
        |row: &TableRow, _| Html::text(row.cells.get(2).map(String::as_str).unwrap_or("")),
    );
    let amount = Column::new(
        &t("reports.biggest_expenses.table.amount"),
        |row: &TableRow, _| Html::text(row.cells.get(3).map(String::as_str).unwrap_or("")),
    )
    .numeric()
    .class("text-primary whitespace-nowrap privacy-sensitive");
    Table::new(table.rows.clone())
        .inset()
        .label(&t("reports.biggest_expenses.title"))
        .column(name)
        .column(category)
        .column(amount)
        .render()
}

fn render_section_body(body: &SectionBody, report: &ReportView) -> Html {
    let mut out = String::new();
    match body {
        SectionBody::NetWorth {
            metrics,
            chart,
            assets,
            liabilities,
        } => {
            out.push_str(&render_stat_cards(metrics, "net_worth").0);
            if let Some(chart) = chart {
                out.push_str(&render_chart(chart).0);
            }
            out.push_str("<div class=\"grid grid-cols-1 @2xl:grid-cols-2 gap-6\">");
            out.push_str(&render_groups(assets, "reports.net_worth.no_assets").0);
            out.push_str(&render_groups(liabilities, "reports.net_worth.no_liabilities").0);
            out.push_str("</div>");
        }
        SectionBody::Trends {
            monthly,
            trend,
            averages,
        } => {
            if let Some(trend) = trend {
                out.push_str(&render_trend(trend, report).0);
            }
            out.push_str(&render_monthly(monthly).0);
            if !averages.is_empty() {
                out.push_str(&render_stat_cards(averages, "averages").0);
            }
        }
        SectionBody::Breakdown { tables, trend } => {
            if let Some(trend) = trend {
                out.push_str(&render_trend(trend, report).0);
            }
            out.push_str(
                &Link::new()
                    .variant("outline")
                    .icon("download")
                    .text(&t("reports.transactions_breakdown.export.csv"))
                    .href(&report.export_url)
                    .render()
                    .0,
            );
            for table in tables {
                out.push_str(&render_breakdown_table(table).0);
            }
            let count: usize = tables
                .iter()
                .flat_map(|table| &table.rows)
                .filter(|row| !row.indented)
                .map(|row| row.entry_count)
                .sum();
            if !tables.is_empty() {
                let showing = t_with(
                    "reports.transactions_breakdown.pagination.showing",
                    &[("count", &count)],
                );
                out.push_str(&format!(
                    "<div class=\"mt-4 text-xs text-subdued\">{}</div>",
                    escape(&showing)
                ));
            } else {
                out.push_str(&format!(
                    "<div class=\"text-center py-8 text-subdued\">{}</div>",
                    escape(&t("reports.transactions_breakdown.no_transactions"))
                ));
            }
        }
        SectionBody::BiggestExpenses { table, limits } => {
            out.push_str(&render_limits(limits).0);
            out.push_str(&render_expenses(table).0);
        }
        SectionBody::Budget { items } => {
            if items.is_empty() {
                out.push_str(&format!(
                    "<p class=\"text-secondary\">{}</p>",
                    escape(&t("reports.budget_performance.no_budgets"))
                ));
            }
            for item in items {
                let tone = if item.percent >= 100.0 {
                    "bg-destructive"
                } else if item.percent >= 80.0 {
                    "bg-warning"
                } else {
                    "bg-success"
                };
                out.push_str(&format!(
                    "<div class=\"bg-container-inset rounded-lg p-4 space-y-3\"><h3 class=\"font-medium text-primary\">{}</h3><div class=\"h-2 bg-surface-inset rounded-full overflow-hidden\"><div class=\"h-full {tone} rounded-full\" style=\"width: {}%\"></div></div><div class=\"flex flex-wrap gap-4 text-sm\"><span>{}: {}</span><span>{}: {}</span><span>{}: {}</span></div></div>",
                    escape(&item.name), item.percent.clamp(0.0, 100.0),
                    escape(&t("reports.budget_performance.spent")), escape(&item.spent),
                    escape(&t("reports.budget_performance.budgeted")), escape(&item.budgeted),
                    escape(&t(if item.percent > 100.0 { "reports.budget_performance.over_by" } else { "reports.budget_performance.remaining" })), escape(&item.remaining)
                ));
            }
        }
        SectionBody::Investments {
            metrics,
            tables,
            gains,
        } => {
            out.push_str(&render_stat_cards(metrics, "investments").0);
            let accounts_title = t("reports.investment_performance.accounts");
            for table in tables.iter().filter(|table| table.title != accounts_title) {
                out.push_str(&render_holdings(table).0);
            }
            out.push_str(&render_gains(gains).0);
            for table in tables.iter().filter(|table| table.title == accounts_title) {
                out.push_str(&render_investment_accounts(table).0);
            }
        }
        SectionBody::InvestmentFlows { metrics } => {
            out.push_str(&render_stat_cards(metrics, "flows").0)
        }
        SectionBody::Spending {
            summary,
            chart,
            changes,
            comparable,
        } => {
            out.push_str(&format!(
                "<p class=\"text-sm text-secondary mb-4\">{}</p>",
                escape(summary)
            ));
            if let Some(chart) = chart {
                out.push_str("<div class=\"grid grid-cols-1 @3xl:grid-cols-5 gap-6\"><div class=\"@3xl:col-span-3 min-w-0\">");
                out.push_str(&format!("<h3 id=\"spending-treemap-title\" class=\"text-sm font-medium text-secondary mb-2\">{}</h3>", escape(&t("reports.spending_vs_normal.treemap_title"))));
                out.push_str(&render_chart(chart).0);
                out.push_str("</div><div class=\"@3xl:col-span-2 min-w-0\">");
                out.push_str(&format!(
                    "<h3 class=\"text-sm font-medium text-secondary mb-2\">{}</h3>",
                    escape(&t("reports.spending_vs_normal.changes_title"))
                ));
                if changes.is_empty() {
                    out.push_str(&format!(
                        "<p class=\"text-sm text-secondary\">{}</p>",
                        escape(&t(if *comparable {
                            "reports.spending_vs_normal.no_changes"
                        } else {
                            "reports.spending_vs_normal.no_history_short"
                        }))
                    ));
                } else {
                    out.push_str("<ul class=\"grid grid-cols-[minmax(0,9rem)_1fr_auto] gap-x-2 gap-y-1\" data-testid=\"spending-changes\">");
                    for change in changes {
                        let (left, right) = if change.negative {
                            (
                                format!(
                                    "<span class=\"h-3 rounded-l bg-success\" style=\"width: {}%\"></span>",
                                    change.width
                                ),
                                String::new(),
                            )
                        } else {
                            (
                                String::new(),
                                format!(
                                    "<span class=\"h-3 rounded-r bg-destructive\" style=\"width: {}%\"></span>",
                                    change.width
                                ),
                            )
                        };
                        out.push_str(&format!("<li class=\"col-span-3 grid grid-cols-subgrid\"><a href=\"{}\" class=\"col-span-3 grid grid-cols-subgrid items-center rounded-md px-1 py-1 hover:bg-container-inset text-sm\"><span class=\"truncate text-primary\">{}</span><span class=\"grid grid-cols-2 h-3\" aria-hidden=\"true\"><span class=\"flex justify-end\">{left}</span><span class=\"flex justify-start border-l border-secondary\">{right}</span></span><span class=\"text-right text-secondary whitespace-nowrap privacy-sensitive tabular-nums\">{}</span></a></li>", escape(&change.href), escape(&change.name), escape(&change.change)));
                    }
                    out.push_str("</ul>");
                }
                out.push_str("</div></div>");
            } else {
                out.push_str(&format!(
                    "<p class=\"text-sm text-secondary py-6 text-center\">{}</p>",
                    escape(&t("reports.spending_vs_normal.no_spending"))
                ));
            }
        }
    }
    Html::raw(out)
}

fn render_segments(links: &[ReportLink], label: &str) -> Html {
    use ui::ds::controls::{Segment, SegmentedControl};
    let mut control = SegmentedControl::new().aria_label(label);
    for link in links {
        let segment = Segment::new(&link.label).href(&link.href);
        control = control.segment(if link.active {
            segment.active()
        } else {
            segment
        });
    }
    control.render()
}

fn period_controls(report: &ReportView) -> Html {
    let mut out = String::new();
    if let Some(url) = &report.previous_url {
        out.push_str(&icon_link(url, "chevron-left", &t("reports.index.previous_period")).0);
    }
    if !report.picker_url.is_empty() {
        out.push_str(&format!(
            "<details class=\"relative\"><summary class=\"flex items-center gap-1 hover:bg-surface-hover cursor-pointer rounded-md p-2 text-primary font-medium\">{}{} </summary><div class=\"absolute z-10 bg-container rounded-lg shadow-border-xs\"><turbo-frame id=\"reports_picker\" src=\"{}\" loading=\"lazy\"></turbo-frame></div></details>",
            escape(&report.period_label), Icon::new("chevron-down").render().0, escape(&report.picker_url)
        ));
    } else {
        out.push_str(&format!(
            "<span class=\"text-primary font-medium\">{}</span>",
            escape(&report.period_label)
        ));
    }
    if let Some(url) = &report.next_url {
        out.push_str(&icon_link(url, "chevron-right", &t("reports.index.next_period")).0);
    } else if report.previous_url.is_some() {
        out.push_str(&format!(
            "<button disabled aria-label=\"{}\" class=\"text-subdued inline-flex items-center justify-center w-9 h-9 rounded-lg cursor-not-allowed\">{}</button>",
            escape(&t("reports.index.next_period")),
            Icon::new("chevron-right").color("current").render().0
        ));
    }
    if !report.today_url.is_empty() {
        out.push_str(&format!(
            "<div class=\"ml-auto\">{}</div>",
            Link::new()
                .variant("outline")
                .text(&t("reports.index.today"))
                .href(&report.today_url)
                .render()
                .0
        ));
    }
    Html::raw(out)
}

fn section_html(section: &ReportSection, report: &ReportView) -> Html {
    let summary = Html::raw(format!(
        "<div class=\"flex items-center gap-2\">{}<h2 class=\"text-base font-medium\">{}</h2></div>",
        disclosure_chevron().0,
        escape(&section.title)
    ));
    let disclosure = Disclosure::new()
        .variant("card")
        .open(!section.collapsed)
        .summary_content(summary)
        .body_class(Some("mt-4"))
        .attr("data-reports-section-target", "details")
        .attr("data-action", "toggle->reports-section#save")
        .content(render_section_body(&section.body, report))
        .render();
    let aria_label = t_with("reports.index.section_aria", &[("title", &section.title)]);
    render_template(SectionTemplate {
        section,
        disclosure,
        aria_label,
    })
}

fn filter_controls(report: &ReportView) -> Html {
    let mut out = String::new();
    if !report.tags.is_empty() {
        let count = report.tags.iter().filter(|tag| tag.checked).count();
        let label = if count == 0 {
            t("reports.index.tag_filter.all")
        } else {
            t_with("reports.index.tag_filter.selected", &[("count", &count)])
        };
        out.push_str(&format!("<details class=\"relative\"><summary class=\"cursor-pointer rounded-lg border border-secondary px-3 py-2 text-sm text-primary\">{}</summary><form action=\"/reports\" method=\"get\" class=\"absolute z-10 bg-container rounded-lg shadow-border-xs p-3 space-y-2\" data-controller=\"list-filter\">", escape(&label)));
        for (name, value) in &report.query_params {
            if name != "filter_tag_ids[]" {
                out.push_str(&ui::html::hidden_field_tag(name, value).0);
            }
        }
        let search = escape(&t("reports.index.tag_filter.search"));
        out.push_str(&format!("<input type=\"search\" aria-label=\"{search}\" placeholder=\"{search}\" data-list-filter-target=\"input\" data-action=\"input->list-filter#filter\" class=\"w-full rounded-lg border border-primary px-3 py-2\">"));
        out.push_str(
            "<div class=\"my-2 max-h-64 overflow-y-auto\" data-list-filter-target=\"list\">",
        );
        for tag in &report.tags {
            out.push_str(&format!("<label class=\"filterable-item flex items-center gap-2 text-sm\" data-filter-name=\"{}\"><input type=\"checkbox\" name=\"filter_tag_ids[]\" value=\"{}\" {}>{}</label>",
                escape(&tag.label), escape(&tag.value), if tag.checked { "checked" } else { "" }, escape(&tag.label)));
        }
        out.push_str(&format!("</div><button type=\"submit\" class=\"rounded-lg bg-inverse text-inverse px-3 py-2\">{}</button></form></details>", escape(&t("reports.index.tag_filter.apply"))));
    }
    out.push_str(&extra_filters(report).0);
    Html::raw(out)
}

fn extra_filters(report: &ReportView) -> Html {
    let mut out = String::new();
    if !report.filters.is_empty() {
        out.push_str(
            "<form action=\"/reports\" method=\"get\" class=\"flex flex-wrap gap-3 items-center\">",
        );
        for (name, value) in &report.query_params {
            if !report.filters.iter().any(|field| field.name == *name) {
                out.push_str(&ui::html::hidden_field_tag(name, value).0);
            }
        }
        for field in &report.filters {
            out.push_str(&format!(
                "<label class=\"text-sm text-secondary\">{} ",
                escape(&field.label)
            ));
            if field.kind == "select" {
                out.push_str(&format!("<select name=\"{}\" class=\"rounded-lg border border-primary bg-container-inset px-3 py-2\">", escape(&field.name)));
                for option in &field.options {
                    out.push_str(&format!(
                        "<option value=\"{}\" {}>{}</option>",
                        escape(&option.value),
                        if option.checked { "selected" } else { "" },
                        escape(&option.label)
                    ));
                }
                out.push_str("</select>");
            } else {
                let kind = match field.kind.as_str() {
                    "date" => "date",
                    "number" => "number",
                    _ => "text",
                };
                out.push_str(&format!("<input type=\"{kind}\" name=\"{}\" value=\"{}\" class=\"rounded-lg border border-primary bg-container-inset px-3 py-2\">", escape(&field.name), escape(&field.value)));
            }
            out.push_str("</label>");
        }
        out.push_str(&format!("<button type=\"submit\" class=\"rounded-lg border border-secondary px-3 py-2 text-sm\">{}</button></form>", escape(&t("reports.index.tag_filter.apply"))));
    }
    Html::raw(out)
}

fn custom_dates(report: &ReportView) -> Html {
    if report.period_type != "custom" {
        return Html::default();
    }
    let mut out = String::from(
        "<form action=\"/reports\" method=\"get\" class=\"flex flex-wrap items-center gap-3 bg-surface-inset p-3 rounded-lg\" data-controller=\"auto-submit-form\">",
    );
    for (name, value) in &report.query_params {
        if !matches!(name.as_str(), "start_date" | "end_date" | "period_type") {
            out.push_str(&ui::html::hidden_field_tag(name, value).0);
        }
    }
    out.push_str(&ui::html::hidden_field_tag("period_type", "custom").0);
    for (name, date, label) in [
        (
            "start_date",
            report.start_date,
            t("reports.index.date_range.from"),
        ),
        (
            "end_date",
            report.end_date,
            t("reports.index.date_range.to"),
        ),
    ] {
        out.push_str(&format!("<label class=\"flex items-center gap-2 text-sm text-secondary\">{} <input type=\"date\" name=\"{name}\" value=\"{date}\" data-auto-submit-form-target=\"auto\" autocomplete=\"off\" class=\"rounded-lg border border-primary bg-container-inset px-3 py-1.5\"></label>", escape(&label)));
    }
    out.push_str("</form>");
    Html::raw(out)
}

pub fn render_report(report: &ReportView) -> Html {
    let mut body = custom_dates(report).0;
    body.push_str(&period_controls(report).0);
    body.push_str(&report.exchange_rate_notes.0);
    if report.has_transactions {
        body.push_str(&format!(
            "<section class=\"@container\">{}</section>",
            render_metrics(&report.summary).0
        ));
        body.push_str(&format!("<div data-controller=\"sortable-list\" data-sortable-list-url-value=\"/reports/update_preferences\" data-sortable-list-param-value=\"preferences.reports_section_order\" data-sortable-list-hold-delay-value=\"800\" data-sortable-list-own-keys-only-value=\"true\" data-action=\"dragover->sortable-list#dragOver drop->sortable-list#drop turbo:before-visit@window->sortable-list#saveBeforeVisit\" role=\"list\" aria-label=\"{}\">", escape(&t("reports.index.sections_aria"))));
        for section in &report.sections {
            body.push_str(&section_html(section, report).0);
        }
        body.push_str("</div>");
    } else {
        body.push_str(&format!("<section class=\"bg-container rounded-xl shadow-border-xs p-12 text-center\">{}<h3 class=\"text-xl font-medium text-primary mb-3\">{}</h3><p class=\"text-base text-secondary mb-6 max-w-md mx-auto\">{}</p><div class=\"flex gap-3 justify-center\">{}</div></section>",
            Icon::new("chart-bar").class("w-16 h-16 text-subdued mx-auto mb-6").render().0,
            escape(&t("reports.empty_state.title")), escape(&t("reports.empty_state.description")),
            format_args!("{}{}", Link::new().variant("primary").text(&t("reports.empty_state.add_transaction")).href("/transactions/new").frame("modal").render().0,
                Link::new().variant("secondary").text(&t("reports.empty_state.add_account")).href("/accounts/new").frame("modal").render().0)
        ));
    }
    render_template(IndexTemplate {
        report,
        title: t("reports.index.title"),
        subtitle: t("reports.index.subtitle"),
        print_label: t("reports.index.print_report"),
        print_icon: Icon::new("printer").size("sm").render(),
        tabs: render_segments(&report.tabs, &t("reports.index.period_aria")),
        filter_controls: filter_controls(report),
        body: Html::raw(body),
    })
}

pub fn render_picker(report: &ReportView) -> Html {
    let decade = report.period_type == "ytd";
    let arrow = |url: Option<&str>, icon: &str, label: &str| {
        if let Some(url) = url {
            Link::new()
                .variant("icon")
                .icon(icon)
                .href(url)
                .aria("label", t(label))
                .frame("reports_picker")
                .render()
        } else {
            Html::raw(format!(
                "<span class=\"text-subdued inline-flex items-center justify-center w-9 h-9 rounded-lg\">{}</span>",
                Icon::new(icon).render().0
            ))
        }
    };
    let options = report
        .picker_links
        .iter()
        .map(|option| {
            if option.href.is_empty() {
                Html::raw(format!(
                    "<span class=\"px-3 py-2 text-subdued rounded-md\">{}</span>",
                    escape(&option.label)
                ))
            } else {
                Link::new()
                    .variant(if option.active { "secondary" } else { "ghost" })
                    .text(&option.label)
                    .href(&option.href)
                    .full_width()
                    .frame("_top")
                    .render()
            }
        })
        .collect();
    render_template(PickerTemplate {
        label: &report.picker_label,
        grid_columns: if report.period_type == "monthly" {
            "grid-cols-3"
        } else {
            "grid-cols-2"
        },
        previous: arrow(
            report.picker_previous_url.as_deref(),
            "chevron-left",
            if decade {
                "reports.index.previous_decade"
            } else {
                "reports.index.previous_year"
            },
        ),
        next: arrow(
            report.picker_next_url.as_deref(),
            "chevron-right",
            if decade {
                "reports.index.next_decade"
            } else {
                "reports.index.next_year"
            },
        ),
        options,
    })
}

#[path = "print.rs"]
mod print;
pub use print::render_print;
