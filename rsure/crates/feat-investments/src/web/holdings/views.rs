//! The holdings page's markup: the account tab's frame, the list (Sure's `holdings/index`, `_cash`,
//! `_holding`), the holding drawer (`holdings/show`), the cost-basis editor and the lots. Figures are
//! computed by the handlers and passed in; nothing here queries the database.

use askama::Template;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use chrono::NaiveDate;
use kernel::db::Db;
use kernel::models::{Account, HoldingLot, Security};
use kernel::money::{Currency, Money, round};
use kernel::period::Trend;
use rust_decimal::Decimal;
use ui::ds::alert::Alert;
use ui::ds::button::Button;
use ui::ds::disclosure::Disclosure;
use ui::ds::overlays::{Dialog, DialogHeader, Popover, Trigger};
use ui::ds::simple::FilledIcon;
use ui::forms::FormBuilder;
use ui::helpers::{CustomConfirm, format_date, format_quantity};
use ui::html::{Attrs, Html, escape};
use ui::i18n::{t, t_with};
use ui::icons::icon_sized;
use ui::money_field::MoneyField;
use ui::partials::{progress_circle, trend_change_money};
use ui::shared::ruler;
use uuid::Uuid;

use crate::holding::{Holding, Trend as HoldingTrend};
use crate::security::current_price_with_quote;
use crate::web::holdings::{Failure, account_linked, internal, security_by_id};

/// `dom_id(record, prefix)` for a record of class `class`: `"<prefix>_<class>_<id>"`.
pub fn dom_id(prefix: &str, class: &str, id: Uuid) -> String {
    format!("{prefix}_{class}_{id}")
}

/// The Holdings tab: a lazy turbo frame that loads `GET /holdings?account_id=`, with the loading line.
pub fn tab_frame(account_id: Uuid) -> Html {
    let frame = dom_id("holdings", "account", account_id);
    let src = format!("/holdings?account_id={account_id}");
    Html(format!(
        "<turbo-frame id=\"{frame}\" src=\"{src}\">\
         <div class=\"bg-container space-y-4 p-5 shadow-border-xs rounded-xl\">\
         <div class=\"p-5 flex justify-center items-center\">\
         <p class=\"text-secondary animate-pulse text-sm\">{}</p></div></div></turbo-frame>",
        escape(&t("entries.loading.loading")),
    ))
}

/// `new.html.erb`: a placeholder page.
pub fn new_placeholder() -> Response {
    html_response("<p>Coming soon...</p>".to_string())
}

fn html_response(body: String) -> Response {
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        body,
    )
        .into_response()
}

/// Sure's `number_to_percentage(value, precision:)`, rounding halves away from zero.
pub fn percent(value: Decimal, precision: u32) -> String {
    kernel::i18n::number_to_percentage(value, precision, false)
}

/// `BigDecimal#to_s("F")` as Rails interpolates it: at least one decimal, no trailing zeros.
pub fn ruby_decimal(value: Decimal) -> String {
    let text = value.normalize().to_string();
    if text.contains('.') {
        text
    } else {
        format!("{text}.0")
    }
}

fn decimal_f64(value: Decimal) -> f64 {
    value.to_string().parse::<f64>().unwrap_or(0.0)
}

/// One holding of the account's list, with every figure its row shows.
pub struct HoldingRowView {
    pub holding: Holding,
    pub security: Security,
    pub weight: Option<Decimal>,
    pub avg_cost: Option<Money>,
    pub trend: Option<HoldingTrend>,
    pub provider_ticker: Option<String>,
}

/// The holding's market value (`amount_money`).
fn amount_money(holding: &Holding) -> Money {
    Money::new(holding.row.amount, &holding.row.currency)
}

/// The holding's trend as the shared trend partials read it.
fn shared_trend(trend: &HoldingTrend) -> Trend<Money> {
    Trend::new(trend.current(), Some(trend.previous()), None)
}

/// `DS::FilledIcon` with text: the initials of a name or a currency symbol.
fn filled_icon_text(text: &str, size: &str, rounded: bool) -> Html {
    let icon = FilledIcon::new().variant("text").text(text).size(size);
    if rounded {
        icon.rounded().render()
    } else {
        icon.render()
    }
}

/// The logo of a security, or its name's initials in a filled circle.
fn logo(security: &Security, name: &str, size_class: &str) -> Html {
    match security.logo_url.as_deref().filter(|url| !url.is_empty()) {
        Some(url) => Html(format!(
            "<img src=\"{}\" class=\"{size_class} rounded-full\" loading=\"lazy\" alt=\"\">",
            escape(url)
        )),
        None => filled_icon_text(name, "md", true),
    }
}

