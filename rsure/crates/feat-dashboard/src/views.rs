//! Askama views for Sure's dashboard page.
use crate::data::{DashboardData, DashboardSectionData};
use askama::Template;
use axum::response::{Html as HtmlResponse, IntoResponse, Response};
use chrono::Utc;
use kernel::{AppState, auth::CurrentUser};
use serde_json::Value;
use ui::{
    ds::button::Button,
    ds::link::Link,
    html::{Attrs, Html, content_tag, escape, hidden_field_tag},
    i18n::{t, t_with},
    icons::Icon,
    layouts::{Layout, Page},
    period_picker::PeriodPicker,
};

#[derive(Template)]
#[template(path = "pages/dashboard.html")]
struct DashboardTemplate<'a> {
    content: &'a Html,
}

#[derive(Template)]
#[template(path = "pages/dashboard/section.html")]
struct SectionTemplate<'a> {
    key: &'a str,
    span_class: &'a str,
    height_style: &'a str,
    autofocus: bool,
    extra_controller: &'a str,
    collapsed: bool,
    aria_label: &'a str,
    toggle_label: &'a str,
    expanded: bool,
    chevron_icon: &'a Html,
    title: &'a str,
    tools: &'a Html,
    grip_icon: &'a Html,
    body: &'a Html,
}

#[derive(Template)]
#[template(path = "pages/dashboard/no_accounts_graph_placeholder.html")]
struct NoAccountsTemplate<'a> {
    icon: &'a Html,
    title: &'a str,
    description: &'a str,
    add_account: &'a Html,
}

pub async fn render_dashboard(
    data: DashboardData,
    state: &AppState,
    current: &CurrentUser,
) -> Response {
    let mut data = data;
    let preferences = current.user.preferences();
    if let Some(section) = data
        .sections
        .iter_mut()
        .find(|section| section.key == "cashflow_sankey")
    {
        section.payload["preview_available"] =
            serde_json::json!(preferences.preview_features_enabled());
        section.payload["preview_enabled"] =
            serde_json::json!(preferences.cashflow_preview_enabled());
        section.payload["preview_group_by"] =
            current.user.preferences["cashflow_sankey_group_by"].clone();
    }
    let today = current.family.local_date(Utc::now());
    let notes = match ui::exchange_rate_notes::render(&state.db, &current.family, today).await {
        Ok(notes) => notes,
        Err(error) => return kernel::AppError::from(error).into_response(),
    };
    let mut content = notes.0;
    if data.has_accounts {
        content.push_str(&format!(
            "<div class=\"flex items-center justify-end mb-4\">{}</div>",
            period_picker(&data, today).0
        ));
        if data.customizing {
            content.push_str(&hidden_sections(&data));
        }
        if !data.customizing && visible_sections(&data).is_empty() {
            content.push_str(&all_hidden_state());
        }
    }
    content.push_str(&format!(
        "<div class=\"grid grid-cols-1 {} gap-6 pb-6 lg:pb-12\" data-controller=\"sortable-list dashboard-masonry\" data-sortable-list-url-value=\"/dashboard/preferences\" data-sortable-list-param-value=\"preferences.section_order\" data-sortable-list-hold-delay-value=\"800\" data-sortable-list-drop-target-value=\"nearest\" data-sortable-list-own-keys-only-value=\"true\" data-action=\"dragover->sortable-list#dragOver drop->sortable-list#drop turbo:before-visit@window->sortable-list#saveBeforeVisit turbo:morph@document->dashboard-masonry#refresh\" role=\"list\" aria-label=\"{}\">",
        if data.two_column { "2xl:grid-cols-2 2xl:items-start 2xl:gap-y-0 2xl:[grid-auto-flow:row_dense] 2xl:[grid-auto-rows:1px]" } else { "" },
        escape(&t("pages.dashboard.sections_aria_label")),
    ));
    if data.has_accounts {
        for section in visible_sections(&data) {
            content.push_str(&render_section(section, &data));
        }
    } else {
        content.push_str(&format!("<section>{}</section>", no_accounts_placeholder()));
    }
    content.push_str("</div>");
    let content = Html::raw(
        DashboardTemplate {
            content: &Html::raw(content),
        }
        .render()
        .unwrap_or_default(),
    );
    let mut page = Page::new(content).title(&t("breadcrumbs.dashboard"));
    page.page_header = Some(dashboard_page_header(&data));
    let layout = Layout::for_request(state, current).await.path("/");
    HtmlResponse(layout.application(&page).0).into_response()
}

