//! The account page's activity tab (Sure's `accounts/show/_activity` and `UI::Account::ActivityFeed`):
//! the search box, the Filter menu, the active filters as removable badges, and the account's
//! transactions and balance updates, newest first, paged and grouped by day. Each day shows its
//! end-of-day balance: the materialized `balances` row, or a projection for a future date that has
//! none. It is registered with the account-tab hook, so feat-accounts shows it on the account page
//! without knowing about it.

use std::collections::{HashMap, HashSet};

use askama::Template;
use chrono::{DateTime, NaiveDate, Utc};
use kernel::AppState;
use kernel::hooks::{AccountContext, AccountTab, ActivityRowContext, Hooks};
use kernel::models::AccountableType;
use rust_decimal::Decimal;
use sqlx::{Postgres, QueryBuilder};
use ui::ds::pill::Pill;
use ui::html::{Attrs, Html, button_to, escape, link_to};
use ui::i18n::t;
use ui::icons::icon;
use ui::pagination::{Pagination, Pagy};
use uuid::Uuid;

use crate::account_search::{self, AccountRow};
use crate::index::{self, Filters, amount_text, paging};
use crate::per_page;

pub fn register(hooks: &mut Hooks) {
    hooks.add_account_tab(
        AccountableType::ALL,
        AccountTab::new("activity", "accounts.show.tabs.activity", 0, render),
    );
}

/// Sure's `Account#balance_type` of `:non_cash`: their feed has no scheduled-flow projection, and
/// a linked one does not hide their balance updates.
pub(crate) const NON_CASH_TYPES: [&str; 5] = [
    "Property",
    "Vehicle",
    "OtherAsset",
    "Loan",
    "OtherLiability",
];

/// Liabilities owe more as their balance grows, so a scheduled charge adds to it.
const LIABILITY_TYPES: [&str; 3] = ["CreditCard", "Loan", "OtherLiability"];

struct Row {
    id: String,
    name: String,
    amount: String,
    /// Where the name links to; a balance update links to its valuation page.
    href: String,
    /// The category cell of a transaction, shown beside the name on wide screens.
    category: Html,
    /// The "Transfer?" hint of a transaction with a counterpart, empty otherwise.
    hint: Html,
    /// The row's markup when a crate renders the entry's type (a trade), empty for the plain row.
    rendered: Html,
}

/// The links a feed row can carry: the transfers its legs belong to and the transactions with a
/// "Transfer?" hint.
struct Links<'a> {
    transfers: &'a HashMap<Uuid, Uuid>,
    hinted: &'a HashSet<Uuid>,
    /// Sure's `transactions/_transfer_match` for each leg of a transfer, pending or confirmed.
    matches: &'a HashMap<Uuid, Html>,
    /// The markup of the trade rows, by entry id, as the activity-row renderer gave it.
    trade_rows: &'a HashMap<Uuid, Html>,
}

/// A day's Balance row, as Sure's `ActivityFeedData` reads it: the end-of-day total and its cash
/// and non-cash parts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DayBalance {
    pub end_balance: Decimal,
    pub end_cash_balance: Decimal,
    pub end_non_cash_balance: Decimal,
}

/// One day of the feed, as Sure's `entry_group`: the long date, the number of entries, the day's
/// total per currency with the sign the user reads, and the end-of-day balance.
pub struct Day {
    /// The day the group is for.
    pub day: NaiveDate,
    date: String,
    count: usize,
    totals: Vec<String>,
    balance: String,
    /// The day's Balance row, None when the day has none (a projection, or no balance data).
    pub balance_detail: Option<DayBalance>,
    projected: bool,
    /// The day has no Balance row, so its note says there is no balance data for the date.
    balance_missing: bool,
    rows: Vec<Row>,
}

#[derive(Template)]
#[template(path = "activity/account.html")]
struct ActivityView {
    frame_id: String,
    account_id: String,
    title: String,
    search: String,
    search_placeholder: String,
    chart_fields: Html,
    popover: Html,
    badges: Html,
    days: Vec<Day>,
    projected_label: String,
    no_balance_label: String,
    pagination: Html,
    no_entries_label: String,
    date_label: String,
    amount_label: String,
    balance_label: String,
}

