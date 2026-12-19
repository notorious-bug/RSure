//! `IbkrItem` and `IbkrAccount`: one row per connection (a Flex query id and token) and one per IBKR
//! account its statements carry. The row types are the shared contract; the functions on them live
//! in [`item`] and [`account`].
//!
//! Credentials decrypt as they are read (`query_id` deterministic, `token` random). The jsonb
//! payload columns are stored in Rails' encrypted form when encryption is on: decrypt them with
//! [`provider_core::encrypted::EncryptedJson::from_column`] after loading, and encrypt with
//! `to_column` before writing, so Sure reads the same rows.

pub mod account;
pub mod item;

use chrono::{NaiveDate, NaiveDateTime};
use provider_core::encrypted::{DeterministicText, RandomText};
use rust_decimal::Decimal;
use serde_json::Value;
use uuid::Uuid;

/// `AccountProvider.provider_type` of an IBKR account link.
pub const PROVIDER_TYPE: &str = "IbkrAccount";
/// `entries.source` and `holdings` source of everything IBKR imports.
pub const SOURCE: &str = "ibkr";

/// `ibkr_items.status`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemStatus {
    Good,
    RequiresUpdate,
}

impl ItemStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Good => "good",
            Self::RequiresUpdate => "requires_update",
        }
    }
}

/// Row of `ibkr_items`, with credentials decrypted and `raw_payload` as stored.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct IbkrItem {
    pub id: Uuid,
    pub family_id: Uuid,
    pub name: Option<String>,
    pub pending_account_setup: bool,
    pub query_id: Option<DeterministicText>,
    pub token: Option<RandomText>,
    pub raw_payload: Option<Value>,
    pub scheduled_for_deletion: Option<bool>,
    pub status: Option<String>,
    pub created_at: NaiveDateTime,
    pub updated_at: NaiveDateTime,
}

/// Row of `ibkr_accounts`, with the payload columns as stored.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct IbkrAccount {
    pub id: Uuid,
    pub ibkr_item_id: Uuid,
    pub ibkr_account_id: Option<String>,
    pub name: Option<String>,
    pub currency: Option<String>,
    pub current_balance: Option<Decimal>,
    pub cash_balance: Option<Decimal>,
    pub institution_metadata: Option<Value>,
    pub report_date: Option<NaiveDate>,
    pub raw_holdings_payload: Option<Value>,
    pub raw_activities_payload: Option<Value>,
    pub raw_cash_report_payload: Option<Value>,
    pub raw_equity_summary_payload: Value,
    pub last_holdings_sync: Option<NaiveDateTime>,
    pub last_activities_sync: Option<NaiveDateTime>,
    pub created_at: NaiveDateTime,
    pub updated_at: NaiveDateTime,
}
