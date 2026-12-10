//! The account activity's search (Sure's `AccountsController#activity_filters` and `#clear_filter`,
//! and `accounts/show/_activity` with `UI::Account::ActivityFeed`): the Filter menu the popover
//! loads, the badges of the active filters, and the query strings the page links with. The routes
//! live in this crate because the activity tab does; feat-accounts reaches them through the tab hook.

use axum::extract::{Form, Path, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{Html as HtmlResponse, IntoResponse, Response};
use kernel::AppState;
use kernel::auth::CurrentUser;
use rust_decimal::Decimal;
use ui::ds::controls::Tabs;
use ui::html::{Attrs, Html, button_to, escape, to_query};
use ui::i18n::{t, t_with};
use ui::icons::icon;
use uuid::Uuid;

use crate::index::{Filters, RECONCILE_STATUSES, TypeFilter};

/// The filter values Sure's Category and Merchant use for their "none" buckets.
pub(crate) const UNCATEGORIZED_VALUE: &str = "__uncategorized__";
pub(crate) const NO_MERCHANT_VALUE: &str = "__no_merchant__";

/// Filters whose query values are a list (`q[name][]`), and which a clear removes one value of.
const LIST_KEYS: [&str; 5] = [
    "categories",
    "merchants",
    "types",
    "tags",
    "reconcile_status",
];

/// The account fields the activity reads: its type, currency, current balance, and whether a bank
/// link (or a provider row) makes it synced.
pub struct AccountRow {
    pub accountable_type: String,
    pub currency: String,
    pub balance: Option<Decimal>,
    pub linked: bool,
}

/// The account of `family_id` with `account_id`, or None when it is another family's.
pub async fn account_row(
    state: &AppState,
    family_id: Uuid,
    account_id: Uuid,
) -> sqlx::Result<Option<AccountRow>> {
    let row: Option<(String, String, Option<Decimal>, bool)> = sqlx::query_as(
        "SELECT a.accountable_type, a.currency, a.balance, \
           (a.plaid_account_id IS NOT NULL OR a.simplefin_account_id IS NOT NULL \
            OR EXISTS (SELECT 1 FROM account_providers ap WHERE ap.account_id = a.id)) \
         FROM accounts a WHERE a.id = $1 AND a.family_id = $2",
    )
    .bind(account_id)
    .bind(family_id)
    .fetch_optional(&state.db)
    .await?;
    Ok(
        row.map(|(accountable_type, currency, balance, linked)| AccountRow {
            accountable_type,
            currency,
            balance,
            linked,
        }),
    )
}

/// The last value of a query key, as the page reads it.
pub fn value<'a>(pairs: &'a [(String, String)], key: &str) -> Option<&'a str> {
    pairs
        .iter()
        .rev()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value.as_str())
}

/// The activity's filters from the query: the account search applies no account filter and does
/// not switch off disabled accounts, and a synced account has no reconciliation filter.
pub fn activity_filters(pairs: &[(String, String)], linked: bool) -> Filters {
    let mut filters = Filters::from_pairs(pairs);
    filters.accounts.clear();
    filters.active_accounts_only = false;
    if linked {
        filters.reconcile_statuses.clear();
    }
    filters
}

/// The account's clear-filter link for one badge: the request's query with the badge's filter to
/// clear (Sure's `clear_filter_account_path(param_key:, param_value:, **request.query_parameters)`).
fn clear_href(account_id: Uuid, request: &[(String, String)], key: &str, value: &str) -> String {
    let mut pairs = request.to_vec();
    pairs.push(("param_key".into(), key.into()));
    pairs.push(("param_value".into(), value.into()));
    format!("/accounts/{account_id}/clear_filter?{}", to_query(&pairs))
}

/// One removable badge of the active filters (Sure's `transactions/searches/filters/_badge`).
pub struct Badge {
    pub label: String,
    pub clear_href: String,
}