/// One page of an account's feed: its days, newest first, and the paging the view renders with them.
pub struct Feed {
    pub days: Vec<Day>,
    /// Whether the account is linked to a provider, which changes its balance and its names.
    pub linked: bool,
    total: i64,
    page: u32,
    per_page_size: u32,
    query: Vec<(String, String)>,
}

/// `id, date, name, amount, currency, entryable_type, transaction kind, entryable id, category name`.
type Entry = (
    Uuid,
    NaiveDate,
    String,
    Decimal,
    String,
    String,
    Option<String>,
    Uuid,
    Option<String>,
);

/// Sure's `Transaction::TRANSFER_KINDS`: left out of a day's totals, as Sure's calculate_total does.
const TRANSFER_KINDS: [&str; 4] = [
    "funds_movement",
    "cc_payment",
    "loan_payment",
    "investment_contribution",
];

async fn render(state: AppState, context: AccountContext) -> anyhow::Result<String> {
    render_at(state, context, Utc::now()).await
}

/// The user's balance-update preference, and whether this view asks for them (`q[balance_updates]`).
/// The preference shows them for good, as Settings > Preferences does.
pub(crate) async fn preference(
    state: &AppState,
    user_id: Option<Uuid>,
    query: &[(String, String)],
) -> sqlx::Result<(bool, bool)> {
    let always_shown = match user_id {
        Some(user_id) => sqlx::query_scalar(
            "SELECT COALESCE(preferences->>'show_balance_updates' = 'true', false) FROM users WHERE id = $1",
        )
        .bind(user_id)
        .fetch_optional(&state.db)
        .await?
        .unwrap_or(false),
        None => false,
    };
    let this_view = account_search::value(query, "q[balance_updates]") == Some("show");
    Ok((always_shown, this_view))
}

/// The activity tab with the clock given: "today" is the family's local date at `now`, as WS-12's
/// schedule uses it, so a projection starts after the family's today rather than UTC's.
pub async fn render_at(
    state: AppState,
    context: AccountContext,
    now: DateTime<Utc>,
) -> anyhow::Result<String> {
    let Some(feed) = feed_at(state, context.clone(), now).await? else {
        return Ok(String::new());
    };
    let linked = feed.linked;

    let mut pagination =
        Pagination::new(Pagy::new(feed.total as u64, feed.page, feed.per_page_size))
            .path(&format!("/accounts/{}", context.account_id))
            .param("tab", "activity");
    for (key, value) in feed
        .query
        .iter()
        .filter(|(key, _)| key != "page" && key != "tab")
    {
        pagination = pagination.param(key, value);
    }

    let view = ActivityView {
        frame_id: format!("entries_account_{}", context.account_id),
        account_id: context.account_id.to_string(),
        title: t("accounts.show.activity.title"),
        search: account_search::value(&context.query, "q[search]")
            .unwrap_or_default()
            .to_string(),
        search_placeholder: t("accounts.show.activity.search.placeholder"),
        chart_fields: chart_fields(&context.query),
        popover: filter_popover(&context, linked),
        badges: badges_html(&context, linked),
        days: feed.days,
        projected_label: t("UI.account.activity_date.projected"),
        no_balance_label: t("UI.account.activity_date.no_balance_data"),
        pagination: pagination.render(),
        no_entries_label: t("accounts.show.activity.no_entries"),
        date_label: t("accounts.show.activity.date"),
        amount_label: t("accounts.show.activity.amount"),
        balance_label: t("accounts.show.activity.balance"),
    };
    Ok(view.render()?)
}

