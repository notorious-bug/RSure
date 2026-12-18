//! The account page (Sure's `accounts#show` and `UI::AccountPage`): the header with its logo,
//! reconciliation dot and menu, the health status, the balance chart frame, the limited FX history
//! warning, and the account's tabs. The tabs come from `kernel::hooks::AccountTabs`, so the activity
//! feed (WS-11), holdings (WS-24) and loan tabs (WS-25) appear here without this crate knowing them.

use askama::Template;
use axum::extract::{Path, Query, RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{Html as HtmlResponse, IntoResponse, Response};
use chrono::{NaiveDate, Utc};
use kernel::AppState;
use kernel::auth::CurrentUser;
use kernel::auth::flash;
use kernel::hooks::{AccountChartContext, AccountContext, AccountTab};
use kernel::models::AccountableType;
use kernel::periodable::RequestPeriod;
use ui::ds::alert::Alert;
use ui::ds::controls::{Tabs, Tooltip};
use ui::ds::link::Link;
use ui::ds::overlays::{Menu, MenuItem, Trigger};
use ui::ds::pill::Pill;
use ui::helpers::CustomConfirm;
use ui::html::{Attrs, Html, escape};
use ui::i18n::{t, t_with};
use ui::icons::{Icon, icon};
use ui::layouts::{Layout, Page};
use ui::partials::color_avatar;
use uuid::Uuid;

use crate::accountable::{self, TaxTreatment};
use crate::accounts::{self, AccountDetail};
use crate::address::{AddressParts, format_address};
use crate::chart;
use crate::handlers::cookies;
use crate::health;
use crate::reconciliation::{self, Status};

pub async fn show(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    RawQuery(raw_query): RawQuery,
    Query(params): Query<Vec<(String, String)>>,
    RequestPeriod(requested_period): RequestPeriod,
) -> Result<Response, kernel::AppError> {
    let Some(account) = accounts::find_for_family(&state.db, current.family.id, id).await? else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };

    let kind = AccountableType::parse(&account.accountable_type);
    let tax_treatment =
        kind.and_then(|kind| accountable::tax_treatment(kind, account.subtype.as_deref()));
    let tab_context = AccountContext {
        family_id: current.family.id,
        account_id: id,
        query: params.clone(),
        user_id: Some(current.user.id),
        session_id: Some(current.session.id),
    };
    let mut tabs: Vec<&AccountTab> = Vec::new();
    for tab in kind
        .map(|kind| state.hooks.account_tabs(kind))
        .unwrap_or_default()
    {
        // A failing condition hides the tab rather than failing the page, as a failing tab does.
        let visible = match tab.is_visible(state.clone(), tab_context.clone()).await {
            Ok(visible) => visible,
            Err(error) => {
                tracing::error!(%error, tab = %tab.key, "account tab visibility failed");
                false
            }
        };
        if visible {
            tabs.push(tab);
        }
    }
    let requested = params
        .iter()
        .rev()
        .find(|(key, _)| key == "tab")
        .map(|(_, value)| value.as_str());
    let active = requested
        .and_then(|key| tabs.iter().position(|tab| tab.key == key))
        .unwrap_or(0);

    let now = Utc::now();
    let issues = health::issues(&state.db, id, now.naive_utc()).await?;
    let syncing = health::syncing(&state.db, id, now.naive_utc()).await?;
    let timezone: Option<String> =
        sqlx::query_scalar("SELECT timezone FROM families WHERE id = $1")
            .bind(current.family.id)
            .fetch_optional(&state.db)
            .await?
            .flatten();
    let today = kernel::period::today_in_at(timezone.as_deref().unwrap_or(""), now);

    let linked = crate::deletion::is_linked(&state.db, id).await?;
    let reconciliation = if current.family.manual_reconciliation && !linked {
        reconciliation::statuses(&state.db, &[id])
            .await?
            .get(&id)
            .copied()
    } else {
        None
    };

    // Sure's `_menu` offers the bulk statuses on a manual account with transactions, when the family
    // has manual reconciliation on (the account is not provider-linked, checked above).
    let bulk_reconcile = current.family.manual_reconciliation
        && !linked
        && sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM entries WHERE account_id = $1 AND entryable_type = 'Transaction')",
        )
        .bind(id)
        .fetch_one(&state.db)
        .await?;

    let scheduled =
        crate::projection::scheduled_entries_total(&state.db, account.id, today, None).await?;
    let fx_start = fx_coverage_start(&state, &account, current.family.currency.as_deref()).await?;
    let subtitle = property_address(&state, &account).await?;

    let details = match tabs.get(active) {
        None => Html::default(),
        Some(_) if tabs.len() == 1 => render_tab(&state, &current, id, &params, tabs[0]).await,
        Some(active_tab) => {
            let mut bar = Tabs::new(&active_tab.key)
                .url_param_key("tab")
                .nav_classes("w-max max-w-full overflow-x-auto");
            for tab in &tabs {
                let panel = render_tab(&state, &current, id, &params, tab).await;
                bar = bar
                    .button_with_classes(&tab.key, &t(&tab.label_key), "px-6 whitespace-nowrap")
                    .panel(&tab.key, panel);
            }
            bar.render()
        }
    };

    let chart_view = params
        .iter()
        .rev()
        .find(|(key, _)| key == "chart_view")
        .map_or("balance", |(_, value)| value.as_str());
    // A feature crate's own chart body (the loan balance chart) replaces the time-series chart. A
    // failing renderer leaves the time-series chart, so one feature cannot take the page down.
    let loan_body = match kind {
        Some(kind) if chart_card_requested(id) => {
            let context = AccountChartContext {
                family_id: current.family.id,
                account_id: id,
                period: requested_period.clone(),
                today,
                query: params.clone(),
            };
            match state
                .hooks
                .render_account_chart_body(state.clone(), kind, context)
                .await
            {
                Ok(body) => body,
                Err(error) => {
                    tracing::error!(%error, "account chart body failed");
                    None
                }
            }
        }
        _ => None,
    };
    let chart = chart::build(
        &state.db,
        chart::Request {
            account: &account,
            requested_period,
            view: chart_view,
            filters: chart::ActivityFilters::from_query(&params),
            scheduled,
            today,
            family_currency: current.family.currency.as_deref(),
        },
    )
    .await?
    .with_body(loan_body);

    let view = ShowView {
        stream: kernel::events::turbo_stream_source(
            &state.config.secret_key_base,
            &format!("account:{id}"),
        ),
        frame_id: format!("container_account_{id}"),
        header: header(&HeaderParts {
            account: &account,
            subtitle: subtitle.as_deref(),
            reconciliation,
            syncing,
            draft_link: draft_link(&account),
            tax_treatment,
            bulk_reconcile,
            can_delete: !linked && kind.is_some(),
        })
        .0,
        health: health::render(&issues).0,
        chart: chart.render().0,
        fx: fx_start
            .map(fx_warning)
            .map(|html| html.0)
            .unwrap_or_default(),
        details: details.0,
    };
    let body = view.render().unwrap_or_default();

    let base = format!("/accounts/{id}");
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

