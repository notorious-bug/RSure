//! Sure's `transactions#index` (the list): search, the filters of `Transaction::Search` and
//! pagination. The filters travel in the query string, the way Sure's search form submits them
//! (`q[search]`, `q[start_date]`, `q[end_date]`, `q[accounts][]`, `q[types][]`, `page`,
//! `per_page`). The session remembers them when the user returns without a query string.

use askama::Template;
use axum::extract::{Query, State};
use axum::http::{StatusCode, header};
use axum::response::{Html as HtmlResponse, IntoResponse, Response};
use axum_extra::extract::cookie::SignedCookieJar;
use chrono::NaiveDate;
use kernel::AppState;
use kernel::auth::CurrentUser;
use kernel::auth::flash;
use kernel::money::Money;
use rust_decimal::Decimal;
use serde_json::{Map, Value};
use sqlx::{Postgres, QueryBuilder};
use std::str::FromStr;
use ui::ds::pill::Pill;
use ui::html::Html;
use ui::i18n::t;

use crate::account_search;
use crate::per_page;
use ui::layouts::{Layout, Page};
use ui::pagination::{Pagination, Pagy};
use uuid::Uuid;

/// Sure's `safe_per_page` default and allowed sizes.
pub const DEFAULT_PER_PAGE: u32 = 10;
const PER_PAGE_OPTIONS: [u32; 5] = [10, 20, 30, 50, 100];

/// `Transaction::Search`'s type filter. `Transfer` is the transfer kinds; expense and income split
/// the other transactions by the sign of the stored amount.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TypeFilter {
    Expense,
    Income,
    Transfer,
}

impl TypeFilter {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "expense" => Some(Self::Expense),
            "income" => Some(Self::Income),
            "transfer" => Some(Self::Transfer),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Expense => "expense",
            Self::Income => "income",
            Self::Transfer => "transfer",
        }
    }
}

/// The parsed search. Empty or invalid values are ignored, as Sure ignores them.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Filters {
    pub search: String,
    pub start_date: Option<NaiveDate>,
    pub end_date: Option<NaiveDate>,
    pub accounts: Vec<String>,
    pub types: Vec<TypeFilter>,
    pub amount: Option<(AmountOperator, Decimal)>,
    /// Category names, plus `Category::UNCATEGORIZED_FILTER_VALUE` for the Uncategorized bucket.
    pub categories: Vec<String>,
    /// Merchant names, plus `Merchant::NO_MERCHANT_FILTER_VALUE` for the No merchant bucket.
    pub merchants: Vec<String>,
    /// Tag names, plus the synthetic Untagged choice.
    pub tags: Vec<String>,
    /// Reconciliation statuses to keep. Only manual accounts have them, so synced accounts never
    /// match (Sure's `apply_reconcile_status_filter`).
    pub reconcile_statuses: Vec<String>,
    /// Sure's `active_accounts_only`: on by default, and `false` also lists disabled accounts.
    /// `from_pairs` sets the default; `Default` alone leaves it off.
    pub active_accounts_only: bool,
    /// Sure's `search_merchant_names`: the free-text search also matches the merchant's name. The
    /// web list never sets it, so only callers that build `Filters` directly turn it on.
    pub search_merchant_names: bool,
}

/// The reconciliation statuses of `Entry.reconciled_statuses` in Sure, in their order.
pub(crate) const RECONCILE_STATUSES: [&str; 3] = ["unreconciled", "cleared", "reconciled"];

/// Sure's `amount_operator`: the absolute amount equals (within a cent), is less than, or is
/// greater than the filter amount.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AmountOperator {
    Equal,
    Less,
    Greater,
}

impl AmountOperator {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "equal" => Some(Self::Equal),
            "less" => Some(Self::Less),
            "greater" => Some(Self::Greater),
            _ => None,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Equal => "equal",
            Self::Less => "less",
            Self::Greater => "greater",
        }
    }
}

/// Sure's `Category::UNCATEGORIZED_FILTER_VALUE` and `Merchant::NO_MERCHANT_FILTER_VALUE`.
const UNCATEGORIZED_FILTER_VALUE: &str = "__uncategorized__";
const NO_MERCHANT_FILTER_VALUE: &str = "__no_merchant__";

/// Sure's `Transaction::UNCATEGORIZED_EXCLUDED_KINDS`: the legs of a transfer that have nothing to
/// categorize, so they stay out of the Uncategorized bucket.
const UNCATEGORIZED_EXCLUDED_KINDS_SQL: &str = "('funds_movement', 'cc_payment')";

impl Filters {
    /// Reads `q[...]` keys from the raw query pairs. Repeated keys (`q[types][]`) accumulate.
    pub fn from_pairs(pairs: &[(String, String)]) -> Self {
        let mut filters = Self {
            active_accounts_only: true,
            ..Self::default()
        };
        let mut amount_text_value = None;
        let mut amount_operator_value = None;
        for (key, value) in pairs {
            let value = value.trim();
            match key.as_str() {
                "q[search]" => filters.search = value.to_string(),
                "q[reconcile_status][]"
                    if RECONCILE_STATUSES.contains(&value)
                        && !filters.reconcile_statuses.iter().any(|s| s == value) =>
                {
                    filters.reconcile_statuses.push(value.to_string())
                }
                // A blank value keeps the default, as Sure's boolean attribute does.
                "q[active_accounts_only]" if !value.is_empty() => {
                    filters.active_accounts_only = !matches!(value, "false" | "0")
                }
                "q[start_date]" => filters.start_date = parse_date(value),
                "q[end_date]" => filters.end_date = parse_date(value),
                "q[accounts][]" if !value.is_empty() => filters.accounts.push(value.to_string()),
                "q[categories][]" if !value.is_empty() => {
                    filters.categories.push(value.to_string())
                }
                "q[merchants][]" if !value.is_empty() => filters.merchants.push(value.to_string()),
                "q[tags][]" if !value.is_empty() => filters.tags.push(value.to_string()),
                "q[amount]" => amount_text_value = Some(value.to_string()),
                "q[amount_operator]" => amount_operator_value = AmountOperator::parse(value),
                "q[types][]" => {
                    if let Some(kind) =
                        TypeFilter::parse(value).filter(|k| !filters.types.contains(k))
                    {
                        filters.types.push(kind);
                    }
                }
                _ => {}
            }
        }
        // Sure applies the amount only when both the amount and its operator are given.
        if let (Some(text), Some(operator)) = (amount_text_value, amount_operator_value) {
            filters.amount = Decimal::from_str(text.trim())
                .ok()
                .map(|amount| (operator, amount.abs()));
        }
        filters
    }

