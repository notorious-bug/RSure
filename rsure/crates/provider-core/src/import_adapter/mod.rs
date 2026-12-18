//! Port of Sure's `Account::ProviderImportAdapter`: the one way a provider writes entries,
//! holdings and balances onto an account. Only the methods Interactive Brokers calls are
//! ported: [`ImportAdapter::import_transaction`], [`ImportAdapter::import_trade`],
//! [`ImportAdapter::import_holding`] and [`ImportAdapter::update_balance`].
//!
//! Every method runs in the caller's transaction (Sure's `Account.transaction`), and none of
//! them requests an account sync: the provider syncer schedules one per account at the end.

mod holding;
mod trade;
mod transaction;

pub use holding::{FutureHoldings, ImportHolding};
pub use trade::ImportTrade;
pub use transaction::{HeuristicMatching, ImportTransaction};

use kernel::models::{Account, Entry};
use uuid::Uuid;

/// Why an import was refused: Sure raises `ArgumentError` for these.
#[derive(Debug, thiserror::Error)]
pub enum ImportError {
    #[error("{0}")]
    Invalid(String),
    #[error(transparent)]
    Db(#[from] sqlx::Error),
}

/// An entry the import left alone, for the sync's skip stats (`record_skip`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkippedEntry {
    pub id: Uuid,
    pub name: String,
    pub reason: String,
    pub external_id: Option<String>,
    pub account_name: Option<String>,
}

/// One adapter per account, as in Sure.
#[derive(Debug, Clone)]
pub struct ImportAdapter {
    account: Account,
    skipped_entries: Vec<SkippedEntry>,
}

impl ImportAdapter {
    pub fn new(account: Account) -> Self {
        Self {
            account,
            skipped_entries: Vec::new(),
        }
    }

    pub fn account(&self) -> &Account {
        &self.account
    }

    pub fn skipped_entries(&self) -> &[SkippedEntry] {
        &self.skipped_entries
    }

    pub fn reset_skipped_entries(&mut self) {
        self.skipped_entries.clear();
    }

    /// Why a stored entry must not be overwritten, if it must not (`determine_skip_reason`).
    pub fn determine_skip_reason(entry: &Entry) -> Option<&'static str> {
        if entry.excluded {
            Some("excluded")
        } else if entry.user_modified {
            Some("user_modified")
        } else if entry.import_locked {
            Some("import_locked")
        } else {
            None
        }
    }

    fn record_skip(&mut self, entry: &Entry, reason: &str) {
        self.skipped_entries.push(SkippedEntry {
            id: entry.id,
            name: entry.name.clone(),
            reason: reason.to_string(),
            external_id: entry.external_id.clone(),
            account_name: self.account.name.clone(),
        });
    }
}
