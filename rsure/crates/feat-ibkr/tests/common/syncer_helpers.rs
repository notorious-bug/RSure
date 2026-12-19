#![allow(dead_code)]

//! Helpers for the syncer tests: a statement source that answers with a fixed result, a sync row
//! and its request, and reads of the item, sync and child-sync rows.

use chrono::NaiveDate;
use feat_ibkr::flex::StatementRange;
use feat_ibkr::flex::{FlexError, StatementSource};
use kernel::db::Db;
use kernel::hooks::ItemSyncRequest;
use kernel::models::{NewSync, SyncRecord};
use serde_json::Value;
use uuid::Uuid;

use crate::common::now;

/// The family's "today" the syncer tests run on, as the history tests use.
pub fn today() -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 5, 9).expect("valid date")
}

/// A statement source that answers every download with the same result.
#[derive(Debug, Clone)]
pub struct ScriptedSource {
    reply: Result<String, FlexError>,
}

impl ScriptedSource {
    pub fn xml(xml: String) -> Self {
        Self { reply: Ok(xml) }
    }

    pub fn failing(error: FlexError) -> Self {
        Self { reply: Err(error) }
    }
}

impl StatementSource for ScriptedSource {
    async fn download_statement(
        &self,
        _range: Option<StatementRange>,
    ) -> Result<String, FlexError> {
        self.reply.clone()
    }
}

/// The `flex_statement.xml` fixture, which the importer tests read as well.
pub fn flex_statement() -> String {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../test/fixtures/files/ibkr/flex_statement.xml"
    );
    std::fs::read_to_string(path).expect("the flex_statement.xml fixture is readable")
}

/// Inserts a pending `IbkrItem` sync for `item_id` and returns the request that runs it.
pub async fn item_sync_request(db: &Db, family_id: Uuid, item_id: Uuid) -> ItemSyncRequest {
    let sync = SyncRecord::insert(db, NewSync::new("IbkrItem", item_id, now()))
        .await
        .expect("sync inserted");
    ItemSyncRequest {
        sync_id: sync.id,
        item_id,
        family_id,
        today: today(),
        window_start: None,
        window_end: None,
    }
}

/// The `sync_stats` JSON of a sync.
pub async fn sync_stats(db: &Db, sync_id: Uuid) -> Value {
    let text: Option<String> = sqlx::query_scalar("SELECT sync_stats FROM syncs WHERE id = $1")
        .bind(sync_id)
        .fetch_one(db)
        .await
        .expect("sync loaded");
    serde_json::from_str(&text.expect("stats written")).expect("stats are JSON")
}

/// The `ibkr_items.status` of an item.
pub async fn item_status(db: &Db, item_id: Uuid) -> String {
    sqlx::query_scalar("SELECT status FROM ibkr_items WHERE id = $1")
        .bind(item_id)
        .fetch_one(db)
        .await
        .expect("item loaded")
}

/// The `ibkr_items.pending_account_setup` flag of an item.
pub async fn pending_account_setup(db: &Db, item_id: Uuid) -> bool {
    sqlx::query_scalar("SELECT pending_account_setup FROM ibkr_items WHERE id = $1")
        .bind(item_id)
        .fetch_one(db)
        .await
        .expect("item loaded")
}

/// The number of `ibkr_accounts` an item has.
pub async fn ibkr_account_count(db: &Db, item_id: Uuid) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM ibkr_accounts WHERE ibkr_item_id = $1")
        .bind(item_id)
        .fetch_one(db)
        .await
        .expect("count ibkr accounts")
}

/// The account syncs of an account: `(parent_id, window_end_date)` of each.
pub async fn account_syncs(db: &Db, account_id: Uuid) -> Vec<(Option<Uuid>, Option<NaiveDate>)> {
    sqlx::query_as(
        "SELECT parent_id, window_end_date FROM syncs \
         WHERE syncable_type = 'Account' AND syncable_id = $1 ORDER BY created_at, id",
    )
    .bind(account_id)
    .fetch_all(db)
    .await
    .expect("account syncs loaded")
}