/// `holdings/_cash`: the account's uninvested cash, with its share of the balance.
fn cash_row(account: &Account) -> Html {
    let code = account.currency.clone().unwrap_or_default();
    let symbol = Currency::find(&code)
        .map(|currency| currency.symbol.clone())
        .unwrap_or_default();
    let balance = account.balance.unwrap_or(Decimal::ZERO);
    let cash = account.cash_balance.unwrap_or(Decimal::ZERO);
    let cash_weight = if balance.is_zero() {
        Decimal::ZERO
    } else {
        cash / balance * Decimal::from(100)
    };
    Html(format!(
        "<div class=\"grid grid-cols-12 items-center text-primary text-sm font-medium p-4\">\
         <div class=\"col-span-4 flex items-center gap-4\">{badge}\
         <div class=\"space-y-0.5\"><p class=\"text-primary\">{brokerage}</p>\
         <p class=\"text-secondary text-xs uppercase\">{code}</p></div></div>\
         <div class=\"col-span-2 flex justify-end items-center gap-2\">{ring}<p>{pct}</p></div>\
         <div class=\"col-span-2 text-right\"><p class=\"text-secondary\">--</p></div>\
         <div class=\"col-span-2 text-right\"><p class=\"privacy-sensitive\">{amount}</p></div>\
         <div class=\"col-span-2 text-right\"><p class=\"text-secondary\">--</p></div>\
         </div>",
        badge = filled_icon_text(&symbol, "lg", true),
        brokerage = escape(&t("holdings.cash.brokerage_cash")),
        code = escape(&code),
        ring = progress_circle(decimal_f64(cash_weight), 12, 3, None),
        pct = escape(&percent(cash_weight, 1)),
        amount = escape(&Money::new(cash, &code).format()),
    ))
}

/// `holdings/_cost_basis_cell`: the average cost, read-only in the list and an editor popover
/// otherwise.
fn cost_basis_cell(
    holding: &Holding,
    avg_cost: Option<&Money>,
    editable: bool,
    ticker: &str,
) -> Html {
    let frame = dom_id("cost_basis", "holding", holding.row.id);
    let locked = holding.row.cost_basis_locked;
    let lock = if locked {
        icon_sized("lock", "xs", "text-secondary").0
    } else {
        String::new()
    };
    let body = if locked && !editable {
        format!(
            "<div class=\"flex items-center justify-end gap-1\"><span class=\"privacy-sensitive\">{}</span>{lock}</div>",
            escape(&avg_cost.map(Money::format).unwrap_or_default()),
        )
    } else {
        let trigger = match avg_cost {
            Some(cost) => format!(
                "<div class=\"flex items-center gap-1\"><span class=\"privacy-sensitive\">{}</span>{lock}{}</div>",
                escape(&cost.format()),
                icon_sized(
                    "pencil",
                    "xs",
                    "text-secondary opacity-0 group-hover:opacity-100 transition-opacity"
                )
                .0,
            ),
            None => format!(
                "<div class=\"flex items-center gap-1 px-2 py-0.5 rounded text-secondary hover:text-primary hover:bg-container-inset-hover transition-colors\">{}<span class=\"text-xs\">{}</span></div>",
                icon_sized("pencil", "xs", "text-secondary").0,
                escape(&t("holdings.cost_basis_cell.set")),
            ),
        };
        let content = format!(
            "<div class=\"p-4 min-w-70 text-left\"><h4 class=\"font-medium text-sm mb-3\">{}</h4>{}</div>",
            escape(&t_with(
                "holdings.cost_basis_cell.set_cost_basis_header",
                &[("ticker", &ticker)]
            )),
            cost_basis_form(holding, avg_cost, "popover_cost_basis", "DS--popover#close").0,
        );
        Popover::new()
            .variant("button")
            .placement("bottom-end")
            .button(Trigger::Custom {
                attrs: Attrs::new().set("class", "hover:text-primary cursor-pointer group"),
                content: Html(trigger),
            })
            .custom_content(Html(content))
            .render()
            .0
    };
    Html(format!("<turbo-frame id=\"{frame}\">{body}</turbo-frame>"))
}