fn dashboard_page_header(data: &DashboardData) -> Html {
    let welcome = t_with("pages.dashboard.welcome", &[("name", &data.first_name)]);
    let mut controls = String::new();
    if data.has_accounts {
        if data.customizing {
            let view_params: Vec<(String, String)> = data
                .query_params
                .iter()
                .filter(|(key, _)| {
                    !matches!(
                        key.as_str(),
                        "customize" | "hidden_section" | "shown_section"
                    )
                })
                .cloned()
                .collect();
            controls.push_str(&link(
                &query_url("/", &view_params, None),
                &t("pages.dashboard.customize.done"),
                "check",
                "outline",
                "hidden lg:inline-flex",
                false,
            ));
        } else {
            let url = query_url("/", &data.query_params, Some(("customize", "true")));
            controls.push_str(
                &Link::new()
                    .variant("outline")
                    .icon("layout-grid")
                    .href(&url)
                    .aria("label", t("pages.dashboard.customize.start"))
                    .attr("title", t("pages.dashboard.customize.start"))
                    .class("hidden lg:inline-flex")
                    .render()
                    .0,
            );
            controls.push_str(
                &Link::new()
                    .variant("icon")
                    .icon("layout-grid")
                    .href(&url)
                    .aria("label", t("pages.dashboard.customize.start"))
                    .class("rounded-full lg:hidden")
                    .render()
                    .0,
            );
        }
    }
    controls.push_str(
        &Link::new()
            .icon("plus")
            .text(&t("pages.dashboard.new"))
            .href("/accounts/new")
            .frame("modal")
            .class("hidden lg:inline-flex")
            .render()
            .0,
    );
    controls.push_str(
        &Link::new()
            .variant("icon-inverse")
            .icon("plus")
            .href("/accounts/new")
            .frame("modal")
            .class("rounded-full lg:hidden")
            .render()
            .0,
    );
    Html::raw(format!(
        "<div class=\"space-y-1 mb-6 flex gap-4 justify-between items-center lg:items-start\"><div class=\"space-y-1\"><h1 class=\"text-xl lg:text-3xl font-medium text-primary\">{}</h1><p class=\"text-sm lg:text-base text-secondary\">{}</p></div><div class=\"flex items-center gap-2\">{}</div></div>",
        escape(&welcome),
        escape(&t("pages.dashboard.subtitle")),
        controls,
    ))
}

fn link(href: &str, text: &str, icon: &str, variant: &str, class: &str, icon_only: bool) -> String {
    let mut link = Link::new()
        .variant(variant)
        .icon(icon)
        .href(href)
        .class(class);
    if !icon_only {
        link = link.text(text);
    }
    link.render().0
}

fn period_picker(data: &DashboardData, today: chrono::NaiveDate) -> Html {
    let params = data
        .query_params
        .iter()
        .filter(|(k, _)| !matches!(k.as_str(), "period" | "start_date" | "end_date"))
        .cloned()
        .collect();
    PeriodPicker::new(data.period.clone(), "/", today)
        .frame("dashboard_sections")
        .extra_params_owned(params)
        .render()
}

fn visible_sections(data: &DashboardData) -> Vec<&DashboardSectionData> {
    data.sections
        .iter()
        .filter(|s| s.visible && !s.hidden)
        .collect()
}

