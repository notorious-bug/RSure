//! `SyncStats::Collector` against a fresh database: each collector's exact stored JSON, the window
//! counts over `entries`, and the merge rules. The lifecycle cases are the sync-stats assertions of
//! Sure's `ProviderItemModelLifecycleTests` that the collectors own.

use chrono::{Duration, NaiveDate, NaiveDateTime};
use kernel::db::Db;
use kernel::test_support::{self, TestDb, identify};
use provider_core::sync_stats::{
    DataQualityDetail, HoldingsCount, IgnoreState, LinkState, ProviderAccountSetup, RateLimit,
    SkippedEntry, SyncError, SyncWindow, clear_sync_stats, collect_data_quality_stats,
    collect_health_stats, collect_holdings_stats, collect_setup_stats, collect_skip_stats,
    collect_trades_stats, collect_transaction_stats, mark_import_started,
};
use serde_json::{Value, json};
use uuid::Uuid;

/// `Time.current` the tests use as the sync's creation time.
fn created_at() -> NaiveDateTime {
    NaiveDate::from_ymd_opt(2026, 12, 18)
        .unwrap()
        .and_hms_opt(21, 17, 5)
        .unwrap()
}

/// The `now` the collectors run at: ten minutes after the sync was created.
fn now() -> NaiveDateTime {
    created_at() + Duration::minutes(10)
}

/// A fixture database with an IBKR item and one `syncs` row for it, created at `created_at()`.
struct Setup {
    db: TestDb,
    sync: Uuid,
}

async fn setup() -> Setup {
    let db = test_support::test_db().await;
    test_support::fixtures(&db).await.expect("fixtures load");
    let item: Uuid = sqlx::query_scalar(
        "INSERT INTO ibkr_items (family_id, name, status, pending_account_setup, created_at, updated_at) \
         VALUES ($1, 'Interactive Brokers', 'good', false, $2, $2) RETURNING id",
    )
    .bind(identify("dylan_family"))
    .bind(created_at())
    .fetch_one(&*db)
    .await
    .unwrap();
    let sync: Uuid = sqlx::query_scalar(
        "INSERT INTO syncs (syncable_type, syncable_id, status, created_at, updated_at) \
         VALUES ('IbkrItem', $1, 'syncing', $2, $2) RETURNING id",
    )
    .bind(item)
    .bind(created_at())
    .fetch_one(&*db)
    .await
    .unwrap();
    Setup { db, sync }
}

/// What `syncs.sync_stats` holds, parsed; `null` when nothing is stored.
async fn stored(db: &Db, sync: Uuid) -> Value {
    let text: Option<String> = sqlx::query_scalar("SELECT sync_stats FROM syncs WHERE id = $1")
        .bind(sync)
        .fetch_one(db)
        .await
        .unwrap();
    text.map_or(Value::Null, |text| serde_json::from_str(&text).unwrap())
}

/// Stores `text` as the sync's stats, without going through a collector.
async fn store_raw(db: &Db, sync: Uuid, text: Option<&str>) {
    sqlx::query("UPDATE syncs SET sync_stats = $2 WHERE id = $1")
        .bind(sync)
        .bind(text)
        .execute(db)
        .await
        .unwrap();
}

/// Inserts an entry with the given source, entryable type and timestamps.
async fn insert_entry(
    db: &Db,
    account: Uuid,
    source: &str,
    entryable_type: &str,
    created: NaiveDateTime,
    updated: NaiveDateTime,
) {
    sqlx::query(
        "INSERT INTO entries (account_id, name, date, amount, currency, source, entryable_type, \
           created_at, updated_at) \
         VALUES ($1, 'Entry', $2, 10, 'USD', $3, $4, $5, $6)",
    )
    .bind(account)
    .bind(created.date())
    .bind(source)
    .bind(entryable_type)
    .bind(created)
    .bind(updated)
    .execute(db)
    .await
    .unwrap();
}

fn account() -> Uuid {
    identify("depository")
}

fn linked(ignore: IgnoreState) -> ProviderAccountSetup {
    ProviderAccountSetup {
        link: LinkState::Linked,
        ignore,
    }
}

fn unlinked(ignore: IgnoreState) -> ProviderAccountSetup {
    ProviderAccountSetup {
        link: LinkState::Unlinked,
        ignore,
    }
}

