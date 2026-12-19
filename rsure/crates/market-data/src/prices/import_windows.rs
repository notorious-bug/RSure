//! `Security::Price::ImportWindows`: the dates each security an account holds or traded needs
//! prices for. TASK C fills this in.

use std::collections::BTreeMap;

use chrono::NaiveDate;
use kernel::db::Db;
use uuid::Uuid;

/// `ImportWindows::Window`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Window {
    pub start_date: NaiveDate,
    pub end_date: NaiveDate,
}

impl Window {
    /// `Window#merge`: the span covering both.
    pub fn merge(self, other: Option<Window>) -> Window {
        match other {
            None => self,
            Some(other) => Window {
                start_date: self.start_date.min(other.start_date),
                end_date: self.end_date.max(other.end_date),
            },
        }
    }
}

/// `Security::Price::ImportWindows.new(account, today:).to_h`: security id → window.
pub async fn for_account(
    _db: &Db,
    _account_id: Uuid,
    _today: NaiveDate,
) -> anyhow::Result<BTreeMap<Uuid, Window>> {
    Ok(BTreeMap::new())
}