fn render_section(section: &DashboardSectionData, data: &DashboardData) -> String {
    let title = t(&section.title_key);
    let chevron = Icon::new("chevron-down")
        .size("sm")
        .class("transition-transform")
        .attrs(ui::html::Attrs::new().set("data-dashboard-section-target", "chevron"))
        .render();
    let grip = Icon::new("grip-vertical").size("sm").render();
    let mut tools = String::new();
    if section.key == "balance_sheet"
        && items(&section.payload, "classifications")
            .iter()
            .any(|classification| {
                classification["groups"]
                    .as_array()
                    .is_some_and(|groups| !groups.is_empty())
            })
    {
        tools.push_str(&balance_sheet_controls().0);
    }
    if section.key == "cashflow_sankey" && has_links(section.payload.get("sankey_data")) {
        tools.push_str(&format!("<button type=\"button\" class=\"flex items-center justify-center w-6 h-6 rounded-md text-secondary hover:text-primary hover:bg-container-inset-hover transition-colors opacity-100 lg:opacity-0 lg:group-hover:opacity-100 ml-auto lg:ml-0\" data-action=\"click->cashflow-expand#open\" aria-label=\"{}\">{}</button>", escape(&t("global.expand")), Icon::new("maximize-2").size("sm").class("!w-3.5 !h-3.5").render().0));
    }
    if data.customizing {
        tools.push_str(&visibility_form(section, data).0);
    }
    if section.layout.grow || (section.layout.width_toggle && data.two_column) {
        tools.push_str(&widget_size_controls(section));
    }
    let body = render_section_body(section, data);
    let height_style = if section.layout.grow {
        format!("--dash-widget-h: {}px;", section.height_px)
    } else {
        String::new()
    };
    SectionTemplate {
        key: &section.key,
        span_class: if data.two_column && section.layout.col_span == "full" {
            " 2xl:col-span-2"
        } else {
            ""
        },
        height_style: &height_style,
        autofocus: section.autofocus,
        extra_controller: match section.key.as_str() {
            "cashflow_sankey" => " cashflow-expand",
            "balance_sheet" => " dashboard-balance-sheet",
            _ => "",
        },
        collapsed: section.collapsed,
        aria_label: &format!(
            "{title}. Press Enter or Space to grab for reordering, then use arrow keys to move."
        ),
        toggle_label: &t("pages.dashboard.toggle_section"),
        expanded: !section.collapsed,
        chevron_icon: &chevron,
        title: &title,
        tools: &Html::raw(tools),
        grip_icon: &grip,
        body: &body,
    }
    .render()
    .unwrap_or_default()
}

fn render_section_body(section: &DashboardSectionData, dashboard: &DashboardData) -> Html {
    match section.key.as_str() {
        "cashflow_sankey" => cashflow_sankey_with_preview(section, dashboard),
        "net_worth_chart" => net_worth_chart(section),
        "balance_sheet" => balance_sheet(section),
        "cashflow_donut" => cashflow_donut(section, dashboard),
        "outflows_donut" => outflows_donut(section, dashboard),
        "money_flow" => money_flow(section, dashboard),
        "spending_trend" => spending_trend(section, dashboard),
        "investment_summary" => investment_summary(section),
        _ => Html::default(),
    }
}

