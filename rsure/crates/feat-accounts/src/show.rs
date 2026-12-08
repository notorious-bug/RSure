//! The account page (Sure's `accounts#show` and `UI::AccountPage`): header, menu, balance, the tab
//! bar and the active tab. The tabs come from `kernel::hooks::AccountTabs`, so the activity feed
//! (WS-11), holdings (WS-24) and loan tabs (WS-25) appear here without this crate knowing them.

use askama::Template;
use axum::extract::{Path, Query, RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{Html as HtmlResponse, IntoResponse, Response};
use chrono::Utc;
use kernel::AppState;
use kernel::auth::CurrentUser;
use kernel::auth::flash;
use kernel::hooks::{AccountContext, AccountTab};
use kernel::models::AccountableType;
use kernel::money::Money;
use ui::ds::overlays::{Menu, MenuItem, Trigger};
use ui::html::{Attrs, Html, escape};
use ui::i18n::t;
use ui::icons::icon;
use ui::layouts::{Layout, Page};
use ui::partials::color_avatar;
use uuid::Uuid;

use crate::accounts::{self, AccountDetail};
use crate::handlers::cookies;
use crate::health::{self, Issue, Severity};
use crate::reconciliation::{self, Status};
use crate::sidebar::snake_case;

pub async fn show(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    RawQuery(raw_query): RawQuery,
    Query(params): Query<Vec<(String, String)>>,
) -> Result<Response, kernel::AppError> {
    let Some(account) = accounts::find_for_family(&state.db, current.family.id, id).await? else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };

    let tabs: Vec<&AccountTab> = AccountableType::parse(&account.accountable_type)
        .map(|kind| state.hooks.account_tabs(kind))
        .unwrap_or_default();
    let requested = params
        .iter()
        .rev()
        .find(|(key, _)| key == "tab")
        .map(|(_, value)| value.as_str());
    let active = requested
        .and_then(|key| tabs.iter().position(|tab| tab.key == key))
        .unwrap_or(0);

    let content = match tabs.get(active) {
        Some(tab) => {
            let context = AccountContext {
                family_id: current.family.id,
                account_id: id,
                query: params.clone(),
            };
            match tab.render(state.clone(), context).await {
                Ok(html) => html,
                Err(error) => {
                    tracing::error!(%error, tab = %tab.key, "account tab failed");
                    String::new()
                }
            }
        }
        None => String::new(),
    };

    let base = format!("/accounts/{id}");
    let tab_links = tabs
        .iter()
        .enumerate()
        .map(|(index, tab)| TabLink {
            href: format!("{base}?tab={}", tab.key),
            label: t(&tab.label_key),
            active: index == active,
        })
        .collect();

    let issues = health::issues(&state.db, id, Utc::now().naive_utc()).await?;
    let linked: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM account_providers WHERE account_id = $1)")
            .bind(id)
            .fetch_one(&state.db)
            .await?;
    let reconciliation = if linked {
        None
    } else {
        reconciliation::statuses(&state.db, &[id])
            .await?
            .get(&id)
            .copied()
    };
    let color =
        AccountableType::parse(&account.accountable_type).map_or("#737373", accounts::color_of);

    let view = ShowView {
        title: account.name.clone(),
        type_label: t(&format!(
            "accounts.types.{}",
            snake_case(&account.accountable_type)
        )),
        balance: balance_text(&account),
        avatar: color_avatar(Some(&account.name), color).0,
        health: health_html(&issues),
        reconciliation: reconciliation_html(reconciliation),
        menu: menu_html(&account),
        tabs: tab_links,
        content,
    };
    let body = view.render().unwrap_or_default();

    let path = match raw_query.as_deref() {
        Some(query) if !query.is_empty() => format!("{base}?{query}"),
        _ => base.clone(),
    };
    let (jar, notice) = flash::take(cookies(&headers, &state));
    let layout = Layout::for_request(&state, &current)
        .await
        .path(&path)
        .flash(&notice);
    let page = Page::new(Html::raw(body))
        .title(&account.name)
        .breadcrumbs(&[
            ("Home", Some("/")),
            ("Accounts", Some("/accounts")),
            (account.name.as_str(), None),
        ]);
    Ok((jar, HtmlResponse(layout.application(&page).0)).into_response())
}