/// The account's feed for the page the request asks for, with the clock given. None when the
/// account is not one of the family's.
pub async fn feed_at(
    state: AppState,
    context: AccountContext,
    now: DateTime<Utc>,
) -> anyhow::Result<Option<Feed>> {
    let timezone: Option<String> =
        sqlx::query_scalar("SELECT timezone FROM families WHERE id = $1")
            .bind(context.family_id)
            .fetch_optional(&state.db)
            .await?
            .flatten();
    let today = kernel::period::today_in_at(timezone.as_deref().unwrap_or(""), now);

    let Some(account) =
        account_search::account_row(&state, context.family_id, context.account_id).await?
    else {
        return Ok(None);
    };
    let AccountRow {
        accountable_type,
        currency,
        balance,
        linked,
    } = account;

    // Sure's Account#hides_balance_updates_by_default? and show_balance_updates?: a linked account
    // that is not non-cash hides its reconciliation balance updates, unless the user's preference
    // or this view's filter shows them.
    let non_cash = NON_CASH_TYPES.contains(&accountable_type.as_str());
    let hides_by_default = linked && !non_cash;
    let (always_shown, this_view) = preference(&state, context.user_id, &context.query).await?;
    let hide_balance_updates = hides_by_default && !always_shown && !this_view;

    // The page size: the one in the request (remembered), else the one remembered on the session.
    let explicit_per_page = account_search::value(&context.query, "per_page").is_some();
    let mut query = context.query.clone();
    if !explicit_per_page
        && let Some(remembered) = per_page::remembered(&state, context.session_id).await?
    {
        query.push(("per_page".to_string(), remembered));
    }
    let (page, per_page_size) = paging(&query);
    if explicit_per_page {
        per_page::remember(&state, context.session_id, per_page_size).await?;
    }

    let filters = account_search::activity_filters(&context.query, linked);
    let mut count = QueryBuilder::<Postgres>::new("SELECT COUNT(*)");
    push_scope(&mut count, &context, &filters, linked, hide_balance_updates);
    let total: i64 = count.build_query_scalar().fetch_one(&state.db).await?;

    let mut list = QueryBuilder::<Postgres>::new(
        "SELECT e.id, e.date, e.name, e.amount, e.currency, e.entryable_type, t.kind, \
         e.entryable_id, c.name",
    );
    push_scope(&mut list, &context, &filters, linked, hide_balance_updates);
    list.push(" ORDER BY e.date DESC, e.created_at DESC, e.id DESC LIMIT ")
        .push_bind(i64::from(per_page_size))
        .push(" OFFSET ")
        .push_bind((i64::from(page) - 1) * i64::from(per_page_size));
    let entries: Vec<Entry> = list.build_query_as().fetch_all(&state.db).await?;

    // A trade's row belongs to the crate that reads trades, so it comes from the activity-row hook.
    // A trade no crate renders keeps the plain row.
    let mut trade_rows: HashMap<Uuid, Html> = HashMap::new();
    for entry in entries.iter().filter(|entry| entry.5 == "Trade") {
        let row = ActivityRowContext {
            family_id: context.family_id,
            account_id: context.account_id,
            entry_id: entry.0,
            entryable_id: entry.7,
            today,
        };
        if let Some(markup) = state
            .hooks
            .render_activity_row(state.clone(), "Trade", row)
            .await
        {
            trade_rows.insert(entry.0, Html::raw(markup?));
        }
    }

    // The materialized end-of-day balances of the days on this page, in the account's currency.
    let dates: Vec<NaiveDate> = entries.iter().map(|entry| entry.1).collect();
    let balances: HashMap<NaiveDate, DayBalance> =
        sqlx::query_as::<_, (NaiveDate, Decimal, Decimal, Decimal)>(
            "SELECT date, end_balance, end_cash_balance, end_non_cash_balance FROM balances \
         WHERE account_id = $1 AND currency = $2 AND date = ANY($3)",
        )
        .bind(context.account_id)
        .bind(&currency)
        .bind(&dates)
        .fetch_all(&state.db)
        .await?
        .into_iter()
        .map(
            |(date, end_balance, end_cash_balance, end_non_cash_balance)| {
                (
                    date,
                    DayBalance {
                        end_balance,
                        end_cash_balance,
                        end_non_cash_balance,
                    },
                )
            },
        )
        .collect();

    // A future date with no balance row is projected: today's balance plus the scheduled entries
    // through that date. Sure's ActivityFeedData#projected_balance_money_for.
    let liability = LIABILITY_TYPES.contains(&accountable_type.as_str());
    let flows: Vec<(NaiveDate, Decimal)> = if non_cash && !liability {
        Vec::new()
    } else {
        scheduled_flows(&state, context.account_id, &currency, today, liability).await?
    };
    let current = balance.unwrap_or(Decimal::ZERO);

    // The transfers the page's transactions are legs of (Sure's `transfers_by_date`): a leg's row
    // links to its transfer.
    let transaction_ids: Vec<Uuid> = entries
        .iter()
        .filter(|entry| entry.5 == "Transaction")
        .map(|entry| entry.7)
        .collect();
    let transfers: HashMap<Uuid, Uuid> = sqlx::query_as::<_, (Uuid, Uuid)>(
        "SELECT legs.leg, tr.id FROM transfers tr \
         CROSS JOIN LATERAL (VALUES (tr.inflow_transaction_id), (tr.outflow_transaction_id)) AS legs(leg) \
         WHERE legs.leg = ANY($1)",
    )
    .bind(&transaction_ids)
    .fetch_all(&state.db)
    .await?
    .into_iter()
    .collect();

    // Sure's `@transfer_hint_transaction_ids`: the page's transactions that have a "Transfer?"
    // counterpart. A transaction already a leg of a transfer shows its transfer instead.
    let hinted: HashSet<Uuid> = {
        let mut conn = state.db.acquire().await?;
        feat_transfers::candidates::transaction_ids_with_transfer_candidates(
            &mut conn,
            context.family_id,
            &transaction_ids,
        )
        .await?
    };

    let mut grouped: Vec<(NaiveDate, Vec<Entry>)> = Vec::new();
    for entry in entries {
        match grouped.last_mut() {
            Some((date, group)) if *date == entry.1 => group.push(entry),
            _ => grouped.push((entry.1, vec![entry])),
        }
    }

    let mut matches: HashMap<Uuid, Html> = HashMap::new();
    for transaction_id in transfers.keys() {
        let partial = feat_transfers::transfer_match_partial::TransactionTransferMatch {
            transaction_id: *transaction_id,
        };
        matches.insert(
            *transaction_id,
            partial.render(&state.db, context.family_id).await?,
        );
    }
    let links = Links {
        transfers: &transfers,
        hinted: &hinted,
        matches: &matches,
        trade_rows: &trade_rows,
    };
    let days = grouped
        .into_iter()
        .map(|(date, group)| {
            let balance_detail = balances.get(&date).copied();
            let projected = if balance_detail.is_none() && date > today {
                let through: Decimal = flows
                    .iter()
                    .filter(|(flow_date, _)| *flow_date <= date)
                    .map(|(_, amount)| amount)
                    .sum();
                Some(current + through)
            } else {
                None
            };
            let shown = balance_detail
                .map(|detail| detail.end_balance)
                .or(projected)
                .unwrap_or(Decimal::ZERO);
            day(
                date,
                group,
                amount_text(shown, Some(currency.as_str())),
                projected.is_some(),
                balance_detail,
                linked,
                &links,
            )
        })
        .collect();

    Ok(Some(Feed {
        days,
        linked,
        total,
        page,
        per_page_size,
        query,
    }))
}

