//! The account list in the sidebar (Sure's `accounts/_account_sidebar_tabs`): three tabs, assets,
//! debts and all, each with the account groups of its classification.

use askama::Template;
use kernel::AppState;
use kernel::hooks::LayoutContext;
use kernel::money::Money;
use rust_decimal::Decimal;
use ui::ds::controls::Tabs;
use ui::helpers::totals_by_currency;
use ui::html::Html;
use ui::i18n::t;

use crate::accounts::{AccountSummary, visible_for_family};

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
    let accounts = visible_for_family(&state.db, context.family_id).await?;
    Ok(sidebar_html(&accounts, context.mobile).0)
}

/// The sidebar markup. Every id carries `-mobile` in the mobile overlay, so the page never has
/// two elements with the same id.
pub fn sidebar_html(accounts: &[AccountSummary], mobile: bool) -> Html {
    let suffix = if mobile { "-mobile" } else { "" };
    let tabs = Tabs::new("all")
        .session_key("account_sidebar_tab")
        .testid("account-sidebar-tabs")
        .button("all", &t("accounts.sidebar.tabs.all"))
        .button("asset", &t("accounts.sidebar.tabs.assets"))
        .button("liability", &t("accounts.sidebar.tabs.debts"))
        .panel("asset", panel(accounts, "asset", "asset", suffix))
        .panel(
            "liability",
            panel(accounts, "liability", "liability", suffix),
        )
        .panel("all", panel(accounts, "all", "", suffix))
        .render();
    Html::raw(format!(
        "<div id=\"account-sidebar-tabs{suffix}\">{}</div>",
        tabs.0
    ))
}

/// One tab's content: the groups of its classification (`""` for all).
fn panel(accounts: &[AccountSummary], tab: &str, classification: &str, suffix: &str) -> Html {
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
        let group = GroupView::new(tab, key, &group_accounts, suffix);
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
    accounts: Vec<AccountLine>,
}

struct AccountLine {
    id: String,
    name: String,
    balance: String,
}

impl GroupView {
    fn new(tab: &str, key: &str, accounts: &[&AccountSummary], suffix: &str) -> Self {
        let monies: Vec<Money> = accounts
            .iter()
            .filter_map(|a| Money::try_new(a.balance, &a.currency).ok())
            .collect();
        let group_key = snake_case(key);
        GroupView {
            dom_id: format!("{tab}-group-{group_key}{suffix}"),
            name: t(&format!("accounts.types.{group_key}")),
            total: totals_by_currency(&monies, ", ", false),
            accounts: accounts
                .iter()
                .map(|a| AccountLine {
                    id: a.id.to_string(),
                    name: a.name.clone(),
                    balance: money_text(a.balance, &a.currency),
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
