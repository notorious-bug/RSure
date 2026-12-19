fn text_field<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn items(value: &Value, key: &str) -> Vec<Value> {
    value.get(key).and_then(Value::as_array).cloned().unwrap_or_default()
}

fn field(value: &Value, key: &str) -> String {
    match value.get(key) {
        Some(Value::Number(number)) => number.to_string(),
        _ => escape(text_field(value, key)),
    }
}

fn safe_color(value: &Value) -> String {
    let color = text_field(value, "color");
    if (color.starts_with('#') && matches!(color.len(), 4 | 7 | 9)
        && color[1..].chars().all(|c| c.is_ascii_hexdigit()))
        || matches!(color, "var(--color-success)" | "var(--color-destructive)" | "var(--color-gray)") {
        color.to_owned()
    } else {
        "var(--color-gray)".to_owned()
    }
}

fn balance_sheet(section: &DashboardSectionData) -> Html {
    let payload = &section.payload;
    let mut html = format!("<div class=\"space-y-6\" id=\"balance-sheet\" data-always-expanded=\"{}\">",
        escape(&json_string(payload.get("always_expanded"))));
    for classification in items(payload, "classifications") {
        let groups = items(&classification, "groups");
        html.push_str(&format!("<div class=\"space-y-4 px-4\"><div class=\"flex items-center gap-2\"><h2 class=\"text-lg font-medium inline-flex items-center gap-1.5\"><span class=\"{}\">{}</span>",
            if classification["syncing"] == true { "animate-pulse" } else { "" }, field(&classification, "name")));
        if groups.is_empty() {
            let kind = text_field(&classification, "classification");
            html.push_str(&format!("</h2></div><div class=\"py-10 flex flex-col items-center\">{}<p class=\"text-primary text-sm font-medium mb-1 mt-4\">{}</p><p class=\"text-secondary text-sm text-center\">{}</p></div></div>",
                Icon::new(text_field(&classification, "icon")).render().0,
                escape(&t(&format!("pages.dashboard.balance_sheet.no_{kind}"))),
                escape(&t(&format!("pages.dashboard.balance_sheet.add_{kind}_accounts")))));
            continue;
        }
        html.push_str(&format!("<span class=\"text-secondary\">&middot;</span><span class=\"text-secondary font-medium text-lg privacy-sensitive\">{}</span></h2></div><div class=\"space-y-4\"><div class=\"flex gap-1\">", field(&classification, "total")));
        for group in &groups {
            let width = text_field(group, "weight").parse::<f64>().unwrap_or(0.0).clamp(0.0, 100.0);
            html.push_str(&format!("<div class=\"h-1.5 rounded-sm\" style=\"width: {width}%; background-color: {};\"></div>", safe_color(group)));
        }
        html.push_str("</div><div class=\"flex flex-wrap gap-4\">");
        for group in &groups {
            html.push_str(&format!("<div class=\"flex items-center gap-2 text-sm\"><div class=\"h-2.5 w-2.5 rounded-full\" style=\"background-color: {};\"></div><p class=\"text-secondary\">{}</p><p class=\"text-primary font-mono privacy-sensitive\">{}</p></div>",
                safe_color(group), field(group, "name"), field(group, "weight_label")));
        }
        html.push_str("</div><div class=\"bg-container-inset rounded-xl p-1 space-y-1 overflow-x-auto\"><div class=\"px-4 py-2 flex items-center uppercase text-xs font-medium text-secondary\">");
        html.push_str(&format!("<div class=\"w-40 shrink-0\">{}</div><div class=\"ml-auto text-right flex items-center gap-2\"><div class=\"w-20 shrink-0\">{}</div><div class=\"w-24 shrink-0\">{}</div></div></div><div class=\"rounded-lg bg-container font-medium text-sm min-w-fit\">",
            escape(&t("pages.dashboard.balance_sheet.name")), escape(&t("pages.dashboard.balance_sheet.weight")), escape(&t("pages.dashboard.balance_sheet.value"))));
        for group in &groups {
            let color = safe_color(group);
            html.push_str(&format!("<details class=\"group open:bg-container rounded-lg\" data-group-key=\"{}\"{}><summary class=\"cursor-pointer p-4 group-open:bg-container rounded-lg flex items-center justify-between\"><div class=\"w-40 shrink-0 flex items-center gap-1\">{}<p>{}</p></div><div class=\"flex items-center justify-between text-right gap-2\"><div class=\"w-20 shrink-0 flex items-center justify-end gap-2\">{}</div><div class=\"w-24 shrink-0 privacy-sensitive\">{}</div></div></summary><div>",
                field(group, "key"), if group["expanded"] == true { " open" } else { "" },
                Icon::new("chevron-right").size("sm").class("group-open:rotate-90").render().0,
                field(group, "name"), weight_bars(group, &color), field(group, "total")));
            for account in items(group, "accounts") {
                html.push_str(&format!("<div class=\"pl-7 pr-4 py-3 flex items-center justify-between text-sm font-medium\"><div class=\"flex items-center gap-2\"><div class=\"w-8 h-8 rounded-full bg-container-inset flex items-center justify-center\">{}</div><a href=\"/accounts/{}\">{}</a></div><div class=\"ml-auto flex items-center text-right gap-2\"><div class=\"w-20 shrink-0\">{}</div><div class=\"w-24 shrink-0 privacy-sensitive\">{}</div></div></div>",
                    Icon::new("wallet").size("sm").render().0, field(&account, "id"), field(&account, "name"),
                    weight_bars(&account, &color), field(&account, "balance")));
            }
            html.push_str("</div></details><div class=\"mx-4 border-t border-divider group-ruler\"></div>");
        }
        html.push_str("</div></div></div></div>");
    }
    if let Some(net_cash) = payload.get("net_cash").filter(|value| value.is_object()) {
        html.push_str(&net_cash_line(net_cash));
    }
    html.push_str("</div>");
    Html::raw(html)
}

