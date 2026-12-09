//! `MerchantsController`: a merchant's page with its summary and transactions, and the removal of one
//! filter from its search (`clear_filter`).
//!
//! The transactions are read with SQL, because the transactions list partial belongs to WS-11. The
//! search form and its filters are WS-11's too, so the `q` parameters are only carried through.

use axum::extract::{Path, RawQuery, State};
use axum::http::header;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use chrono::NaiveDate;
use kernel::AppState;
use kernel::auth::CurrentUser;
use kernel::models::Merchant;
use kernel::money::{Money, round};
use rust_decimal::Decimal;
use ui::ds::{
    link::Link,
    simple::{Card, DetailRow, FilledIcon},
};
use ui::helpers::format_date;
use ui::html::{Html, escape, to_query};
use ui::i18n::t;
use ui::layouts::Page;
use uuid::Uuid;

use crate::tags::http::{self, Shell};

/// The search parameters a merchant page carries (`params.fetch(:q).permit(...)`).
const PERMITTED_Q: [&str; 10] = [
    "search",
    "start_date",
    "end_date",
    "amount",
    "amount_operator",
    "accounts",
    "categories",
    "tags",
    "types",
    "status",
];

/// The rows the summary and the list are built from.
#[derive(sqlx::FromRow)]
struct Totals {
    count: i64,
    expense_total: Decimal,
    expense_count: i64,
    first_date: Option<NaiveDate>,
    last_date: Option<NaiveDate>,
}

#[derive(sqlx::FromRow)]
struct Entry {
    date: Option<NaiveDate>,
    name: String,
    amount: Decimal,
    currency: Option<String>,
    account_name: Option<String>,
}

/// `MerchantsController#show`.
pub async fn show(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    RawQuery(raw): RawQuery,
) -> Result<Response, kernel::AppError> {
    let family = current.family.id;
    let Some(merchant) = Merchant::find_family_merchant(&state.db, family, id).await? else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let currency = current
        .family
        .currency
        .clone()
        .unwrap_or_else(|| "USD".to_string());
    let totals: Totals = sqlx::query_as(
        "SELECT COUNT(*) AS count, \
         COALESCE(SUM(e.amount) FILTER (WHERE e.amount > 0), 0) AS expense_total, \
         COUNT(*) FILTER (WHERE e.amount > 0) AS expense_count, \
         MIN(e.date) AS first_date, MAX(e.date) AS last_date \
         FROM transactions t \
         JOIN entries e ON e.entryable_type = 'Transaction' AND e.entryable_id = t.id \
         JOIN accounts a ON a.id = e.account_id \
         WHERE t.merchant_id = $1 AND a.family_id = $2",
    )
    .bind(id)
    .bind(family)
    .fetch_one(&state.db)
    .await?;
    let entries: Vec<Entry> = sqlx::query_as(
        "SELECT e.date, e.name, e.amount, e.currency, a.name AS account_name \
         FROM transactions t \
         JOIN entries e ON e.entryable_type = 'Transaction' AND e.entryable_id = t.id \
         JOIN accounts a ON a.id = e.account_id \
         WHERE t.merchant_id = $1 AND a.family_id = $2 \
         ORDER BY e.date DESC, e.created_at DESC LIMIT 50",
    )
    .bind(id)
    .bind(family)
    .fetch_all(&state.db)
    .await?;

    let path = match raw.as_deref().filter(|query| !query.is_empty()) {
        Some(query) => format!("/merchants/{id}?{query}"),
        None => format!("/merchants/{id}"),
    };
    let body = body(
        &merchant,
        &totals,
        &entries,
        &currency,
        &path,
        current.family.date_format.as_deref(),
    );
    let name = merchant.name.clone();
    let home = t("breadcrumbs.home");
    let merchants = t("breadcrumbs.merchants");
    let page = Page::new(body).title(&name).breadcrumbs(&[
        (home.as_str(), Some("/")),
        (merchants.as_str(), Some("/family_merchants")),
        (name.as_str(), None),
    ]);
    Ok(http::page(
        &state,
        &current,
        &headers,
        &format!("/merchants/{id}"),
        Shell::Application,
        page,
        StatusCode::OK,
    )
    .await)
}

