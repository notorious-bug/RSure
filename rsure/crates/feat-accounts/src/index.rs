//! The accounts index (Sure's `accounts#index`) and the new-account method selector (Sure's
//! `accounts/new`): the family's accounts grouped as assets and debts, and the choice of how to
//! add an account.

use std::collections::HashMap;

use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::response::{Html as HtmlResponse, IntoResponse, Response};
use kernel::AppState;
use kernel::auth::CurrentUser;
use kernel::models::AccountableType;
use kernel::money::Money;
use ui::ds::controls::Tooltip;
use ui::html::{Html, escape};
use ui::i18n::t;
use ui::icons::icon;
use ui::layouts::{Layout, Page};

use crate::account_order::{self, AccountOrder};
use crate::accounts::{self, AccountSummary};
use crate::forms::type_label;
use crate::handlers::Fields;
use crate::return_to;

/// The simple types the selector offers, in Sure's order, with the paths of their new forms.
const SIMPLE_TYPES: &[(AccountableType, &str)] = &[
    (AccountableType::Depository, "/depositories/new"),
    (AccountableType::CreditCard, "/credit_cards/new"),
    (AccountableType::Vehicle, "/vehicles/new"),
    (AccountableType::OtherAsset, "/other_assets/new"),
    (AccountableType::OtherLiability, "/other_liabilities/new"),
];