/// The scope of the feed: the account's transactions and balance updates that the filters keep.
/// Categories, merchants and types apply to transactions only, so they leave balance updates out.
fn push_scope(
    qb: &mut QueryBuilder<Postgres>,
    context: &AccountContext,
    filters: &Filters,
    linked: bool,
    hide_balance_updates: bool,
) {
    let _ = linked;
    qb.push(
        " FROM entries e \
         JOIN accounts a ON a.id = e.account_id \
         LEFT JOIN transactions t ON t.id = e.entryable_id AND e.entryable_type = 'Transaction' \
         LEFT JOIN valuations v ON v.id = e.entryable_id AND e.entryable_type = 'Valuation' \
         LEFT JOIN categories c ON c.id = t.category_id \
         LEFT JOIN merchants m ON m.id = t.merchant_id \
         WHERE a.family_id = ",
    )
    .push_bind(context.family_id)
    .push(" AND e.account_id = ")
    .push_bind(context.account_id)
    .push(" AND e.entryable_type IN ('Transaction', 'Valuation', 'Trade')");
    if !filters.types.is_empty() || !filters.categories.is_empty() || !filters.merchants.is_empty()
    {
        qb.push(" AND e.entryable_type = 'Transaction'");
    }
    index::push_filter_predicates(qb, context.family_id, filters);
    if hide_balance_updates {
        qb.push(" AND NOT (e.entryable_type = 'Valuation' AND v.kind = 'reconciliation')");
    }
}

/// The account's scheduled transactions (future-dated), with the sign they have on the balance:
/// an outflow lowers an asset and raises a liability.
async fn scheduled_flows(
    state: &AppState,
    account_id: Uuid,
    currency: &str,
    today: NaiveDate,
    liability: bool,
) -> anyhow::Result<Vec<(NaiveDate, Decimal)>> {
    let rows: Vec<(NaiveDate, Decimal)> = sqlx::query_as(
        "SELECT e.date, e.amount FROM entries e \
         WHERE e.account_id = $1 AND e.entryable_type = 'Transaction' \
           AND e.date > $2 AND e.currency = $3 \
         ORDER BY e.date",
    )
    .bind(account_id)
    .bind(today)
    .bind(currency)
    .fetch_all(&state.db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(date, amount)| (date, if liability { amount } else { -amount }))
        .collect())
}