/// The badges of the query's active filters, in Sure's order of the search params: the search
/// text, the dates, the amount, the categories, merchants, types, reconciliation and balance
/// updates. `request` is the whole query, which each clear link carries along.
pub fn badges(account_id: Uuid, request: &[(String, String)], linked: bool) -> Vec<Badge> {
    let mut badges = Vec::new();
    let mut badge = |key: &str, value: &str, label: String| {
        badges.push(Badge {
            label,
            clear_href: clear_href(account_id, request, key, value),
        });
    };
    let search = value(request, "q[search]").unwrap_or_default();
    if !search.is_empty() {
        badge("search", search, format!("\"{}\"", truncate(search, 20)));
    }
    let start = value(request, "q[start_date]").unwrap_or_default();
    if !start.is_empty() {
        badge(
            "start_date",
            start,
            t_with(
                "transactions.searches.filters.badge.on_or_after",
                &[("date", &start as &dyn std::fmt::Display)],
            ),
        );
    }
    let end = value(request, "q[end_date]").unwrap_or_default();
    if !end.is_empty() {
        badge(
            "end_date",
            end,
            t_with(
                "transactions.searches.filters.badge.on_or_before",
                &[("date", &end as &dyn std::fmt::Display)],
            ),
        );
    }
    let amount = value(request, "q[amount]").unwrap_or_default();
    if !amount.is_empty() {
        let operator = value(request, "q[amount_operator]").unwrap_or_default();
        let label = format!("{} {amount}", operator_label(operator));
        badge("amount", amount, label);
    }
    for name in request_values(request, "q[categories][]") {
        let label = if name == UNCATEGORIZED_VALUE {
            t("models.category.uncategorized")
        } else {
            name.to_string()
        };
        badge("categories", name, label);
    }
    for name in request_values(request, "q[merchants][]") {
        let label = if name == NO_MERCHANT_VALUE {
            t("models.merchant.no_merchant")
        } else {
            name.to_string()
        };
        badge("merchants", name, label);
    }
    for kind in request_values(request, "q[types][]") {
        let label = match TypeFilter::parse(kind) {
            Some(TypeFilter::Expense) => t("transactions.searches.filters.type_filter.expense"),
            Some(TypeFilter::Income) => t("transactions.searches.filters.type_filter.income"),
            Some(TypeFilter::Transfer) => t("transactions.searches.filters.type_filter.transfer"),
            None => kind.to_string(),
        };
        badge("types", kind, label);
    }
    if !linked {
        for status in request_values(request, "q[reconcile_status][]") {
            badge(
                "reconcile_status",
                status,
                t(&format!("transactions.reconcile.statuses.{status}")),
            );
        }
    }
    if value(request, "q[balance_updates]") == Some("show") {
        badge(
            "balance_updates",
            "show",
            t("transactions.searches.filters.badge.balance_updates"),
        );
    }
    badges
}

/// The `q[...]` values for one key, in request order.
fn request_values<'a>(pairs: &'a [(String, String)], key: &str) -> Vec<&'a str> {
    pairs
        .iter()
        .filter(|(name, value)| name == key && !value.is_empty())
        .map(|(_, value)| value.as_str())
        .collect()
}

fn operator_label(operator: &str) -> String {
    match operator {
        "equal" => t("transactions.searches.search.equal_to"),
        "greater" => t("transactions.searches.search.greater_than"),
        "less" => t("transactions.searches.search.less_than"),
        other => other.to_string(),
    }
}

/// Sure's `String#truncate(length)`: the text cut to `length` characters, with an ellipsis.
fn truncate(text: &str, length: usize) -> String {
    if text.chars().count() <= length {
        return text.to_string();
    }
    let kept: String = text.chars().take(length.saturating_sub(3)).collect();
    format!("{kept}...")
}

/// The badge's markup, as Sure's partial: the label, then a form that clears it.
pub fn badge_html(badge: &Badge) -> Html {
    let delete = button_to(
        &badge.clear_href,
        "delete",
        &Attrs::new().set("class", "flex items-center cursor-pointer"),
        &icon("x"),
    );
    Html(format!(
        "<li class=\"flex items-center gap-1 text-sm border border-secondary rounded-3xl p-1.5\">\
         <div class=\"flex items-center gap-2 px-1\"><p>{}</p></div>{}</li>",
        escape(&badge.label),
        delete.0
    ))
}

/// The family's category names, for the Category panel, with the uncategorized bucket first.
async fn category_names(state: &AppState, family_id: Uuid) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar("SELECT name FROM categories WHERE family_id = $1 ORDER BY name")
        .bind(family_id)
        .fetch_all(&state.db)
        .await
}

