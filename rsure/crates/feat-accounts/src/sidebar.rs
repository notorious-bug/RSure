//! The account list in the sidebar (Sure's `accounts/_account_sidebar_tabs`): three tabs, assets,
//! debts and all, each with the account groups of its classification.

use std::collections::HashMap;

use askama::Template;
use chrono::{DateTime, NaiveDate, Utc};
use engine_balances::chartable;
use kernel::AppState;
use kernel::db::Db;
use kernel::hooks::LayoutContext;
use kernel::i18n::current_locale;
use kernel::models::AccountableType;
use kernel::money::Money;
use kernel::period::today_in_at;
use rust_decimal::Decimal;
use ui::ds::controls::Tabs;
use ui::helpers::totals_by_currency;
use ui::html::Html;
use ui::i18n::{t, t_with};
use uuid::Uuid;

use crate::account_order::{self, AccountOrder};
use crate::accounts::{AccountSummary, visible_for_family};
use crate::sparkline::{group_account_ids, group_version};

/// Sure's `Accountable::TYPES` order, which the sidebar's groups follow.
const TYPE_ORDER: &[&str] = &[
    "Depository",
    "Investment",
    "Crypto",
    "Property",
    "Vehicle",
    "Loan",
    "OtherAsset",
    "CreditCard",
    "OtherLiability",
];

/// Renders `#account-sidebar-tabs` for the desktop sidebar, or its mobile twin.
pub async fn render(state: AppState, context: LayoutContext) -> anyhow::Result<String> {
    render_at(state, context, Utc::now()).await
}

/// The sidebar as it reads at `now`. Its sparkline URLs carry the versions of that day, so the
/// same data read on the next day names new URLs.
pub async fn render_at(
    state: AppState,
    context: LayoutContext,
    now: DateTime<Utc>,
) -> anyhow::Result<String> {
    let mut accounts = visible_for_family(&state.db, context.family_id).await?;
    let (order, manual) = account_order::load(&state.db, context.user_id).await?;
    account_order::sort(&mut accounts, order, &manual);
    let timezone: Option<String> =
        sqlx::query_scalar("SELECT timezone FROM families WHERE id = $1")
            .bind(context.family_id)
            .fetch_optional(&state.db)
            .await?
            .flatten();
    let today = today_in_at(timezone.as_deref().unwrap_or(""), now);
    let versions = SparklineVersions::load(&state.db, context.family_id, &accounts, today).await?;
    // Rows can be dragged into place only in the manual order (Sure's `sortable` groups).
    let sortable = order == AccountOrder::Manual;
    Ok(sidebar_html(&accounts, &versions, context.mobile, sortable).0)
}

/// The versions the sidebar's sparkline URLs carry: one per account, and one per group, keyed by
/// the group's key (`credit_card`). They are the versions the sparkline endpoints answer with, so
/// a browser that holds a URL reuses it until the data changes.
#[derive(Default)]
pub struct SparklineVersions {
    accounts: HashMap<Uuid, String>,
    groups: HashMap<String, String>,
}

impl SparklineVersions {
    async fn load(
        db: &Db,
        family_id: Uuid,
        accounts: &[AccountSummary],
        today: NaiveDate,
    ) -> sqlx::Result<Self> {
        let locale = current_locale();
        let ids: Vec<Uuid> = accounts.iter().map(|account| account.id).collect();
        let account_versions = chartable::sparkline_versions(db, &ids, today, &locale).await?;

        let mut groups = HashMap::new();
        for key in TYPE_ORDER {
            if !accounts
                .iter()
                .any(|account| account.accountable_type == *key)
            {
                continue;
            }
            let Some(kind) = AccountableType::parse(key) else {
                continue;
            };
            let group_ids = group_account_ids(db, family_id, kind).await?;
            let version = group_version(db, kind, &group_ids, today, &locale).await?;
            groups.insert(snake_case(key), version);
        }
        Ok(Self {
            accounts: account_versions,
            groups,
        })
    }

    fn account(&self, id: Uuid) -> &str {
        self.accounts.get(&id).map_or("", String::as_str)
    }

    fn group(&self, key: &str) -> &str {
        self.groups.get(key).map_or("", String::as_str)
    }
}

