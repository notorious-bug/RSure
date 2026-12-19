//! `Security::Price::Importer`. TASK C fills this in.

use std::sync::Arc;

use chrono::NaiveDate;
use kernel::db::Db;
use kernel::models::Security;

use crate::provider::SecurityProvider;

/// `Security::Price::Importer`.
pub struct PriceImporter {
    pub security: Security,
    pub provider: Arc<dyn SecurityProvider>,
    pub start_date: NaiveDate,
    pub end_date: NaiveDate,
    pub clear_cache: bool,
    /// `provider_error`: the provider's error message when its fetch failed.
    pub provider_error: Option<String>,
}

impl PriceImporter {
    pub fn new(
        security: Security,
        provider: Arc<dyn SecurityProvider>,
        start_date: NaiveDate,
        end_date: NaiveDate,
        clear_cache: bool,
    ) -> Self {
        Self {
            security,
            provider,
            start_date,
            end_date,
            clear_cache,
            provider_error: None,
        }
    }

    /// `import_provider_prices`: the number of rows upserted.
    pub async fn import_provider_prices(&mut self, _db: &Db) -> anyhow::Result<usize> {
        Ok(0)
    }
}