async fn merchant_names(state: &AppState, family_id: Uuid) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar("SELECT name FROM merchants WHERE family_id = $1 ORDER BY name")
        .bind(family_id)
        .fetch_all(&state.db)
        .await
}

/// Whether the account has balance updates to offer as a filter: a linked, cash-based account with
/// a reconciliation valuation (Sure's `offers_balance_updates_filter?`).
pub async fn offers_balance_updates(
    state: &AppState,
    account_id: Uuid,
    non_cash: bool,
    linked: bool,
) -> sqlx::Result<bool> {
    if !linked || non_cash {
        return Ok(false);
    }
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM entries e JOIN valuations v ON v.id = e.entryable_id \
           WHERE e.account_id = $1 AND e.entryable_type = 'Valuation' AND v.kind = 'reconciliation')",
    )
    .bind(account_id)
    .fetch_one(&state.db)
    .await
}

/// One checkbox of a filter panel.
fn checkbox(name: &str, value: &str, label: &str, checked: bool) -> String {
    format!(
        "<label class=\"flex items-center gap-2 p-2 text-sm text-primary\"><input type=\"checkbox\" name=\"{}\" value=\"{}\"{} class=\"checkbox checkbox--light\"> <span>{}</span></label>",
        escape(name),
        escape(value),
        if checked { " checked" } else { "" },
        escape(label)
    )
}

/// The Filter menu the popover loads (Sure's `accounts/activity_filters` and
/// `transactions/searches/_menu`): one tab per filter, the account's own filters only.
pub async fn menu(
    state: &AppState,
    family_id: Uuid,
    account_id: Uuid,
    account: &AccountRow,
    request: &[(String, String)],
    show_balance_updates: bool,
    always_shown: bool,
) -> sqlx::Result<Html> {
    let non_cash = crate::activity::NON_CASH_TYPES.contains(&account.accountable_type.as_str());
    let balance_updates =
        offers_balance_updates(state, account_id, non_cash, account.linked).await?;

    // Sure's filters, minus the account, AI and attachment filters the activity leaves out, and
    // the status filter, which the Rust entries do not carry yet.
    let mut filters: Vec<(&str, &str, &str)> = vec![
        (
            "date_filter",
            "transactions.search.filters.date",
            "calendar",
        ),
        ("type_filter", "transactions.search.filters.type", "tag"),
    ];
    if !account.linked {
        filters.push((
            "reconcile_status_filter",
            "transactions.search.filters.reconcile_status",
            "check-circle",
        ));
    }
    filters.extend([
        (
            "amount_filter",
            "transactions.search.filters.amount",
            "hash",
        ),
        (
            "category_filter",
            "transactions.search.filters.category",
            "shapes",
        ),
        ("tag_filter", "transactions.search.filters.tag", "tags"),
        (
            "merchant_filter",
            "transactions.search.filters.merchant",
            "store",
        ),
    ]);
    if balance_updates {
        filters.push((
            "balance_updates_filter",
            "transactions.search.filters.balance_updates",
            "scale",
        ));
    }

    let mut tabs = Tabs::new(filters[0].0);
    for (key, label_key, _icon) in &filters {
        let label = t(label_key);
        tabs = tabs
            .button_with_classes(
                key,
                &label,
                "w-full px-3 py-2 flex gap-2 items-center rounded-md",
            )
            .panel(
                key,
                Html::raw(
                    panel(
                        state,
                        family_id,
                        key,
                        request,
                        show_balance_updates,
                        always_shown,
                    )
                    .await?,
                ),
            );
    }

    let has_filters = request.iter().any(|(key, _)| key.starts_with("q["));
    let clear = if has_filters {
        format!(
            "<a href=\"/accounts/{account_id}?tab=activity\" class=\"text-sm text-secondary hover:underline\">{}</a>",
            escape(&t("transactions.searches.menu.clear_filters"))
        )
    } else {
        String::new()
    };
    let footer = format!(
        "<div class=\"flex justify-between items-center gap-2 bg-container p-3 shrink-0\"><div>{clear}</div>\
         <div><button type=\"button\" class=\"btn btn--ghost\" data-action=\"DS--popover#close\">{cancel}</button>\
         <button type=\"submit\" class=\"btn btn--primary\">{apply}</button></div></div>",
        cancel = escape(&t("transactions.searches.menu.cancel")),
        apply = escape(&t("transactions.searches.menu.apply")),
    );
    Ok(Html(format!(
        "<turbo-frame id=\"account-activity-filter-menu\"><div id=\"transaction-filters-menu\" class=\"flex flex-col md:flex-row h-[50vh] lg:max-h-auto z-10 md:h-80 w-full md:w-[540px] top-12 right-0 overflow-hidden\">{}{footer}</div></turbo-frame>",
        tabs.render().0
    )))
}