/// `GET /accounts`. The `order` parameter picks the sort; without a valid one, the user's saved
/// default order applies.
pub async fn index(
    State(state): State<AppState>,
    current: CurrentUser,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Response, kernel::AppError> {
    let (saved, manual) = account_order::load(&state.db, current.user.id).await?;
    let order = params
        .get("order")
        .and_then(|key| AccountOrder::parse(key))
        .unwrap_or(saved);
    let mut rows = accounts::listable_for_family(&state.db, current.family.id).await?;
    account_order::sort(&mut rows, order, &manual);
    let title = t("accounts.index.accounts");
    let body = index_body(&rows, order);
    Ok(page(&state, &current, "/accounts", &title, body).await)
}

/// Sure's sort bar, as links: each order names itself in the URL, and the chosen one is marked.
fn order_bar(current: AccountOrder) -> String {
    let links: String = AccountOrder::ALL
        .into_iter()
        .map(|order| {
            let (class, aria) = if order == current {
                ("bg-container text-primary", " aria-current=\"page\"")
            } else {
                ("text-secondary hover:text-primary", "")
            };
            format!(
                "<a href=\"/accounts?order={key}\"{aria} class=\"rounded-lg px-3 py-1 text-xs {class}\">{label}</a>",
                key = order.key(),
                label = escape(&t(&order.label_key())),
            )
        })
        .collect();
    format!(
        "<nav aria-label=\"{}\" class=\"flex flex-wrap gap-2\">{links}</nav>",
        escape(&t("accounts.sidebar.sort_mode.start"))
    )
}

fn index_body(rows: &[AccountSummary], order: AccountOrder) -> Html {
    let add = format!(
        "<a class=\"text-primary\" href=\"/accounts/new\">{}</a>",
        escape(&t("accounts.index.new_account"))
    );
    if rows.is_empty() {
        return Html::raw(format!(
            "<div class=\"flex flex-col items-center gap-2 py-10\"><h2 class=\"text-primary\">{}</h2>\
             <p class=\"text-secondary\">{}</p>{add}</div>",
            escape(&t("accounts.empty.no_accounts")),
            escape(&t("accounts.empty.empty_message")),
        ));
    }
    let mut html = format!(
        "<div class=\"flex justify-end\">{add}</div>{}",
        order_bar(order)
    );
    for (classification, heading) in [
        ("asset", "accounts.sidebar.tabs.assets"),
        ("liability", "accounts.sidebar.tabs.debts"),
    ] {
        let group: Vec<&AccountSummary> = rows
            .iter()
            .filter(|account| account.classification == classification)
            .collect();
        if group.is_empty() {
            continue;
        }
        // Sure's `_account_groups`: a header with the count and the total, which hides nothing
        // from the privacy mode, then the rows separated by rulers.
        html.push_str(&format!(
            "<div class=\"bg-container-inset p-1 rounded-xl\">\
             <div class=\"flex items-center px-4 py-2 text-xs font-medium text-secondary\">\
             <p>{}</p><span class=\"text-subdued mx-2\">&middot;</span><p>{}</p>\
             <p class=\"ml-auto privacy-sensitive\">{}</p></div>\
             <div class=\"bg-container rounded-lg shadow-border-xs overflow-hidden\">",
            escape(&t(heading)),
            group.len(),
            escape(&group_total(&group)),
        ));
        for (index, account) in group.iter().enumerate() {
            html.push_str(&account_row(account));
            if index + 1 < group.len() {
                html.push_str("<hr class=\"border-tertiary\">");
            }
        }
        html.push_str("</div></div>");
    }
    Html::raw(html)
}

/// The group's balances summed per currency, each formatted and joined, as Sure's
/// `totals_by_currency` shows them.
fn group_total(group: &[&AccountSummary]) -> String {
    let mut totals: Vec<(&str, rust_decimal::Decimal)> = Vec::new();
    for account in group {
        match totals
            .iter_mut()
            .find(|(currency, _)| *currency == account.currency)
        {
            Some((_, sum)) => *sum += account.balance,
            None => totals.push((&account.currency, account.balance)),
        }
    }
    totals
        .into_iter()
        .filter_map(|(currency, sum)| Money::try_new(sum, currency).ok())
        .map(|money| money.format())
        .collect::<Vec<_>>()
        .join(", ")
}

/// Sure's `accounts/_account`: a turbo frame holding a row whose whole body is clickable through
/// its name link, with the excluded-from-reports indicator and the balance.
fn account_row(account: &AccountSummary) -> String {
    let color =
        AccountableType::parse(&account.accountable_type).map_or("#737373", accounts::color_of);
    let avatar = crate::logo::logo(&account.name, color, "md", None).0;
    let active = account.status == "active";
    let name_class = if active {
        "text-primary"
    } else {
        "text-subdued"
    };
    let indicator = if account.exclude_from_reports {
        Tooltip::new()
            .text(&t("accounts.account.excluded_from_reports_indicator"))
            .trigger_content(icon("eye-off"))
            .render()
            .0
    } else {
        String::new()
    };
    let balance = if account.status == "draft" {
        String::new()
    } else {
        let formatted = Money::try_new(account.balance, &account.currency)
            .map(|money| money.format())
            .unwrap_or_default();
        format!(
            "<p class=\"text-sm font-medium privacy-sensitive {name_class}\">{}</p>",
            escape(&formatted)
        )
    };
    format!(
        "<turbo-frame id=\"account_{id}\">\
         <div class=\"relative p-4 flex items-center justify-between gap-3 group/account hover:bg-surface-hover\" \
              data-controller=\"clickable-row\" data-action=\"click->clickable-row#open\">\
         <div class=\"flex items-center gap-3\">{avatar}\
         <div><div class=\"flex items-center gap-1.5\">\
         <a href=\"/accounts/{id}\" class=\"{name_class} text-sm font-medium hover:underline\" \
            data-turbo-frame=\"_top\" data-clickable-row-target=\"link\">{name}</a>{indicator}\
         </div></div></div>\
         <div class=\"flex items-center gap-4\">{balance}</div>\
         </div></turbo-frame>",
        id = account.id,
        name = escape(&account.name),
    )
}

pub async fn new_account(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Query(query): Query<Fields>,
) -> Result<Response, kernel::AppError> {
    let title = t("accounts.new.title");
    // Sure's container: the hidden buttons carry the keyboard navigation's translated labels.
    let keyboard = format!(
        "<button hidden data-controller=\"hotkey\" data-hotkey=\"k,K,ArrowUp,ArrowLeft\" \
         data-action=\"list-keyboard-navigation#focusPrevious\">{}</button>\
         <button hidden data-controller=\"hotkey\" data-hotkey=\"j,J,ArrowDown,ArrowRight\" \
         data-action=\"list-keyboard-navigation#focusNext\">{}</button>",
        escape(&t("accounts.new.container.previous")),
        escape(&t("accounts.new.container.next")),
    );
    let mut body = format!(
        "<div data-controller=\"list-keyboard-navigation\">{keyboard}\
         <h2 class=\"text-primary\">{}</h2><p class=\"text-secondary\">{}</p><ul>",
        escape(&t("accounts.new.method_selector.title")),
        escape(&t("accounts.new.method_selector.manual_entry")),
    );
    for (kind, path) in SIMPLE_TYPES {
        body.push_str(&format!(
            "<li><a class=\"block p-3 text-primary\" href=\"{path}\">{}</a></li>",
            escape(&type_label(*kind))
        ));
    }
    body.push_str("</ul></div>");
    let response = page(&state, &current, "/accounts/new", &title, Html::raw(body)).await;
    Ok(return_to::store(&state, &headers, &query, response))
}

async fn page(
    state: &AppState,
    current: &CurrentUser,
    path: &str,
    title: &str,
    body: Html,
) -> Response {
    let layout = Layout::for_request(state, current).await.path(path);
    let page = Page::new(body)
        .title(title)
        .breadcrumbs(&[("Home", Some("/")), (title, None)]);
    HtmlResponse(layout.application(&page).0).into_response()
}