/// The net cash line under the balance sheet: the total and a checklist of the accounts it counts,
/// saved as the user's preference.
fn net_cash_line(net_cash: &Value) -> String {
    use ui::ds::controls::Tooltip;
    use ui::html::hidden_field_tag;
    let count = net_cash["count"].as_u64().unwrap_or(0);
    let button_text = t_with("pages.dashboard.balance_sheet.net_cash_accounts", &[("count", &count)]);
    let mut fields = hidden_field_tag("_method", "patch").0;
    if let Some(token) = ui::context::csrf_token() {
        fields.push_str(&hidden_field_tag("authenticity_token", &token).0);
    }
    // The blank id lets unchecking every account save an empty selection.
    fields.push_str(&hidden_field_tag("preferences[net_cash_account_ids][]", "").0);
    let mut options = String::new();
    for account in items(net_cash, "choices") {
        options.push_str(&format!("<label class=\"filterable-item flex items-center gap-2 p-1.5 rounded-md hover:bg-container-inset-hover cursor-pointer\" data-filter-name=\"{name}\"><input type=\"checkbox\" name=\"preferences[net_cash_account_ids][]\" value=\"{id}\" class=\"checkbox checkbox--light\"{checked}><span class=\"text-sm text-primary truncate\">{name}</span></label>",
            name = field(&account, "name"), id = field(&account, "id"),
            checked = if account["checked"] == true { " checked" } else { "" }));
    }
    let search = t("pages.dashboard.balance_sheet.search_accounts");
    format!("<div id=\"net-cash\" class=\"px-4 flex items-center justify-between gap-4\"><h2 class=\"text-lg font-medium inline-flex items-center gap-1.5\">{title}<span class=\"text-secondary\">&middot;</span><span class=\"text-secondary font-medium text-lg privacy-sensitive\">{total}</span>{tooltip}</h2><details class=\"relative\"><summary class=\"cursor-pointer text-sm rounded-lg border border-secondary px-3 py-2\">{button_text}</summary><form action=\"/dashboard/preferences\" method=\"post\" data-turbo-frame=\"dashboard_sections\" class=\"absolute right-0 z-10 bg-container border border-primary rounded-lg p-3 w-56 space-y-2\">{fields}<div data-controller=\"list-filter\"><input type=\"search\" placeholder=\"{search}\" aria-label=\"{search}\" class=\"form-field__input\" data-list-filter-target=\"input\" data-action=\"input->list-filter#filter\"><div class=\"my-2 max-h-64 overflow-y-auto space-y-1\" data-list-filter-target=\"list\">{options}</div></div><button type=\"submit\" class=\"w-full text-sm font-medium\">{apply}</button></form></details></div>",
        title = escape(&t("pages.dashboard.balance_sheet.net_cash")),
        total = field(net_cash, "total"),
        tooltip = Tooltip::new().text(&t("pages.dashboard.balance_sheet.net_cash_hint")).render().0,
        search = escape(&search),
        apply = escape(&t("pages.dashboard.balance_sheet.apply")))
}

fn weight_bars(value: &Value, color: &str) -> String {
    let filled = value.get("filled_bars").and_then(Value::as_u64).unwrap_or(0);
    let mut html = String::from("<div class=\"w-full flex items-center justify-between gap-2\"><div class=\"flex gap-[3px]\">");
    for i in 0..5 {
        html.push_str(&format!("<div class=\"w-0.5 h-2.5 rounded-lg {}\" style=\"background-color: {color};\"></div>", if i < filled { "" } else { "opacity-20" }));
    }
    html.push_str(&format!("</div><p class=\"text-sm whitespace-nowrap privacy-sensitive\">{}</p></div>", field(value, "weight_label")));
    html
}

/// The return column's color, checked the way `safe_color` checks a trend's.
fn safe_return_color(row: &Value) -> String {
    safe_color(&serde_json::json!({ "color": row.get("return_color").cloned().unwrap_or(Value::Null) }))
}

