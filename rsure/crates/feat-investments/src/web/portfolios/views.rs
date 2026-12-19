//! The portfolio hub's markup (Sure's `portfolios/show`, `_holdings`, `_holding_positions`, `_accounts`,
//! `_empty_state` and the shared `_reorderable_sections`). Every figure is computed by the handler and
//! passed in; nothing here reads the database.

use analytics::investment_statement::holdings_table::HoldingsTableRow;
use feat_accounts::{BalanceCard, balance_card};
use kernel::money::Money;
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use ui::ds::disclosure::{Disclosure, disclosure_chevron};
use ui::ds::pill::Pill;
use ui::ds::progress_ring::ProgressRing;
use ui::ds::simple::FilledIcon;
use ui::helpers::{format_money, format_quantity};
use ui::html::{Attrs, Html, escape};
use ui::i18n::{t, t_with};
use ui::icons::Icon;
use ui::partials::trend_figure;
use uuid::Uuid;

pub mod figures;

use crate::investment::portfolio_sections::{holdings_aria_sort, holdings_sort_link};
use crate::web::holdings::views::percent;

/// The URL the sections save their order and collapsed set to (`update_preferences_portfolio_path`).
pub const UPDATE_PREFERENCES_PATH: &str = "/portfolio/update_preferences";

/// One position of a security: the holding of one account, opening its drawer.
pub struct PositionView {
    pub holding_id: Uuid,
    pub account_name: String,
    pub qty: Decimal,
    pub crypto: bool,
    pub avg_cost: Option<Money>,
    pub amount: Money,
}

/// One security row of the holdings table, with its positions.
pub struct HoldingRowView {
    pub row: HoldingsTableRow,
    pub positions: Vec<PositionView>,
}

/// The holdings table's sort state, as the header links and `aria-sort` read it.
pub struct SortState {
    pub sort: String,
    pub dir: String,
    /// The account filter, which the sort links keep.
    pub account_id: Option<Uuid>,
    /// The custom range (`start_date`, `end_date`), which lives only in the request and so goes
    /// with every link. A named period does not: the page saves it as the user's default.
    pub range: Vec<(String, String)>,
    /// The holdings sort the request itself carried (`sort`, `dir`), which the account filter keeps.
    pub requested: Vec<(String, String)>,
}

/// `portfolio_path(**params)`: the hub's address, with its query when there is one.
fn portfolio_path(params: &[(String, String)]) -> String {
    if params.is_empty() {
        "/portfolio".to_string()
    } else {
        format!("/portfolio?{}", ui::html::to_query(params))
    }
}

impl SortState {
    /// `holdings_sort_link`: where a holdings column header links. The same column flips its
    /// direction; another column opens on its natural one. The custom range and the account
    /// filter go with it.
    pub fn sort_href(&self, key: &str) -> String {
        let base = holdings_sort_link(key, &self.sort, &self.dir);
        let mut params = self.range.clone();
        params.extend(
            self.account_id
                .map(|id| ("account_id".to_string(), id.to_string())),
        );
        if let Some((_, query)) = base.split_once('?') {
            params.extend(query.split('&').filter_map(|pair| {
                pair.split_once('=')
                    .map(|(k, v)| (k.to_string(), v.to_string()))
            }));
        }
        params.sort();
        portfolio_path(&params)
    }

    /// `portfolio_account_filter_path`: where an account filter option links. The custom range and
    /// the holdings sort stay, the account changes; None shows every account.
    pub fn account_filter_href(&self, account: Option<Uuid>) -> String {
        let mut params = self.range.clone();
        params.extend(self.requested.clone());
        params.extend(account.map(|id| ("account_id".to_string(), id.to_string())));
        params.sort();
        portfolio_path(&params)
    }
}

/// One investment account card.
pub struct AccountCard {
    pub id: Uuid,
    pub name: String,
    pub subtype_label: String,
    pub balance: Money,
}

/// One section of the hub: its key, title, collapsed state and rendered body.
pub struct SectionView {
    pub key: &'static str,
    pub title: &'static str,
    pub collapsed: bool,
    pub body: Html,
}

fn money_text(money: &Money) -> String {
    format_money(Some(money)).unwrap_or_default()
}