/// Renders one tab's content. A tab that fails is logged and its panel left empty, so one feature
/// cannot take the whole page down.
async fn render_tab(
    state: &AppState,
    current: &CurrentUser,
    account_id: Uuid,
    params: &[(String, String)],
    tab: &AccountTab,
) -> Html {
    let context = AccountContext {
        family_id: current.family.id,
        account_id,
        query: params.to_vec(),
        user_id: Some(current.user.id),
        session_id: Some(current.session.id),
    };
    match tab.render(state.clone(), context).await {
        Ok(html) => Html::raw(html),
        Err(error) => {
            tracing::error!(%error, tab = %tab.key, "account tab failed");
            Html::default()
        }
    }
}

#[derive(Template)]
#[template(path = "accounts/show.html")]
struct ShowView {
    stream: String,
    frame_id: String,
    header: String,
    health: String,
    chart: String,
    fx: String,
    details: String,
}

/// What the header shows for one account.
struct HeaderParts<'a> {
    account: &'a AccountDetail,
    subtitle: Option<&'a str>,
    reconciliation: Option<Status>,
    syncing: bool,
    draft_link: Option<Html>,
    tax_treatment: Option<TaxTreatment>,
    bulk_reconcile: bool,
    can_delete: bool,
}

/// Sure's `accounts/show/_header`: the logo with its reconciliation dot, the title, the tax
/// treatment badge, the subtitle, and the menu.
fn header(parts: &HeaderParts<'_>) -> Html {
    let account = parts.account;
    let color =
        AccountableType::parse(&account.accountable_type).map_or("#737373", accounts::color_of);
    let avatar = color_avatar(Some(&account.name), color).0;
    let title_class = if parts.syncing {
        "font-medium text-xl truncate animate-pulse"
    } else {
        "font-medium text-xl truncate"
    };
    let subtitle = parts
        .subtitle
        .map(|text| format!("<p class=\"text-sm text-secondary\">{}</p>", escape(text)))
        .unwrap_or_default();
    let draft = parts
        .draft_link
        .as_ref()
        .map(|link| link.0.as_str())
        .unwrap_or_default();
    let badge = parts
        .tax_treatment
        .map(tax_treatment_badge)
        .unwrap_or_default();
    Html(format!(
        "<header class=\"space-y-4\">\
         <div class=\"flex items-center gap-4\">\
         <div class=\"flex items-center gap-3 overflow-hidden\">\
         <div class=\"relative shrink-0\">{avatar}{dot}</div>\
         <div class=\"flex items-center gap-2\">\
         <div class=\"truncate\">\
         <div class=\"flex items-center gap-3\">\
         <h2 class=\"{title_class}\">{title}</h2>\
         {badge}\
         {draft}\
         </div>\
         {subtitle}\
         </div>\
         </div>\
         </div>\
         <div class=\"flex items-center gap-1 ml-auto\">{menu}</div>\
         </div>\
         </header>",
        dot = reconciliation_dot(parts.reconciliation),
        title = escape(&account.name),
        badge = badge,
        menu = menu_html(account, parts.bulk_reconcile, parts.can_delete),
    ))
}