fn investment_summary(section: &DashboardSectionData) -> Html {
    use ui::ds::table::{Column, Table};
    let p = &section.payload;
    if p.get("portfolio_value").is_none() {
        return Html::default();
    }
    let mut html = format!("<div id=\"investment-summary\" class=\"space-y-4\"><div class=\"flex justify-between gap-4 px-4\"><div class=\"space-y-2\"><h2 class=\"text-lg font-medium\">{}</h2><p class=\"text-primary text-3xl font-medium privacy-sensitive\">{}</p>",
        escape(&t("pages.dashboard.investment_summary.title")), field(p, "portfolio_value"));
    if let Some(trend) = p.get("unrealized_gain").filter(|v| !v.is_null()) {
        html.push_str(&format!("<div class=\"flex items-center gap-2 text-sm\"><span class=\"text-secondary\">{}:</span><span class=\"font-medium privacy-sensitive\" style=\"color: {};\">{} ({})</span></div>",
            escape(&t("pages.dashboard.investment_summary.total_return")), safe_color(trend), field(trend, "value"), field(trend, "percent")));
    }
    html.push_str("</div></div>");
    let holdings = items(p, "holdings");
    if !holdings.is_empty() {
        let table = Table::new(holdings).inset().label(&t("pages.dashboard.investment_summary.top_holdings_label"))
            .column(Column::new(&t("pages.dashboard.investment_summary.holding"), |v: &Value, _| {
                Html::raw(format!("<div class=\"flex items-center gap-3\"><div class=\"w-8 h-8 shrink-0 rounded-full bg-container-inset flex items-center justify-center text-xs font-medium text-secondary\">{}</div><div class=\"max-w-32\"><p class=\"font-medium truncate\">{}</p><p class=\"text-xs text-secondary\">{} <span class=\"@md:hidden whitespace-nowrap privacy-sensitive\">· <span class=\"sr-only\">{}</span> {}</span></p></div></div>",
                    field(v, "initials"), field(v, "ticker"), field(v, "name"),
                    escape(&t("pages.dashboard.investment_summary.weight")), field(v, "weight")))
            }).row_header())
            .column(Column::new(&t("pages.dashboard.investment_summary.weight"), |v: &Value, _| Html::text(text_field(v, "weight"))).numeric().hide_below("md").class("font-medium text-secondary privacy-sensitive"))
            .column(Column::new(&t("pages.dashboard.investment_summary.value"), |v: &Value, _| {
                let trend = match v.get("return_percent").and_then(Value::as_str) {
                    Some(percent) => format!("<span style=\"color: {}\">{}</span>", safe_return_color(v), escape(percent)),
                    None => "<span class=\"text-secondary\">-</span>".to_owned(),
                };
                Html::raw(format!("{}<p class=\"@md:hidden text-xs\"><span class=\"sr-only\">{}</span> {trend}</p>",
                    text_field(v, "value"), escape(&t("pages.dashboard.investment_summary.return"))))
            }).numeric().class("font-medium privacy-sensitive"))
            .column(Column::new(&t("pages.dashboard.investment_summary.return"), |v: &Value, _| {
                match v.get("return_percent").and_then(Value::as_str) {
                    Some(percent) => Html::raw(format!("<span class=\"privacy-sensitive\" style=\"color: {}\">{}</span>", safe_return_color(v), escape(percent))),
                    None => Html::raw("<span class=\"text-secondary\">-</span>"),
                }
            }).numeric().hide_below("md"));
        html.push_str(&format!("<div class=\"@container mx-4\">{}</div>", table.render().0));
    }
    if let Some(activity) = p.get("activity").filter(|v| !v.is_null()) {
        html.push_str(&format!("<div class=\"bg-container-inset rounded-xl p-1 mx-4\"><div class=\"px-4 py-2 uppercase text-xs font-medium text-secondary\">{}</div><div class=\"shadow-border-xs rounded-lg bg-container font-medium text-sm\"><div class=\"p-4 grid grid-cols-1 sm:grid-cols-3 gap-4\">", field(activity, "label")));
        for (key, icon) in [("contributions", "trending-up"), ("withdrawals", "trending-down"), ("trades", "arrow-left-right")] {
            let value = if key == "trades" { activity.get("trades_count").map_or_else(String::new, Value::to_string) } else { field(activity, key) };
            html.push_str(&format!("<div class=\"flex items-center gap-2\"><div class=\"w-8 h-8 p-1.5 rounded-full bg-container-inset flex items-center justify-center\">{}</div><div><p class=\"text-xs text-secondary\">{}</p><p class=\"font-medium text-primary privacy-sensitive\">{value}</p></div></div>",
                Icon::new(icon).size("sm").render().0, escape(&t(&format!("pages.dashboard.investment_summary.{key}")))));
        }
        html.push_str("</div></div></div>");
    }
    html.push_str("</div>");
    Html::raw(html)
}
fn widget_month_controls(p: &Value, dashboard: &DashboardData, month_key: &str, prefix: &str) -> String {
    use chrono::{Datelike, Months};
    let month = month_label(p);
    let today = dashboard.today;
    let first = today.with_day(1).unwrap_or(today);
    let mut html = format!("<details class=\"relative\"><summary class=\"cursor-pointer text-sm rounded-lg border border-secondary px-3 py-2\">{}</summary><div class=\"absolute right-0 z-10 bg-container border border-primary rounded-lg p-2 w-48\">", escape(&month));
    for offset in 0..12 {
        if let Some(date) = first.checked_sub_months(Months::new(offset)) {
            let date = date.to_string();
            let href = query_url("/", &dashboard.query_params, Some((month_key, &date)));
            let label = chrono::NaiveDate::parse_from_str(&date, "%Y-%m-%d").ok()
                .map(|date| kernel::i18n::l_date(date, "month_year")).unwrap_or(date);
            html.push_str(&format!("<a class=\"block px-3 py-2 rounded-md text-sm hover:bg-container-inset\" data-turbo-frame=\"dashboard_sections\" data-turbo-action=\"advance\" href=\"{}\">{}</a>", escape(&href), escape(&label)));
        }
    }
    html.push_str("</div></details>");
    let options = items(p, "account_options");
    if !options.is_empty() {
        html.push_str(&format!("<details class=\"relative\"><summary class=\"cursor-pointer text-sm rounded-lg border border-secondary px-3 py-2\">{}</summary><form action=\"/\" method=\"get\" data-turbo-frame=\"dashboard_sections\" data-turbo-action=\"advance\" class=\"absolute right-0 z-10 bg-container border border-primary rounded-lg p-3 w-56\">", escape(&t(&format!("pages.dashboard.{prefix}.filter_accounts_all")))));
        let name = if prefix == "cashflow_donut" { "cashflow_account_ids".to_owned() } else { format!("{prefix}_account_ids") };
        for (key, value) in &dashboard.query_params {
            if key != &name && key != &format!("{name}[]") && key != month_key {
                html.push_str(&format!("<input type=\"hidden\" name=\"{}\" value=\"{}\">", escape(key), escape(value)));
            }
        }
        html.push_str(&format!("<input type=\"hidden\" name=\"{}\" value=\"{}\">", escape(month_key), field(&p["period"], "start_date")));
        let ids = items(p, "account_ids");
        for account in options {
            let id = text_field(&account, "id");
            let checked = p["account_ids"].is_null() || ids.iter().any(|v| v.as_str() == Some(id));
            html.push_str(&format!("<label class=\"flex items-center gap-2 text-sm py-1\"><input type=\"checkbox\" name=\"{}[]\" value=\"{}\"{}>{}</label>", escape(&name), escape(id), if checked { " checked" } else { "" }, field(&account, "name")));
        }
        html.push_str(&format!("<button type=\"submit\" class=\"text-sm font-medium mt-2\">{}</button></form></details>", escape(&t(&format!("pages.dashboard.{prefix}.apply")))));
    }
    html
}