    /// The query pairs that reproduce these filters (used for pagination links).
    fn query_pairs(&self) -> Vec<(String, String)> {
        let mut pairs = Vec::new();
        if !self.search.is_empty() {
            pairs.push(("q[search]".into(), self.search.clone()));
        }
        if let Some(date) = self.start_date {
            pairs.push(("q[start_date]".into(), date.to_string()));
        }
        if let Some(date) = self.end_date {
            pairs.push(("q[end_date]".into(), date.to_string()));
        }
        for account in &self.accounts {
            pairs.push(("q[accounts][]".into(), account.clone()));
        }
        for kind in &self.types {
            pairs.push(("q[types][]".into(), kind.as_str().into()));
        }
        if let Some((operator, amount)) = self.amount {
            pairs.push(("q[amount]".into(), amount.to_string()));
            pairs.push(("q[amount_operator]".into(), operator.as_str().into()));
        }
        for category in &self.categories {
            pairs.push(("q[categories][]".into(), category.clone()));
        }
        for merchant in &self.merchants {
            pairs.push(("q[merchants][]".into(), merchant.clone()));
        }
        for tag in &self.tags {
            pairs.push(("q[tags][]".into(), tag.clone()));
        }
        for status in &self.reconcile_statuses {
            pairs.push(("q[reconcile_status][]".into(), status.clone()));
        }
        if !self.active_accounts_only {
            pairs.push(("q[active_accounts_only]".into(), "false".into()));
        }
        pairs
    }
}

fn parse_date(value: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(value, "%Y-%m-%d").ok()
}

/// The `page` and `per_page` parameters. `per_page` follows Sure's `safe_per_page`: zero or
/// garbage gives the default, anything else snaps to the nearest allowed size.
pub(crate) fn paging(pairs: &[(String, String)]) -> (u32, u32) {
    let find = |key: &str| {
        pairs
            .iter()
            .rev()
            .find(|(k, _)| k == key)
            .and_then(|(_, v)| v.parse::<i64>().ok())
    };
    let page = find("page").filter(|p| *p >= 1).map_or(1, |p| p as u32);
    let per_page = match find("per_page") {
        Some(requested) if requested > 0 => PER_PAGE_OPTIONS
            .into_iter()
            .min_by_key(|allowed| (i64::from(*allowed) - requested).abs())
            .unwrap_or(DEFAULT_PER_PAGE),
        _ => DEFAULT_PER_PAGE,
    };
    (page, per_page)
}

/// Transfer kinds, as in Sure's `Transaction::TRANSFER_KINDS`.
const TRANSFER_KINDS_SQL: &str =
    "('funds_movement', 'cc_payment', 'loan_payment', 'investment_contribution')";

/// Investment subtypes whose `tax_treatment` is deferred, exempt or advantaged, as in Sure's
/// `Investment::SUBTYPES`. Crypto uses its own `tax_treatment` column and depositories use
/// `Depository::TAX_ADVANTAGED_SUBTYPES`.
const TAX_ADVANTAGED_INVESTMENT_SUBTYPES_SQL: &str = "('401k', 'roth_401k', '403b', '457b', 'tsp', \
     'ira', 'roth_ira', 'sep_ira', 'simple_ira', '529_plan', 'hsa', 'isa', 'lisa', 'sipp', \
     'workplace_pension_uk', 'tfsa', 'rrsp', 'fhsa', 'rdsp', 'resp', 'dpsp', 'prpp', 'lira', 'rrif', \
     'lif', 'lrif', 'prif', 'rlif', 'super', 'smsf', 'assurance_vie', 'pea', 'pillar_3a', 'riester', \
     'nps', 'apy', 'life_insurance', 'epf', 'ppf', 'ssy', 'nsc', 'infrastructure_bond', \
     'tax_free_bond', 'sgb', 'pension', 'retirement')";

const TAX_ADVANTAGED_DEPOSITORY_SUBTYPES_SQL: &str = "('hsa')";

/// The FROM and WHERE of the list: entries that are transactions of `family_id`, narrowed by the
/// filters. Shared by the count and the page so they always agree.
fn push_scope(qb: &mut QueryBuilder<Postgres>, family_id: Uuid, filters: &Filters) {
    qb.push(
        " FROM entries e \
         JOIN accounts a ON a.id = e.account_id \
         JOIN transactions t ON t.id = e.entryable_id \
         LEFT JOIN categories c ON c.id = t.category_id \
         LEFT JOIN merchants m ON m.id = t.merchant_id \
         WHERE a.family_id = ",
    )
    .push_bind(family_id)
    .push(" AND e.entryable_type = 'Transaction'");

    push_filter_predicates(qb, family_id, filters);
}

#[derive(Debug, sqlx::FromRow)]
struct ListRow {
    id: Uuid,
    name: String,
    date: Option<NaiveDate>,
    amount: Decimal,
    currency: Option<String>,
    excluded: bool,
    account_name: String,
    category_name: Option<String>,
    merchant_name: Option<String>,
    split_parent: bool,
    split_child: bool,
}