/// Sure's `accounts/_tax_treatment_badge`: the treatment as an unmarked pill, toned by what it
/// shelters, and explained by a tooltip.
fn tax_treatment_badge(treatment: TaxTreatment) -> String {
    let tone = match treatment {
        TaxTreatment::TaxExempt => "green",
        TaxTreatment::TaxDeferred => "indigo",
        TaxTreatment::TaxAdvantaged => "violet",
        TaxTreatment::Taxable => "neutral",
    };
    Pill::new()
        .label(&treatment.label())
        .tone(tone)
        .marker(false)
        .show_dot(false)
        .title(&treatment.description())
        .render()
        .0
}

/// The "Complete setup" link a draft account shows (Sure's `_header`), opening its edit form.
fn draft_link(account: &AccountDetail) -> Option<Html> {
    if account.status != "draft" {
        return None;
    }
    let edit = edit_path(&account.accountable_type, account.id)?;
    Some(
        Link::new()
            .text(&t("accounts.show.header.complete_setup"))
            .href(&edit)
            .variant("outline")
            .size("sm")
            .frame("modal")
            .render(),
    )
}

/// The reconciliation dot on the logo: status only, explained by a tooltip.
fn reconciliation_dot(status: Option<Status>) -> String {
    let (text_key, trigger) = match status {
        Some(Status::Matched) => (
            "accounts.reconciliation_indicator.matched",
            format!(
                "<span class=\"flex h-3 w-3 items-center justify-center rounded-full border border-container bg-success\" data-row-click-ignore=\"true\">{}</span>",
                Icon::new("check").class("w-2 h-2 text-inverse").render().0
            ),
        ),
        Some(Status::NeedsAttention) => (
            "accounts.reconciliation_indicator.needs_attention",
            "<span class=\"h-2.5 w-2.5 rounded-full border border-container bg-warning\" data-row-click-ignore=\"true\"></span>".to_string(),
        ),
        None => return String::new(),
    };
    Tooltip::new()
        .text(&t(text_key))
        .as_element("span")
        .html_class("absolute -bottom-0.5 -right-0.5")
        .trigger_content(Html::raw(trigger))
        .render()
        .0
}

/// The limited FX history warning (Sure's `limited_fx_history_warning`), in an alert.
fn fx_warning(start: NaiveDate) -> Html {
    let date = kernel::i18n::l_date(start, "long");
    let message = t_with(
        "accounts.show.limited_fx_history_warning",
        &[("date", &date as &dyn std::fmt::Display)],
    );
    Html(format!(
        "<div class=\"px-3\">{}</div>",
        Alert::new().message(&message).variant("warning").render().0
    ))
}