fn segment_list(segments: &[Value], _prefix: &str, start: &str, end: &str, account_ids: Option<&[Value]>) -> String {
    let mut html = String::new();
    for segment in segments {
        let id = text_field(segment, "id");
        let content = format!("<div class=\"flex items-center gap-3 flex-1 min-w-0\"><div class=\"h-7 w-7 shrink-0 rounded-full flex justify-center items-center\" style=\"color: {}; background-color: color-mix(in oklab, {} 10%, transparent)\">{}</div><span class=\"text-sm font-medium text-primary truncate\">{}</span></div><div class=\"flex items-center gap-4 shrink-0 text-right\"><span class=\"text-sm font-medium privacy-sensitive\">{}</span><span class=\"text-sm text-secondary w-10 privacy-sensitive\">{}%</span></div>",
            safe_color(segment), safe_color(segment), Icon::new(text_field(segment, "icon")).size("sm").render().0,
            field(segment, "name"), field(segment, "amount_formatted"), field(segment, "percentage"));
        let clickable = segment["clickable"] == true && !text_field(segment, "filter_value").is_empty();
        let tag = if clickable { "a" } else { "div" };
        let href = if clickable {
            let mut query = form_urlencoded::Serializer::new(String::new());
            query.append_pair("q[categories][]", text_field(segment, "filter_value"));
            // Only the cash flow rings' amounts exclude pending entries, so only its links filter
            // to confirmed and pin the accounts.
            if account_ids.is_some() {
                query.append_pair("q[status][]", "confirmed");
            }
            query.append_pair("q[start_date]", start).append_pair("q[end_date]", end);
            for id in account_ids.unwrap_or_default() {
                query.append_pair("q[account_ids][]", id.as_str().unwrap_or_default());
            }
            let query = query.finish();
            format!(" href=\"/transactions?{}\" data-turbo-frame=\"_top\" data-turbo-prefetch=\"false\"", escape(&query))
        } else { String::new() };
        html.push_str(&format!("<{tag}{href} class=\"flex items-center justify-between mx-3 p-3 rounded-lg group gap-3\" data-category-id=\"{}\" data-action=\"mouseenter->donut-chart#highlightSegment mouseleave->donut-chart#unhighlightSegment\">{content}</{tag}><div class=\"mx-3 border-t border-divider\"></div>", escape(id)));
    }
    html
}
fn cashflow_donut(section: &DashboardSectionData, dashboard: &DashboardData) -> Html {
    let p = &section.payload["cashflow_data"];
    let inflows = items(p, "inflows");
    let outflows = items(p, "outflows");
    let rings = serde_json::json!([chart_segments(&inflows), chart_segments(&outflows)]);
    let mut html = format!("<div id=\"cashflow-donut-section\" class=\"@container px-4 space-y-4\"><div class=\"flex flex-wrap items-center justify-between gap-3\"><p class=\"text-sm text-secondary\">{}</p><div class=\"flex items-center gap-2\">{}</div></div>",
        escape(&month_label(p)), widget_month_controls(p, dashboard, "cashflow_month", "cashflow_donut"));
    if p["has_categories"] != true {
        html.push_str(&format!("<p class=\"text-sm text-secondary text-center py-8\">{}</p></div>", escape(&t("pages.dashboard.cashflow_donut.no_data"))));
        return Html::raw(html);
    }
    let period = &p["period"];
    html.push_str(&format!("<div class=\"flex flex-col @2xl:flex-row gap-8 items-center\" data-controller=\"donut-chart\" data-donut-chart-rings-value=\"{}\" data-donut-chart-segment-opacity-value=\"0.9\" data-donut-chart-extended-hover-value=\"true\" data-donut-chart-hover-extension-value=\"3\" data-donut-chart-enable-click-value=\"true\" data-donut-chart-start-date-value=\"{}\" data-donut-chart-end-date-value=\"{}\" data-donut-chart-account-ids-value=\"{}\" data-donut-chart-statuses-value=\"[&quot;confirmed&quot;]\">",
        escape(&rings.to_string()), field(period, "start_date"), field(period, "end_date"), escape(&json_string(Some(&serde_json::json!(items(p, "drilldown_account_ids")))))));
    html.push_str(&format!("<div class=\"w-full @2xl:w-1/3 max-w-75 px-4\"><div class=\"h-75 relative\"><div data-donut-chart-target=\"chartContainer\" class=\"absolute inset-0 pointer-events-none\"></div><div data-donut-chart-target=\"contentContainer\" class=\"flex justify-center items-center h-full\"><div data-donut-chart-target=\"defaultContent\" class=\"flex flex-col items-center\"><div class=\"text-secondary text-sm mb-2\">{}</div><div data-donut-chart-target=\"amount\" class=\"text-3xl font-medium text-primary privacy-sensitive whitespace-nowrap\">{}</div><p class=\"text-sm text-secondary privacy-sensitive\">{}</p><p class=\"text-sm font-medium privacy-sensitive\">{}</p></div>",
        escape(&t("pages.dashboard.cashflow_donut.spent")), field(p, "total_expense_formatted"),
        escape(&t_with("pages.dashboard.cashflow_donut.of_income", &[("amount", &text_field(p, "total_income_formatted"))])),
        escape(&t_with(if text_field(p, "net").starts_with('-') { "pages.dashboard.cashflow_donut.over_amount" } else { "pages.dashboard.cashflow_donut.left_amount" }, &[("amount", &text_field(p, "net_formatted"))]))));
    for segment in inflows.iter().chain(&outflows) {
        html.push_str(&format!("<div id=\"segment_{}\" class=\"hidden\"><div class=\"flex flex-col gap-2 items-center\"><p class=\"text-sm text-secondary\">{}</p><p data-donut-chart-target=\"amount\" class=\"text-3xl font-medium text-primary privacy-sensitive whitespace-nowrap\">{}</p><p class=\"text-sm text-secondary privacy-sensitive\">{}%</p></div></div>",
            field(segment, "id"), field(segment, "name"), field(segment, "amount_formatted"), field(segment, "percentage")));
    }
    html.push_str("</div></div></div><div class=\"w-full @2xl:w-2/3 bg-container-inset rounded-xl p-1 space-y-1 overflow-x-auto\">");
    for (key, segments, total) in [("inflows", &inflows, "total_income_formatted"), ("outflows", &outflows, "total_expense_formatted")] {
        html.push_str(&format!("<div class=\"px-4 py-2 flex items-center uppercase text-xs font-medium text-secondary\"><span>{} · {}</span><div class=\"ml-auto flex items-center gap-6\"><span class=\"privacy-sensitive\">{}</span><span>{}</span></div></div><div class=\"py-3 shadow-border-xs rounded-lg bg-container font-medium text-sm\">",
            escape(&t(&format!("pages.dashboard.cashflow_donut.{key}"))), segments.len(), field(p, total), escape(&t("pages.dashboard.cashflow_donut.weight"))));
        html.push_str(&segment_list(segments, key, text_field(period, "start_date"), text_field(period, "end_date"), Some(&items(p, "drilldown_account_ids"))));
        html.push_str("</div>");
    }
    html.push_str("</div></div></div>");
    Html::raw(html)
}

/// A segment's amount as the outflows donut writes it: the symbol, a no-break space after a
/// letter or dot symbol ("Lei 1,234.56", "Rs. 1,234.56"), then the number grouped with commas.
fn segment_amount(symbol: &str, amount: &Value) -> String {
    let number = amount.as_f64().map(|n| format!("{n:?}")).unwrap_or_default();
    let (whole, fraction) = number.split_once('.').unwrap_or((&number, ""));
    let (sign, digits) = whole.strip_prefix('-').map_or(("", whole), |rest| ("-", rest));
    let mut grouped = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    let spacer = if symbol.chars().last().is_some_and(|c| c.is_alphabetic() || c == '.') { "\u{a0}" } else { "" };
    let fraction = if fraction.is_empty() { String::new() } else { format!(".{fraction}") };
    format!("{symbol}{spacer}{sign}{grouped}{fraction}")
}