/// One row of the list as the template shows it. `amount` is the sign the user reads: Sure
/// displays `-entry.amount`, so an outflow (stored positive) shows negative.
pub struct TransactionRow {
    pub id: String,
    pub name: String,
    pub date: String,
    pub account_name: String,
    pub category: String,
    pub merchant: String,
    pub amount: String,
    pub excluded: bool,
    /// Sure's split indicator: the "Split" pill on a parent, the corner arrow on a part.
    pub split_marker: String,
}

/// `transactions/_transaction`'s split indicator.
fn split_marker(parent: bool, child: bool) -> String {
    let mut marker = String::new();
    if parent {
        marker.push_str(
            &Pill::new()
                .label(&t("transactions.transaction.split"))
                .tone("neutral")
                .marker(false)
                .icon("split")
                .title(&t("transactions.transaction.split_tooltip"))
                .render()
                .0,
        );
    }
    if child {
        marker.push_str(&format!(
            "<span class=\"text-secondary\" title=\"{}\">{}</span>",
            ui::html::escape(&t("transactions.transaction.split_child_tooltip")),
            ui::icons::Icon::new("corner-down-right")
                .size("sm")
                .color("current")
                .render()
        ));
    }
    marker
}

async fn list(
    state: &AppState,
    family_id: Uuid,
    filters: &Filters,
    page: u32,
    per_page: u32,
) -> anyhow::Result<(u64, Vec<TransactionRow>)> {
    let mut count = QueryBuilder::<Postgres>::new("SELECT COUNT(*)");
    push_scope(&mut count, family_id, filters);
    let total: i64 = count.build_query_scalar().fetch_one(&state.db).await?;

    let mut rows = QueryBuilder::<Postgres>::new(
        "SELECT e.id, e.name, e.date, e.amount, e.currency, e.excluded, a.name AS account_name, \
         c.name AS category_name, m.name AS merchant_name, \
         EXISTS (SELECT 1 FROM entries ce WHERE ce.parent_entry_id = e.id) AS split_parent, \
         e.parent_entry_id IS NOT NULL AS split_child",
    );
    push_scope(&mut rows, family_id, filters);
    rows.push(" ORDER BY e.date DESC NULLS LAST, e.created_at DESC, e.id DESC LIMIT ")
        .push_bind(i64::from(per_page))
        .push(" OFFSET ")
        .push_bind(i64::from(page.saturating_sub(1)) * i64::from(per_page));
    let rows: Vec<ListRow> = rows.build_query_as().fetch_all(&state.db).await?;

    let rows = rows
        .into_iter()
        .map(|row| TransactionRow {
            id: row.id.to_string(),
            name: row.name,
            date: row.date.map(|d| d.to_string()).unwrap_or_default(),
            account_name: row.account_name,
            category: row.category_name.unwrap_or_default(),
            merchant: row.merchant_name.unwrap_or_default(),
            amount: amount_text(-row.amount, row.currency.as_deref()),
            excluded: row.excluded,
            split_marker: split_marker(row.split_parent, row.split_child),
        })
        .collect();
    Ok((total.max(0) as u64, rows))
}

pub(crate) fn amount_text(amount: Decimal, currency: Option<&str>) -> String {
    match currency {
        Some(code) => Money::try_new(amount, code)
            .map(|money| money.format())
            .unwrap_or_else(|_| amount.to_string()),
        None => amount.to_string(),
    }
}

/// The family's account names, for the account filter.
async fn account_names(state: &AppState, family_id: Uuid) -> anyhow::Result<Vec<String>> {
    Ok(
        sqlx::query_scalar("SELECT name FROM accounts WHERE family_id = $1 ORDER BY name")
            .bind(family_id)
            .fetch_all(&state.db)
            .await?,
    )
}

/// Income and expense of the search, in the family currency.
#[derive(Debug, Default, PartialEq)]
pub struct Totals {
    pub income: Decimal,
    pub expense: Decimal,
}

/// Sure's `Transaction::Search#totals`: each matching entry converted to the family currency at
/// its own date. Transfers are left out. Future-dated entries are left out unless the search looks
/// ahead (an end date, or a start date after today). An entry whose currency has no rate is left
/// out rather than counted at 1. Accounts that are tax-advantaged (see `TAX_ADVANTAGED_SQL`) stay
/// out of the totals but still appear in the list.
pub async fn totals(
    state: &AppState,
    family_id: Uuid,
    filters: &Filters,
    currency: &str,
    today: NaiveDate,
) -> anyhow::Result<Totals> {
    let mut qb = QueryBuilder::<Postgres>::new("SELECT e.amount, e.currency, e.date");
    push_scope(&mut qb, family_id, filters);
    qb.push(format!(" AND t.kind NOT IN {TRANSFER_KINDS_SQL}"));
    qb.push(" AND a.id NOT IN (SELECT acc.id FROM accounts acc ");
    qb.push(
        "LEFT JOIN investments i ON i.id = acc.accountable_id AND acc.accountable_type = 'Investment' \
         LEFT JOIN cryptos cr ON cr.id = acc.accountable_id AND acc.accountable_type = 'Crypto' \
         LEFT JOIN depositories d ON d.id = acc.accountable_id AND acc.accountable_type = 'Depository' \
         WHERE acc.family_id = ",
    )
    .push_bind(family_id);
    qb.push(format!(
        " AND (i.subtype IN {TAX_ADVANTAGED_INVESTMENT_SUBTYPES_SQL} \
         OR cr.tax_treatment IN ('tax_deferred', 'tax_exempt') \
         OR d.subtype IN {TAX_ADVANTAGED_DEPOSITORY_SUBTYPES_SQL}))"
    ));
    let look_ahead = filters.end_date.is_some() || filters.start_date.is_some_and(|s| s > today);
    if !look_ahead {
        qb.push(" AND e.date <= ").push_bind(today);
    }
    let rows: Vec<(Decimal, Option<String>, Option<NaiveDate>)> =
        qb.build_query_as().fetch_all(&state.db).await?;

    let mut totals = Totals::default();
    for (amount, code, date) in rows {
        let (Some(code), Some(date)) = (code, date) else {
            continue;
        };
        let Ok(money) = Money::try_new(amount.abs(), &code) else {
            continue;
        };
        let Ok(converted) = kernel::fx::convert(&state.db, money, currency, date).await else {
            continue;
        };
        if amount < Decimal::ZERO {
            totals.income += converted.amount();
        } else {
            totals.expense += converted.amount();
        }
    }
    Ok(totals)
}