#[tokio::test]
async fn a_sync_records_setup_counts_for_unlinked_accounts() {
    let Setup { db, sync } = setup().await;
    let mut conn = db.acquire().await.unwrap();
    let accounts = [
        unlinked(IgnoreState::NotIgnored),
        unlinked(IgnoreState::NotIgnored),
    ];

    collect_setup_stats(&mut conn, sync, now(), &accounts).await;

    assert_eq!(
        stored(&db, sync).await,
        json!({ "total_accounts": 2, "linked_accounts": 0, "unlinked_accounts": 2 })
    );
}

#[tokio::test]
async fn setup_stats_leave_ignored_accounts_out_of_the_unlinked_count() {
    let Setup { db, sync } = setup().await;
    let mut conn = db.acquire().await.unwrap();
    let accounts = [
        linked(IgnoreState::NotIgnored),
        unlinked(IgnoreState::NotIgnored),
        unlinked(IgnoreState::Ignored),
    ];

    let stats = collect_setup_stats(&mut conn, sync, now(), &accounts).await;

    let expected = json!({ "total_accounts": 3, "linked_accounts": 1, "unlinked_accounts": 1 });
    assert_eq!(Value::Object(stats), expected);
    assert_eq!(stored(&db, sync).await, expected);
}

#[tokio::test]
async fn transaction_stats_count_entries_created_and_updated_in_the_window() {
    let Setup { db, sync } = setup().await;
    let mut conn = db.acquire().await.unwrap();
    let before = created_at() - Duration::days(1);
    let during = created_at() + Duration::minutes(1);

    // Created in the window: imported.
    insert_entry(&db, account(), "ibkr", "Transaction", during, during).await;
    // Created before the window and updated in it: updated.
    insert_entry(&db, account(), "ibkr", "Transaction", before, during).await;
    // Created and updated before the window: neither.
    insert_entry(&db, account(), "ibkr", "Transaction", before, before).await;
    // Another source and a trade do not count.
    insert_entry(&db, account(), "manual", "Transaction", during, during).await;
    insert_entry(&db, account(), "ibkr", "Trade", during, during).await;

    let stats = collect_transaction_stats(
        &mut conn,
        sync,
        now(),
        &[account()],
        "ibkr",
        SyncWindow::default(),
    )
    .await
    .unwrap();

    let expected = json!({
        "tx_imported": 1,
        "tx_updated": 1,
        "tx_seen": 2,
        "window_start": "2026-12-18T21:17:05Z",
        "window_end": "2026-12-18T21:27:05Z",
    });
    assert_eq!(Value::Object(stats), expected);
    assert_eq!(stored(&db, sync).await, expected);
}

#[tokio::test]
async fn transaction_stats_use_the_window_the_caller_gives() {
    let Setup { db, sync } = setup().await;
    let mut conn = db.acquire().await.unwrap();
    let start = created_at() - Duration::hours(1);
    let end = created_at() + Duration::hours(1);
    insert_entry(
        &db,
        account(),
        "ibkr",
        "Transaction",
        start - Duration::minutes(1),
        start - Duration::minutes(1),
    )
    .await;
    insert_entry(&db, account(), "ibkr", "Transaction", end, end).await;

    let window = SyncWindow {
        start: Some(start),
        end: Some(end),
    };
    let stats = collect_transaction_stats(&mut conn, sync, now(), &[account()], "ibkr", window)
        .await
        .unwrap();

    assert_eq!(stats["tx_imported"], json!(1));
    assert_eq!(stats["window_start"], json!("2026-12-18T20:17:05Z"));
    assert_eq!(stats["window_end"], json!("2026-12-18T22:17:05Z"));
}

#[tokio::test]
async fn transaction_stats_skip_the_write_when_there_are_no_accounts() {
    let Setup { db, sync } = setup().await;
    let mut conn = db.acquire().await.unwrap();

    let stats =
        collect_transaction_stats(&mut conn, sync, now(), &[], "ibkr", SyncWindow::default())
            .await
            .unwrap();

    assert!(stats.is_empty());
    assert_eq!(stored(&db, sync).await, Value::Null);
}