/// `shared/_reorderable_sections`: each visible section drags to reorder and collapses, saving to
/// `preferences.portfolio_section_order` and `portfolio_collapsed_sections`.
pub fn reorderable_sections(sections: &[SectionView]) -> Html {
    let mut out = format!(
        "<div data-controller=\"sortable-list\" \
         data-sortable-list-url-value=\"{UPDATE_PREFERENCES_PATH}\" \
         data-sortable-list-param-value=\"preferences.portfolio_section_order\" \
         data-sortable-list-hold-delay-value=\"800\" \
         data-sortable-list-own-keys-only-value=\"true\" \
         data-action=\"dragover->sortable-list#dragOver drop->sortable-list#drop turbo:before-visit@window->sortable-list#saveBeforeVisit\" \
         role=\"list\" aria-label=\"{aria_label}\">",
        aria_label = escape(&t("portfolios.show.sections_aria")),
    );
    for section in sections {
        let section_aria = escape(&t_with(
            "portfolios.show.section_aria",
            &[("title", &t(section.title))],
        ));
        let summary = format!(
            "<div class=\"flex items-center justify-between\">\
             <div class=\"flex items-center gap-2\">{chevron}\
             <h2 class=\"text-base font-medium\">{title}</h2></div>\
             <span class=\"cursor-grab active:cursor-grabbing hidden lg:flex items-center justify-center w-6 h-6 text-secondary hover:text-primary transition-colors opacity-0 group-hover:opacity-100\" aria-hidden=\"true\">{grip}</span>\
             </div>",
            chevron = disclosure_chevron().0,
            title = escape(&t(section.title)),
            grip = Icon::new("grip-vertical").size("sm").render().0,
        );
        let disclosure = Disclosure::new()
            .variant("card")
            .open(!section.collapsed)
            .body_class(Some("mt-4"))
            .summary_content(Html(summary))
            .content(Html(section.body.0.clone()))
            .render();
        out.push_str(&format!(
            "<section class=\"rounded-xl transition-all mb-6 focus:outline-none focus-visible:ring-2 focus-visible:ring-focus-ring focus-visible:ring-offset-2 [-webkit-touch-callout:none]\" \
             data-sortable-list-target=\"item\" data-sortable-list-id=\"{key}\" \
             data-section-key=\"{key}\" data-controller=\"reports-section\" \
             data-reports-section-section-key-value=\"{key}\" \
             data-reports-section-collapsed-value=\"{collapsed}\" \
             data-reports-section-url-value=\"{UPDATE_PREFERENCES_PATH}\" \
             data-reports-section-preference-key-value=\"portfolio\" \
             draggable=\"true\" tabindex=\"0\" role=\"listitem\" aria-grabbed=\"false\" \
             aria-label=\"{section_aria}\" \
             data-action=\"dragstart->sortable-list#dragStart dragend->sortable-list#dragEnd touchstart->sortable-list#touchStart touchmove->sortable-list#touchMove touchend->sortable-list#touchEnd touchcancel->sortable-list#touchCancel contextmenu->sortable-list#suppressContextMenu keydown->sortable-list#handleKeyDown\">{disclosure}</section>",
            key = section.key,
            collapsed = section.collapsed,
            disclosure = disclosure.0,
        ));
    }
    out.push_str("</div>");
    Html(out)
}

/// `portfolios/show`: the page header with its preview pill, then the body. With sections, the
/// header shares a row with the `controls` (the account filter and the period picker) inside the
/// `portfolio_sections` frame, because the picker's label has to re-render with the sections when a
/// period is picked.
pub fn page(controls: Html, body: Html, framed: bool) -> Html {
    let header = format!(
        "<header>\
         <div class=\"flex items-center gap-2\">\
         <h1 class=\"text-2xl font-semibold text-primary\">{title}</h1>{pill}\
         </div>\
         <p class=\"text-sm text-secondary mt-1\">{subtitle}</p>\
         </header>",
        title = escape(&t("portfolios.show.title")),
        pill = Pill::new()
            .label(&t("shared.preview"))
            .size("md")
            .render()
            .0,
        subtitle = escape(&t("portfolios.show.subtitle")),
    );
    let inner = if framed {
        format!(
            "<turbo-frame id=\"portfolio_sections\" target=\"_top\" class=\"block space-y-6\">\
             <div class=\"flex items-start justify-between gap-4\">{header}\
             <div class=\"flex flex-wrap items-center justify-end gap-2\">{controls}</div></div>{body}</turbo-frame>",
            controls = controls.0,
            body = body.0,
        )
    } else {
        format!("{header}{}", body.0)
    };
    Html(format!(
        "<div class=\"@container space-y-6 pb-6 lg:pb-12\">{inner}</div>"
    ))
}