/// A removable filter shown above the list. `href` is the search without this filter.
pub struct Badge {
    pub label: String,
    pub href: String,
}

/// The list URL for `filters`, with the filters as query parameters.
fn href_for(filters: &Filters) -> String {
    let pairs = filters.query_pairs();
    if pairs.is_empty() {
        return "/transactions?filter_cleared=1".to_string();
    }
    transaction_url(&pairs)
}

fn transaction_url(pairs: &[(String, String)]) -> String {
    let query: Vec<String> = pairs
        .iter()
        .map(|(key, value)| format!("{}={}", percent_encode(key), percent_encode(value)))
        .collect();
    format!("/transactions?{}", query.join("&"))
}

async fn remembered_filters(
    state: &AppState,
    session_id: Uuid,
) -> sqlx::Result<Vec<(String, String)>> {
    let stored: Option<Value> =
        sqlx::query_scalar("SELECT prev_transaction_page_params FROM sessions WHERE id = $1")
            .bind(session_id)
            .fetch_optional(&state.db)
            .await?
            .flatten();
    let Some(stored) = stored else {
        return Ok(Vec::new());
    };
    let mut pairs = Vec::new();
    if let Some(filters) = stored.get("q").and_then(Value::as_object) {
        for (key, value) in filters {
            if let Some(values) = value.as_array() {
                for value in values.iter().filter_map(Value::as_str) {
                    pairs.push((format!("q[{key}][]"), value.to_string()));
                }
            } else if let Some(value) = value.as_str() {
                pairs.push((format!("q[{key}]"), value.to_string()));
            } else if let Some(value) = value.as_bool() {
                pairs.push((format!("q[{key}]"), value.to_string()));
            }
        }
    }
    if let Some(page) = stored.get("page").and_then(Value::as_str) {
        pairs.push(("page".into(), page.into()));
    }
    if let Some(size) = stored.get("per_page").and_then(Value::as_str) {
        pairs.push(("per_page".into(), size.into()));
    }
    if !pairs.is_empty() && account_search::value(&pairs, "page").is_none() {
        pairs.insert(0, ("page".into(), "1".into()));
    }
    Ok(pairs)
}

async fn remember_filters(
    state: &AppState,
    session_id: Uuid,
    filters: &Filters,
    page: Option<&str>,
) -> sqlx::Result<()> {
    let mut search = Map::new();
    for (field, value) in filters.query_pairs() {
        let Some(field) = field.strip_prefix("q[") else {
            continue;
        };
        if let Some(key) = field.strip_suffix("][]") {
            if let Value::Array(values) = search
                .entry(key)
                .or_insert_with(|| Value::Array(Vec::new()))
            {
                values.push(Value::String(value));
            }
        } else if let Some(key) = field.strip_suffix(']') {
            search.insert(key.into(), Value::String(value));
        }
    }
    sqlx::query(
        "UPDATE sessions SET prev_transaction_page_params =
            COALESCE(prev_transaction_page_params, '{}'::jsonb) || jsonb_build_object('q', $2::jsonb, 'page', $3::text)
         WHERE id = $1",
    )
    .bind(session_id)
    .bind(Value::Object(search))
    .bind(page)
    .execute(&state.db)
    .await?;
    Ok(())
}

/// Percent-encodes everything but the RFC 3986 unreserved characters.
fn percent_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// One badge per active filter, each linking to the search without that filter.
fn badges(filters: &Filters) -> Vec<Badge> {
    let mut badges = Vec::new();
    if !filters.search.is_empty() {
        let mut without = filters.clone();
        without.search.clear();
        badges.push(Badge {
            label: format!("\"{}\"", filters.search),
            href: href_for(&without),
        });
    }
    for status in &filters.reconcile_statuses {
        let mut without = filters.clone();
        without.reconcile_statuses.retain(|s| s != status);
        badges.push(Badge {
            label: t(&format!("transactions.reconcile.statuses.{status}")),
            href: href_for(&without),
        });
    }
    if let Some(start) = filters.start_date {
        let mut without = filters.clone();
        without.start_date = None;
        badges.push(Badge {
            label: format!(
                "{} {start}",
                t("transactions.searches.filters.date_filter.start_date")
            ),
            href: href_for(&without),
        });
    }
    if let Some(end) = filters.end_date {
        let mut without = filters.clone();
        without.end_date = None;
        badges.push(Badge {
            label: format!(
                "{} {end}",
                t("transactions.searches.filters.date_filter.end_date")
            ),
            href: href_for(&without),
        });
    }
    if let Some((operator, amount)) = filters.amount {
        let mut without = filters.clone();
        without.amount = None;
        let operator_label = match operator {
            AmountOperator::Equal => t("transactions.searches.search.equal_to"),
            AmountOperator::Greater => t("transactions.searches.search.greater_than"),
            AmountOperator::Less => t("transactions.searches.search.less_than"),
        };
        badges.push(Badge {
            label: format!("{operator_label} {amount}"),
            href: href_for(&without),
        });
    }
    for category in &filters.categories {
        let mut without = filters.clone();
        without.categories.retain(|name| name != category);
        let label = if category == UNCATEGORIZED_FILTER_VALUE {
            t("models.category.uncategorized")
        } else {
            category.clone()
        };
        badges.push(Badge {
            label,
            href: href_for(&without),
        });
    }
    for merchant in &filters.merchants {
        let mut without = filters.clone();
        without.merchants.retain(|name| name != merchant);
        let label = if merchant == NO_MERCHANT_FILTER_VALUE {
            t("models.merchant.no_merchant")
        } else {
            merchant.clone()
        };
        badges.push(Badge {
            label,
            href: href_for(&without),
        });
    }
    for tag in &filters.tags {
        let mut without = filters.clone();
        without.tags.retain(|name| name != tag);
        badges.push(Badge {
            label: if tag == feat_taxonomy::models::tag::untagged_filter_value() {
                feat_taxonomy::models::tag::untagged_name()
            } else {
                tag.clone()
            },
            href: href_for(&without),
        });
    }
    for account in &filters.accounts {
        let mut without = filters.clone();
        without.accounts.retain(|name| name != account);
        badges.push(Badge {
            label: account.clone(),
            href: href_for(&without),
        });
    }
    for kind in &filters.types {
        let mut without = filters.clone();
        without.types.retain(|k| k != kind);
        badges.push(Badge {
            label: t(type_label_key(*kind)),
            href: href_for(&without),
        });
    }
    badges
}