/// One filter's panel: the controls that set its `q[...]` values.
#[allow(clippy::too_many_arguments)]
async fn panel(
    state: &AppState,
    family_id: Uuid,
    key: &str,
    request: &[(String, String)],
    show_balance_updates: bool,
    always_shown: bool,
) -> sqlx::Result<String> {
    let body = match key {
        "date_filter" => {
            let start = value(request, "q[start_date]").unwrap_or_default();
            let end = value(request, "q[end_date]").unwrap_or_default();
            format!(
                "<div class=\"p-2 space-y-3\"><label class=\"flex flex-col gap-1 text-sm text-secondary\">{}<input type=\"date\" name=\"q[start_date]\" value=\"{}\" class=\"input\"></label>\
                 <label class=\"flex flex-col gap-1 text-sm text-secondary\">{}<input type=\"date\" name=\"q[end_date]\" value=\"{}\" class=\"input\"></label></div>",
                escape(&t("transactions.searches.filters.date_filter.start_date")),
                escape(start),
                escape(&t("transactions.searches.filters.date_filter.end_date")),
                escape(end),
            )
        }
        "type_filter" => ["expense", "income", "transfer"]
            .iter()
            .map(|kind| {
                let label = t(&format!("transactions.searches.filters.type_filter.{kind}"));
                checkbox(
                    "q[types][]",
                    kind,
                    &label,
                    is_selected(request, "q[types][]", kind),
                )
            })
            .collect(),
        "reconcile_status_filter" => RECONCILE_STATUSES
            .iter()
            .map(|status| {
                let label = t(&format!("transactions.reconcile.statuses.{status}"));
                checkbox(
                    "q[reconcile_status][]",
                    status,
                    &label,
                    is_selected(request, "q[reconcile_status][]", status),
                )
            })
            .collect(),
        "amount_filter" => {
            let current = value(request, "q[amount_operator]").unwrap_or("equal");
            let options: String = [
                (
                    "equal",
                    t("transactions.searches.filters.amount_filter.equal_to"),
                ),
                (
                    "greater",
                    t("transactions.searches.filters.amount_filter.greater_than"),
                ),
                (
                    "less",
                    t("transactions.searches.filters.amount_filter.less_than"),
                ),
            ]
            .iter()
            .map(|(operator, label)| {
                format!(
                    "<option value=\"{operator}\"{}>{}</option>",
                    if *operator == current {
                        " selected"
                    } else {
                        ""
                    },
                    escape(label)
                )
            })
            .collect();
            let amount = value(request, "q[amount]").unwrap_or_default();
            format!(
                "<div class=\"p-2 flex gap-2\"><select name=\"q[amount_operator]\" class=\"select\">{options}</select>\
                 <input type=\"number\" step=\"0.01\" name=\"q[amount]\" value=\"{}\" class=\"input\" placeholder=\"{}\"></div>",
                escape(amount),
                escape(&t(
                    "transactions.searches.filters.amount_filter.placeholder"
                )),
            )
        }
        "category_filter" => {
            let mut html = checkbox(
                "q[categories][]",
                UNCATEGORIZED_VALUE,
                &t("models.category.uncategorized"),
                is_selected(request, "q[categories][]", UNCATEGORIZED_VALUE),
            );
            for name in category_names(state, family_id).await? {
                html.push_str(&checkbox(
                    "q[categories][]",
                    &name,
                    &name,
                    is_selected(request, "q[categories][]", &name),
                ));
            }
            html
        }
        "merchant_filter" => {
            let mut html = checkbox(
                "q[merchants][]",
                NO_MERCHANT_VALUE,
                &t("models.merchant.no_merchant"),
                is_selected(request, "q[merchants][]", NO_MERCHANT_VALUE),
            );
            for name in merchant_names(state, family_id).await? {
                html.push_str(&checkbox(
                    "q[merchants][]",
                    &name,
                    &name,
                    is_selected(request, "q[merchants][]", &name),
                ));
            }
            html
        }
        "balance_updates_filter" => {
            let checked = always_shown
                || show_balance_updates
                || value(request, "q[balance_updates]") == Some("show");
            let disabled = if always_shown { " disabled" } else { "" };
            let hint = if always_shown {
                t("transactions.searches.filters.balance_updates_filter.always_shown")
            } else {
                t("transactions.searches.filters.balance_updates_filter.hint")
            };
            format!(
                "<div class=\"p-2 space-y-3\"><label class=\"flex items-center gap-3 text-sm text-primary\"><input type=\"checkbox\" name=\"q[balance_updates]\" value=\"show\"{}{disabled} class=\"checkbox checkbox--light\"> <span>{}</span></label>\
                 <p class=\"text-secondary text-sm\">{}</p></div>",
                if checked { " checked" } else { "" },
                escape(&t(
                    "transactions.searches.filters.balance_updates_filter.show"
                )),
                escape(&hint),
            )
        }
        _ => String::new(),
    };
    Ok(body)
}