#[tokio::test]
async fn trade_stats_count_trades_created_in_the_window() {
    let Setup { db, sync } = setup().await;
    let mut conn = db.acquire().await.unwrap();
    let during = created_at() + Duration::minutes(2);
    insert_entry(&db, account(), "ibkr", "Trade", during, during).await;
    insert_entry(
        &db,
        account(),
        "ibkr",
        "Trade",
        created_at() - Duration::days(2),
        during,
    )
    .await;
    insert_entry(&db, account(), "ibkr", "Transaction", during, during).await;

    collect_trades_stats(
        &mut conn,
        sync,
        now(),
        &[account()],
        "ibkr",
        SyncWindow::default(),
    )
    .await
    .unwrap();

    assert_eq!(stored(&db, sync).await, json!({ "trades_imported": 1 }));
}

#[tokio::test]
async fn holdings_stats_record_found_or_processed_under_their_own_key() {
    let Setup { db, sync } = setup().await;
    let mut conn = db.acquire().await.unwrap();

    collect_holdings_stats(&mut conn, sync, now(), 3, HoldingsCount::Found).await;
    assert_eq!(stored(&db, sync).await, json!({ "holdings_found": 3 }));

    collect_holdings_stats(&mut conn, sync, now(), 2, HoldingsCount::Processed).await;
    assert_eq!(
        stored(&db, sync).await,
        json!({ "holdings_found": 3, "holdings_processed": 2 })
    );
}

#[tokio::test]
async fn a_failed_import_reports_the_provider_error_as_the_sync_error() {
    let Setup { db, sync } = setup().await;
    let mut conn = db.acquire().await.unwrap();
    let errors = [SyncError {
        message: "Rate limited by the provider".into(),
        category: "import_error".into(),
    }];

    collect_health_stats(&mut conn, sync, now(), &errors, RateLimit::NotLimited).await;

    assert_eq!(
        stored(&db, sync).await,
        json!({
            "import_started": true,
            "errors": [ { "message": "Rate limited by the provider", "category": "import_error" } ],
            "total_errors": 1,
        })
    );
}

#[tokio::test]
async fn health_stats_without_errors_record_zero_total_errors() {
    let Setup { db, sync } = setup().await;
    let mut conn = db.acquire().await.unwrap();

    collect_health_stats(&mut conn, sync, now(), &[], RateLimit::NotLimited).await;

    assert_eq!(
        stored(&db, sync).await,
        json!({ "import_started": true, "total_errors": 0 })
    );
}

#[tokio::test]
async fn health_stats_record_a_rate_limit_and_its_time() {
    let Setup { db, sync } = setup().await;
    let mut conn = db.acquire().await.unwrap();

    collect_health_stats(
        &mut conn,
        sync,
        now(),
        &[],
        RateLimit::Limited {
            at: Some(created_at()),
        },
    )
    .await;
    assert_eq!(
        stored(&db, sync).await,
        json!({
            "import_started": true,
            "total_errors": 0,
            "rate_limited": true,
            "rate_limited_at": "2026-12-18T21:17:05Z",
        })
    );

    collect_health_stats(&mut conn, sync, now(), &[], RateLimit::Limited { at: None }).await;
    assert_eq!(stored(&db, sync).await["rate_limited_at"], Value::Null);
}

#[tokio::test]
async fn data_quality_stats_record_counts_and_details_when_there_are_any() {
    let Setup { db, sync } = setup().await;
    let mut conn = db.acquire().await.unwrap();

    collect_data_quality_stats(&mut conn, sync, now(), 1, 2, &[]).await;
    assert_eq!(
        stored(&db, sync).await,
        json!({ "data_warnings": 1, "notices": 2 })
    );

    let details = [DataQualityDetail {
        message: "Cash balance differs from the statement".into(),
        severity: "warning".into(),
    }];
    collect_data_quality_stats(&mut conn, sync, now(), 1, 2, &details).await;
    assert_eq!(
        stored(&db, sync).await,
        json!({
            "data_warnings": 1,
            "notices": 2,
            "data_quality_details": [
                { "message": "Cash balance differs from the statement", "severity": "warning" }
            ],
        })
    );
}