/// `holdings/_cost_basis_form`: the per-share cost (the submitted field) and the total that helps
/// fill it in. `context` namespaces the field ids, as Sure's `namespace:` does.
pub fn cost_basis_form(
    holding: &Holding,
    avg_cost: Option<&Money>,
    context: &str,
    cancel_action: &str,
) -> Html {
    let current_per_share = holding.known_cost_basis();
    let per_share_precision = match current_per_share {
        Some(value) => {
            let text = round(value, 4).normalize().to_string();
            let decimals = text.split('.').nth(1).unwrap_or("");
            decimals.len().clamp(2, 4) as u32
        }
        None => 2,
    };
    let current_total = current_per_share
        .filter(|_| holding.row.qty > Decimal::ZERO)
        .map(|per| round(per * holding.row.qty, 2));
    let namespace = dom_id(context, "holding", holding.row.id);
    let object = format!("{namespace}_holding");

    let mut per_share = MoneyField::new(&FormBuilder::new(&object), "per_share_cost_basis")
        .name("holding[per_share_cost_basis]")
        .label(&t("holdings.cost_basis_cell.per_share_label"))
        .hide_currency()
        .currency_value(&holding.row.currency)
        .precision(per_share_precision)
        .required()
        .placeholder("0.00")
        .input_class("privacy-sensitive privacy-sensitive-interactive")
        .step("any")
        .min(0)
        .amount_data("action", "input->cost-basis-form#updateTotal")
        .amount_data("cost-basis-form-target", "perShare");
    if let Some(value) = current_per_share {
        per_share = per_share.value_decimal(value);
    }

    let mut total = MoneyField::new(&FormBuilder::new(&object), "total_cost_basis")
        .name("")
        .label(&format!(
            "= {}",
            t("holdings.cost_basis_cell.total_cost_basis_label")
        ))
        .hide_currency()
        .currency_value(&holding.row.currency)
        .precision(2)
        .placeholder("0.00")
        .input_class("privacy-sensitive privacy-sensitive-interactive")
        .step("any")
        .min(0)
        .amount_data("action", "input->cost-basis-form#updatePerShare")
        .amount_data("cost-basis-form-target", "total");
    if let Some(value) = current_total {
        total = total.value_decimal(value);
    }
    // The total is not submitted: it has no name at all.
    let total_html = total.render().0.replace(" name=\"\"", "");

    let cancel = Button::new()
        .text(&t("holdings.cost_basis_cell.cancel"))
        .variant("secondary")
        .data("action", cancel_action)
        .render();
    let save = Button::new()
        .text(&t("holdings.cost_basis_cell.save"))
        .attr("type", "submit")
        .render();

    let mut form_attrs = format!(
        "data-turbo-frame=\"_top\" data-controller=\"cost-basis-form\" data-cost-basis-form-qty-value=\"{}\"",
        escape(&holding.row.qty.normalize().to_string()),
    );
    if let Some(cost) = avg_cost {
        let confirm = CustomConfirm::new()
            .title(&t("holdings.cost_basis_cell.overwrite_confirm_title"))
            .body(&t_with(
                "holdings.cost_basis_cell.overwrite_confirm_body",
                &[("current", &cost.format())],
            ))
            .to_data_attribute();
        form_attrs.push_str(&format!(
            " data-turbo-confirm=\"{}\"",
            escape(&confirm.to_string())
        ));
    }
    Html(format!(
        "<form action=\"/holdings/{id}\" method=\"post\" id=\"{namespace}_form\" class=\"space-y-3\" {form_attrs}>\
         <input type=\"hidden\" name=\"_method\" value=\"patch\">\
         {per_share}\
         <p class=\"flex items-center gap-2 px-3 text-sm\"><span class=\"text-secondary\">&times;</span>\
         <span class=\"text-primary privacy-sensitive\">{shares}</span></p>\
         {total_html}\
         <div class=\"flex justify-end gap-2 pt-2\">{cancel}{save}</div></form>",
        id = holding.row.id,
        namespace = escape(&namespace),
        shares = escape(&t_with(
            "holdings.holding.shares",
            &[("qty", &format_quantity(holding.row.qty, true))]
        )),
        per_share = per_share.render().0,
        cancel = cancel.0,
        save = save.0,
    ))
}

/// One row of the list (`holdings/_holding`).
fn holding_row(view: &HoldingRowView, crypto: bool) -> Html {
    let holding = &view.holding;
    let id = holding.row.id;
    let name = Holding::name(&view.security);
    let ticker = view.security.ticker.clone();
    let shares = format_quantity(holding.row.qty, crypto);
    let trend = match &view.trend {
        Some(trend) => {
            let shared = shared_trend(trend);
            format!(
                "<p class=\"privacy-sensitive\" style=\"color: {color};\">{value}</p>\
                 <p class=\"privacy-sensitive\" style=\"color: {color};\">({pct})</p>",
                color = shared.color(),
                value = escape(&trend.value().format()),
                pct = escape(&shared.percent_formatted()),
            )
        }
        None => format!(
            "<p class=\"text-secondary\">--</p><p class=\"text-xs text-secondary\">{}</p>",
            escape(&t("holdings.holding.no_cost_basis")),
        ),
    };
    let weight = match view.weight {
        Some(weight) => format!(
            "{}<p>{}</p>",
            progress_circle(decimal_f64(weight), 12, 3, None).0,
            escape(&percent(weight, 1)),
        ),
        None => "<p class=\"text-secondary mb-5\">--</p>".to_string(),
    };
    let cost = cost_basis_cell(holding, view.avg_cost.as_ref(), false, &ticker).0;
    Html(format!(
        "<turbo-frame id=\"holding_{id}\">\
         <div class=\"grid grid-cols-12 items-center text-primary text-sm font-medium p-4\">\
         <div class=\"col-span-4 flex items-center gap-4\">{logo}\
         <div class=\"space-y-0.5\">\
         <a href=\"/holdings/{id}\" data-turbo-frame=\"drawer\" class=\"hover:underline\">{name}</a>\
         <p class=\"text-secondary text-xs uppercase\">{ticker}</p>\
         </div></div>\
         <div class=\"col-span-2 flex justify-end items-center gap-2\">{weight}</div>\
         <div class=\"col-span-2 text-right\">{cost}<p class=\"font-normal text-secondary\">{per_share}</p></div>\
         <div class=\"col-span-2 text-right\"><p class=\"privacy-sensitive\">{amount}</p>\
         <p class=\"font-normal text-secondary privacy-sensitive\">{shares_label}</p></div>\
         <div class=\"col-span-2 text-right\">{trend}</div>\
         </div></turbo-frame>",
        logo = logo(&view.security, &name, "w-9 h-9"),
        name = escape(&name),
        ticker = escape(&ticker),
        amount = escape(&amount_money(holding).format()),
        shares_label = escape(&t_with("holdings.holding.shares", &[("qty", &shares)])),
        per_share = escape(&t("holdings.holding.per_share")),
    ))
}