/// The date from which the account's currency has an exchange rate history, when the account's
/// oldest entry is older than that: the entries before it convert approximately (Sure's
/// `fx_coverage_start_date`). None when the currencies match or nothing is older.
async fn fx_coverage_start(
    state: &AppState,
    account: &AccountDetail,
    family_currency: Option<&str>,
) -> sqlx::Result<Option<NaiveDate>> {
    let Some(family_currency) = family_currency.filter(|code| *code != account.currency) else {
        return Ok(None);
    };
    let first: Option<Option<NaiveDate>> = sqlx::query_scalar(
        "SELECT first_provider_rate_on FROM exchange_rate_pairs \
          WHERE from_currency = $1 AND to_currency = $2",
    )
    .bind(&account.currency)
    .bind(family_currency)
    .fetch_optional(&state.db)
    .await?;
    let Some(Some(first)) = first else {
        return Ok(None);
    };
    let oldest: Option<NaiveDate> =
        sqlx::query_scalar("SELECT MIN(date) FROM entries WHERE account_id = $1")
            .bind(account.id)
            .fetch_one(&state.db)
            .await?;
    Ok(oldest.filter(|oldest| *oldest < first).map(|_| first))
}

/// The property's address, for the header's subtitle. Only properties have one.
async fn property_address(
    state: &AppState,
    account: &AccountDetail,
) -> sqlx::Result<Option<String>> {
    if account.accountable_type != "Property" {
        return Ok(None);
    }
    type AddressRow = (
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
    );
    let row: Option<AddressRow> = sqlx::query_as(
        "SELECT line1, line2, locality, region, country, postal_code FROM addresses \
          WHERE addressable_type = 'Property' \
            AND addressable_id = (SELECT accountable_id FROM accounts WHERE id = $1) LIMIT 1",
    )
    .bind(account.id)
    .fetch_optional(&state.db)
    .await?;
    let Some((line1, line2, locality, region, country, postal_code)) = row else {
        return Ok(None);
    };
    let text = format_address(&AddressParts {
        line1: line1.as_deref().unwrap_or_default(),
        line2: line2.as_deref().unwrap_or_default(),
        locality: locality.as_deref().unwrap_or_default(),
        region: region.as_deref().unwrap_or_default(),
        country: country.as_deref().unwrap_or_default(),
        postal_code: postal_code.as_deref().unwrap_or_default(),
    });
    Ok((!text.is_empty()).then_some(text))
}

/// The account's menu (Sure's `accounts/show/_menu`).
fn menu_html(account: &AccountDetail, bulk_reconcile: bool, can_delete: bool) -> String {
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
    if bulk_reconcile {
        menu = menu.item(MenuItem::new("divider"));
        for status in ["cleared", "reconciled", "unreconciled"] {
            let status_label = t(&format!("transactions.reconcile.statuses.{status}"));
            menu = menu.item(
                MenuItem::new("button")
                    .text(&t(&format!("accounts.show.menu.reconcile_all.{status}")))
                    .icon("check")
                    .href(&format!("{base}/reconcile_all?reconciled_status={status}"))
                    .method("patch")
                    .frame("_top")
                    .confirm(&t_with(
                        "accounts.show.menu.reconcile_all.confirm_title",
                        &[("status", &status_label)],
                    )),
            );
        }
    }
    if can_delete {
        let confirm = CustomConfirm::for_resource_deletion("account", true).to_data_attribute();
        menu = menu.item(
            MenuItem::new("button")
                .text(&t("accounts.show.menu.delete_account"))
                .icon("trash-2")
                .href(&base)
                .method("delete")
                .frame("_top")
                .confirm(&confirm.to_string()),
        );
    }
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

/// Sure's `AccountsController#chart_card_requested?`: a plain visit, or a frame request for one of
/// the two frames the chart card sits inside (the account's container and the card's own
/// `chart_details`). A feature's chart body is not built for any other frame, whose response is
/// discarded.
fn chart_card_requested(account: Uuid) -> bool {
    match ui::context::turbo_frame_request_id() {
        None => true,
        Some(frame) => {
            frame == format!("container_account_{account}")
                || frame == format!("chart_details_account_{account}")
        }
    }
}
