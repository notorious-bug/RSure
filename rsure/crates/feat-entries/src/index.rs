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

/// The FROM and WHERE of the list: entries that are transactions of `family_id`, narrowed by the
/// filters. Shared by the count and the page so they always agree.
fn push_scope(qb: &mut QueryBuilder<Postgres>, family_id: Uuid, filters: &Filters) {
    qb.push(
        " FROM entries e \
         JOIN accounts a ON a.id = e.account_id \
         JOIN transactions t ON t.id = e.entryable_id \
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
}

/// One row of the list as the template shows it. `amount` is the sign the user reads: Sure
/// displays `-entry.amount`, so an outflow (stored positive) shows negative.
pub struct TransactionRow {
    pub id: String,
    pub name: String,
    pub date: String,
    pub account_name: String,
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
        "SELECT e.id, e.name, e.date, e.amount, e.currency, e.excluded, a.name AS account_name",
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
            amount: amount_text(-row.amount, row.currency.as_deref()),
            excluded: row.excluded,
        })
        .collect();
    Ok((total.max(0) as u64, rows))
}

fn amount_text(amount: Decimal, currency: Option<&str>) -> String {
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

    let mut pagination = Pagination::new(pagy).path("/transactions");
    for (key, value) in filters.query_pairs() {
        pagination = pagination.param(&key, value);
    }
    pagination = pagination.param("per_page", per_page);

    let view = IndexView {
        title: t("transactions.index.title"),
        search_placeholder: t("transactions.searches.form.search_placeholder"),
        start_date_label: t("transactions.searches.filters.date_filter.start_date"),
        end_date_label: t("transactions.searches.filters.date_filter.end_date"),
        accounts_label: t("transactions.searches.form.account_filter"),
        types_label: t("transactions.searches.form.type_filter"),
        apply_label: t("transactions.searches.form.apply"),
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
            (TypeFilter::Expense, "transactions.index.types.expense"),
            (TypeFilter::Income, "transactions.index.types.income"),
            (TypeFilter::Transfer, "transactions.index.types.transfer"),
        ]
        .into_iter()
        .map(|(kind, label_key)| TypeOption {
            value: kind.as_str(),
            label: ui::i18n::t(label_key),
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
    search_placeholder: String,
    start_date_label: String,
    end_date_label: String,
    accounts_label: String,
    types_label: String,
    apply_label: String,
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