/// Sure's labels for the type filter (the form's expense, income and transfer words).
fn type_label_key(kind: TypeFilter) -> &'static str {
    match kind {
        TypeFilter::Expense => "transactions.form.expense",
        TypeFilter::Income => "transactions.form.income",
        TypeFilter::Transfer => "transactions.form.transfer",
    }
}

/// An option of a filter select, with whether the current search selects it.
#[derive(Debug)]
struct FilterOption {
    value: String,
    label: String,
    selected: bool,
}

/// A family's names for a filter select, with the bucket that means "none" first.
async fn filter_options(
    state: &AppState,
    list_sql: &'static str,
    family_id: Uuid,
    selected: &[String],
    bucket: (&str, String),
) -> anyhow::Result<Vec<FilterOption>> {
    let names: Vec<(String,)> = sqlx::query_as(list_sql)
        .bind(family_id)
        .fetch_all(&state.db)
        .await?;
    let is_selected = |value: &str| selected.iter().any(|name| name == value);
    let mut options = vec![FilterOption {
        value: bucket.0.to_string(),
        label: bucket.1,
        selected: is_selected(bucket.0),
    }];
    options.extend(names.into_iter().map(|(name,)| FilterOption {
        selected: is_selected(&name),
        value: name.clone(),
        label: name,
    }));
    Ok(options)
}

/// An option for the bulk selects: a family's category or merchant.
#[derive(Debug)]
struct Choice {
    value: String,
    label: String,
}

/// The family's rows for a bulk select, in the order of `list_sql`.
async fn choices(
    state: &AppState,
    list_sql: &'static str,
    family_id: Uuid,
) -> anyhow::Result<Vec<Choice>> {
    let rows: Vec<(Uuid, String)> = sqlx::query_as(list_sql)
        .bind(family_id)
        .fetch_all(&state.db)
        .await?;
    Ok(rows
        .into_iter()
        .map(|(id, label)| Choice {
            value: id.to_string(),
            label,
        })
        .collect())
}