/// Builds one day. Sure's `totals_by_currency(negate: true)`: each currency's sum of the stored
/// amounts, negated, so money out reads negative.
fn day(
    date: NaiveDate,
    group: Vec<Entry>,
    balance: String,
    projected: bool,
    balance_detail: Option<DayBalance>,
    linked: bool,
    links: &Links,
) -> Day {
    // Sure's totals_by_currency: one group per currency in the order it first appears, each keeping
    // its currency even when every entry in it is a transfer.
    let mut totals: Vec<(String, Decimal)> = Vec::new();
    let mut rows = Vec::with_capacity(group.len());
    for (id, _, name, amount, currency, entryable, kind, entryable_id, category) in group.iter() {
        let index = match totals.iter().position(|(code, _)| code == currency) {
            Some(index) => index,
            None => {
                totals.push((currency.clone(), Decimal::ZERO));
                totals.len() - 1
            }
        };
        let transfer = kind
            .as_deref()
            .is_some_and(|kind| TRANSFER_KINDS.contains(&kind));
        if !transfer {
            totals[index].1 -= amount;
        }
        let kind = entryable.as_str();
        // A transaction shows the way the index does: money out is negative. A balance update
        // shows the balance itself, and a linked account's reads as its synced balance.
        let (shown, href, name) = if kind == "Transaction" {
            // Sure's `_transaction` opens a transfer's leg as the transfer.
            let linked_transfer = links.transfers.get(entryable_id).filter(|_| transfer);
            let href = match linked_transfer {
                Some(transfer) => format!("/transfers/{transfer}"),
                None => format!("/transactions/{id}"),
            };
            (-amount, href, name.clone())
        } else if kind == "Trade" {
            // A trade's amount reads the way a transaction's does, and its row comes from the hook.
            (-amount, String::new(), name.clone())
        } else {
            let name = if linked {
                t("valuations.names.synced_balance")
            } else {
                name.clone()
            };
            (*amount, format!("/valuations/{id}"), name)
        };
        let category = if kind == "Transaction" {
            let label = category
                .clone()
                .unwrap_or_else(|| t("models.category.uncategorized"));
            Html::raw(format!(
                "<div class=\"hidden md:flex min-w-0\"><div id=\"category_menu_desktop_transaction_{entryable_id}\" class=\"min-w-0 overflow-hidden\"><button class=\"block w-full overflow-hidden text-left text-sm text-secondary\" data-testid=\"category-name\">{}</button></div></div>",
                escape(&label)
            ))
        } else {
            Html::default()
        };
        let hint = if let Some(partial) = links
            .matches
            .get(entryable_id)
            .filter(|_| kind == "Transaction")
        {
            partial.clone()
        } else if kind == "Transaction"
            && links.hinted.contains(entryable_id)
            && !links.transfers.contains_key(entryable_id)
        {
            transfer_hint(*id, *entryable_id)
        } else {
            Html::default()
        };
        let rendered = links.trade_rows.get(id).cloned().unwrap_or_default();
        rows.push(Row {
            id: id.to_string(),
            name,
            amount: amount_text(shown, Some(currency.as_str())),
            href,
            category,
            hint,
            rendered,
        });
    }
    Day {
        day: date,
        date: kernel::i18n::l_date(date, &t("date.formats.long")),
        count: group.len(),
        totals: totals
            .into_iter()
            .map(|(currency, total)| amount_text(total, Some(currency.as_str())))
            .collect(),
        balance,
        balance_detail,
        projected,
        balance_missing: balance_detail.is_none(),
        rows,
    }
}