/// `holdings/index`: the account's card with its column headers, the cash row and the holdings.
pub fn index_response(account: &Account, rows: &[HoldingRowView], crypto: bool) -> Response {
    let mut body = String::new();
    let cash = account.cash_balance.unwrap_or(Decimal::ZERO);
    if cash > Decimal::ZERO {
        body.push_str(&cash_row(account).0);
        body.push_str(&ruler(None).0);
    }
    let count = rows.len();
    for (index, row) in rows.iter().enumerate() {
        body.push_str(&holding_row(row, crypto).0);
        if index + 1 < count {
            body.push_str(&ruler(None).0);
        }
    }
    let html = IndexTemplate {
        frame_id: dom_id("holdings", "account", account.id),
        title: t("holdings.index.holdings"),
        new_trade_href: format!("/trades/new?account_id={}", account.id),
        new_trade_id: dom_id("new_trade", "account", account.id),
        new_holding: t("holdings.index.new_holding"),
        name_header: t("holdings.index.name"),
        weight_header: t("holdings.index.weight"),
        average_cost_header: t("holdings.index.average_cost"),
        holdings_header: t("holdings.index.holdings"),
        return_header: t("holdings.index.return"),
        plus_icon: icon_sized("plus", "md", "current"),
        body: Html(body),
    }
    .render()
    .unwrap_or_default();
    html_response(html)
}

#[derive(Template)]
#[template(path = "holdings/index.html")]
struct IndexTemplate {
    frame_id: String,
    title: String,
    new_trade_href: String,
    new_trade_id: String,
    new_holding: String,
    name_header: String,
    weight_header: String,
    average_cost_header: String,
    holdings_header: String,
    return_header: String,
    plus_icon: Html,
    body: Html,
}

/// What the drawer shows, computed by the handler.
pub struct Drawer {
    pub holding: Holding,
    pub security: Security,
    pub weight: Option<Decimal>,
    pub avg_cost: Option<Money>,
    pub trend: Option<HoldingTrend>,
    pub current_quote: Option<Money>,
    pub current_converted: Option<Money>,
    pub last_price_updated: Option<NaiveDate>,
    pub trades: Vec<TradeLine>,
    pub remapped: bool,
    pub provider_ticker: Option<String>,
    pub linked: bool,
    pub can_delete: bool,
    pub truncated_history: Option<NaiveDate>,
    pub lots: Vec<HoldingLot>,
    pub provider_cost: bool,
}

/// One trade of the history: its date, quantity, and price.
pub struct TradeLine {
    pub date: NaiveDate,
    pub qty: Decimal,
    pub price: Money,
}

/// `holdings/show`: the holding drawer.
pub fn drawer_response(view: &Drawer) -> Response {
    html_response(drawer_html(view).0)
}

fn drawer_html(view: &Drawer) -> Html {
    let holding = &view.holding;
    let name = Holding::name(&view.security);
    let header = format!(
        "<div class=\"flex items-center justify-between\"><div>\
         <h3 class=\"text-2xl font-medium text-primary\">{name}</h3>\
         <p class=\"text-sm text-secondary\">{ticker}</p></div>\
         <div class=\"flex items-center gap-3\">{logo}{close}</div></div>",
        name = escape(&name),
        ticker = escape(&view.security.ticker),
        logo = logo(&view.security, &name, "w-9 h-9"),
        close = Dialog::new().close_button().0,
    );

    let mut body = String::new();
    body.push_str(&section(&t("holdings.show.overview"), &overview(view)));
    body.push_str(&section(&t("holdings.show.history"), &history(view)));
    if let Some(settings) = settings(view) {
        body.push_str(&section(&t("holdings.show.settings"), &settings));
    }
    let _ = holding;

    Dialog::new()
        .frame("drawer")
        .responsive()
        .header(DialogHeader::new().custom_header().content(Html(header)))
        .body(Html(body))
        .render()
}

/// An open, right-aligned disclosure section of the drawer body (`with_section(open: true)`).
fn section(title: &str, content: &str) -> String {
    Disclosure::new()
        .title(title)
        .align("right")
        .open(true)
        .content(Html(content.to_string()))
        .render()
        .0
}

/// The current price cell's content: the quote in the holding's currency, or unknown.
pub(crate) fn current_price_html(view: &Drawer) -> String {
    match view.current_quote.as_ref() {
        Some(quote) => current_price_with_quote(Some(quote), view.current_converted.as_ref())
            .unwrap_or_else(|| escape(&t("holdings.show.unknown"))),
        None => escape(&t("holdings.show.unknown")),
    }
}

/// `holdings/_market_data`: the last price update and the refresh button, which asks the provider
/// for the security's recent prices. A provider error is shown under the update time.
pub(crate) fn market_data_section(view: &Drawer, provider_error: Option<&str>) -> String {
    let holding_id = view.holding.row.id;
    let section_id = dom_id("market_data_section", "holding", holding_id);
    let last_update = match view.last_price_updated {
        Some(date) => escape(&kernel::i18n::l_date(date, "long")),
        None => escape(&t("holdings.show.never")),
    };
    let error = provider_error
        .map(|error| {
            format!(
                "<p class=\"text-xs text-destructive\">{}</p>",
                escape(error)
            )
        })
        .unwrap_or_default();
    let button = Button::new()
        .text(&t("holdings.show.market_data_sync_button"))
        .variant("secondary")
        .href(&format!("/holdings/{holding_id}/sync_prices"))
        .method("post")
        .render()
        .0;
    format!(
        "<div id=\"{section_id}\" class=\"flex items-center justify-between gap-2 p-3 border-b border-tertiary\">\
         <div class=\"text-sm space-y-1\"><h4 class=\"text-primary\">{label}</h4>\
         <p class=\"text-secondary\">{update_label}: {last_update}</p>{error}</div>{button}</div>",
        label = escape(&t("holdings.show.market_data_label")),
        update_label = escape(&t("holdings.show.last_price_update")),
    )
}