#[tokio::test]
async fn mark_import_started_sets_the_flag_and_keeps_other_keys() {
    let Setup { db, sync } = setup().await;
    let mut conn = db.acquire().await.unwrap();
    store_raw(&db, sync, Some(r#"{"total_accounts":4}"#)).await;

    mark_import_started(&mut conn, sync, now()).await;

    assert_eq!(
        stored(&db, sync).await,
        json!({ "total_accounts": 4, "import_started": true })
    );
}

#[tokio::test]
async fn clear_sync_stats_replaces_everything_with_the_clear_time() {
    let Setup { db, sync } = setup().await;
    let mut conn = db.acquire().await.unwrap();
    store_raw(&db, sync, Some(r#"{"total_accounts":4,"errors":[]}"#)).await;

    clear_sync_stats(&mut conn, sync, now()).await.unwrap();

    assert_eq!(
        stored(&db, sync).await,
        json!({ "cleared_at": "2026-12-18T21:27:05Z" })
    );
}

#[tokio::test]
async fn skip_stats_summarise_by_reason_and_record_the_first_twenty_details() {
    let Setup { db, sync } = setup().await;
    let mut conn = db.acquire().await.unwrap();
    let skipped: Vec<SkippedEntry> = (0..21)
        .map(|index| SkippedEntry {
            id: Uuid::from_u128(index + 1),
            name: Some(format!("Trade {index}")),
            reason: if index % 2 == 0 {
                "user_modified"
            } else {
                "import_locked"
            }
            .into(),
            account_name: None,
        })
        .collect();

    collect_skip_stats(&mut conn, sync, now(), &skipped).await;

    let stats = stored(&db, sync).await;
    assert_eq!(stats["tx_skipped"], json!(21));
    assert_eq!(
        stats["skip_summary"],
        json!({ "user_modified": 11, "import_locked": 10 })
    );
    let details = stats["skip_details"].as_array().unwrap();
    assert_eq!(details.len(), 20);
    assert_eq!(
        details[0],
        json!({
            "entry_id": "00000000-0000-0000-0000-000000000001",
            "name": "Trade 0",
            "reason": "user_modified",
            "account_name": null,
        })
    );
}

#[tokio::test]
async fn skip_stats_write_nothing_when_no_entry_was_skipped() {
    let Setup { db, sync } = setup().await;
    let mut conn = db.acquire().await.unwrap();

    let stats = collect_skip_stats(&mut conn, sync, now(), &[]).await;

    assert!(stats.is_empty());
    assert_eq!(stored(&db, sync).await, Value::Null);
}

#[tokio::test]
async fn merge_keeps_keys_that_other_collectors_wrote() {
    let Setup { db, sync } = setup().await;
    let mut conn = db.acquire().await.unwrap();

    collect_holdings_stats(&mut conn, sync, now(), 5, HoldingsCount::Processed).await;
    collect_health_stats(&mut conn, sync, now(), &[], RateLimit::NotLimited).await;

    assert_eq!(
        stored(&db, sync).await,
        json!({ "holdings_processed": 5, "import_started": true, "total_errors": 0 })
    );
}

#[tokio::test]
async fn merge_reads_a_null_or_blank_stored_value_as_no_stats() {
    let Setup { db, sync } = setup().await;
    let mut conn = db.acquire().await.unwrap();

    for text in [Some("null"), Some("  "), None] {
        store_raw(&db, sync, text).await;
        mark_import_started(&mut conn, sync, now()).await;
        assert_eq!(stored(&db, sync).await, json!({ "import_started": true }));
    }
}

#[tokio::test]
async fn merge_leaves_stored_text_that_is_not_an_object_alone() {
    let Setup { db, sync } = setup().await;
    let mut conn = db.acquire().await.unwrap();
    store_raw(&db, sync, Some("[1,2]")).await;

    // A failed merge is logged, and the sync keeps running with the stored text unchanged.
    let stats = mark_import_started(&mut conn, sync, now()).await;

    assert_eq!(
        stats,
        json!({ "import_started": true })
            .as_object()
            .unwrap()
            .clone()
    );
    assert_eq!(stored(&db, sync).await, json!([1, 2]));
}

#[tokio::test]
async fn merge_does_not_bump_updated_at_when_nothing_changed() {
    let Setup { db, sync } = setup().await;
    let mut conn = db.acquire().await.unwrap();
    mark_import_started(&mut conn, sync, now()).await;
    let before: NaiveDateTime = sqlx::query_scalar("SELECT updated_at FROM syncs WHERE id = $1")
        .bind(sync)
        .fetch_one(&*db)
        .await
        .unwrap();

    mark_import_started(&mut conn, sync, now() + Duration::minutes(5)).await;

    let after: NaiveDateTime = sqlx::query_scalar("SELECT updated_at FROM syncs WHERE id = $1")
        .bind(sync)
        .fetch_one(&*db)
        .await
        .unwrap();
    assert_eq!(before, after);
}