fn cashflow_sankey(section: &DashboardSectionData, dashboard: &DashboardData) -> Html {
    use ui::ds::overlays::{Dialog, DialogHeader};
    let data = &section.payload["sankey_data"];
    if has_links(Some(data)) {
        let chart = sankey_chart(data, dashboard);
        let dialog = Dialog::new().auto_open(false).width("expanded").disable_frame()
            .attr("id", "cashflow-expanded-dialog")
            .attr("data-action", "close->cashflow-expand#restore")
            .header(DialogHeader::new().title(&t("pages.dashboard.cashflow_sankey.title")))
            .body(Html::raw(format!("<div class=\"w-full h-[85dvh] max-h-[90dvh] overflow-y-auto overscroll-contain\">{}</div>", chart.0)))
            .render();
        Html::raw(format!(
            "<div id=\"cashflow-sankey-chart\"><div class=\"w-full h-96\">{}</div>{}</div>",
            chart.0, dialog.0
        ))
    } else {
        Html::raw(format!(
            "<div id=\"cashflow-sankey-chart\"><div class=\"h-[300px] lg:h-[340px] bg-container py-4 flex flex-col items-center justify-center\"><div class=\"space-y-3 text-center flex flex-col items-center\"><div class=\"inline-flex h-10 w-10 items-center justify-center rounded-full bg-container-inset text-secondary\">{}</div><p class=\"text-sm font-medium text-primary\">{}</p><p class=\"text-secondary text-sm\">{}</p>{}</div></div></div>",
            Icon::new("activity").render().0,
            escape(&t("pages.dashboard.cashflow_sankey.no_data_title")),
            escape(&t("pages.dashboard.cashflow_sankey.no_data_description")),
            Link::new()
                .icon("plus")
                .text(&t("pages.dashboard.cashflow_sankey.add_transaction"))
                .href("/transactions/new")
                .frame("modal")
                .render()
                .0
        ))
    }
}

fn net_worth_chart(section: &DashboardSectionData) -> Html {
    let series = &section.payload["series"];
    let trend = &series["trend"];
    let mut html = String::from(
        "<div id=\"net-worth-chart\"><div class=\"flex justify-between gap-4 px-4\"><div class=\"space-y-2\">",
    );
    if !trend.is_null() {
        html.push_str(&format!("<p class=\"text-primary -space-x-0.5 text-3xl font-medium privacy-sensitive {}\">{}</p><p class=\"text-sm text-secondary privacy-sensitive\">{} · {}</p>",
            if section.payload["syncing"] == true { "animate-pulse" } else { "" },
            field(&trend["current"], "formatted"), field(trend, "percent_formatted"), field(&section.payload, "comparison_label")));
    } else {
        html.push_str(&format!(
            "<p class=\"text-sm text-secondary\">{}</p>",
            escape(&t("pages.dashboard.net_worth_chart.data_not_available"))
        ));
    }
    html.push_str("</div></div>");
    if !items(series, "values").is_empty() {
        html.push_str(&format!("<div id=\"netWorthChart\" class=\"w-full min-h-52 privacy-sensitive\" style=\"height: var(--dash-widget-h, 13rem);\" data-controller=\"time-series-chart\" data-time-series-chart-data-value=\"{}\" data-time-series-chart-selectable-value=\"true\" draggable=\"false\"></div>", escape(&series.to_string())));
    }
    html.push_str("</div>");
    Html::raw(html)
}

fn hidden_sections(data: &DashboardData) -> String {
    let controls = data
        .sections
        .iter()
        .filter(|section| section.hidden && section.visible)
        .map(|section| visibility_form(section, data).0)
        .collect::<String>();
    let description = if controls.is_empty() {
        t("pages.dashboard.customize.none_hidden")
    } else {
        t("pages.dashboard.customize.hidden_description")
    };
    format!(
        "<div class=\"bg-container rounded-xl shadow-border-xs mb-6 gap-3 p-4\"><div class=\"space-y-1\"><h2 class=\"text-base font-medium text-primary\">{}</h2><p class=\"text-sm text-secondary\">{}</p></div>{}</div>",
        escape(&t("pages.dashboard.customize.hidden_title")),
        escape(&description),
        if controls.is_empty() {
            String::new()
        } else {
            format!("<div class=\"flex flex-wrap gap-2\">{controls}</div>")
        }
    )
}