/// `MerchantsController#clear_filter`: drops one value (or the one key) of the search from the
/// query, and goes back to the merchant's page with the rest.
pub async fn clear_filter(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<Uuid>,
    RawQuery(raw): RawQuery,
) -> Result<Response, kernel::AppError> {
    if Merchant::find_family_merchant(&state.db, current.family.id, id)
        .await?
        .is_none()
    {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    let pairs = parse_query(raw.as_deref().unwrap_or_default());
    let find = |key: &str| {
        pairs
            .iter()
            .rev()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.clone())
    };
    let param_key = find("param_key");
    let param_value = find("param_value");

    let mut q = permitted_q(&pairs);
    if let Some(key) = param_key.as_deref() {
        q.clear_value(key, param_value.as_deref());
    }
    if q.get("amount").is_none() {
        q.remove("amount_operator");
    }

    let mut query: Vec<(String, String)> = q.into_pairs();
    for key in ["page", "per_page"] {
        if let Some(value) = find(key) {
            query.push((key.to_string(), value));
        }
    }
    let location = if query.is_empty() {
        format!("/merchants/{id}")
    } else {
        format!("/merchants/{id}?{}", to_query(&query))
    };
    Ok((StatusCode::FOUND, [(header::LOCATION, location)]).into_response())
}

/// The search as its parameters: a scalar per key, or a list per array key.
#[derive(Default)]
struct SearchParams(Vec<(String, Values)>);

#[derive(Clone)]
enum Values {
    Scalar(String),
    List(Vec<String>),
}

impl SearchParams {
    fn get(&self, key: &str) -> Option<&Values> {
        self.0.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    fn remove(&mut self, key: &str) {
        self.0.retain(|(k, _)| k != key);
    }

    /// Removes one value of a list (`categories`), or the whole key when it is a scalar or the
    /// list empties.
    fn clear_value(&mut self, key: &str, value: Option<&str>) {
        match (self.get(key).cloned(), value) {
            (Some(Values::List(mut values)), Some(value)) => {
                values.retain(|v| v != value);
                if values.is_empty() {
                    self.remove(key);
                } else if let Some(entry) = self.0.iter_mut().find(|(k, _)| k == key) {
                    entry.1 = Values::List(values);
                }
            }
            _ => self.remove(key),
        }
    }

    /// The query pairs of the search, as `q[key]` and `q[key][]` (blank values are dropped).
    fn into_pairs(self) -> Vec<(String, String)> {
        let mut pairs = Vec::new();
        for (key, values) in self.0 {
            match values {
                Values::Scalar(value) if !value.is_empty() => {
                    pairs.push((format!("q[{key}]"), value));
                }
                Values::List(values) => {
                    for value in values.into_iter().filter(|v| !v.is_empty()) {
                        pairs.push((format!("q[{key}][]"), value));
                    }
                }
                Values::Scalar(_) => {}
            }
        }
        pairs
    }
}

/// `params.fetch(:q, {}).permit(...).to_h.compact_blank` from the query pairs.
fn permitted_q(pairs: &[(String, String)]) -> SearchParams {
    let mut params = SearchParams::default();
    for (key, value) in pairs {
        let Some(rest) = key.strip_prefix("q[") else {
            continue;
        };
        let (name, is_list) = match rest.strip_suffix("][]") {
            Some(name) => (name, true),
            None => match rest.strip_suffix(']') {
                Some(name) => (name, false),
                None => continue,
            },
        };
        if !PERMITTED_Q.contains(&name) {
            continue;
        }
        let existing = params.0.iter_mut().find(|(k, _)| k == name);
        match (existing, is_list) {
            (Some((_, Values::List(values))), true) => values.push(value.clone()),
            (Some((_, slot)), false) => *slot = Values::Scalar(value.clone()),
            (None, true) => params
                .0
                .push((name.to_string(), Values::List(vec![value.clone()]))),
            (None, false) => params
                .0
                .push((name.to_string(), Values::Scalar(value.clone()))),
            (Some(_), true) => {}
        }
    }
    params
}

/// Splits a raw query into decoded pairs.
fn parse_query(raw: &str) -> Vec<(String, String)> {
    raw.split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            (percent_decode(key), percent_decode(value))
        })
        .collect()
}

fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => {
                out.push(b' ');
                index += 1;
            }
            b'%' if index + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[index + 1..=index + 2]).unwrap_or("");
                match u8::from_str_radix(hex, 16) {
                    Ok(byte) => {
                        out.push(byte);
                        index += 3;
                    }
                    Err(_) => {
                        out.push(b'%');
                        index += 1;
                    }
                }
            }
            byte => {
                out.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `merchants/show.html.erb`: the header, the summary and the transactions.
fn body(
    merchant: &Merchant,
    totals: &Totals,
    entries: &[Entry],
    currency: &str,
    path: &str,
    date_format: Option<&str>,
) -> Html {
    let color = merchant.color.clone().unwrap_or_default();
    let icon = FilledIcon::new()
        .variant("text")
        .text(&merchant.name)
        .hex_color(&color)
        .size("lg")
        .rounded()
        .render();
    let return_to = to_query(&[("return_to".to_string(), path.to_string())]);
    let edit = Link::new()
        .text(&t("merchants.show.edit"))
        .icon("pencil")
        .variant("outline")
        .href(&format!(
            "/family_merchants/{}/edit?{return_to}",
            merchant.id
        ))
        .frame("modal")
        .render();
    let header = Html(format!(
        "<header class=\"flex items-center justify-between gap-4 text-primary\"><div class=\"flex items-center gap-3 min-w-0\">{}<h1 class=\"text-xl font-medium truncate\">{}</h1></div>{}</header>",
        icon.0,
        escape(&merchant.name),
        edit.0,
    ));

    let money = |amount: Decimal| {
        Money::try_new(amount, currency)
            .map(|money| money.format())
            .unwrap_or_default()
    };
    let mut rows = vec![
        DetailRow::new(&t("merchants.show.total_transactions"))
            .value(&totals.count.to_string())
            .align("center")
            .value_class("privacy-sensitive")
            .render(),
        DetailRow::new(&t("merchants.show.total_spending"))
            .value(&money(totals.expense_total))
            .align("center")
            .value_class("privacy-sensitive")
            .render(),
    ];
    if totals.expense_count > 0 {
        let average = round(
            totals.expense_total / Decimal::from(totals.expense_count),
            2,
        );
        rows.push(
            DetailRow::new(&t("merchants.show.average_transaction"))
                .value(&money(average))
                .align("center")
                .value_class("privacy-sensitive")
                .render(),
        );
    }
    if let (Some(first), Some(last)) = (totals.first_date, totals.last_date) {
        rows.push(
            DetailRow::new(&t("merchants.show.first_transaction"))
                .value(&format_date(first, "long", date_format))
                .align("center")
                .render(),
        );
        rows.push(
            DetailRow::new(&t("merchants.show.last_transaction"))
                .value(&format_date(last, "long", date_format))
                .align("center")
                .render(),
        );
    }
    let summary = Html(format!(
        "<h2 class=\"text-base font-medium text-primary\">{}</h2><dl class=\"grid grid-cols-1 md:grid-cols-2 xl:grid-cols-3 gap-x-10 gap-y-3\">{}</dl>",
        escape(&t("merchants.show.summary")),
        rows.iter().map(|row| row.0.as_str()).collect::<String>(),
    ));
    let card = Card::new().content(summary).render();

    let list: String = entries
        .iter()
        .map(|entry| {
            let amount = Money::try_new(
                entry.amount,
                entry.currency.as_deref().unwrap_or(currency),
            )
            .map(|money| money.format())
            .unwrap_or_default();
            format!(
                "<li><span>{} {}</span><span>{}</span><span class=\"privacy-sensitive\">{}</span></li>",
                entry.date.map_or_else(String::new, |date| escape(&format_date(date, "long", date_format))),
                escape(&entry.name),
                escape(entry.account_name.as_deref().unwrap_or_default()),
                escape(&amount),
            )
        })
        .collect();
    Html(format!(
        "<div class=\"space-y-4 pb-6 lg:pb-12 flex flex-col\">{header}{card}<div><ul>{list}</ul></div></div>"
    ))
}
