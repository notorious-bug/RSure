//! Sure's `AccountOrder`: the orders the account list can be sorted by, the user's stored manual
//! order they apply, and the sort itself (Sure's `BalanceSheet#sorted`).

use std::collections::HashMap;

use kernel::db::Db;
use kernel::name_sort_key::{accountable_group, name_sort_key};
use serde_json::Value;
use uuid::Uuid;

use crate::accounts::AccountSummary;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountOrder {
    NameAsc,
    NameDesc,
    BalanceAsc,
    BalanceDesc,
    Manual,
}

impl AccountOrder {
    /// Every order, in the order the bar offers them.
    pub const ALL: [AccountOrder; 5] = [
        AccountOrder::NameAsc,
        AccountOrder::NameDesc,
        AccountOrder::BalanceAsc,
        AccountOrder::BalanceDesc,
        AccountOrder::Manual,
    ];

    /// `AccountOrder.default`.
    pub const DEFAULT: AccountOrder = AccountOrder::NameAsc;

    /// The key a URL and `users.default_account_order` store.
    pub fn key(self) -> &'static str {
        match self {
            AccountOrder::NameAsc => "name_asc",
            AccountOrder::NameDesc => "name_desc",
            AccountOrder::BalanceAsc => "balance_asc",
            AccountOrder::BalanceDesc => "balance_desc",
            AccountOrder::Manual => "manual",
        }
    }

    pub fn parse(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|order| order.key() == key)
    }

    /// The locale key of the order's label, as Sure's `account_order.<key>.label`.
    pub fn label_key(self) -> String {
        format!("account_order.{}.label", self.key())
    }
}

/// The user's drag-and-drop order (`preferences.manual_account_order`): each saved account's
/// position within its group.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ManualOrder(HashMap<Uuid, usize>);

impl ManualOrder {
    /// Reads every group's ordered ids from `preferences`. Values that are not ids are skipped.
    pub fn from_preferences(preferences: &Value) -> Self {
        let mut positions = HashMap::new();
        let groups = preferences
            .get("manual_account_order")
            .and_then(Value::as_object);
        for ids in groups.into_iter().flat_map(|groups| groups.values()) {
            let Some(ids) = ids.as_array() else { continue };
            for (position, id) in ids.iter().enumerate() {
                if let Some(id) = id.as_str().and_then(|id| Uuid::parse_str(id).ok()) {
                    positions.insert(id, position);
                }
            }
        }
        ManualOrder(positions)
    }

    fn position(&self, id: Uuid) -> Option<usize> {
        self.0.get(&id).copied()
    }
}

/// The user's saved order and manual positions.
pub async fn load(db: &Db, user_id: Uuid) -> sqlx::Result<(AccountOrder, ManualOrder)> {
    let (default, preferences): (Option<String>, Value) =
        sqlx::query_as("SELECT default_account_order, preferences FROM users WHERE id = $1")
            .bind(user_id)
            .fetch_one(db)
            .await?;
    let order = default
        .as_deref()
        .and_then(AccountOrder::parse)
        .unwrap_or(AccountOrder::DEFAULT);
    Ok((order, ManualOrder::from_preferences(&preferences)))
}

/// Sorts `accounts` in `order`. Name and balance sort by value, the id breaking ties, and the
/// descending orders reverse the ascending ones. Manual puts the saved accounts first in their
/// saved positions, then the rest by name.
pub fn sort(accounts: &mut [AccountSummary], order: AccountOrder, manual: &ManualOrder) {
    match order {
        AccountOrder::NameAsc => {
            accounts.sort_by_key(|account| (name_sort_key(Some(&account.name)), account.id))
        }
        AccountOrder::NameDesc => {
            accounts.sort_by_key(|account| (name_sort_key(Some(&account.name)), account.id));
            accounts.reverse();
        }
        AccountOrder::BalanceAsc => accounts.sort_by_key(|account| (account.balance, account.id)),
        AccountOrder::BalanceDesc => {
            accounts.sort_by_key(|account| (account.balance, account.id));
            accounts.reverse();
        }
        AccountOrder::Manual => accounts.sort_by_key(|account| {
            let position = manual.position(account.id);
            (
                accountable_group(&account.accountable_type),
                position.is_none(),
                position.unwrap_or(0),
                name_sort_key(Some(&account.name)),
                account.id,
            )
        }),
    }
}