fn outflows_donut(section: &DashboardSectionData, dashboard: &DashboardData) -> Html {
    let p = &section.payload;
    let categories = items(p, "categories");
    let mut html = format!("<div id=\"outflows-donut-section\" class=\"@container\"><div class=\"px-4\"><div class=\"flex flex-col @2xl:flex-row gap-8 items-center\" data-controller=\"donut-chart\" data-donut-chart-segments-value=\"{}\" data-donut-chart-segment-opacity-value=\"0.9\" data-donut-chart-extended-hover-value=\"true\" data-donut-chart-hover-extension-value=\"3\" data-donut-chart-enable-click-value=\"true\" data-donut-chart-start-date-value=\"{}\" data-donut-chart-end-date-value=\"{}\">",
        escape(&serde_json::Value::Array(chart_segments(&categories)).to_string()), dashboard.period.start_date(), dashboard.period.end_date());
    html.push_str(&format!("<div class=\"w-full @2xl:w-1/3 max-w-[300px] px-4\"><div class=\"h-[300px] relative\"><div data-donut-chart-target=\"chartContainer\" class=\"absolute inset-0 pointer-events-none\"></div><div data-donut-chart-target=\"contentContainer\" class=\"flex justify-center items-center h-full\"><div data-donut-chart-target=\"defaultContent\" class=\"flex flex-col items-center\"><div class=\"text-secondary text-sm mb-2\">{}</div><div data-donut-chart-target=\"amount\" class=\"text-3xl font-medium text-primary privacy-sensitive whitespace-nowrap\">{}</div></div>",
        escape(&t("pages.dashboard.outflows_donut.total_outflows")), field(p, "total_formatted")));
    for category in &categories {
        html.push_str(&format!("<div id=\"segment_{}\" class=\"hidden\"><div class=\"flex flex-col gap-2 items-center\"><p class=\"text-sm text-secondary\">{}</p><p data-donut-chart-target=\"amount\" class=\"text-3xl font-medium text-primary privacy-sensitive whitespace-nowrap\">{}</p><p class=\"text-sm text-secondary privacy-sensitive\">{}%</p></div></div>", field(category, "id"), field(category, "name"), escape(&segment_amount(text_field(p, "currency_symbol"), &category["amount"])), field(category, "percentage")));
    }
    html.push_str(&format!("</div></div></div><div class=\"w-full @2xl:w-2/3 bg-container-inset rounded-xl p-1 space-y-1 overflow-x-auto\"><div class=\"px-4 py-2 flex items-center uppercase text-xs font-medium text-secondary\"><span>{} · {}</span><div class=\"ml-auto flex items-center gap-6\"><span>{}</span><span>{}</span></div></div><div class=\"py-3 shadow-border-xs rounded-lg bg-container font-medium text-sm\">",
        escape(&t("pages.dashboard.outflows_donut.categories")), categories.len(), escape(&t("pages.dashboard.outflows_donut.value")), escape(&t("pages.dashboard.outflows_donut.weight"))));
    html.push_str(&segment_list(&categories, "outflows", &dashboard.period.start_date().to_string(), &dashboard.period.end_date().to_string(), None));
    html.push_str("</div></div></div></div></div>");
    Html::raw(html)
}
fn money_flow(section: &DashboardSectionData, dashboard: &DashboardData) -> Html {
    let p = &section.payload;
    let income = t("pages.dashboard.money_flow.income");
    let expenses = t("pages.dashboard.money_flow.expenses");
    let period = &p["period"];
    let mut html = format!("<div id=\"money-flow-section\" class=\"px-4 space-y-4\"><div class=\"flex flex-wrap items-center justify-between gap-3\"><p class=\"text-sm text-secondary\">{} – {}</p><div class=\"flex items-center gap-2\">{}</div></div><div class=\"flex flex-col gap-6{}\"><div class=\"w-full space-y-2{}\"><div class=\"flex items-center justify-between gap-4 px-1\"><div class=\"flex items-center gap-4\"><span class=\"flex items-center gap-1.5 text-xs text-secondary\"><span class=\"w-2 h-2 rounded-full bg-success\"></span>{}</span><span class=\"flex items-center gap-1.5 text-xs text-secondary\"><span class=\"w-2 h-2 rounded-full bg-subdued\"></span>{}</span></div></div>",
        field(period, "start_date"), field(period, "end_date"),
        widget_month_controls(p, dashboard, "money_flow_month", "money_flow"),
        if section.layout.col_span == "full" { " xl:flex-row" } else { "" },
        if section.layout.col_span == "full" { " xl:w-3/5" } else { "" }, escape(&income), escape(&expenses));
    let currency = text_field(p, "currency");
    html.push_str(&format!("<div class=\"w-full h-44 privacy-sensitive\" data-controller=\"bar-chart\" data-bar-chart-data-value=\"{}\" data-bar-chart-currency-value=\"{}\" data-bar-chart-income-label-value=\"{}\" data-bar-chart-expense-label-value=\"{}\"></div></div><div class=\"w-full space-y-4{}\"><p class=\"text-sm font-medium text-primary capitalize\">{}</p><div class=\"flex items-center justify-between text-sm\"><span class=\"text-secondary\">{}</span><span class=\"font-medium text-lg tabular-nums privacy-sensitive {}\">{}</span></div>",
        escape(&json_string(p.get("bars"))), escape(currency), escape(&income), escape(&expenses),
        if section.layout.col_span == "full" { " xl:w-2/5" } else { "" }, escape(&month_label(p)),
        escape(&t("pages.dashboard.money_flow.balance")),
        if text_field(p, "balance").starts_with('-') { "text-destructive" } else { "text-success" }, field(p, "balance_formatted")));
    for (label, key, color) in [(&income, "income_formatted", "bg-success"), (&expenses, "expense_formatted", "bg-subdued")] {
        let kind = if key == "income_formatted" { "income" } else { "expense" };
        let mut query = form_urlencoded::Serializer::new(String::new());
        query.append_pair("q[types][]", kind).append_pair("q[status][]", "confirmed")
            .append_pair("q[start_date]", text_field(period, "start_date"))
            .append_pair("q[end_date]", text_field(period, "end_date"));
        for id in items(p, "drilldown_account_ids") {
            query.append_pair("q[account_ids][]", id.as_str().unwrap_or_default());
        }
        let query = query.finish();
        html.push_str(&format!("<a href=\"/transactions?{}\" data-turbo-frame=\"_top\" class=\"flex items-center justify-between p-3 border border-secondary rounded-lg hover:bg-container-inset-hover transition-colors group\"><span class=\"flex items-center gap-2 text-sm text-primary\"><span class=\"w-2.5 h-2.5 rounded-full {color}\"></span>{}</span><span class=\"flex items-center gap-2\"><span class=\"text-sm font-medium tabular-nums privacy-sensitive\">{}</span>{}</span></a>",
            escape(&query), escape(label), field(p, key), Icon::new("chevron-right").size("sm").render().0));
    }
    html.push_str("</div></div></div>");
    Html::raw(html)
}
fn spending_trend(section: &DashboardSectionData, dashboard: &DashboardData) -> Html {
    let p = &section.payload["spending_trend_data"];
    let mut html = format!("<div id=\"spending-trend-section\" class=\"px-4 space-y-4\"><div class=\"flex flex-wrap items-center justify-between gap-3\"><p class=\"text-sm text-secondary hidden sm:block\">{}</p><p class=\"text-sm text-secondary sm:hidden\">{}</p><div class=\"flex flex-wrap items-center gap-2\">",
        field(p, "date_range_long"), field(p, "date_range_short"));
    html.push_str(&widget_month_controls(p, dashboard, "spending_month", "spending_trend"));
    html.push_str(&format!("<details class=\"relative\"><summary class=\"cursor-pointer text-sm rounded-lg border border-secondary px-3 py-2\">{}</summary><div class=\"absolute right-0 z-10 bg-container border border-primary rounded-lg p-2 w-48\">",
        escape(&kernel::i18n::t_with("pages.dashboard.spending_trend.compare_months", &[("count", &p["compare_months"].as_u64().unwrap_or(1))]))));
    for count in 1..=5 {
        let count = count.to_string();
        let href = query_url("/", &dashboard.query_params, Some(("spending_compare_months", &count)));
        html.push_str(&format!("<a class=\"block px-3 py-2 rounded-md text-sm hover:bg-container-inset\" data-turbo-frame=\"dashboard_sections\" data-turbo-action=\"advance\" href=\"{}\">{}</a>",
            escape(&href), escape(&kernel::i18n::t_with("pages.dashboard.spending_trend.compare_months", &[("count", &count.parse::<u64>().unwrap_or(1))]))));
    }
    html.push_str("</div></details>");
    html.push_str(&spending_category_filter(p, dashboard));
    html.push_str(&format!("</div></div><div class=\"flex items-center justify-between gap-4\"><div class=\"flex items-center gap-3 min-w-0\"><span class=\"w-1 h-10 rounded-full bg-success shrink-0\"></span><div><p class=\"text-sm text-primary capitalize\">{}</p><p class=\"flex flex-wrap items-baseline gap-x-2\"><span class=\"font-medium text-lg tabular-nums text-primary privacy-sensitive whitespace-nowrap\">{}</span><span class=\"text-sm tabular-nums privacy-sensitive whitespace-nowrap {}\">{}</span></p></div></div><div class=\"flex items-center gap-3 min-w-0\"><span class=\"w-1 h-10 rounded-full bg-subdued shrink-0\"></span><div><p class=\"text-sm text-secondary\">{}</p><p class=\"font-medium text-lg tabular-nums text-secondary privacy-sensitive\">{}</p></div></div></div>",
        escape(&month_label(p)), field(p, "current_total_formatted"), delta_color(text_field(p, "delta")), field(p, "delta_formatted"), field(p, "previous_label"), field(p, "previous_total_formatted")));
    let has_data = items(p, "current").iter().any(|point| point.get("value").and_then(Value::as_f64).or_else(|| text_field(point, "value").parse::<f64>().ok()).unwrap_or(0.0) > 0.0)
        || items(p, "comparisons").iter().any(|series| items(series, "series").iter().any(|point| point.get("value").and_then(Value::as_f64).or_else(|| text_field(point, "value").parse::<f64>().ok()).unwrap_or(0.0) > 0.0));
    if has_data {
        let chart = serde_json::json!({"days": p["days"], "current_days": p["current_days"], "axis_labels": p["axis_labels"], "current": p["current"], "comparisons": p["comparisons"]});
        html.push_str(&format!("<div class=\"w-full min-h-52 privacy-sensitive\" style=\"height: var(--dash-widget-h, 13rem);\" data-controller=\"spending-chart\" data-spending-chart-data-value=\"{}\" data-spending-chart-current-label-value=\"{}\"></div>", escape(&chart.to_string()), escape(&month_label(p))));
    } else {
        html.push_str(&format!("<div class=\"w-full h-52 flex items-center justify-center\"><p class=\"text-secondary text-sm\">{}</p></div>", escape(&t("pages.dashboard.spending_trend.no_data"))));
    }
    html.push_str("</div>");
    Html::raw(html)
}
/// The category filter beside the spending trend's month picker: a popover form back into the
/// dashboard frame with a searchable checklist. A parent is submitted only while all its
/// subcategories are checked (the `category-filter` controller's cascade), so the selection lives
/// in the URL. Every other view param rides along as a hidden field so applying it resets nothing.
/// Spending that fell against the comparison is good news, so a negative delta is green.
fn delta_color(delta: &str) -> &'static str {
    match delta.parse::<rust_decimal::Decimal>() {
        Ok(delta) if delta.is_sign_negative() && !delta.is_zero() => "text-success",
        Ok(delta) if delta.is_zero() => "text-secondary",
        _ => "text-destructive",
    }
}

