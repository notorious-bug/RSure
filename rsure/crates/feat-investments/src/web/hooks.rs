//! The kernel hooks this crate fills: the Holdings account tab (Sure's `investments/tabs/_holdings`)
//! and the activity feed's trade rows (Sure's `trades/_trade`). The tab itself is a lazy turbo frame;
//! the list loads from `GET /holdings` when the tab opens.

use kernel::AppState;
use kernel::hooks::{AccountContext, AccountTab, Hooks};
use kernel::models::AccountableType;

use crate::web::holdings::views;
use crate::web::trade_rows;

pub fn register(hooks: &mut Hooks) {
    hooks.add_account_tab(
        &[AccountableType::Investment],
        AccountTab::new("holdings", "accounts.show.tabs.holdings", 1, render),
    );
    hooks.set_activity_row("Trade", trade_rows::render);
}

async fn render(_state: AppState, context: AccountContext) -> anyhow::Result<String> {
    Ok(views::tab_frame(context.account_id).0)
}