fn balance_sheet_controls() -> Html {
    let expand_label = t("pages.dashboard.balance_sheet.expand_all");
    let collapse_label = t("pages.dashboard.balance_sheet.collapse_all");
    let expand_icon = Icon::new("chevrons-up-down").size("sm").render();
    let collapse_icon = Icon::new("chevrons-down-up").size("sm").render();
    let expand = Attrs::new()
        .set("data-icon", "expand")
        .aria("hidden", "true");
    let collapse = Attrs::new()
        .set("data-icon", "collapse")
        .aria("hidden", "true")
        .set("hidden", "");
    let content = Html::raw(
        content_tag("span", &expand, &expand_icon).0
            + &content_tag("span", &collapse, &collapse_icon).0,
    );
    let attrs = Attrs::new()
        .set("type", "button")
        .set("class", "flex items-center justify-center w-6 h-6 rounded-md text-secondary hover:text-primary hover:bg-container-inset-hover transition-colors opacity-0 group-hover:opacity-100")
        .set("data-balance-sheet-expand-all", "true")
        .set("data-dashboard-balance-sheet-target", "button")
        .set("data-expand-label", &expand_label)
        .set("data-collapse-label", &collapse_label)
        .set("data-action", "click->dashboard-balance-sheet#toggleAll")
        .aria("expanded", "false")
        .aria("label", &expand_label);
    content_tag("button", &attrs, &content)
}

fn visibility_form(section: &DashboardSectionData, data: &DashboardData) -> Html {
    let title = t(&section.title_key);
    let button = Button::new().size("sm").attr("type", "submit");
    let button = if section.hidden {
        let button = button.variant("outline").text(&title).icon("plus");
        if section.autofocus {
            button.attr("autofocus", "autofocus")
        } else {
            button
        }
    } else {
        let label = t_with("pages.dashboard.customize.hide", &[("title", &title)]);
        button
            .variant("icon")
            .icon("eye-off")
            .aria("label", &label)
            .attr("title", label)
    };
    let mut fields = hidden_field_tag("_method", "patch").0;
    fields.push_str(&hidden_field_tag("hidden", if section.hidden { "false" } else { "true" }).0);
    if let Some(token) = ui::context::csrf_token() {
        fields.push_str(&hidden_field_tag("authenticity_token", &token).0);
    }
    for (key, value) in &data.query_params {
        if crate::routes::is_dashboard_view_param(key) {
            fields.push_str(&hidden_field_tag(key, value).0);
        }
    }
    fields.push_str(&button.render().0);
    let attrs = Attrs::new().set("method", "post").set(
        "action",
        format!("/dashboard/sections/{}/hidden", section.key),
    );
    content_tag("form", &attrs, &Html::raw(fields))
}

fn all_hidden_state() -> String {
    format!(
        "<div class=\"bg-container rounded-xl shadow-border-xs mb-6 p-4\"><h2 class=\"text-base font-medium text-primary\">{}</h2><p class=\"text-sm text-secondary\">{}</p><a class=\"inline-flex items-center gap-2 rounded-lg border border-primary px-3 py-2 text-sm text-primary\" href=\"/?customize=true\">{}</a></div>",
        escape(&t("pages.dashboard.customize.all_hidden_title")),
        escape(&t("pages.dashboard.customize.all_hidden_description")),
        escape(&t("pages.dashboard.customize.start"))
    )
}

fn no_accounts_placeholder() -> String {
    let icon = Html::raw(format!(
        "<div class=\"inline-flex h-10 w-10 items-center justify-center rounded-full bg-container-inset text-secondary\">{}</div>",
        Icon::new("layers").render().0
    ));
    NoAccountsTemplate {
        icon: &icon,
        title: &t("pages.dashboard.no_accounts.title"),
        description: &t("pages.dashboard.no_accounts.description"),
        add_account: &Link::new()
            .icon("plus")
            .text(&t("pages.dashboard.no_accounts.add_account"))
            .href("/accounts/new")
            .frame("modal")
            .render(),
    }
    .render()
    .unwrap_or_default()
}