fn spending_category_filter(p: &Value, dashboard: &DashboardData) -> String {
    use ui::ds::{
        button::Button,
        overlays::{Popover, Trigger},
        pill::Pill,
        simple::SearchInput,
    };
    let options = items(p, "category_options");
    if options.is_empty() {
        return String::new();
    }
    let label = if p["category_ids"].is_null() {
        t("pages.dashboard.spending_trend.filter_categories_all")
    } else {
        kernel::i18n::t_with(
            "pages.dashboard.spending_trend.filter_categories",
            &[("count", &p["selected_category_count"].as_u64().unwrap_or(0))],
        )
    };
    let mut form = String::from("<form action=\"/\" method=\"get\" data-turbo-frame=\"dashboard_sections\" data-turbo-action=\"advance\" class=\"p-3 w-56 space-y-2\">");
    for (key, value) in &dashboard.query_params {
        if !matches!(key.trim_end_matches("[]"), "spending_month" | "spending_category_ids") {
            form.push_str(&format!("<input type=\"hidden\" name=\"{}\" value=\"{}\">", escape(key), escape(value)));
        }
    }
    form.push_str(&format!("<input type=\"hidden\" name=\"spending_month\" value=\"{}\">", escape(&p["month"].as_str().map(str::to_owned).unwrap_or_default())));
    let search_label = t("pages.dashboard.spending_trend.search_categories");
    form.push_str("<div data-controller=\"list-filter category-filter\">");
    form.push_str(&SearchInput::new().variant("embedded").placeholder(&search_label).aria_label(&search_label)
        .data("list_filter_target", "input").data("action", "input->list-filter#filter").render().0);
    form.push_str("<div class=\"my-2 max-h-64 overflow-y-auto space-y-1\" data-list-filter-target=\"list\">");
    for option in options {
        let name = text_field(&option, "name");
        let parent_id = option["parent_id"].as_str().unwrap_or_default();
        let mut pill = Pill::new().label(name).custom_color(text_field(&option, "color")).icon_size("sm").marker(false).size("md").truncate().title(name);
        if let Some(icon) = option["icon"].as_str().filter(|icon| !icon.is_empty()) {
            pill = pill.icon(icon);
        }
        form.push_str(&format!("<label class=\"filterable-item flex items-center gap-2 p-1.5 rounded-md hover:bg-container-inset-hover cursor-pointer\" data-filter-name=\"{}\"><input type=\"checkbox\" name=\"spending_category_ids[]\" value=\"{}\"{} class=\"checkbox checkbox--light\" data-category-filter-target=\"checkbox\" data-action=\"change->category-filter#toggle\" data-category-id=\"{}\" data-parent-id=\"{}\">{}<div class=\"min-w-0\">{}</div></label>",
            escape(name), field(&option, "value"), if option["checked"] == true { " checked" } else { "" },
            escape(option["id"].as_str().unwrap_or_default()), escape(parent_id),
            if parent_id.is_empty() { String::new() } else { Icon::new("corner-down-right").size("sm").render().0 },
            pill.render().0));
    }
    form.push_str("</div></div>");
    form.push_str(&Button::new().variant("primary").text(&t("pages.dashboard.spending_trend.apply")).full_width().attr("type", "submit").render().0);
    form.push_str("</form>");
    Popover::new().variant("button").no_padding()
        .button(Trigger::Button(Button::new().variant("outline").text(&label).icon("list-filter")))
        .custom_content(Html::raw(form)).render().0
}