/// `holdings/sync_prices.turbo_stream`: the price cell (unless the sync failed) and the market data
/// section, replaced in the open drawer.
pub(crate) fn sync_prices_stream(view: &Drawer, provider_error: Option<&str>) -> String {
    let mut stream = String::new();
    if provider_error.is_none() {
        let price_id = dom_id("current_market_price", "holding", view.holding.row.id);
        stream.push_str(&turbo_replace(
            &price_id,
            &format!(
                "<dd id=\"{price_id}\" class=\"text-primary\">{}</dd>",
                current_price_html(view)
            ),
        ));
    }
    let section_id = dom_id("market_data_section", "holding", view.holding.row.id);
    stream.push_str(&turbo_replace(
        &section_id,
        &market_data_section(view, provider_error),
    ));
    stream
}

fn turbo_replace(target: &str, template: &str) -> String {
    format!(
        "<turbo-stream action=\"replace\" target=\"{target}\"><template>{template}</template></turbo-stream>"
    )
}

fn overview(view: &Drawer) -> String {
    let holding = &view.holding;
    let ticker = view.security.ticker.clone();
    let unknown = escape(&t("holdings.show.unknown"));
    let price = current_price_html(view);
    let weight = match view.weight {
        Some(weight) => escape(&percent(weight, 2)),
        None => unknown.clone(),
    };
    let avg_cost = match view.avg_cost.as_ref() {
        Some(cost) => escape(&cost.format()),
        None => unknown.clone(),
    };
    let book_value = match view.avg_cost {
        Some(cost) => {
            escape(&Money::new(cost.amount() * holding.row.qty, &holding.row.currency).format())
        }
        None => unknown.clone(),
    };
    let lock = if holding.row.cost_basis_locked {
        icon_sized("lock", "xs", "text-secondary").0
    } else {
        String::new()
    };
    let source = match holding.cost_basis_source_label() {
        Some(label) if holding.row.cost_basis_source.is_some() => {
            format!(
                " <span class=\"text-xs text-secondary\">({})</span>",
                escape(label)
            )
        }
        _ => String::new(),
    };
    let total_return = match view.trend.as_ref() {
        Some(trend) => {
            let shared = shared_trend(trend);
            format!(
                "<dd style=\"color: {color};\">{trend}</dd>",
                color = shared.color(),
                trend = trend_change_money(&shared, None).0,
            )
        }
        None => format!("<dd class=\"text-secondary\">{unknown}</dd>"),
    };

    // Remapping needs a price provider, which RSure does not have yet: the editor shows its
    // no-provider note in place of the security search.
    let mut security_label = format!(
        "<dd class=\"text-primary flex items-center gap-2\">{}",
        escape(&ticker)
    );
    if view.remapped && view.linked {
        security_label.push_str(&format!(
            " <span class=\"text-xs text-secondary\">({})</span>{}",
            escape(&t_with(
                "holdings.show.originally",
                &[("ticker", &view.provider_ticker.clone().unwrap_or_default())],
            )),
            icon_sized("lock", "xs", "text-secondary").0,
        ));
    }
    security_label.push_str("</dd>");

    let mut rows = String::new();
    rows.push_str(&format!(
        "<div data-controller=\"holding-security-remap\"><div class=\"flex items-center justify-between text-sm\">\
         <dt class=\"text-secondary\">{label}</dt>{security_label}</div>\
         <div data-holding-security-remap-target=\"form\" class=\"hidden mt-3 space-y-3\">\
         <p class=\"text-xs text-secondary\">{no_provider}</p></div></div>",
        label = escape(&t("holdings.show.security_label")),
        no_provider = escape(&t("holdings.show.no_security_provider")),
    ));
    rows.push_str(&detail(
        &t("holdings.show.current_market_price_label"),
        &price,
        Some(&dom_id("current_market_price", "holding", holding.row.id)),
    ));
    rows.push_str(&detail(
        &t("holdings.show.shares_label"),
        &escape(&format_quantity(holding.row.qty, true)),
        Some(&dom_id("shares", "holding", holding.row.id)),
    ));
    rows.push_str(&detail(
        &t("holdings.show.portfolio_weight_label"),
        &weight,
        None,
    ));
    // Sure shows the market data row only for a security a provider can price.
    if !view.security.offline {
        rows.push_str(&market_data_section(view, None));
    }
    rows.push_str(&format!(
        "<div data-controller=\"drawer-cost-basis\"><div class=\"flex items-center justify-between text-sm\">\
         <dt class=\"text-secondary\">{label}</dt><dd class=\"text-primary flex items-center gap-1\">{avg_cost}{lock}{source}\
         <button type=\"button\" class=\"ml-1\" data-action=\"click->drawer-cost-basis#toggle\" data-drawer-cost-basis-target=\"opener\">{pencil}</button>\
         </dd></div>\
         <div class=\"hidden mt-3 space-y-3\" data-drawer-cost-basis-target=\"form\">\
         <p class=\"text-xs text-secondary\">{header}</p>{form}</div></div>",
        label = escape(&t("holdings.show.avg_cost_label")),
        pencil = icon_sized("pencil", "xs", "text-secondary hover:text-primary").0,
        header = escape(&t_with(
            "holdings.show.set_cost_basis_header",
            &[("ticker", &ticker)],
        )),
        form = cost_basis_form(holding, view.avg_cost.as_ref(), "drawer_cost_basis", "drawer-cost-basis#toggle").0,
    ));
    if !view.lots.is_empty() {
        rows.push_str(&lots(view));
    }
    rows.push_str(&detail(
        &t("holdings.show.book_value_label"),
        &book_value,
        None,
    ));
    rows.push_str(&format!(
        "<div id=\"{market_id}\" class=\"flex items-center justify-between text-sm\">\
         <dt class=\"text-secondary\">{label}</dt><dd class=\"text-primary\">{amount}</dd></div>",
        market_id = dom_id("market_value", "holding", holding.row.id),
        label = escape(&t("holdings.show.market_value_label")),
        amount = escape(&amount_money(holding).format()),
    ));
    rows.push_str(&format!(
        "<div id=\"{return_id}\" class=\"flex items-center justify-between text-sm\">\
         <dt class=\"text-secondary\">{label}</dt>{total_return}</div>",
        return_id = dom_id("total_return", "holding", holding.row.id),
        label = escape(&t("holdings.show.total_return_label")),
    ));

    let mut warnings = String::new();
    if let Some(first_on) = view.truncated_history {
        let message = t_with(
            "holdings.show.truncated_history_warning",
            &[("date", &format_date(first_on, "long", None))],
        );
        warnings.push_str(&format!(
            "<div class=\"px-3 pt-2\">{}</div>",
            Alert::new().message(&message).variant("warning").render().0,
        ));
    }
    format!("<div class=\"pb-4\">{warnings}<dl class=\"space-y-3 px-3 py-2\">{rows}</dl></div>")
}