/// `portfolios/_empty_state`: shown when the viewer counts no investment account.
pub fn empty_state() -> Html {
    Html(format!(
        "<div class=\"text-center py-10 space-y-3\">\
         <div class=\"flex justify-center text-secondary\">{icon}</div>\
         <h2 class=\"text-base font-medium text-primary\">{title}</h2>\
         <p class=\"text-sm text-secondary\">{description}</p>\
         <div class=\"flex justify-center\"><a href=\"/accounts/new\" data-turbo-frame=\"modal\" class=\"text-link hover:underline text-sm inline-flex items-center gap-1\">{plus}{add}</a></div>\
         </div>",
        icon = Icon::new("briefcase").size("lg").render().0,
        title = escape(&t("portfolios.empty_state.title")),
        description = escape(&t("portfolios.empty_state.description")),
        plus = Icon::new("plus").size("xs").render().0,
        add = escape(&t("portfolios.empty_state.add_account")),
    ))
}

/// `portfolios/_accounts`: one card per investment account, each to its holdings tab.
pub fn accounts(cards: &[AccountCard]) -> Html {
    let mut out = String::from(
        "<div id=\"portfolio-accounts\" class=\"grid grid-cols-1 @2xl:grid-cols-2 @4xl:grid-cols-3 gap-3\">",
    );
    for card in cards {
        let href = format!("/accounts/{}?tab=holdings", card.id);
        let balance = money_text(&card.balance);
        out.push_str(
            &balance_card(&BalanceCard {
                href: &href,
                name: &card.name,
                subtype_label: &card.subtype_label,
                balance: &balance,
                color: crate::investment::COLOR,
                truncate: true,
                focus_ring: true,
            })
            .0,
        );
    }
    out.push_str("</div>");
    Html(out)
}

/// A sortable holdings column's header: a link to its next sort, with the direction's chevron on the
/// active column (`PortfoliosHelper#holdings_sort_header`).
fn sort_link(label: &str, key: &str, state: &SortState) -> String {
    let active = state.sort == key;
    let chevron = if active {
        Icon::new(if state.dir == "asc" {
            "chevron-up"
        } else {
            "chevron-down"
        })
        .size("xs")
        .render()
        .0
    } else {
        String::new()
    };
    let class = if active {
        "inline-flex items-center gap-1 hover:text-primary focus-ring rounded text-primary"
    } else {
        "inline-flex items-center gap-1 hover:text-primary focus-ring rounded"
    };
    format!(
        "<a href=\"{href}\" class=\"{class}\">{label}{chevron}</a>",
        href = escape(&state.sort_href(key)),
        label = escape(label),
    )
}

/// One `<th>`: `aria-sort` is set only on the active sort column.
fn header(inner: &str, numeric: bool, aria_sort: Option<&'static str>) -> String {
    let aria = aria_sort
        .map(|value| format!(" aria-sort=\"{value}\""))
        .unwrap_or_default();
    let align = if numeric { "text-right" } else { "text-left" };
    format!(
        "<th scope=\"col\"{aria} class=\"px-4 py-3 border-b border-divider text-xs uppercase font-medium text-secondary {align}\">{inner}</th>"
    )
}

/// `portfolios/_holdings`: one row per security, each with a toggle to its positions.
pub fn holdings(rows: &[HoldingRowView], state: &SortState) -> Html {
    let aria = |key: &str| holdings_aria_sort(Some(key), &state.sort, &state.dir);
    let label = |key: &str| t(&format!("portfolios.holdings.columns.{key}"));
    let head = [
        header(
            &sort_link(&label("security"), "name", state),
            false,
            aria("name"),
        ),
        header(&escape(&label("accounts")), true, None),
        header(&escape(&label("qty")), true, None),
        header(&escape(&label("avg_cost")), true, None),
        header(
            &sort_link(&label("value"), "value", state),
            true,
            aria("value"),
        ),
        header(
            &sort_link(&label("weight"), "weight", state),
            true,
            aria("weight"),
        ),
        header(
            &sort_link(&label("unrealized"), "return", state),
            true,
            aria("return"),
        ),
        header(
            &sort_link(&label("day_change"), "day_change", state),
            true,
            aria("day_change"),
        ),
    ]
    .concat();

    let mut body = String::new();
    for (index, view) in rows.iter().enumerate() {
        let detail_id = format!("portfolio-holdings-detail-{index}");
        body.push_str(&holding_row(&view.row, &detail_id));
        body.push_str(&holding_detail_row(view, &detail_id));
    }

    Html(format!(
        "<div class=\"bg-container-inset rounded-xl overflow-x-auto\">\
         <table id=\"portfolio-holdings\" class=\"w-full text-sm text-primary\" aria-label=\"{table_label}\">\
         <thead><tr>{head}</tr></thead>\
         <tbody>{body}</tbody></table></div>",
        table_label = escape(&t("portfolios.holdings.label")),
    ))
}