fn sankey_chart(data: &Value, dashboard: &DashboardData) -> Html {
    let title = escape(&t("pages.dashboard.cashflow_sankey.zoom_out"));
    let icon = Icon::new("arrow-left").size("sm").render().0;
    Html::raw(format!("<div data-controller=\"sankey-chart\" data-sankey-chart-data-value=\"{}\" data-sankey-chart-currency-symbol-value=\"{}\" data-sankey-chart-start-date-value=\"{}\" data-sankey-chart-end-date-value=\"{}\" class=\"w-full h-full privacy-sensitive flex flex-col gap-2\"><div class=\"flex justify-start px-4\"><button type=\"button\" title=\"{title}\" aria-label=\"{title}\" hidden data-sankey-chart-target=\"zoomOutButton\" data-action=\"sankey-chart#zoomOut\">{icon}</button></div><div data-sankey-chart-target=\"chart\" class=\"min-h-0 flex-1\"></div></div>",
        escape(&data.to_string()), field(data, "currency_symbol"), dashboard.period.start_date(), dashboard.period.end_date()))
}

fn chart_segments(segments: &[Value]) -> Vec<Value> {
    segments.iter().cloned().map(|mut segment| {
        if let Some(object) = segment.as_object_mut() {
            object.remove("amount_formatted");
        }
        segment
    }).collect()
}
fn cashflow_sankey_with_preview(section: &DashboardSectionData, dashboard: &DashboardData) -> Html {
    use ui::ds::{controls::Toggle, overlays::{Dialog, DialogHeader}};
    let mut html = cashflow_sankey(section, dashboard).0;
    let payload = &section.payload;
    if payload["preview_available"] != true {
        return Html::raw(html);
    }
    let enabled = payload["preview_enabled"] == true;
    let toggle = Toggle::new("cashflow_preview_enabled")
        .name("preferences[cashflow_preview_enabled]").checked(enabled)
        .attr("data-auto-submit-form-target", "auto")
        .attr("data-autosubmit-debounce-timeout", "0").render();
    // Posts to the same preferences endpoint as the Sankey grouping; the HTML response redirects
    // back so this section re-renders with or without the chart.
    let mut fields = hidden_field_tag("_method", "patch").0;
    if let Some(token) = ui::context::csrf_token() {
        fields.push_str(&hidden_field_tag("authenticity_token", &token).0);
    }
    html.push_str(&format!("<form action=\"/dashboard/preferences\" method=\"post\" class=\"mt-4 border-t border-primary px-4 pt-4\" data-controller=\"auto-submit-form\">{fields}<label for=\"cashflow_preview_enabled\" class=\"flex cursor-pointer items-center gap-4 justify-between\"><div class=\"text-sm space-y-1\"><p class=\"text-primary font-medium\">{}</p><p class=\"text-secondary\">{}</p></div>{}</label></form>",
        escape(&t("pages.dashboard.cashflow_preview.opt_in_title")),
        escape(&t("pages.dashboard.cashflow_preview.opt_in_description")), toggle.0));
    if !enabled {
        return Html::raw(html);
    }
    let legacy = json_string(payload.get("sankey_data"));
    let group = payload["preview_group_by"].as_str().unwrap_or("category");
    let chart = preview_chart(dashboard);
    let dialog = Dialog::new().auto_open(false).width("expanded").disable_frame()
        .attr("data-sankey-preview-target", "expandedDialog")
        .attr("data-action", "close->sankey-preview#restoreDrag")
        .header(DialogHeader::new().title(&t("pages.dashboard.cashflow_preview.title")))
        .body(Html::raw(format!("<div class=\"w-full h-[85dvh] max-h-[90dvh] overflow-auto overscroll-contain\">{}</div>", chart.0)))
        .render();
    let feedback = Dialog::new().auto_open(false).disable_frame()
        .attr("data-sankey-preview-target", "feedbackDialog")
        .header(DialogHeader::new().title(&t("pages.dashboard.cashflow_preview.feedback_title")))
        .body(Html::raw(format!("<p role=\"status\" data-sankey-preview-target=\"status\" data-loading=\"{}\" data-unavailable=\"{}\" data-thanks=\"{}\"></p><form hidden data-sankey-preview-target=\"form\"><label data-feedback-question></label><textarea name=\"feedback\"></textarea></form>",
            escape(&t("pages.dashboard.cashflow_preview.feedback_loading")),
            escape(&t("pages.dashboard.cashflow_preview.feedback_unavailable")),
            escape(&t("pages.dashboard.cashflow_preview.feedback_thanks"))))).render();
    let url = format!("/dashboard/cash_flow?start_date={}&end_date={}", dashboard.period.start_date(), dashboard.period.end_date());
    html.push_str(&format!("<section id=\"cashflow-preview\" class=\"mt-4 space-y-4 ph-no-capture group/sankey-preview\" data-controller=\"sankey-preview\" data-sankey-preview-legacy-data-value=\"{}\" data-action=\"cash-flow:state->sankey-preview#update turbo:before-cache@document->sankey-preview#clear turbo:morph@document->sankey-preview#resume keydown->sankey-preview#stopKeydown\"><header class=\"px-4 flex flex-wrap items-center justify-between gap-2\"><h3 class=\"font-medium text-primary\">{}</h3><button type=\"button\" disabled data-sankey-preview-target=\"expandButton\" data-action=\"sankey-preview#expand\" aria-label=\"{}\">{}</button></header><div data-controller=\"cash-flow\" data-sankey-preview-target=\"display\" data-cash-flow-url-value=\"{}\" data-cash-flow-group-by-value=\"{}\"><div class=\"px-4 flex flex-wrap items-center justify-end gap-2\"><span class=\"text-xs text-secondary\">{}</span><div class=\"segmented-control\">",
        escape(&legacy), escape(&t("pages.dashboard.cashflow_preview.title")), escape(&t("global.expand")),
        Icon::new("maximize-2").size("sm").render().0, escape(&url), escape(group),
        escape(&t("pages.dashboard.cashflow_preview.group_by_label"))));
    for option in ["category", "account"] {
        html.push_str(&format!("<button type=\"button\" class=\"segmented-control__segment {}\" data-cash-flow-target=\"groupBySegment\" data-group-by=\"{option}\" data-action=\"cash-flow#groupBy\" aria-pressed=\"{}\">{}</button>",
            if option == group { "segmented-control__segment--active" } else { "" }, option == group,
            escape(&t(&format!("pages.dashboard.cashflow_preview.group_by_{option}")))));
    }
    html.push_str(&format!("</div></div><p data-cash-flow-target=\"loading\" role=\"status\" class=\"p-4 text-secondary\">{}</p><div data-cash-flow-target=\"error\" hidden role=\"alert\" class=\"p-4 space-y-3\"><p>{}</p><button type=\"button\" data-action=\"cash-flow#load\">{}</button></div><div data-cash-flow-target=\"content\" hidden><div class=\"w-full h-96 overflow-x-auto overscroll-x-contain\" tabindex=\"0\" role=\"region\" aria-label=\"{}\">{}</div>{}</div><p data-cash-flow-target=\"empty\" hidden class=\"p-4 text-secondary\">{}</p></div>{}</section>",
        escape(&t("pages.dashboard.cashflow_sankey.loading")), escape(&t("pages.dashboard.cashflow_sankey.load_error")),
        escape(&t("pages.dashboard.cashflow_sankey.retry")), escape(&t("pages.dashboard.cashflow_preview.title")),
        chart.0, dialog.0, escape(&t("pages.dashboard.cashflow_sankey.no_data_title")), feedback.0));
    Html::raw(html)
}

