//! The printable report has a fixed order independent of the interactive page.
use super::{
    Html, PrintTemplate, ReportView, SectionBody, TableView, escape, render_template, t, t_with,
};

fn label(key: &str) -> String {
    t(&format!("reports.print.{key}"))
}

fn sparkline(report: &ReportView, key: &str) -> String {
    use rust_decimal::prelude::ToPrimitive;
    use ui::ds::sparkline::Sparkline;
    let Some(monthly) = &report.monthly_trends else {
        return String::new();
    };
    let mut cumulative = rust_decimal::Decimal::ZERO;
    let mut series = Vec::new();
    for (date, income, expenses) in monthly.rows.iter().filter_map(|row| row.print_trend) {
        let amount = match key {
            "summary.income" => income,
            "summary.expenses" => expenses,
            "summary.net_savings" => income - expenses,
            "net_worth.current_balance" | "investments.portfolio_value" => {
                cumulative += (income - expenses).trunc();
                cumulative
            }
            _ => return String::new(),
        };
        series.push((date, amount.to_f64().unwrap_or_default()));
    }
    if series.len() < 2 || series.iter().all(|(_, amount)| *amount == 0.0) {
        return String::new();
    }
    // Sure scales each line to its own range. Offset negative months so that
    // the design system's zero-based sparkline keeps losses in view.
    let low = series
        .iter()
        .map(|(_, value)| *value)
        .fold(f64::INFINITY, f64::min);
    for (_, value) in &mut series {
        *value -= low;
    }
    let css = match key {
        "summary.expenses" => "w-16 text-destructive",
        "investments.portfolio_value" => "w-16 text-primary",
        _ => "w-16 text-success",
    };
    Sparkline::new(series, &label(key))
        .css(css)
        .label_format("%b")
        .render()
        .0
}

fn card(report: &ReportView, title: &str, value: &str, tone: &str, note: &str) -> String {
    let detail = if note.is_empty() {
        String::new()
    } else {
        format!(
            r#"<span class="tufte-metric-card-change text-secondary">{}</span>"#,
            escape(note)
        )
    };
    format!(
        r#"<div class="tufte-metric-card tufte-metric-card-sm"><span class="tufte-metric-card-label">{}</span><span class="tufte-metric-card-value {tone}">{}</span>{detail}{}</div>"#,
        escape(&label(title)),
        escape(value),
        sparkline(report, title)
    )
}