pub async fn index(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Result<Response, kernel::AppError> {
    if pairs.is_empty() {
        let stored = remembered_filters(&state, current.session.id).await?;
        if !stored.is_empty() {
            return Ok((
                StatusCode::FOUND,
                [(header::LOCATION, transaction_url(&stored))],
            )
                .into_response());
        }
    }
    if account_search::value(&pairs, "per_page").is_some() {
        let (_, size) = paging(&pairs);
        per_page::remember(&state, Some(current.session.id), size).await?;
    }
    let (jar, flash) = flash::take(jar);
    let filters = Filters::from_pairs(&pairs);
    if !pairs.is_empty() {
        remember_filters(
            &state,
            current.session.id,
            &filters,
            account_search::value(&pairs, "page"),
        )
        .await?;
    }
    let (page, per_page) = paging(&pairs);
    let family_id = current.family.id;

    let (count, rows) = list(&state, family_id, &filters, page, per_page).await?;
    let pagy = Pagy::new(count, page, per_page);
    let family_currency = current
        .family
        .currency
        .clone()
        .unwrap_or_else(|| "USD".to_string());
    let today = kernel::period::today_in(current.family.timezone.as_deref().unwrap_or(""));
    let summary = totals(&state, family_id, &filters, &family_currency, today).await?;

    let mut pagination = Pagination::new(pagy).path("/transactions");
    for (key, value) in filters.query_pairs() {
        pagination = pagination.param(&key, value);
    }
    pagination = pagination.param("per_page", per_page);

    let categories = choices(
        &state,
        "SELECT id, name FROM categories WHERE family_id = $1 ORDER BY name",
        family_id,
    )
    .await?;
    let merchants = choices(
        &state,
        "SELECT id, name FROM merchants WHERE family_id = $1 ORDER BY name",
        family_id,
    )
    .await?;

    let view = IndexView {
        title: t("transactions.index.title"),
        csrf_token: ui::context::csrf_token().unwrap_or_default(),
        categories,
        merchants,
        bulk_category_prompt: t("transactions.bulk_updates.new.category_prompt"),
        bulk_merchant_prompt: t("transactions.bulk_updates.new.merchant_prompt"),
        reconcile_options: reconcile_options(&filters),
        bulk_reconcile_label: t("transactions.bulk_updates.new.reconciled_status_label"),
        bulk_reconcile_prompt: t("transactions.bulk_updates.new.no_change"),
        bulk_notes_placeholder: t("transactions.bulk_updates.new.notes_placeholder"),
        bulk_name_label: t("transactions.bulk_updates.new.name_label"),
        bulk_name_placeholder: t("transactions.bulk_updates.new.name_placeholder"),
        bulk_date_label: t("transactions.bulk_updates.new.date_label"),
        bulk_save_label: t("transactions.bulk_updates.new.save"),
        bulk_tag_label: t("transactions.bulk_updates.new.tags_label"),
        selected_label: t("transactions.selection_bar.selected"),
        selection_singular_label: t("transactions.list.transaction"),
        selection_plural_label: t("transactions.list.transactions"),
        toggle_label: t("transactions.searches.form.toggle_selection_checkboxes"),
        delete_label: t("transactions.show.delete_title"),
        income_label: t("transactions.summary.income"),
        expenses_label: t("transactions.summary.expenses"),
        income_total: Money::new(summary.income, &family_currency).format(),
        expense_total: Money::new(summary.expense, &family_currency).format(),
        clear_label: t("transactions.searches.menu.clear_filters"),
        badges: badges(&filters),
        has_filters: !filters.query_pairs().is_empty(),
        search_placeholder: t("transactions.searches.form.search_placeholder"),
        filter_label: t("transactions.searches.form.filter"),
        transaction_label: t("transactions.index.transaction"),
        amount_label: t("transactions.show.amount"),
        empty_label: t("entries.empty.title"),
        rows,
        count,
        search: filters.search.clone(),
        filter_url: transaction_url(&filters.query_pairs()).replacen(
            "/transactions",
            "/transactions/filters",
            1,
        ),
        search_filters: filters
            .query_pairs()
            .into_iter()
            .filter(|(key, _)| key != "q[search]")
            .collect(),
        per_page,
        pagination: pagination.render(),
    };
    let body = view.render().unwrap_or_default();

    let title = ui::i18n::t("transactions.index.title");
    let layout = Layout::for_request(&state, &current)
        .await
        .path("/transactions")
        .flash(&flash);
    let page_view = Page::new(Html::raw(body))
        .title(&title)
        .breadcrumbs(&[("Home", Some("/")), (title.as_str(), None)]);
    Ok((jar, HtmlResponse(layout.application(&page_view).0)).into_response())
}

fn reconcile_options(filters: &Filters) -> Vec<FilterOption> {
    RECONCILE_STATUSES
        .iter()
        .map(|status| FilterOption {
            value: status.to_string(),
            label: t(&format!("transactions.reconcile.statuses.{status}")),
            selected: filters.reconcile_statuses.iter().any(|s| s == status),
        })
        .collect()
}

pub async fn filter_menu(
    State(state): State<AppState>,
    current: CurrentUser,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Result<Response, kernel::AppError> {
    let filters = Filters::from_pairs(&pairs);
    let family_id = current.family.id;
    let accounts = account_names(&state, family_id).await?;
    let category_options = filter_options(
        &state,
        "SELECT name FROM categories WHERE family_id = $1 ORDER BY name",
        family_id,
        &filters.categories,
        (
            UNCATEGORIZED_FILTER_VALUE,
            t("models.category.uncategorized"),
        ),
    )
    .await?;
    let tag_options = filter_options(
        &state,
        "SELECT name FROM tags WHERE family_id = $1 AND name IS NOT NULL ORDER BY name",
        family_id,
        &filters.tags,
        (
            feat_taxonomy::models::tag::untagged_filter_value(),
            feat_taxonomy::models::tag::untagged_name(),
        ),
    )
    .await?;
    let selected_operator = filters.amount.map(|(operator, _)| operator);
    let amount_operators = [
        (
            AmountOperator::Equal,
            t("transactions.searches.filters.amount_filter.equal_to"),
        ),
        (
            AmountOperator::Greater,
            t("transactions.searches.filters.amount_filter.greater_than"),
        ),
        (
            AmountOperator::Less,
            t("transactions.searches.filters.amount_filter.less_than"),
        ),
    ]
    .into_iter()
    .map(|(operator, label)| FilterOption {
        value: operator.as_str().to_string(),
        label,
        selected: selected_operator.unwrap_or(AmountOperator::Equal) == operator,
    })
    .collect();

    let menu = FilterMenu {
        reconcile_label: t("transactions.searches.filters.reconcile_status"),
        reconcile_options: reconcile_options(&filters),
        active_accounts_only: filters.active_accounts_only,
        amount_filter_label: t("transactions.searches.menu.amount_filter"),
        amount_value: filters
            .amount
            .map(|(_, amount)| amount.to_string())
            .unwrap_or_default(),
        amount_operators,
        category_label_filter: t("transactions.searches.menu.category_filter"),
        category_options,
        merchant_label_filter: t("transactions.searches.menu.merchant_filter"),
        merchant_url: format!(
            "/transactions/merchant_filter?{}",
            filters
                .merchants
                .iter()
                .map(|name| format!("merchants%5B%5D={}", percent_encode(name)))
                .collect::<Vec<_>>()
                .join("&")
        ),
        selected_merchants: filters.merchants.clone(),
        tag_label_filter: t("transactions.searches.menu.tag_filter"),
        tag_options,
        start_date_label: t("transactions.searches.filters.date_filter.start_date"),
        end_date_label: t("transactions.searches.filters.date_filter.end_date"),
        accounts_label: t("transactions.searches.menu.account_filter"),
        types_label: t("transactions.searches.menu.type_filter"),
        apply_label: t("transactions.searches.menu.apply"),
        accounts: accounts
            .into_iter()
            .map(|name| {
                let selected = filters.accounts.contains(&name);
                AccountOption { name, selected }
            })
            .collect(),
        search: filters.search.clone(),
        start_date: filters
            .start_date
            .map(|d| d.to_string())
            .unwrap_or_default(),
        end_date: filters.end_date.map(|d| d.to_string()).unwrap_or_default(),
        type_options: [
            TypeFilter::Expense,
            TypeFilter::Income,
            TypeFilter::Transfer,
        ]
        .into_iter()
        .map(|kind| TypeOption {
            value: kind.as_str(),
            label: t(type_label_key(kind)),
            selected: filters.types.contains(&kind),
        })
        .collect(),
        per_page: per_page::remembered(&state, Some(current.session.id))
            .await?
            .unwrap_or_default(),
        clear_label: t("transactions.searches.menu.clear_filters"),
        has_filters: !filters.query_pairs().is_empty(),
    };
    Ok(HtmlResponse(menu.render().map_err(anyhow::Error::from)?).into_response())
}

#[derive(Template)]
#[template(path = "transactions/filters.html")]
struct FilterMenu {
    reconcile_label: String,
    reconcile_options: Vec<FilterOption>,
    active_accounts_only: bool,
    start_date_label: String,
    end_date_label: String,
    accounts_label: String,
    types_label: String,
    apply_label: String,
    amount_filter_label: String,
    amount_value: String,
    amount_operators: Vec<FilterOption>,
    category_label_filter: String,
    category_options: Vec<FilterOption>,
    merchant_label_filter: String,
    merchant_url: String,
    selected_merchants: Vec<String>,
    tag_label_filter: String,
    tag_options: Vec<FilterOption>,
    accounts: Vec<AccountOption>,
    search: String,
    start_date: String,
    end_date: String,
    type_options: Vec<TypeOption>,
    per_page: String,
    clear_label: String,
    has_filters: bool,
}

pub async fn merchant_filter(
    State(state): State<AppState>,
    current: CurrentUser,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Result<Response, kernel::AppError> {
    let selected: Vec<_> = pairs
        .into_iter()
        .filter(|(key, _)| key == "merchants[]")
        .map(|(_, value)| value)
        .collect();
    let options = filter_options(
        &state,
        "SELECT DISTINCT m.name FROM merchants m
         JOIN transactions t ON t.merchant_id = m.id
         JOIN entries e ON e.entryable_type = 'Transaction' AND e.entryable_id = t.id
         JOIN accounts a ON a.id = e.account_id
         WHERE a.family_id = $1 AND (m.family_id IS NULL OR m.family_id = $1)
         ORDER BY m.name",
        current.family.id,
        &selected,
        (NO_MERCHANT_FILTER_VALUE, t("models.merchant.no_merchant")),
    )
    .await?;
    let body = MerchantFilter { options }
        .render()
        .map_err(anyhow::Error::from)?;
    Ok(HtmlResponse(body).into_response())
}

#[derive(Template)]
#[template(path = "transactions/merchant_filter.html")]
struct MerchantFilter {
    options: Vec<FilterOption>,
}

pub async fn clear_filter(
    State(state): State<AppState>,
    current: CurrentUser,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Result<Response, kernel::AppError> {
    let key = account_search::value(&pairs, "param_key");
    let selected = account_search::value(&pairs, "param_value");
    let filters = if let Some(key) = key {
        let scalar = format!("q[{key}]");
        let array = format!("{scalar}[]");
        let stored;
        let search = if pairs.iter().any(|(key, _)| key.starts_with("q[")) {
            &pairs
        } else {
            stored = remembered_filters(&state, current.session.id).await?;
            &stored
        };
        let kept: Vec<_> = search
            .iter()
            .filter(|(field, value)| {
                field != &scalar
                    && (field != &array || selected.is_some_and(|selected| selected != value))
            })
            .cloned()
            .collect();
        Filters::from_pairs(&kept)
    } else {
        Filters::from_pairs(&[])
    };
    remember_filters(&state, current.session.id, &filters, None).await?;
    Ok((
        StatusCode::SEE_OTHER,
        [(header::LOCATION, href_for(&filters))],
    )
        .into_response())
}

struct AccountOption {
    name: String,
    selected: bool,
}

struct TypeOption {
    value: &'static str,
    label: String,
    selected: bool,
}

#[derive(Template)]
#[template(path = "transactions/index.html")]
struct IndexView {
    title: String,
    reconcile_options: Vec<FilterOption>,
    income_label: String,
    expenses_label: String,
    income_total: String,
    expense_total: String,
    clear_label: String,
    badges: Vec<Badge>,
    has_filters: bool,
    search_placeholder: String,
    filter_label: String,
    filter_url: String,
    search_filters: Vec<(String, String)>,
    per_page: u32,
    csrf_token: String,
    categories: Vec<Choice>,
    merchants: Vec<Choice>,
    bulk_category_prompt: String,
    bulk_merchant_prompt: String,
    bulk_reconcile_label: String,
    bulk_reconcile_prompt: String,
    bulk_notes_placeholder: String,
    bulk_name_label: String,
    bulk_name_placeholder: String,
    bulk_date_label: String,
    bulk_save_label: String,
    bulk_tag_label: String,
    selected_label: String,
    selection_singular_label: String,
    selection_plural_label: String,
    toggle_label: String,
    delete_label: String,
    transaction_label: String,
    amount_label: String,
    empty_label: String,
    rows: Vec<TransactionRow>,
    count: u64,
    search: String,
    pagination: Html,
}

/// The predicates of the list's filters on the entries, transaction joins and aliases as push_scope sets them up:
/// shared with the account activity feed, which joins the same tables under the same names.
pub(crate) fn push_filter_predicates(
    qb: &mut QueryBuilder<Postgres>,
    family_id: Uuid,
    filters: &Filters,
) {
    if !filters.search.is_empty() {
        // Sure's EntrySearch.apply_search_filter: a case-insensitive match on the name or the
        // notes, or on the merchant's name when `search_merchant_names` is on.
        qb.push(" AND (strpos(lower(e.name), lower(")
            .push_bind(filters.search.clone())
            .push(")) > 0 OR strpos(lower(e.notes), lower(")
            .push_bind(filters.search.clone())
            .push(")) > 0");
        if filters.search_merchant_names {
            qb.push(" OR strpos(lower(m.name), lower(")
                .push_bind(filters.search.clone())
                .push(")) > 0");
        }
        qb.push(")");
    }
    if filters.active_accounts_only {
        qb.push(" AND a.status IN ('draft', 'active')");
    }
    if !filters.reconcile_statuses.is_empty() {
        // Sure's Transaction::Search.apply_reconcile_status_filter: manual accounts only, so a
        // linked account (which defaults to unreconciled) never matches.
        qb.push(" AND e.reconciled_status = ANY(")
            .push_bind(filters.reconcile_statuses.clone())
            .push(") AND a.plaid_account_id IS NULL AND a.simplefin_account_id IS NULL")
            .push(
                " AND NOT EXISTS (SELECT 1 FROM account_providers ap WHERE ap.account_id = a.id)",
            );
    }
    if let Some(start) = filters.start_date {
        qb.push(" AND e.date >= ").push_bind(start);
    }
    if let Some(end) = filters.end_date {
        qb.push(" AND e.date <= ").push_bind(end);
    }
    if !filters.accounts.is_empty() {
        qb.push(" AND a.name = ANY(")
            .push_bind(filters.accounts.clone())
            .push(")");
    }
    if !filters.types.is_empty() {
        qb.push(" AND (");
        for (index, kind) in filters.types.iter().enumerate() {
            if index > 0 {
                qb.push(" OR ");
            }
            match kind {
                // Sure's NATURE_CONDITIONS and the expense rule: `amount >= 0` is expense.
                TypeFilter::Expense => qb.push(format!(
                    "(e.amount >= 0 AND t.kind NOT IN {TRANSFER_KINDS_SQL})"
                )),
                TypeFilter::Income => qb.push(format!(
                    "(e.amount < 0 AND t.kind NOT IN {TRANSFER_KINDS_SQL})"
                )),
                TypeFilter::Transfer => qb.push(format!("t.kind IN {TRANSFER_KINDS_SQL}")),
            };
        }
        qb.push(")");
    }
    if let Some((operator, amount)) = filters.amount {
        // Sure's EntrySearch.apply_amount_filter: compares the absolute amount.
        match operator {
            AmountOperator::Equal => qb
                .push(" AND ABS(ABS(e.amount) - ")
                .push_bind(amount)
                .push(") <= 0.01"),
            AmountOperator::Less => qb.push(" AND ABS(e.amount) < ").push_bind(amount),
            AmountOperator::Greater => qb.push(" AND ABS(e.amount) > ").push_bind(amount),
        };
    }
    if !filters.categories.is_empty() {
        // Sure's Transaction::Search.apply_category_filter: a named category matches its
        // children too, and the Uncategorized bucket is the rows with no category.
        let include_uncategorized = filters
            .categories
            .iter()
            .any(|name| name == UNCATEGORIZED_FILTER_VALUE);
        let names: Vec<String> = filters
            .categories
            .iter()
            .filter(|name| name.as_str() != UNCATEGORIZED_FILTER_VALUE)
            .cloned()
            .collect();
        qb.push(" AND (c.name = ANY(")
            .push_bind(names.clone())
            .push(") OR c.parent_id IN (SELECT pc.id FROM categories pc WHERE pc.family_id = ")
            .push_bind(family_id)
            .push(" AND pc.name = ANY(")
            .push_bind(names)
            .push("))");
        if include_uncategorized {
            qb.push(format!(
                " OR (c.id IS NULL AND t.kind NOT IN {UNCATEGORIZED_EXCLUDED_KINDS_SQL})"
            ));
        }
        qb.push(")");
    }
    if !filters.merchants.is_empty() {
        // Sure's Transaction::Search.apply_merchant_filter: the No merchant bucket is the rows
        // without a merchant.
        let include_no_merchant = filters
            .merchants
            .iter()
            .any(|name| name == NO_MERCHANT_FILTER_VALUE);
        let names: Vec<String> = filters
            .merchants
            .iter()
            .filter(|name| name.as_str() != NO_MERCHANT_FILTER_VALUE)
            .cloned()
            .collect();
        if include_no_merchant {
            qb.push(" AND (m.name = ANY(")
                .push_bind(names)
                .push(") OR m.id IS NULL)");
        } else {
            qb.push(" AND m.name = ANY(").push_bind(names).push(")");
        }
    }
    if !filters.tags.is_empty() {
        let untagged = feat_taxonomy::models::tag::untagged_filter_value();
        let names: Vec<_> = filters
            .tags
            .iter()
            .filter(|name| name.as_str() != untagged)
            .cloned()
            .collect();
        // Keep one row per transaction even when it matches multiple selected tags.
        qb.push(
            " AND t.id IS NOT NULL AND (EXISTS (SELECT 1 FROM taggings tg
                 JOIN tags tag ON tag.id = tg.tag_id
                 WHERE tg.taggable_type = 'Transaction' AND tg.taggable_id = t.id
                   AND tag.family_id = ",
        )
        .push_bind(family_id)
        .push(" AND tag.name = ANY(")
        .push_bind(names)
        .push("))");
        if filters.tags.iter().any(|name| name == untagged) {
            qb.push(" OR NOT EXISTS (SELECT 1 FROM taggings tg JOIN tags tag ON tag.id = tg.tag_id
                     WHERE tg.taggable_type = 'Transaction' AND tg.taggable_id = t.id AND tag.family_id = ")
                .push_bind(family_id)
                .push(")");
        }
        qb.push(")");
    }
}