fn holding_row(row: &HoldingsTableRow, detail_id: &str) -> String {
    let ticker = &row.security.ticker;
    let name = row.name();
    let logo = FilledIcon::new()
        .variant("text")
        .text(name)
        .size("md")
        .rounded()
        .render()
        .0;
    let missing = if row.missing_cost_basis {
        format!(
            "<span title=\"{hint}\" class=\"inline-flex items-center gap-1 rounded-full px-2 py-0.5 text-xs bg-warning/10 text-warning\">{label}</span>",
            hint = escape(&t("portfolios.holdings.missing_cost_basis_hint")),
            label = escape(&t("portfolios.holdings.missing_cost_basis")),
        )
    } else {
        String::new()
    };
    let toggle = format!(
        "<button type=\"button\" data-controller=\"row-expander\" data-action=\"row-expander#toggle\" \
         aria-expanded=\"false\" aria-controls=\"{detail_id}\" \
         aria-label=\"{label}\" class=\"shrink-0 transition-transform inline-flex items-center justify-center w-8 h-8 rounded-lg text-secondary hover:text-primary focus-ring\">{chevron}</button>",
        label = escape(&t_with(
            "portfolios.holdings.toggle_positions",
            &[("ticker", ticker)],
        )),
        chevron = Icon::new("chevron-right").size("sm").render().0,
    );
    let cell = |class: &str, inner: &str| {
        format!(
            "<td class=\"px-4 py-3 border-t border-subdued text-right tabular-nums {class}\">{inner}</td>"
        )
    };
    let avg = match &row.avg_cost {
        Some(money) => escape(&money_text(money)),
        None => "<span class=\"text-secondary\">—</span>".to_string(),
    };
    let unrealized = match &row.unrealized {
        Some(trend) => trend_figure(trend, None, &Attrs::new()).0,
        None => {
            let reason = if row.amount.is_none() {
                Some(t("shared.holding_value.no_exchange_rate"))
            } else if !row.any_cost_basis {
                Some(t("portfolios.holdings.no_cost_basis"))
            } else {
                None
            };
            format!(
                "<p class=\"text-secondary\">{}</p>{}",
                escape(&t("shared.holding_value.unavailable")),
                reason.map_or_else(String::new, |reason| format!(
                    "<p class=\"text-xs text-secondary\">{}</p>",
                    escape(&reason)
                ))
            )
        }
    };
    let day_change = match &row.day_change {
        Some(trend) => {
            let note = row.day_change_partial().then(|| {
                t_with(
                    "portfolios.holdings.day_change_partial",
                    &[
                        ("covered", &row.day_change_positions),
                        ("total", &row.priced_positions),
                    ],
                )
            });
            let note_data = Attrs::new().data("day_change_partial", "true");
            trend_figure(trend, note.as_deref(), &note_data).0
        }
        None => "<p class=\"text-secondary\">—</p>".to_string(),
    };
    let weight = match row.weight {
        Some(share) => {
            let ring = ProgressRing::new(share.round().to_i64().unwrap_or(0))
                .size(16)
                .stroke_width(2)
                .show_percent(false)
                .render()
                .0;
            format!(
                "<div class=\"flex justify-end items-center gap-2\" data-portfolio-weight>{ring}<span>{}</span></div>",
                escape(&percent(share, 1)),
            )
        }
        None => format!(
            "<span class=\"text-secondary\" data-portfolio-weight>{}</span>",
            escape(&t("shared.holding_value.unavailable"))
        ),
    };
    format!(
        "<tr data-portfolio-holding=\"{ticker_attr}\" class=\"hover:bg-container-hover\">\
         <th scope=\"row\" class=\"px-4 py-3 border-t border-subdued font-medium text-left\">\
         <div class=\"flex items-center gap-3 min-w-0\">{toggle}{logo}\
         <div class=\"min-w-0 space-y-0.5 text-left\">\
         <p class=\"wrap-anywhere\">{name}</p>\
         <div class=\"flex items-center gap-2\"><p class=\"text-secondary text-xs uppercase\">{ticker}</p>{missing}</div>\
         </div></div></th>\
         {accounts}{qty}{avg_cell}{value}{weight_cell}{unrealized_cell}{day_cell}</tr>",
        ticker_attr = escape(ticker),
        ticker = escape(ticker),
        name = escape(name),
        accounts = cell("text-secondary", &escape(&row.accounts_count.to_string())),
        qty = cell(
            "privacy-sensitive",
            &escape(&format_quantity(row.qty, row.security.is_crypto())),
        ),
        avg_cell = cell("privacy-sensitive", &avg),
        value = cell(
            "",
            &format!(
                "<div class=\"privacy-sensitive\" data-portfolio-value=\"true\">{}</div>",
                ui::holding_value::render(
                    row.amount.as_ref(),
                    row.unvalued_positions,
                    ui::holding_value::NOTE_CLASS
                )
                .0
            ),
        ),
        weight_cell = cell("", &weight),
        unrealized_cell = cell("", &unrealized),
        day_cell = cell("", &day_change),
    )
}