fn preview_chart(dashboard: &DashboardData) -> Html {
    let labels = serde_json::json!({
        "cash_flow": t("pages.dashboard.cashflow_preview.node_labels.cash_flow"),
        "surplus": t("pages.dashboard.cashflow_preview.node_labels.surplus"),
        "deficit": t("pages.dashboard.cashflow_preview.node_labels.deficit"),
        "invested": t("pages.dashboard.cashflow_preview.node_labels.invested")
    });
    let mut html = format!("<div data-controller=\"preview-sankey-chart\" data-action=\"turbo:before-cache@document->preview-sankey-chart#clear\" data-cash-flow-target=\"chart\" data-preview-sankey-chart-labels-value=\"{}\" data-preview-sankey-chart-start-date-value=\"{}\" data-preview-sankey-chart-end-date-value=\"{}\" class=\"w-full min-w-0 h-full privacy-sensitive flex flex-col gap-2\"><div class=\"flex items-center justify-between gap-2 px-4\"><button type=\"button\" hidden data-preview-sankey-chart-target=\"zoomOutButton\" data-action=\"preview-sankey-chart#zoomOut\" aria-label=\"{}\">{}</button><div class=\"segmented-control ml-auto\" aria-label=\"{}\">",
        escape(&labels.to_string()), dashboard.period.start_date(), dashboard.period.end_date(),
        escape(&t("pages.dashboard.cashflow_sankey.zoom_out")), Icon::new("arrow-left").size("sm").render().0,
        escape(&t("pages.dashboard.cashflow_preview.sort_label")));
    for order in ["auto", "ascending", "descending"] {
        html.push_str(&format!("<button type=\"button\" class=\"segmented-control__segment {}\" data-preview-sankey-chart-target=\"sortSegment\" data-sort-order=\"{order}\" data-action=\"preview-sankey-chart#setSort\">{}</button>",
            if order == "auto" { "segmented-control__segment--active" } else { "" },
            escape(&t(&format!("pages.dashboard.cashflow_preview.sort_{order}")))));
    }
    html.push_str("</div></div><div data-preview-sankey-chart-target=\"chart\" class=\"min-h-0 flex-1\"></div></div>");
    Html::raw(html)
}

fn month_label(value: &Value) -> String {
    let month = text_field(value, "month");
    chrono::NaiveDate::parse_from_str(month, "%Y-%m-%d").ok()
        .map_or_else(|| month.to_owned(), |date| kernel::i18n::l_date(date, "month_year"))
}
