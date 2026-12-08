//! Sure's `transactions#index` (the list): search, the filters of `Transaction::Search` and
//! pagination. The filters travel in the query string, the way Sure's search form submits them
//! (`q[search]`, `q[start_date]`, `q[end_date]`, `q[accounts][]`, `q[types][]`, `page`,
//! `per_page`). Sure keeps them in the session as well; RSure has no session store for that yet.

use askama::Template;
use axum::extract::{Query, State};
use axum::response::{Html as HtmlResponse, IntoResponse, Response};
use axum_extra::extract::cookie::SignedCookieJar;
use chrono::NaiveDate;
use kernel::AppState;
use kernel::auth::CurrentUser;
use kernel::auth::flash;
use kernel::money::Money;
use rust_decimal::Decimal;
use sqlx::{Postgres, QueryBuilder};
use ui::html::Html;
use ui::i18n::t;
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
}

impl Filters {
    /// Reads `q[...]` keys from the raw query pairs. Repeated keys (`q[types][]`) accumulate.
    pub fn from_pairs(pairs: &[(String, String)]) -> Self {
        let mut filters = Self::default();
        for (key, value) in pairs {
            let value = value.trim();
            match key.as_str() {
                "q[search]" => filters.search = value.to_string(),
                "q[start_date]" => filters.start_date = parse_date(value),
                "q[end_date]" => filters.end_date = parse_date(value),
                "q[accounts][]" if !value.is_empty() => filters.accounts.push(value.to_string()),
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
        pairs
    }
}

fn parse_date(value: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(value, "%Y-%m-%d").ok()
}

/// The `page` and `per_page` parameters. `per_page` follows Sure's `safe_per_page`: zero or
/// garbage gives the default, anything else snaps to the nearest allowed size.
fn paging(pairs: &[(String, String)]) -> (u32, u32) {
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

    if !filters.search.is_empty() {
        qb.push(" AND strpos(lower(e.name), lower(")
            .push_bind(filters.search.clone())
            .push(")) > 0");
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
         c.name AS category_name, m.name AS merchant_name",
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
        return "/transactions".to_string();
    }
    let query: Vec<String> = pairs
        .iter()
        .map(|(key, value)| format!("{}={}", percent_encode(key), percent_encode(value)))
        .collect();
    format!("/transactions?{}", query.join("&"))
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
    let (jar, flash) = flash::take(jar);
    let filters = Filters::from_pairs(&pairs);
    let (page, per_page) = paging(&pairs);
    let family_id = current.family.id;

    let (count, rows) = list(&state, family_id, &filters, page, per_page).await?;
    let accounts = account_names(&state, family_id).await?;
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
        bulk_notes_placeholder: t("transactions.bulk_updates.new.notes_placeholder"),
        bulk_save_label: t("transactions.bulk_updates.new.save"),
        selected_label: t("transactions.selection_bar.selected"),
        selection_singular_label: t("transactions.selection_bar.singular"),
        selection_plural_label: t("transactions.selection_bar.plural"),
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
        start_date_label: t("transactions.searches.filters.date_filter.start_date"),
        end_date_label: t("transactions.searches.filters.date_filter.end_date"),
        accounts_label: t("transactions.searches.menu.account_filter"),
        types_label: t("transactions.searches.menu.type_filter"),
        apply_label: t("transactions.searches.menu.apply"),
        filter_label: t("transactions.searches.form.filter"),
        transaction_label: t("transactions.index.transaction"),
        amount_label: t("transactions.show.amount"),
        empty_label: t("entries.empty.title"),
        rows,
        count,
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
    income_label: String,
    expenses_label: String,
    income_total: String,
    expense_total: String,
    clear_label: String,
    badges: Vec<Badge>,
    has_filters: bool,
    search_placeholder: String,
    start_date_label: String,
    end_date_label: String,
    accounts_label: String,
    types_label: String,
    apply_label: String,
    filter_label: String,
    csrf_token: String,
    categories: Vec<Choice>,
    merchants: Vec<Choice>,
    bulk_category_prompt: String,
    bulk_merchant_prompt: String,
    bulk_notes_placeholder: String,
    bulk_save_label: String,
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
    accounts: Vec<AccountOption>,
    search: String,
    start_date: String,
    end_date: String,
    type_options: Vec<TypeOption>,
    pagination: Html,
}