fn widget_size_controls(section: &DashboardSectionData) -> String {
    let mut html = format!(
        "<details class=\"relative hidden lg:block\" data-controller=\"dashboard-widget-size\" data-dashboard-widget-size-section-key-value=\"{}\" data-action=\"keydown->dashboard-widget-size#stopKeydown\"><summary class=\"focus-ring list-none cursor-pointer flex items-center justify-center w-6 h-6 rounded-md text-secondary hover:text-primary hover:bg-container-inset-hover transition-colors opacity-0 group-hover:opacity-100 [&::-webkit-details-marker]:hidden\" aria-label=\"{}\">{}</summary><div class=\"absolute right-0 z-10 mt-2 w-56 rounded-lg bg-container p-3 shadow-border-xs\">",
        escape(&section.key),
        escape(&t("pages.dashboard.widget_size.label")),
        Icon::new("sliders-horizontal")
            .size("sm")
            .class("!w-3.5 !h-3.5")
            .render()
            .0
    );
    if section.layout.grow {
        html.push_str(&format!("<p class=\"flex items-center gap-1.5 text-xs font-medium text-secondary\">{} {}</p><div class=\"mt-2 grid grid-cols-3 gap-1\">", Icon::new("move-vertical").size("xs").render().0, escape(&t("pages.dashboard.widget_size.height_label"))));
        for (preset, px) in [("compact", 208), ("auto", 288), ("tall", 416)] {
            let class = if section.height_preset == preset {
                "bg-container-inset text-primary"
            } else {
                "text-secondary hover:bg-container-inset"
            };
            html.push_str(&format!("<button type=\"button\" class=\"rounded-md px-2 py-1 text-xs {class}\" data-action=\"dashboard-widget-size#selectHeight\" data-preset=\"{preset}\" data-height=\"{px}\">{}</button>", escape(&t(&format!("pages.dashboard.widget_size.{preset}")))));
        }
        html.push_str("</div>");
    }
    if section.layout.width_toggle {
        html.push_str(&format!("<p class=\"mt-3 flex items-center gap-1.5 text-xs font-medium text-secondary\">{} {}</p><div class=\"mt-2 grid grid-cols-2 gap-1\">", Icon::new("move-horizontal").size("xs").render().0, escape(&t("pages.dashboard.widget_size.width_label"))));
        for (span, label) in [("single", "half"), ("full", "full")] {
            let class = if section.layout.col_span == span {
                "bg-container-inset text-primary"
            } else {
                "text-secondary hover:bg-container-inset"
            };
            html.push_str(&format!("<button type=\"button\" class=\"rounded-md px-2 py-1 text-xs {class}\" data-action=\"dashboard-widget-size#selectWidth\" data-col-span=\"{span}\">{}</button>", escape(&t(&format!("pages.dashboard.widget_size.{label}")))));
        }
        html.push_str("</div>");
    }
    html.push_str("</div></details>");
    html
}

fn has_links(data: Option<&Value>) -> bool {
    data.and_then(|v| v.get("links"))
        .and_then(Value::as_array)
        .is_some_and(|links| !links.is_empty())
}

fn json_string(value: Option<&Value>) -> String {
    value.map_or_else(|| "null".to_owned(), Value::to_string)
}

fn query_url(path: &str, params: &[(String, String)], extra: Option<(&str, &str)>) -> String {
    let mut pairs = params.to_vec();
    if let Some((key, value)) = extra {
        pairs.retain(|(old_key, _)| old_key != key);
        pairs.push((key.to_owned(), value.to_owned()));
    }
    let query = pairs
        .iter()
        .map(|(key, value)| format!("{}={}", url_encode(key), url_encode(value)))
        .collect::<Vec<_>>()
        .join("&");
    if query.is_empty() {
        path.to_owned()
    } else {
        format!("{path}?{query}")
    }
}

fn url_encode(value: &str) -> String {
    value
        .bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (byte as char).to_string()
            }
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

include!("section_views.rs");