/// The sidebar markup. Every id carries `-mobile` in the mobile overlay, so the page never has
/// two elements with the same id.
pub fn sidebar_html(
    accounts: &[AccountSummary],
    versions: &SparklineVersions,
    mobile: bool,
    sortable: bool,
) -> Html {
    let suffix = if mobile { "-mobile" } else { "" };
    let tabs = Tabs::new("all")
        .session_key("account_sidebar_tab")
        .testid("account-sidebar-tabs")
        .button("all", &t("accounts.sidebar.tabs.all"))
        .button("asset", &t("accounts.sidebar.tabs.assets"))
        .button("liability", &t("accounts.sidebar.tabs.debts"))
        .panel(
            "asset",
            panel(accounts, versions, "asset", "asset", suffix, sortable),
        )
        .panel(
            "liability",
            panel(
                accounts,
                versions,
                "liability",
                "liability",
                suffix,
                sortable,
            ),
        )
        .panel(
            "all",
            panel(accounts, versions, "all", "", suffix, sortable),
        )
        .render();
    Html::raw(format!(
        "<div id=\"account-sidebar-tabs{suffix}\">{}</div>",
        tabs.0
    ))
}

/// One tab's content: the groups of its classification (`""` for all).
fn panel(
    accounts: &[AccountSummary],
    versions: &SparklineVersions,
    tab: &str,
    classification: &str,
    suffix: &str,
    sortable: bool,
) -> Html {
    let mut body = String::new();
    for key in TYPE_ORDER {
        let group_accounts: Vec<&AccountSummary> = accounts
            .iter()
            .filter(|a| a.accountable_type == *key)
            .filter(|a| classification.is_empty() || a.classification == classification)
            .collect();
        if group_accounts.is_empty() {
            continue;
        }
        let group = GroupView::new(tab, key, &group_accounts, versions, suffix, sortable);
        body.push_str(&group.render().unwrap_or_default());
    }
    Html::raw(body)
}

#[derive(Template)]
#[template(path = "accounts/sidebar_group.html")]
struct GroupView {
    dom_id: String,
    name: String,
    total: String,
    group_key: String,
    sparkline_src: String,
    /// The reorder URL of a sortable group (Sure's `reorder_accounts_path(group:)`).
    reorder_url: String,
    sortable: bool,
    handle_icon: String,
    accounts: Vec<AccountLine>,
}

struct AccountLine {
    id: String,
    name: String,
    balance: String,
    sparkline_src: String,
    handle_label: String,
    handle_hint: String,
}

impl GroupView {
    fn new(
        tab: &str,
        key: &str,
        accounts: &[&AccountSummary],
        versions: &SparklineVersions,
        suffix: &str,
        sortable: bool,
    ) -> Self {
        let monies: Vec<Money> = accounts
            .iter()
            .filter_map(|a| Money::try_new(a.balance, &a.currency).ok())
            .collect();
        let group_key = snake_case(key);
        GroupView {
            dom_id: format!("{tab}-group-{group_key}{suffix}"),
            name: t(&format!("accounts.types.{group_key}")),
            total: totals_by_currency(&monies, ", ", false),
            sparkline_src: format!(
                "/accountable_sparklines/{group_key}?v={}",
                versions.group(&group_key)
            ),
            reorder_url: format!("/accounts/reorder?group={group_key}"),
            sortable,
            handle_icon: ui::icons::icon("grip-vertical").0,
            group_key,
            accounts: accounts
                .iter()
                .map(|a| AccountLine {
                    id: a.id.to_string(),
                    name: a.name.clone(),
                    balance: money_text(a.balance, &a.currency),
                    sparkline_src: format!(
                        "/accounts/{}/sparkline?v={}",
                        a.id,
                        versions.account(a.id)
                    ),
                    handle_label: t_with(
                        "accounts.sidebar.reorder_account",
                        &[("account", &a.name)],
                    ),
                    handle_hint: t("accounts.sidebar.reorder_hint"),
                })
                .collect(),
        }
    }
}

fn money_text(amount: Decimal, currency: &str) -> String {
    Money::try_new(amount, currency)
        .map(|money| money.format())
        .unwrap_or_default()
}

/// `CreditCard` → `credit_card`, the key the locale files and the sidebar script use.
pub(crate) fn snake_case(class: &str) -> String {
    let mut out = String::new();
    for (i, c) in class.chars().enumerate() {
        if c.is_uppercase() {
            if i > 0 {
                out.push('_');
            }
            out.extend(c.to_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}