/// Sure's `AccountsController#activity_filters`: the Filter menu's frame, loaded into the popover.
pub async fn activity_filters_frame(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<Uuid>,
    Query(query): Query<Vec<(String, String)>>,
) -> Result<Response, kernel::AppError> {
    let Some(account) = account_row(&state, current.family.id, id).await? else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let (always_shown, show) =
        crate::activity::preference(&state, Some(current.user.id), &query).await?;
    let html = menu(
        &state,
        current.family.id,
        id,
        &account,
        &query,
        show,
        always_shown,
    )
    .await?;
    Ok(HtmlResponse(html.0).into_response())
}

/// Sure's `AccountsController#clear_filter`: removes the badge's filter from the search and keeps
/// the rest, the page size and the chart's range and view.
pub async fn clear_filter(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<Uuid>,
    Form(body): Form<Vec<(String, String)>>,
) -> Result<Response, kernel::AppError> {
    if account_row(&state, current.family.id, id).await?.is_none() {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    let pairs: Vec<(String, String)> = body
        .into_iter()
        .filter(|(name, _)| name != "authenticity_token" && name != "_method")
        .collect();
    let key = value(&pairs, "param_key").unwrap_or_default().to_string();
    let filter_value = value(&pairs, "param_value").unwrap_or_default().to_string();

    let mut search: Vec<(String, String)> = pairs
        .iter()
        .filter(|(name, _)| name.starts_with("q["))
        .cloned()
        .collect();
    without_cleared_filter(&mut search, &key, &filter_value);

    let mut target = search;
    target.push(("tab".into(), "activity".into()));
    for name in ["page", "per_page", "start_date", "end_date", "chart_view"] {
        if let Some(found) = value(&pairs, name).filter(|found| !found.is_empty()) {
            target.push((name.into(), found.to_string()));
        }
    }
    let location = format!("/accounts/{id}?{}", to_query(&target));
    let location = location.trim_end_matches('?').to_string();
    Ok((StatusCode::FOUND, [(header::LOCATION, location)]).into_response())
}

/// Sure's `FilterClearable#without_cleared_filter`: a list filter loses the one value, a scalar
/// filter its key. An amount also takes its operator, which means nothing without it.
fn without_cleared_filter(search: &mut Vec<(String, String)>, key: &str, filter_value: &str) {
    if key == "amount" {
        search.retain(|(name, _)| name != "q[amount]" && name != "q[amount_operator]");
    } else if LIST_KEYS.contains(&key) {
        let list = format!("q[{key}][]");
        search.retain(|(name, value)| !(name == &list && value == filter_value));
    } else {
        let scalar = format!("q[{key}]");
        search.retain(|(name, _)| name != &scalar);
    }
    if !search.iter().any(|(name, _)| name == "q[amount]") {
        search.retain(|(name, _)| name != "q[amount_operator]");
    }
}

/// Whether the query already carries `value` for the list filter `key`.
fn is_selected(request: &[(String, String)], key: &str, value: &str) -> bool {
    request_values(request, key).contains(&value)
}