/// Sure's `_transaction` hint: "Transfer?" links to the matcher for the entry, and a dismiss
/// button rejects the hint's pairs. The span is named after the transaction, as Sure's `dom_id` is.
fn transfer_hint(entry_id: Uuid, transaction_id: Uuid) -> Html {
    let pill = Pill::new()
        .label(&t("transactions.transaction.transfer_hint"))
        .tone("info")
        .marker(false)
        .icon("refresh-cw")
        .title(&t("transactions.transaction.transfer_hint_tooltip"))
        .render();
    let link = link_to(
        &format!("/transactions/{entry_id}/transfer_match/new"),
        &Attrs::new()
            .set("class", "hover:opacity-80")
            .set("data-turbo-frame", "modal"),
        &pill,
    );
    let dismiss = button_to(
        &format!("/transactions/{entry_id}/transfer_match"),
        "delete",
        &Attrs::new()
            .set(
                "class",
                "text-subdued hover:text-primary flex items-center justify-center cursor-pointer",
            )
            .set("title", t("transactions.transaction.transfer_hint_dismiss")),
        &icon("x"),
    );
    Html(format!(
        "<span id=\"transfer_hint_{transaction_id}\" class=\"flex shrink-0 items-center gap-1\">{}{}</span>",
        link.0, dismiss.0
    ))
}

/// The search's chart fields: the chart's range and view ride along, so the badges' clear links
/// keep a range dragged on the chart (Sure's `_activity` hidden fields).
fn chart_fields(query: &[(String, String)]) -> Html {
    let mut out = String::new();
    for name in ["start_date", "end_date", "chart_view"] {
        if let Some(value) = account_search::value(query, name).filter(|value| !value.is_empty()) {
            out.push_str(&format!(
                "<input type=\"hidden\" name=\"{name}\" value=\"{}\">",
                escape(value)
            ));
        }
    }
    Html::raw(out)
}

/// The Filter button and its popover, whose menu loads on open (Sure's `_activity`). Until then the
/// active filters ride along as hidden inputs, so a search typed first keeps them.
fn filter_popover(context: &AccountContext, linked: bool) -> Html {
    let _ = linked;
    let account = context.account_id;
    let search_pairs: Vec<(String, String)> = context
        .query
        .iter()
        .filter(|(key, _)| key.starts_with("q["))
        .cloned()
        .collect();
    let src = if search_pairs.is_empty() {
        format!("/accounts/{account}/activity_filters")
    } else {
        format!(
            "/accounts/{account}/activity_filters?{}",
            ui::html::to_query(&search_pairs)
        )
    };
    let hidden: String = active_filter_fields(&context.query)
        .iter()
        .map(|(name, value)| {
            format!(
                "<input type=\"hidden\" name=\"{}\" value=\"{}\">",
                escape(name),
                escape(value)
            )
        })
        .collect();
    let button = Attrs::new()
        .set("id", "activity-filters-button")
        .set("type", "button")
        .set("class", "btn btn--outline");
    let trigger = format!(
        "<button {}>{}{}</button>",
        button,
        icon("list-filter").0,
        escape(&t("accounts.show.activity.filter"))
    );
    Html::raw(format!(
        "<div data-controller=\"DS--popover\" class=\"relative\">{trigger}\
         <turbo-frame id=\"account-activity-filter-menu\" src=\"{}\" loading=\"lazy\" \
         data-action=\"turbo:frame-load->DS--popover#focusFirstElement\">{hidden}\
         <p class=\"p-3 text-sm text-secondary\">{}</p></turbo-frame></div>",
        escape(&src),
        escape(&t("transactions.searches.menu.loading"))
    ))
}

/// The query's filters as hidden inputs, the search itself left to the search box.
fn active_filter_fields(query: &[(String, String)]) -> Vec<(String, String)> {
    let has_amount =
        account_search::value(query, "q[amount]").is_some_and(|value| !value.is_empty());
    query
        .iter()
        .filter(|(key, value)| {
            key.starts_with("q[")
                && key != "q[search]"
                && key != "q[amount_operator]"
                && key != "q[account_ids][]"
                && key != "q[active_accounts_only]"
                && !value.is_empty()
        })
        .chain(
            query.iter().filter(|(key, value)| {
                key == "q[amount_operator]" && has_amount && !value.is_empty()
            }),
        )
        .cloned()
        .collect()
}

/// The badges of the active filters, as Sure's `#account-activity-filters` list.
fn badges_html(context: &AccountContext, linked: bool) -> Html {
    let badges = account_search::badges(context.account_id, &context.query, linked);
    let items: String = badges
        .iter()
        .map(|badge| account_search::badge_html(badge).0)
        .collect();
    Html::raw(format!(
        "<ul id=\"account-activity-filters\" class=\"flex items-center flex-wrap gap-2 mb-4\">{items}</ul>"
    ))
}