fn holding_detail_row(view: &HoldingRowView, detail_id: &str) -> String {
    let row = &view.row;
    let hint = if row.missing_cost_basis {
        format!(
            "<p class=\"px-3 py-2 text-xs text-secondary\">{}</p>",
            escape(&t("portfolios.holdings.missing_cost_basis_hint"))
        )
    } else {
        String::new()
    };
    let mut positions = String::new();
    for position in &view.positions {
        let avg = match &position.avg_cost {
            Some(money) => escape(&money_text(money)),
            None => format!(
                "<span title=\"{}\">—</span>",
                escape(&t("portfolios.holdings.position_missing_cost_basis_hint"))
            ),
        };
        positions.push_str(&format!(
            "<tr class=\"border-t border-subdued\">\
             <td class=\"px-4 py-3\">{account}</td>\
             <td class=\"px-4 py-3 text-right tabular-nums privacy-sensitive\">{qty}</td>\
             <td class=\"px-4 py-3 text-right tabular-nums privacy-sensitive\">{avg}</td>\
             <td class=\"px-4 py-3 text-right tabular-nums privacy-sensitive\">{amount}</td>\
             <td class=\"px-4 py-3 text-right\"><a href=\"/holdings/{id}\" data-turbo-frame=\"drawer\" class=\"text-link hover:underline text-xs\">{open}</a></td>\
             </tr>",
            account = escape(&position.account_name),
            qty = escape(&format_quantity(position.qty, position.crypto)),
            amount = escape(&money_text(&position.amount)),
            id = position.holding_id,
            open = escape(&t("portfolios.holdings.open_position")),
        ));
    }
    let heading = |key: &str, numeric: bool| {
        let align = if numeric { "text-right" } else { "text-left" };
        format!(
            "<th scope=\"col\" class=\"px-4 py-2 text-xs uppercase font-medium text-secondary {align}\">{}</th>",
            escape(&t(&format!("portfolios.holdings.columns.{key}")))
        )
    };
    let head = format!(
        "<tr>{}{}{}{}<th scope=\"col\"><span class=\"sr-only\">{}</span></th></tr>",
        heading("account", false),
        heading("qty", true),
        heading("cost_basis_per_share", true),
        heading("value", true),
        escape(&t("portfolios.holdings.open_position")),
    );
    format!(
        "<tr id=\"{detail_id}\" hidden class=\"bg-container-inset\"><td colspan=\"8\" class=\"px-4 pb-4\">{hint}\
         <table data-portfolio-positions=\"{ticker}\" class=\"w-full text-sm\" aria-label=\"{caption}\">\
         <thead>{head}</thead><tbody>{positions}</tbody></table></td></tr>",
        ticker = escape(&row.security.ticker),
        caption = escape(&t_with(
            "portfolios.holdings.positions_caption",
            &[("ticker", &row.security.ticker)],
        )),
    )
}
