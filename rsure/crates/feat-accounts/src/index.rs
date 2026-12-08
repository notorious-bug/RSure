//! The accounts index (Sure's `accounts#index`) and the new-account method selector (Sure's
//! `accounts/new`): the family's accounts grouped as assets and debts, and the choice of how to
//! add an account.

use axum::extract::State;
use axum::response::{Html as HtmlResponse, IntoResponse, Response};
use kernel::AppState;
use kernel::auth::CurrentUser;
use kernel::models::AccountableType;
use kernel::money::Money;
use ui::html::{Html, escape};
use ui::i18n::t;
use ui::layouts::{Layout, Page};

use crate::accounts::{self, AccountSummary};
use crate::forms::type_label;

/// The simple types the selector offers, in Sure's order, with the paths of their new forms.
const SIMPLE_TYPES: &[(AccountableType, &str)] = &[
    (AccountableType::Depository, "/depositories/new"),
    (AccountableType::CreditCard, "/credit_cards/new"),
    (AccountableType::Vehicle, "/vehicles/new"),
    (AccountableType::OtherAsset, "/other_assets/new"),
    (AccountableType::OtherLiability, "/other_liabilities/new"),
];

pub async fn index(
    State(state): State<AppState>,
    current: CurrentUser,
) -> Result<Response, kernel::AppError> {
    let rows = accounts::visible_for_family(&state.db, current.family.id).await?;
    let title = t("accounts.index.accounts");
    let body = index_body(&rows);
    Ok(page(&state, &current, "/accounts", &title, body).await)
}

fn index_body(rows: &[AccountSummary]) -> Html {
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
    let mut html = format!("<div class=\"flex justify-end\">{add}</div>");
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
        html.push_str(&format!(
            "<section class=\"space-y-2\"><h2 class=\"text-sm text-secondary\">{}</h2><ul>",
            escape(&t(heading))
        ));
        for account in group {
            let balance = Money::try_new(account.balance, &account.currency)
                .map(|money| money.format())
                .unwrap_or_default();
            html.push_str(&format!(
                "<li><a class=\"flex justify-between p-3 text-primary\" href=\"/accounts/{}\">\
                 <span>{}</span><span>{}</span></a></li>",
                account.id,
                escape(&account.name),
                escape(&balance)
            ));
        }
        html.push_str("</ul></section>");
    }
    Html::raw(html)
}

pub async fn new_account(
    State(state): State<AppState>,
    current: CurrentUser,
) -> Result<Response, kernel::AppError> {
    let title = t("accounts.new.title");
    let mut body = format!(
        "<h2 class=\"text-primary\">{}</h2><p class=\"text-secondary\">{}</p><ul>",
        escape(&t("accounts.new.method_selector.title")),
        escape(&t("accounts.new.method_selector.manual_entry")),
    );
    for (kind, path) in SIMPLE_TYPES {
        body.push_str(&format!(
            "<li><a class=\"block p-3 text-primary\" href=\"{path}\">{}</a></li>",
            escape(&type_label(*kind))
        ));
    }
    body.push_str("</ul>");
    Ok(page(&state, &current, "/accounts/new", &title, Html::raw(body)).await)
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