fn detail(label: &str, value: &str, id: Option<&str>) -> String {
    let id = id.map(|id| format!(" id=\"{id}\"")).unwrap_or_default();
    format!(
        "<div class=\"flex items-center justify-between text-sm\"><dt class=\"text-secondary\">{}</dt><dd{id} class=\"text-primary\">{value}</dd></div>",
        escape(label),
    )
}

/// `holdings/_lots`: each lot's cost, with the editor for a lot the trades acquired.
fn lots(view: &Drawer) -> String {
    let holding = &view.holding;
    let mut items = String::new();
    for lot in &view.lots {
        let editable = !view.provider_cost && lot.source_entry_id.is_some();
        let summary = lot_summary(lot, editable);
        let body = if editable {
            let form = lot_form(holding, lot);
            let unlock = if lot.manual_total_cost.is_some() {
                lot_unlock(holding, lot)
            } else {
                String::new()
            };
            format!(
                "<details class=\"group\"><summary class=\"list-none flex items-center justify-between gap-2 focus-ring cursor-pointer\">{summary}</summary>\
                 <div class=\"mt-3 space-y-3\">{form}{unlock}</div></details>"
            )
        } else {
            let clear = if view.provider_cost && lot.manual_total_cost.is_some() {
                format!("<div class=\"mt-2\">{}</div>", lot_unlock(holding, lot))
            } else {
                String::new()
            };
            format!("<div class=\"flex items-center justify-between gap-2\">{summary}</div>{clear}")
        };
        items.push_str(&format!(
            "<li data-lot-id=\"{id}\" class=\"rounded-lg border border-secondary px-3 py-2 text-sm\">{body}</li>",
            id = lot.id,
        ));
    }
    let mut hints = String::new();
    if view.provider_cost {
        hints.push_str(&format!(
            "<p class=\"text-xs text-secondary\">{}</p>",
            escape(&t("holdings.lots.provider_cost_hint")),
        ));
        if view.lots.iter().any(|lot| lot.manual_total_cost.is_some()) {
            hints.push_str(&format!(
                "<p class=\"text-xs text-secondary\">{}</p>",
                escape(&t("holdings.lots.provider_cost_clear_hint")),
            ));
        }
    }
    format!(
        "<div class=\"space-y-2 pt-1\"><p class=\"text-xs text-secondary\">{title}</p>{hints}<ul class=\"space-y-2\">{items}</ul></div>",
        title = escape(&t("holdings.lots.title")),
    )
}