struct TabLink {
    href: String,
    label: String,
    active: bool,
}

#[derive(Template)]
#[template(path = "accounts/show.html")]
struct ShowView {
    title: String,
    type_label: String,
    balance: String,
    avatar: String,
    health: String,
    reconciliation: String,
    menu: String,
    tabs: Vec<TabLink>,
    content: String,
}

/// Sure's `UI::Account::HealthStatus`: each issue with its hint, in the colour of its severity.
fn health_html(issues: &[Issue]) -> String {
    issues
        .iter()
        .map(|issue| {
            let tone = match issue.severity {
                Severity::Error => "bg-destructive/10 text-destructive",
                Severity::Warning => "bg-warning/10 text-primary",
            };
            format!(
                "<div role=\"status\" class=\"rounded-lg p-3 {tone}\"><p class=\"text-sm font-medium\">{}</p><p class=\"text-sm text-secondary\">{}</p></div>",
                escape(&issue.message),
                escape(&issue.hint),
            )
        })
        .collect()
}

/// Sure's reconciliation indicator for manual accounts. Statement-backed accounts show nothing
/// until statements are ported.
fn reconciliation_html(status: Option<Status>) -> String {
    let key = match status {
        Some(Status::Matched) => "accounts.reconciliation_indicator.matched",
        Some(Status::NeedsAttention) => "accounts.reconciliation_indicator.needs_attention",
        None => return String::new(),
    };
    format!(
        "<p class=\"text-sm text-secondary\">{}</p>",
        escape(&t(key))
    )
}

fn balance_text(account: &AccountDetail) -> String {
    Money::try_new(account.balance, &account.currency)
        .map(|money| money.format())
        .unwrap_or_default()
}

/// The account's menu (Sure's `accounts/show/_menu`): edit, exclude from reports. Delete and the
/// sharing and statement entries come with their workstreams.
fn menu_html(account: &AccountDetail) -> String {
    let base = format!("/accounts/{}", account.id);
    let exclude_label = if account.exclude_from_reports {
        t("accounts.show.menu.include_in_reports")
    } else {
        t("accounts.show.menu.exclude_from_reports")
    };
    let mut menu = Menu::new().testid("account-menu").button(Trigger::Custom {
        attrs: Attrs::new().set("class", "p-2 rounded-lg hover:bg-surface-hover"),
        content: icon("ellipsis"),
    });
    if let Some(edit) = edit_path(&account.accountable_type, account.id) {
        menu = menu.item(
            MenuItem::new("link")
                .text(&t("accounts.show.menu.edit"))
                .icon("pencil-line")
                .href(&edit),
        );
    }
    menu = menu.item(MenuItem::new("divider")).item(
        MenuItem::new("button")
            .text(&exclude_label)
            .icon(if account.exclude_from_reports {
                "eye"
            } else {
                "eye-off"
            })
            .href(&format!("{base}/toggle_exclude_from_reports"))
            .method("patch")
            .frame("_top"),
    );
    menu.render().0
}

/// The edit form of an account type this crate serves; other types' forms belong to their workstreams.
fn edit_path(accountable_type: &str, id: Uuid) -> Option<String> {
    let collection = match accountable_type {
        "Depository" => "depositories",
        "CreditCard" => "credit_cards",
        "Vehicle" => "vehicles",
        "OtherAsset" => "other_assets",
        "OtherLiability" => "other_liabilities",
        "Property" => "properties",
        _ => return None,
    };
    Some(format!("/{collection}/{id}/edit"))
}
