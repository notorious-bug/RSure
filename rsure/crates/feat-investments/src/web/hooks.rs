//! The kernel hooks this crate fills: the Holdings account tab (Sure's `investments/tabs/_holdings`).
//! The tab itself is a lazy turbo frame; the list loads from `GET /holdings` when the tab opens.

use kernel::AppState;
use kernel::hooks::{AccountContext, AccountTab, Hooks};
use kernel::models::AccountableType;

use crate::web::holdings::views;

pub fn register(hooks: &mut Hooks) {
    hooks.add_account_tab(
        &[AccountableType::Investment],
        AccountTab::new("holdings", "accounts.show.tabs.holdings", 1, render),
    );
}

async fn render(_state: AppState, context: AccountContext) -> anyhow::Result<String> {
    Ok(views::tab_frame(context.account_id).0)
}