/// `holdings/_lot_summary`: the lot's date (or opening), its shares, and its cost per unit.
fn lot_summary(lot: &HoldingLot, editable: bool) -> String {
    let when = if lot.source_entry_id.is_none() {
        t("holdings.lots.opening")
    } else {
        format_date(lot.acquired_on.unwrap_or_default(), "long", None)
    };
    let per_unit = match lot.unit_cost {
        Some(unit) => t_with(
            "holdings.lots.per_unit",
            &[("amount", &Money::new(unit, &lot.currency).format())],
        ),
        None => t("holdings.lots.unknown"),
    };
    let lock = if lot.manual_total_cost.is_some() {
        icon_sized("lock", "xs", "text-secondary").0
    } else {
        String::new()
    };
    let pencil = if editable {
        icon_sized("pencil", "xs", "text-secondary").0
    } else {
        String::new()
    };
    format!(
        "<span class=\"text-secondary\">{when} &middot; <span class=\"privacy-sensitive\">{shares}</span></span>\
         <span class=\"text-primary flex items-center gap-1\"><span class=\"privacy-sensitive\">{per_unit}</span>{lock}{pencil}</span>",
        when = escape(&when),
        shares = escape(&t_with(
            "holdings.holding.shares",
            &[("qty", &format_quantity(lot.qty, true))],
        )),
        per_unit = escape(&per_unit),
    )
}

/// The total-cost form of a lot (`holdings/_lots`), submitted to `PATCH /holdings/:holding/lots/:id`.
fn lot_form(holding: &Holding, lot: &HoldingLot) -> String {
    let field = MoneyField::new(&FormBuilder::new("holding_lot"), "total_cost_basis")
        .label(&t("holdings.lots.total_cost_label"))
        .hide_currency()
        .currency_value(&lot.currency)
        // A saved total keeps the places it was stored at, so a sub-cent total reopens as saved.
        .precision(
            lot_precision(lot).max(
                lot.manual_total_cost
                    .map_or(0, |total| total.normalize().scale()),
            ),
        )
        .required()
        .placeholder("0.00")
        .input_class("privacy-sensitive privacy-sensitive-interactive")
        .step("any")
        .min(0);
    let field = match lot.manual_total_cost {
        Some(total) => field.value_decimal(total),
        None => field,
    };
    format!(
        "<form action=\"/holdings/{holding}/lots/{lot_id}\" method=\"post\" class=\"space-y-3\" data-turbo-frame=\"_top\">\
         <input type=\"hidden\" name=\"_method\" value=\"patch\">{field}\
         <p class=\"text-xs text-secondary\">{hint}</p>\
         <div class=\"flex justify-end\">{save}</div></form>",
        holding = holding.row.id,
        lot_id = lot.id,
        field = field.render().0,
        hint = escape(&t("holdings.lots.total_cost_hint")),
        save = Button::new()
            .text(&t("holdings.lots.save"))
            .attr("type", "submit")
            .render()
            .0,
    )
}

fn lot_precision(lot: &HoldingLot) -> u32 {
    kernel::money::Currency::find(&lot.currency)
        .map(|currency| currency.default_precision)
        .unwrap_or(2)
}

/// The unlock control of a lot with a manual cost (`holdings/_lot_unlock`).
fn lot_unlock(holding: &Holding, lot: &HoldingLot) -> String {
    Button::new()
        .text(&t("holdings.lots.unlock"))
        .variant("ghost")
        .size("sm")
        .href(&format!(
            "/holdings/{}/lots/{}/unlock",
            holding.row.id, lot.id
        ))
        .method("post")
        .render()
        .0
}

/// The settings section, when the drawer has any: the lock, and the delete.
fn settings(view: &Drawer) -> Option<String> {
    let holding = &view.holding;
    let mut rows = String::new();
    if holding.row.cost_basis_locked {
        rows.push_str(&format!(
            "<div class=\"flex items-center justify-between gap-2 p-3 border-b border-tertiary\">\
             <div class=\"text-sm space-y-1\"><h4 class=\"text-primary\">{title}</h4>\
             <p class=\"text-secondary\">{description}</p></div>{button}</div>",
            title = escape(&t("holdings.show.cost_basis_locked_label")),
            description = escape(&t("holdings.show.cost_basis_locked_description")),
            button = Button::new()
                .text(&t("holdings.show.unlock_cost_basis"))
                .variant("secondary")
                .href(&format!("/holdings/{}/unlock_cost_basis", holding.row.id))
                .method("post")
                .confirm(
                    &CustomConfirm::new()
                        .title(&t("holdings.show.unlock_confirm_title"))
                        .body(&t("holdings.show.unlock_confirm_body"))
                        .to_data_attribute()
                        .to_string(),
                )
                .render()
                .0,
        ));
    }
    if view.can_delete {
        rows.push_str(&format!(
            "<div class=\"flex items-center justify-between gap-2 p-3\">\
             <div class=\"text-sm space-y-1\"><h4 class=\"text-primary\">{title}</h4>\
             <p class=\"text-secondary\">{subtitle}</p></div>\
             <form action=\"/holdings/{id}\" method=\"post\">\
             <input type=\"hidden\" name=\"_method\" value=\"delete\">\
             <button type=\"submit\" class=\"rounded-lg px-3 py-2 text-red-500 text-sm font-medium border border-secondary\" data-turbo-confirm=\"true\">{delete}</button>\
             </form></div>",
            title = escape(&t("holdings.show.delete_title")),
            subtitle = escape(&t("holdings.show.delete_subtitle")),
            id = holding.row.id,
            delete = escape(&t("holdings.show.delete")),
        ));
    }
    if rows.is_empty() {
        None
    } else {
        Some(format!("<div class=\"pb-4\">{rows}</div>"))
    }
}