fn summary(report: &ReportView) -> Html {
    let mut html = String::from(r#"<div class="tufte-metric-row">"#);
    for (index, metric) in report.summary.iter().enumerate() {
        let (key, tone, note) = match index {
            0 | 1 => {
                let note = metric
                    .change
                    .as_deref()
                    .map(|value| value.trim_end_matches('%'))
                    .filter(|value| {
                        value
                            .parse::<rust_decimal::Decimal>()
                            .is_ok_and(|n| !n.is_zero())
                    })
                    .map(|value| t_with("reports.print.summary.vs_prior", &[("percent", &value)]))
                    .unwrap_or_default();
                if index == 0 {
                    ("income", "tufte-income", note)
                } else {
                    ("expenses", "tufte-expense", note)
                }
            }
            2 => {
                let note = if report.savings_rate == 0 {
                    String::new()
                } else {
                    t_with(
                        "reports.print.summary.of_income",
                        &[("percent", &report.savings_rate)],
                    )
                };
                (
                    "net_savings",
                    if metric.tone == "text-destructive" {
                        "tufte-expense"
                    } else {
                        "tufte-income"
                    },
                    note,
                )
            }
            3 if metric.value.ends_with('%') => ("budget", "", label("summary.used")),
            _ => continue,
        };
        html.push_str(&card(
            report,
            &format!("summary.{key}"),
            &metric.value,
            tone,
            &note,
        ));
    }
    html.push_str("</div>");
    Html::raw(html)
}

fn heading(key: &str, together: bool) -> String {
    let keep = if together { " tufte-keep-together" } else { "" };
    format!(
        r#"<section class="tufte-section{keep}"><h2 class="tufte-section-title">{}</h2>"#,
        escape(&label(&format!("{key}.title")))
    )
}

fn table(group: &str, fields: &[&str]) -> String {
    let mut s = String::from(r#"<table class="tufte-table tufte-compact">"#);
    if !fields.is_empty() {
        s.push_str("<thead><tr>");
        for field in fields {
            s.push_str(&format!(
                "<th>{}</th>",
                escape(&label(&format!("{group}.{field}")))
            ));
        }
        s.push_str("</tr></thead>");
    }
    s.push_str("<tbody>");
    s
}

fn row(out: &mut String, cells: &[&str], numeric_start: usize) {
    out.push_str("<tr>");
    for (i, value) in cells.iter().enumerate() {
        let class = if i >= numeric_start {
            r#" class="tufte-right""#
        } else {
            ""
        };
        out.push_str(&format!("<td{class}>{}</td>", escape(value)));
    }
    out.push_str("</tr>");
}

fn net_worth(
    report: &ReportView,
    out: &mut String,
    metrics: &[super::Metric],
    assets: &TableView,
    liabilities: &TableView,
) {
    out.push_str(&heading("net_worth", false));
    if let Some(balance) = metrics.first() {
        let mut note = String::new();
        if let Some(delta) = metrics
            .get(1)
            .filter(|m| m.value != "--" && m.value.chars().any(|c| matches!(c, '1'..='9')))
        {
            if !delta.value.starts_with(['-', '+']) {
                note.push('+');
            }
            note.push_str(&delta.value);
            if let Some(rate) = &delta.change {
                note.push_str(&format!(" ({})", rate.trim_start_matches('+')));
            }
            note.push(' ');
            note.push_str(&label("net_worth.this_period"));
        }
        let tone = if balance.value.starts_with('-') {
            "tufte-expense"
        } else {
            "tufte-income"
        };
        out.push_str(r#"<div class="tufte-metric-row">"#);
        out.push_str(&card(
            report,
            "net_worth.current_balance",
            &balance.value,
            tone,
            &note,
        ));
        out.push_str("</div>");
    }
    out.push_str(r#"<div class="tufte-two-col">"#);
    for (name, tone, group) in [
        ("assets", "income", assets),
        ("liabilities", "expense", liabilities),
    ] {
        out.push_str(&format!(
            r#"<div><h3 class="tufte-subsection">{} <span class="tufte-{tone}">{}</span></h3>"#,
            escape(&label(&format!("net_worth.{name}"))),
            escape(&group.total)
        ));
        if group.rows.is_empty() && name == "liabilities" {
            out.push_str(&format!(
                r#"<p class="tufte-muted">{}</p>"#,
                escape(&label("net_worth.no_liabilities"))
            ));
        } else {
            out.push_str(&table("", &[]));
            for item in &group.rows {
                if let [title, amount, ..] = item.cells.as_slice() {
                    row(out, &[title, amount], 1);
                }
            }
            out.push_str("</tbody></table>");
        }
        out.push_str("</div>");
    }
    out.push_str("</div></section>");
}

fn whole_percent(rate: &str) -> String {
    rate.trim_end_matches('%')
        .parse::<rust_decimal::Decimal>()
        .map(|n| format!("{}%", kernel::money::round(n, 0)))
        .unwrap_or_else(|_| rate.to_owned())
}

fn trends(out: &mut String, monthly: &TableView) {
    if monthly.rows.len() < 2 {
        return;
    }
    out.push_str(&heading("trends", false));
    out.push_str(&table(
        "trends",
        &["month", "income", "expenses", "net", "savings_rate"],
    ));
    let mut partial = false;
    let mut footer = false;
    for item in &monthly.rows {
        if let [month, income, expense, net, rate] = item.cells.as_slice() {
            partial |= month.ends_with('*');
            let average = item.print_trend.is_none();
            if average {
                out.push_str("</tbody><tfoot>");
            }
            row(out, &[month, income, expense, net, &whole_percent(rate)], 1);
            if average {
                footer = true;
            }
        }
    }
    out.push_str(if footer {
        "</tfoot></table>"
    } else {
        "</tbody></table>"
    });
    if partial {
        out.push_str(&format!(
            r#"<p class="tufte-footnote">{}</p>"#,
            escape(&label("trends.current_month_note"))
        ));
    }
    out.push_str("</section>");
}

fn investments(
    report: &ReportView,
    out: &mut String,
    metrics: &[super::Metric],
    tables: &[TableView],
) {
    out.push_str(&heading("investments", false));
    out.push_str(r#"<div class="tufte-metric-row">"#);
    for (metric, key) in metrics.iter().zip([
        "portfolio_value",
        "total_return",
        "period_return",
        "contributions",
        "withdrawals",
    ]) {
        let mut value = metric.value.clone();
        let (tone, note) = match key {
            "total_return" | "period_return" => {
                let Some(change) = &metric.change else {
                    continue;
                };
                if !value.starts_with(['-', '+']) {
                    value.insert(0, '+');
                }
                ("", change.trim_matches(['(', ')']).to_owned())
            }
            "contributions" => ("tufte-income", label("investments.this_period")),
            "withdrawals" => ("tufte-expense", label("investments.this_period")),
            _ => ("", String::new()),
        };
        out.push_str(&card(
            report,
            &format!("investments.{key}"),
            &value,
            tone,
            &note,
        ));
    }
    out.push_str("</div>");
    if let Some(holdings) = tables
        .iter()
        .find(|table| table.title == t("reports.investment_performance.top_holdings"))
    {
        out.push_str(&format!(
            r#"<h3 class="tufte-subsection">{}</h3>"#,
            escape(&label("investments.top_holdings"))
        ));
        out.push_str(&table(
            "investments",
            &["holding", "weight", "value", "return"],
        ));
        for h in &holdings.rows {
            if let [title, weight, value, change, ..] = h.cells.as_slice() {
                let (ticker, name) = title.split_once(" · ").unwrap_or((title, ""));
                out.push_str(&format!(r#"<tr><td><strong>{}</strong> <span class="tufte-muted">{}</span></td><td class="tufte-right">{}</td><td class="tufte-right">{}</td><td class="tufte-right">{}</td></tr>"#,escape(ticker),escape(name),escape(weight),escape(value),escape(change)));
            }
        }
        out.push_str("</tbody></table>");
    }
    out.push_str("</section>");
}

fn spending(out: &mut String, tables: &[TableView]) {
    if tables.is_empty() {
        return;
    }
    out.push_str(&heading("spending", true));
    out.push_str(r#"<div class="tufte-two-col">"#);
    for group in tables {
        let name = group
            .title
            .split_once(": ")
            .map_or(group.title.as_str(), |(name, _)| name);
        let rows: Vec<_> = group.rows.iter().filter(|row| !row.indented).collect();
        out.push_str(&format!(
            r#"<div><h3 class="tufte-subsection">{} <span>{}</span></h3>"#,
            escape(name),
            escape(&group.total)
        ));
        out.push_str(&table("spending", &["category", "amount", "percent"]));
        for entry in rows.iter().take(8) {
            if let [name, amount, rate, ..] = entry.cells.as_slice() {
                row(out, &[name, amount, &whole_percent(rate)], 1);
            }
        }
        out.push_str("</tbody></table>");
        if rows.len() > 8 {
            let more = t_with(
                "reports.print.spending.more_categories",
                &[("count", &(rows.len() - 8))],
            );
            out.push_str(&format!(r#"<p class="tufte-muted">{}</p>"#, escape(&more)));
        }
        out.push_str("</div>");
    }
    out.push_str("</div></section>");
}

fn expenses(out: &mut String, expenses: &TableView) {
    out.push_str(&heading("biggest_expenses", true));
    out.push_str(&table(
        "biggest_expenses",
        &["date", "name", "category", "account", "amount"],
    ));
    for e in &expenses.rows {
        if let [name, account, category, amount, date, ..] = e.cells.as_slice() {
            let name = if e.badge.is_some() {
                format!("{} {}", name, label("biggest_expenses.one_time"))
            } else {
                name.clone()
            };
            row(out, &[date, &name, category, account, amount], 4);
        }
    }
    out.push_str("</tbody></table></section>");
}

pub fn render_print(report: &ReportView) -> Html {
    let mut sections = String::new();
    let section = |key: &str| {
        report
            .sections
            .iter()
            .find(|s| s.key == key)
            .map(|s| &s.body)
    };
    if let Some(SectionBody::NetWorth {
        metrics,
        assets,
        liabilities,
        ..
    }) = section("net_worth")
    {
        net_worth(report, &mut sections, metrics, assets, liabilities);
    }
    if let Some(monthly) = &report.monthly_trends {
        trends(&mut sections, monthly);
    }
    if let Some(SectionBody::Investments {
        metrics, tables, ..
    }) = section("investment_performance")
    {
        investments(report, &mut sections, metrics, tables);
    }
    if let Some(SectionBody::Breakdown { tables, .. }) = section("transactions_breakdown") {
        spending(&mut sections, tables);
    }
    if let Some(SectionBody::BiggestExpenses { table, .. }) = section("biggest_expenses") {
        expenses(&mut sections, table);
    }
    render_template(PrintTemplate {
        report,
        title: label("title"),
        generated: t_with(
            "reports.print.generated_on",
            &[("date", &report.generated_date.format("%B %d, %Y"))],
        ),
        summary_title: label("summary.title"),
        summary: summary(report),
        sections: Html::raw(sections),
        period: format!(
            "{} – {}",
            report.start_date.format("%B %d, %Y"),
            report.end_date.format("%B %d, %Y")
        ),
        footer: format!(
            "Sure · {} – {}",
            report.start_date.format("%B %Y"),
            report.end_date.format("%B %Y")
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::super::{Metric, TableRow};
    use super::*;

    #[test]
    fn print_omits_zero_changes_and_single_month_trends() {
        let mut report = ReportView {
            summary: vec![
                Metric {
                    value: "$150.00".into(),
                    change: Some("+0%".into()),
                    ..Default::default()
                },
                Metric {
                    value: "$10.00".into(),
                    change: Some("+0.0%".into()),
                    ..Default::default()
                },
            ],
            monthly_trends: Some(TableView {
                rows: vec![TableRow::default()],
                ..Default::default()
            }),
            ..Default::default()
        };
        let html = render_print(&report).0;
        assert!(!html.contains("tufte-metric-card-change"));
        assert!(!html.contains("tufte-table"));
        report.summary[0].change = Some("-1.2%".into());
        assert!(render_print(&report).0.contains("-1.2%"));
    }
}