/// The history: the holding's trades, newest first, each with its date and what was traded.
fn history(view: &Drawer) -> String {
    if view.trades.is_empty() {
        return format!(
            "<div class=\"space-y-2\"><div class=\"px-3 py-4\"><p class=\"text-secondary\">{}</p></div></div>",
            escape(&t("holdings.show.no_trade_history")),
        );
    }
    let mut items = String::new();
    let last = view.trades.len() - 1;
    for (index, trade) in view.trades.iter().enumerate() {
        let connector = if index == last {
            String::new()
        } else {
            "<div class=\"h-12 w-px bg-alpha-black-200\"></div>".to_string()
        };
        items.push_str(&format!(
            "<li class=\"flex gap-4 text-sm space-y-1\"><div class=\"flex flex-col items-center gap-1.5 pt-2\">\
             <div class=\"rounded-full h-1.5 w-1.5 bg-gray-300\"></div>{connector}</div>\
             <div><p class=\"text-secondary text-xs uppercase\">{date}</p><p class=\"text-primary\">{entry}</p></div></li>",
            date = escape(&format_date(trade.date, "long", None)),
            entry = escape(&t_with(
                "holdings.show.trade_history_entry",
                &[
                    ("qty", &ruby_decimal(trade.qty)),
                    ("security", &view.security.ticker),
                    ("price", &trade.price.format()),
                ],
            )),
        ));
    }
    format!(
        "<div class=\"space-y-2\"><div class=\"px-3 py-4\"><ul class=\"space-y-2\">{items}</ul></div></div>"
    )
}

/// Reads what the drawer shows for one holding, on the family's `today`.
pub(crate) async fn drawer_data(
    db: &Db,
    holding: &mut Holding,
    account: &Account,
    security: &Security,
    today: NaiveDate,
) -> Result<Drawer, Failure> {
    let weight = holding.weight(db).await.map_err(internal)?;
    let avg_cost = holding.avg_cost(db).await.map_err(internal)?;
    let trend = holding.trend(db).await.map_err(internal)?;
    let remapped = holding.security_remapped(db).await.map_err(internal)?;
    let provider_ticker = match (remapped, holding.row.provider_security_id) {
        (true, Some(provider)) => Some(security_by_id(db, provider).await?.ticker),
        _ => None,
    };
    let linked = account_linked(db, account.id).await.map_err(internal)?;
    let lots = holding.open_lots(db).await.map_err(internal)?;
    let provider_cost =
        !lots.is_empty() && holding.provider_cost_position(db).await.map_err(internal)?;

    let last_price_updated: Option<chrono::NaiveDateTime> =
        sqlx::query_scalar("SELECT MAX(updated_at) FROM security_prices WHERE security_id = $1")
            .bind(security.id)
            .fetch_one(db)
            .await
            .map_err(internal)?;

    // The current price is the security's price on the family's today, as Sure's
    // `find_or_fetch_price` reads it with no provider to fetch from.
    let quote: Option<(Decimal, String)> = sqlx::query_as(
        "SELECT price, currency FROM security_prices WHERE security_id = $1 AND date = $2",
    )
    .bind(security.id)
    .bind(today)
    .fetch_optional(db)
    .await
    .map_err(internal)?;
    let (current_quote, current_converted) = match quote {
        Some((price, currency)) => {
            let quote = Money::new(price, &currency);
            let converted = if currency == holding.row.currency {
                Some(quote)
            } else {
                kernel::fx::rate(db, &currency, &holding.row.currency, today)
                    .await
                    .map_err(internal)?
                    .map(|rate| Money::new(price * rate, &holding.row.currency))
            };
            (Some(quote), converted)
        }
        None => (None, None),
    };

    let mut trades = Vec::new();
    for id in holding.trades(db).await.map_err(internal)? {
        let (date, qty, price, currency): (NaiveDate, Decimal, Decimal, String) = sqlx::query_as(
            "SELECT e.date, tr.qty, tr.price, tr.currency FROM entries e \
             JOIN trades tr ON e.entryable_type = 'Trade' AND e.entryable_id = tr.id \
             WHERE e.id = $1",
        )
        .bind(id)
        .fetch_one(db)
        .await
        .map_err(internal)?;
        trades.push(TradeLine {
            date,
            qty,
            price: Money::new(price, &currency),
        });
    }

    let earliest: Option<NaiveDate> = sqlx::query_scalar(
        "SELECT MIN(e.date) FROM entries e \
         JOIN trades tr ON e.entryable_type = 'Trade' AND e.entryable_id = tr.id \
         WHERE e.account_id = $1 AND tr.security_id = $2",
    )
    .bind(account.id)
    .bind(security.id)
    .fetch_one(db)
    .await
    .map_err(internal)?;
    let truncated_history = match (security.first_provider_price_on, earliest) {
        (Some(first_on), Some(earliest)) if earliest < first_on => Some(first_on),
        _ => None,
    };

    Ok(Drawer {
        holding: holding.clone(),
        security: security.clone(),
        weight,
        avg_cost,
        trend,
        current_quote,
        current_converted,
        last_price_updated: last_price_updated.map(|at| at.date()),
        trades,
        remapped,
        provider_ticker,
        linked,
        can_delete: !linked,
        truncated_history,
        lots,
        provider_cost,
    })
}
