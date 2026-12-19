//! `Security::Merger` and `SecurityPlaceholderSettlementJob`, ported from
//! `test/models/security/merger_test.rb` and `test/jobs/security_placeholder_settlement_job_test.rb`.
//!
//! Each test uses its own database and tickers. Tests that Sure writes against proposals or fund
//! constituents, which RSure does not port, and the region a fund's listing implies, are not ported:
//! see the module docs of `market_data::securities_merger`.
//!
//! Failures that Sure stubs with Mocha are produced in the database instead: a trigger on `taggings`
//! or `syncs` raises for one security or account, and the test's own database has no other rows.

#[path = "market_data_support/mod.rs"]
mod support;

use std::collections::BTreeSet;

use chrono::{Duration, NaiveDate, NaiveDateTime, Timelike, Utc};
use kernel::db::Db;
use kernel::models::Security as Row;
use kernel::test_support::test_db;
use market_data::securities_merger::{
    Counts, Merger, merge_group, settle_placeholder, sync_accounts,
};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use serde_json::json;
use support::{count, days_ago, family, price, trade};
use uuid::Uuid;

async fn row_exists(db: &Db, table: &str, id: Uuid) -> bool {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT EXISTS (SELECT 1 FROM {table} WHERE id = $1)"
    )))
    .bind(id)
    .fetch_one(db)
    .await
    .unwrap()
}

/// `Security.create!(ticker:, exchange_operating_mic:, offline:, offline_reason:)`.
async fn security(db: &Db, ticker: &str, mic: Option<&str>, offline_reason: Option<&str>) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO securities (ticker, exchange_operating_mic, offline, offline_reason, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, now(), now()) RETURNING id",
    )
    .bind(ticker)
    .bind(mic)
    .bind(offline_reason.is_some())
    .bind(offline_reason)
    .fetch_one(db)
    .await
    .unwrap()
}

/// A placeholder: no venue, offline, its resolution pending.
async fn placeholder_row(db: &Db, ticker: &str) -> Uuid {
    security(db, ticker, None, Some("resolution_pending")).await
}

/// A listed security on a venue.
async fn listed_row(db: &Db, ticker: &str, mic: &str) -> Uuid {
    security(db, ticker, Some(mic), None).await
}

/// `account.holdings.create!(security:, date:, qty:, price: 10, amount: qty * 10, currency: "USD")`,
/// written at `written_at` (now when `None`).
async fn holding(
    db: &Db,
    account: Uuid,
    security: Uuid,
    date: NaiveDate,
    qty: Decimal,
    written_at: Option<NaiveDateTime>,
) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO holdings (account_id, security_id, date, qty, price, amount, currency, price_at_parity, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, 10, $4 * 10, 'USD', false, coalesce($5, now()::timestamp), coalesce($5, now()::timestamp)) \
         RETURNING id",
    )
    .bind(account)
    .bind(security)
    .bind(date)
    .bind(qty)
    .bind(written_at)
    .fetch_one(db)
    .await
    .unwrap()
}

async fn holding_security(db: &Db, id: Uuid) -> Uuid {
    sqlx::query_scalar("SELECT security_id FROM holdings WHERE id = $1")
        .bind(id)
        .fetch_one(db)
        .await
        .unwrap()
}

async fn holding_exists(db: &Db, id: Uuid) -> bool {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM holdings WHERE id = $1)")
        .bind(id)
        .fetch_one(db)
        .await
        .unwrap()
}

/// `Security::Split.create!` with the source Sure's split writers use.
async fn split(db: &Db, security: Uuid, ex_date: NaiveDate, numerator: i32, source: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO security_splits (security_id, ex_date, numerator, denominator, source, created_at, updated_at) \
         VALUES ($1, $2, $3, 1, $4, now(), now()) RETURNING id",
    )
    .bind(security)
    .bind(ex_date)
    .bind(numerator)
    .bind(source)
    .fetch_one(db)
    .await
    .unwrap()
}

async fn split_ids(db: &Db, security: Uuid) -> Vec<Uuid> {
    let mut ids: Vec<Uuid> =
        sqlx::query_scalar("SELECT id FROM security_splits WHERE security_id = $1")
            .bind(security)
            .fetch_all(db)
            .await
            .unwrap();
    ids.sort();
    ids
}

/// `Security::Price.create!` on a security, already in [`support::price`]; this returns the id.
async fn price_id(db: &Db, security: Uuid, date: NaiveDate, value: Decimal) -> Uuid {
    price(db, security, date, value, "USD").await;
    sqlx::query_scalar("SELECT id FROM security_prices WHERE security_id = $1 AND date = $2")
        .bind(security)
        .bind(date)
        .fetch_one(db)
        .await
        .unwrap()
}

async fn price_ids(db: &Db, security: Uuid) -> Vec<Uuid> {
    let mut ids: Vec<Uuid> =
        sqlx::query_scalar("SELECT id FROM security_prices WHERE security_id = $1")
            .bind(security)
            .fetch_all(db)
            .await
            .unwrap();
    ids.sort();
    ids
}

/// `HoldingLot.create!`: a lot with no source entry (an opening lot) unless `derived` is set.
async fn lot(
    db: &Db,
    account: Uuid,
    security: Uuid,
    origin: Option<Uuid>,
    qty: Decimal,
    unit_cost: Option<Decimal>,
) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO holding_lots (account_id, security_id, origin_security_id, qty, unit_cost, currency, clamped, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, 'USD', false, now(), now()) RETURNING id",
    )
    .bind(account)
    .bind(security)
    .bind(origin)
    .bind(qty)
    .bind(unit_cost)
    .fetch_one(db)
    .await
    .unwrap()
}

async fn lot_qty(db: &Db, id: Uuid) -> Decimal {
    sqlx::query_scalar("SELECT qty FROM holding_lots WHERE id = $1")
        .bind(id)
        .fetch_one(db)
        .await
        .unwrap()
}

async fn tag(db: &Db, family: Uuid, name: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO tags (family_id, name, created_at, updated_at) VALUES ($1, $2, now(), now()) RETURNING id",
    )
    .bind(family)
    .bind(name)
    .fetch_one(db)
    .await
    .unwrap()
}

async fn tagging(db: &Db, tag: Uuid, security: Uuid) {
    sqlx::query(
        "INSERT INTO taggings (tag_id, taggable_type, taggable_id, created_at, updated_at) \
         VALUES ($1, 'Security', $2, now(), now())",
    )
    .bind(tag)
    .bind(security)
    .execute(db)
    .await
    .unwrap();
}

async fn tag_ids_of(db: &Db, security: Uuid) -> Vec<Uuid> {
    let mut ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT tag_id FROM taggings WHERE taggable_type = 'Security' AND taggable_id = $1",
    )
    .bind(security)
    .fetch_all(db)
    .await
    .unwrap();
    ids.sort();
    ids
}

/// Accounts with a `syncs` row, as Sure's `sync_later` writes them.
async fn synced_accounts(db: &Db) -> BTreeSet<Uuid> {
    sqlx::query_scalar::<_, Uuid>("SELECT syncable_id FROM syncs WHERE syncable_type = 'Account'")
        .fetch_all(db)
        .await
        .unwrap()
        .into_iter()
        .collect()
}

/// `Security`'s classification columns, as Sure's merger tests compare them.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct Classified {
    asset_class: Option<&'static str>,
    asset_sub_class: Option<&'static str>,
    sector: Option<&'static str>,
    industry: Option<&'static str>,
    region: Option<&'static str>,
    classification_source: Option<&'static str>,
    classification_locked: bool,
}

async fn classify(db: &Db, id: Uuid, c: &Classified) {
    sqlx::query(
        "UPDATE securities SET asset_class = $2, asset_sub_class = $3, sector = $4, industry = $5, region = $6, \
           classification_source = $7, classification_locked = $8 WHERE id = $1",
    )
    .bind(id)
    .bind(c.asset_class)
    .bind(c.asset_sub_class)
    .bind(c.sector)
    .bind(c.industry)
    .bind(c.region)
    .bind(c.classification_source)
    .bind(c.classification_locked)
    .execute(db)
    .await
    .unwrap();
}

/// `lock_classification`: a manual, locked classification.
async fn lock_classification(db: &Db, id: Uuid, mut c: Classified) {
    c.classification_source = Some("manual");
    c.classification_locked = true;
    classify(db, id, &c).await;
}

/// The classification columns of a security row.
#[derive(sqlx::FromRow)]
struct ClassificationRow {
    asset_class: Option<String>,
    asset_sub_class: Option<String>,
    sector: Option<String>,
    industry: Option<String>,
    region: Option<String>,
    classification_source: Option<String>,
    classification_locked: bool,
}

async fn classification_of(db: &Db, id: Uuid) -> Classified {
    let row: ClassificationRow = sqlx::query_as(
        "SELECT asset_class, asset_sub_class, sector, industry, region, classification_source, classification_locked \
         FROM securities WHERE id = $1",
    )
    .bind(id)
    .fetch_one(db)
    .await
    .unwrap();
    Classified {
        asset_class: leak(row.asset_class),
        asset_sub_class: leak(row.asset_sub_class),
        sector: leak(row.sector),
        industry: leak(row.industry),
        region: leak(row.region),
        classification_source: leak(row.classification_source),
        classification_locked: row.classification_locked,
    }
}

/// Test-only: the classification values read back are compared as `&'static str` like the literals
/// they are checked against. The strings are a few bytes each, and a test process is short-lived.
fn leak(value: Option<String>) -> Option<&'static str> {
    value.map(|text| &*Box::leak(text.into_boxed_str()))
}

/// The condition of the "under the lock" test: the source is still offline.
fn still_offline(source: &Row) -> bool {
    source.offline
}

/// Runs one SQL statement of a test's setup.
async fn run(db: &Db, sql: &str) {
    sqlx::query(sqlx::AssertSqlSafe(sql.to_string()))
        .execute(db)
        .await
        .unwrap();
}

fn day(n: i64) -> NaiveDate {
    days_ago(n)
}

fn hours_ago(n: i64) -> NaiveDateTime {
    (Utc::now() - Duration::hours(n)).naive_utc()
}

/// Sure: test/models/security/merger_test.rb: "moves holdings, trades, prices, splits and tags onto the target and deletes the source"
#[tokio::test]
async fn moves_holdings_trades_prices_splits_and_tags_onto_the_target_and_deletes_the_source() {
    let db = test_db().await;
    let fam = family(&db, Some("USD")).await;
    let account = support::account(&db, fam, "Brokerage", "USD", "Investment").await;
    let placeholder = placeholder_row(&db, "MRGX").await;
    let listed = listed_row(&db, "MRGX", "XNAS").await;

    let only_on_placeholder = holding(&db, account, placeholder, day(3), dec!(2), None).await;
    let newer_on_placeholder = holding(&db, account, placeholder, day(2), dec!(5), None).await;
    let older_on_listed = holding(&db, account, listed, day(2), dec!(3), Some(hours_ago(1))).await;
    let older_on_placeholder = holding(
        &db,
        account,
        placeholder,
        day(1),
        dec!(7),
        Some(hours_ago(1)),
    )
    .await;
    let newer_on_listed = holding(&db, account, listed, day(1), dec!(4), None).await;

    trade(&db, account, placeholder, day(3), dec!(1), dec!(10), "USD").await;

    let moved_price = price_id(&db, placeholder, day(3), dec!(10)).await;
    price(&db, placeholder, day(2), dec!(11), "USD").await;
    let kept_price = price_id(&db, listed, day(2), dec!(12)).await;

    let moved_split = split(&db, placeholder, day(10), 2, "manual").await;
    split(&db, placeholder, day(20), 3, "manual").await;
    let kept_split = split(&db, listed, day(20), 4, "manual").await;

    let tag_one = tag(&db, fam, "one").await;
    let tag_two = tag(&db, fam, "two").await;
    tagging(&db, tag_one, placeholder).await;
    tagging(&db, tag_one, listed).await;
    tagging(&db, tag_two, placeholder).await;

    let mut merger = Merger::new(placeholder, listed);
    assert!(merger.merge(&db, None, true).await.unwrap());

    assert!(!row_exists(&db, "securities", placeholder).await);
    assert_eq!(holding_security(&db, only_on_placeholder).await, listed);
    assert_eq!(holding_security(&db, newer_on_placeholder).await, listed);
    assert!(!holding_exists(&db, older_on_listed).await);
    assert!(!holding_exists(&db, older_on_placeholder).await);
    assert_eq!(holding_security(&db, newer_on_listed).await, listed);
    let qtys: Vec<Decimal> = sqlx::query_scalar(
        "SELECT qty FROM holdings WHERE account_id = $1 AND security_id = $2 ORDER BY date",
    )
    .bind(account)
    .bind(listed)
    .fetch_all(&*db)
    .await
    .unwrap();
    assert_eq!(qtys, vec![dec!(2), dec!(5), dec!(4)]);

    assert_eq!(
        count(
            &db,
            &format!("SELECT count(*) FROM trades WHERE security_id = '{listed}'")
        )
        .await,
        1
    );

    let mut expected_prices = vec![moved_price, kept_price];
    expected_prices.sort();
    assert_eq!(price_ids(&db, listed).await, expected_prices);
    let mut expected_splits = vec![moved_split, kept_split];
    expected_splits.sort();
    assert_eq!(split_ids(&db, listed).await, expected_splits);
    let mut expected_tags = vec![tag_one, tag_two];
    expected_tags.sort();
    assert_eq!(tag_ids_of(&db, listed).await, expected_tags);

    assert_eq!(synced_accounts(&db).await, BTreeSet::from([account]));
}

/// Sure: test/models/security/merger_test.rb: "repoints provider securities and drops remaps onto the security itself"
#[tokio::test]
async fn repoints_provider_securities_and_drops_remaps_onto_the_security_itself() {
    let db = test_db().await;
    let fam = family(&db, Some("USD")).await;
    let account = support::account(&db, fam, "Brokerage", "USD", "Investment").await;
    let placeholder = placeholder_row(&db, "MRGX").await;
    let listed = listed_row(&db, "MRGX", "XNAS").await;
    let other = listed_row(&db, "MRGY", "XNAS").await;
    let remapped_to_listed =
        holding(&db, account, listed, Utc::now().date_naive(), dec!(1), None).await;
    let remapped_elsewhere =
        holding(&db, account, other, Utc::now().date_naive(), dec!(1), None).await;
    for id in [remapped_to_listed, remapped_elsewhere] {
        sqlx::query(
            "UPDATE holdings SET provider_security_id = $2, security_locked = true WHERE id = $1",
        )
        .bind(id)
        .bind(placeholder)
        .execute(&*db)
        .await
        .unwrap();
    }

    Merger::new(placeholder, listed)
        .merge(&db, None, true)
        .await
        .unwrap();

    let (provider, locked): (Option<Uuid>, bool) =
        sqlx::query_as("SELECT provider_security_id, security_locked FROM holdings WHERE id = $1")
            .bind(remapped_to_listed)
            .fetch_one(&*db)
            .await
            .unwrap();
    assert_eq!((provider, locked), (None, false));

    let (provider, locked): (Option<Uuid>, bool) =
        sqlx::query_as("SELECT provider_security_id, security_locked FROM holdings WHERE id = $1")
            .bind(remapped_elsewhere)
            .fetch_one(&*db)
            .await
            .unwrap();
    assert_eq!((provider, locked), (Some(listed), true));
}

/// Sure: test/models/security/merger_test.rb: "combines opening lots and repoints lot origins"
#[tokio::test]
async fn combines_opening_lots_and_repoints_lot_origins() {
    let db = test_db().await;
    let fam = family(&db, Some("USD")).await;
    let account = support::account(&db, fam, "Brokerage", "USD", "Investment").await;
    let placeholder = placeholder_row(&db, "MRGX").await;
    let listed = listed_row(&db, "MRGX", "XNAS").await;
    lot(&db, account, placeholder, Some(placeholder), dec!(2), None).await;
    let listed_lot = lot(&db, account, listed, Some(listed), dec!(3), None).await;

    Merger::new(placeholder, listed)
        .merge(&db, None, true)
        .await
        .unwrap();

    let ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM holding_lots WHERE account_id = $1 AND security_id = $2",
    )
    .bind(account)
    .bind(listed)
    .fetch_all(&*db)
    .await
    .unwrap();
    assert_eq!(ids, vec![listed_lot]);
    assert_eq!(lot_qty(&db, listed_lot).await, dec!(5));
    assert_eq!(
        count(
            &db,
            &format!(
                "SELECT count(*) FROM holding_lots WHERE origin_security_id = '{placeholder}'"
            )
        )
        .await,
        0
    );
}

/// Sure: test/models/security/merger_test.rb: "leaves both rows alone when the condition no longer holds under the lock"
#[tokio::test]
async fn leaves_both_rows_alone_when_the_condition_no_longer_holds_under_the_lock() {
    let db = test_db().await;
    let placeholder = placeholder_row(&db, "MRGX").await;
    let listed = listed_row(&db, "MRGX", "XNAS").await;
    sqlx::query("UPDATE securities SET offline = false, offline_reason = NULL WHERE id = $1")
        .bind(placeholder)
        .execute(&*db)
        .await
        .unwrap();

    let merged = Merger::new(placeholder, listed)
        .merge(&db, Some(still_offline), true)
        .await
        .unwrap();

    assert!(!merged);
    assert!(row_exists(&db, "securities", placeholder).await);
}

/// Sure: test/models/security/merger_test.rb: "is a no-op when the source is the target"
#[tokio::test]
async fn is_a_no_op_when_the_source_is_the_target() {
    let db = test_db().await;
    let listed = listed_row(&db, "MRGX", "XNAS").await;

    let merged = Merger::new(listed, listed)
        .merge(&db, None, true)
        .await
        .unwrap();

    assert!(!merged);
    assert!(row_exists(&db, "securities", listed).await);
    assert!(synced_accounts(&db).await.is_empty());
}

/// Sure: test/models/security/merger_test.rb: "returns the target when the source was already merged"
///
/// Sure's `merge!` returns the target either way; RSure returns whether this call merged the source,
/// so a stale second merge reports `false` and changes nothing.
#[tokio::test]
async fn reports_no_merge_when_the_source_was_already_merged() {
    let db = test_db().await;
    let placeholder = placeholder_row(&db, "MRGX").await;
    let listed = listed_row(&db, "MRGX", "XNAS").await;
    assert!(
        Merger::new(placeholder, listed)
            .merge(&db, None, true)
            .await
            .unwrap()
    );

    let merged = Merger::new(placeholder, listed)
        .merge(&db, None, true)
        .await
        .unwrap();

    assert!(!merged);
    assert!(row_exists(&db, "securities", listed).await);
}

/// Sure: test/models/security/merger_test.rb: "a merge keeps the source's manual split over the target's provider split, and logs the dropped terms"
#[tokio::test]
async fn a_merge_keeps_the_sources_manual_split_over_the_targets_provider_split_and_logs_the_dropped_terms()
 {
    let db = test_db().await;
    let placeholder = placeholder_row(&db, "MRGX").await;
    let listed = listed_row(&db, "MRGX", "XNAS").await;
    let ex_date = day(10);
    let manual = split(&db, placeholder, ex_date, 2, "manual").await;
    let provided = split(&db, listed, ex_date, 3, "snaptrade").await;
    let before = count(
        &db,
        "SELECT count(*) FROM debug_log_entries WHERE category = 'security_split'",
    )
    .await;

    Merger::new(placeholder, listed)
        .merge(&db, None, true)
        .await
        .unwrap();

    let after = count(
        &db,
        "SELECT count(*) FROM debug_log_entries WHERE category = 'security_split'",
    )
    .await;
    assert_eq!(after - before, 1);
    let kept: Vec<(Uuid, String, i32)> =
        sqlx::query_as("SELECT id, source, numerator FROM security_splits WHERE security_id = $1")
            .bind(listed)
            .fetch_all(&*db)
            .await
            .unwrap();
    assert_eq!(kept, vec![(manual, "manual".to_string(), 2)]);
    assert!(!row_exists(&db, "security_splits", provided).await);
}

/// Sure: test/models/security/merger_test.rb: "a split whose source is not listed still moves onto the target"
#[tokio::test]
async fn a_split_whose_source_is_not_listed_still_moves_onto_the_target() {
    let db = test_db().await;
    let placeholder = placeholder_row(&db, "MRGX").await;
    let listed = listed_row(&db, "MRGX", "XNAS").await;
    let split_id = split(&db, placeholder, day(10), 2, "yahoo").await;

    Merger::new(placeholder, listed)
        .merge(&db, None, true)
        .await
        .unwrap();

    assert!(!row_exists(&db, "securities", placeholder).await);
    assert_eq!(split_ids(&db, listed).await, vec![split_id]);
}

/// Sure: test/models/security/merger_test.rb: "a split moved onto the target rebuilds an account that only held the target"
#[tokio::test]
async fn a_split_moved_onto_the_target_rebuilds_an_account_that_only_held_the_target() {
    let db = test_db().await;
    let fam = family(&db, Some("USD")).await;
    let other = support::account(&db, fam, "Target only", "USD", "Investment").await;
    let placeholder = placeholder_row(&db, "MRGX").await;
    let listed = listed_row(&db, "MRGX", "XNAS").await;
    holding(&db, other, listed, day(1), dec!(5), None).await;
    split(&db, placeholder, day(10), 2, "manual").await;

    Merger::new(placeholder, listed)
        .merge(&db, None, true)
        .await
        .unwrap();

    assert!(synced_accounts(&db).await.contains(&other));
}

/// Sure: test/models/security/merger_test.rb: "counts what it moved and can leave the syncs to its caller"
#[tokio::test]
async fn counts_what_it_moved_and_can_leave_the_syncs_to_its_caller() {
    let db = test_db().await;
    let fam = family(&db, Some("USD")).await;
    let account = support::account(&db, fam, "Brokerage", "USD", "Investment").await;
    let placeholder = placeholder_row(&db, "MRGX").await;
    let listed = listed_row(&db, "MRGX", "XNAS").await;
    holding(&db, account, placeholder, day(2), dec!(1), None).await;
    let collided = holding(&db, account, placeholder, day(1), dec!(1), None).await;
    holding(&db, account, listed, day(1), dec!(2), Some(hours_ago(1))).await;
    trade(&db, account, placeholder, day(3), dec!(1), dec!(10), "USD").await;
    lot(&db, account, placeholder, None, dec!(2), None).await;
    let other = listed_row(&db, "MRGO", "XNAS").await;
    lot(&db, account, other, Some(placeholder), dec!(1), None).await;

    let mut merger = Merger::new(placeholder, listed);
    merger.merge(&db, None, false).await.unwrap();

    assert_eq!(
        merger.counts(),
        Counts {
            holdings_moved: 2,
            holdings_removed: 1,
            trades: 1,
            lots: 1,
            references: 1,
        }
    );
    assert_eq!(merger.account_ids(), &BTreeSet::from([account]));
    assert!(synced_accounts(&db).await.is_empty());
    assert_eq!(holding_security(&db, collided).await, listed);
}

/// Sure: test/models/security/merger_test.rb: "a keeper with no name takes the duplicate's while another duplicate remains"
#[tokio::test]
async fn a_keeper_with_no_name_takes_the_duplicates_while_another_duplicate_remains() {
    let db = test_db().await;
    // Sure's test drops the unique index to hold two rows of one ticker while a group is merged.
    sqlx::query("DROP INDEX index_securities_on_ticker_and_exchange_operating_mic_unique")
        .execute(&*db)
        .await
        .unwrap();
    let keeper = listed_row(&db, "MRGZ", "XNAS").await;
    let named = listed_row(&db, "MRGZ", "XNAS").await;
    sqlx::query("UPDATE securities SET name = 'Merge Z' WHERE id = $1")
        .bind(named)
        .execute(&*db)
        .await
        .unwrap();
    listed_row(&db, "mrgz", "XNAS").await;

    Merger::new(named, keeper)
        .merge(&db, None, true)
        .await
        .unwrap();

    assert!(!row_exists(&db, "securities", named).await);
    let name: Option<String> = sqlx::query_scalar("SELECT name FROM securities WHERE id = $1")
        .bind(keeper)
        .fetch_one(&*db)
        .await
        .unwrap();
    assert_eq!(name.as_deref(), Some("Merge Z"));
}

/// Sure: test/models/security/merger_test.rb: "a group merges whole or not at all, and leaves the syncs to its caller"
#[tokio::test]
async fn a_group_merges_whole_or_not_at_all_and_leaves_the_syncs_to_its_caller() {
    let db = test_db().await;
    let fam = family(&db, Some("USD")).await;
    let account = support::account(&db, fam, "Brokerage", "USD", "Investment").await;
    let placeholder = placeholder_row(&db, "MRGX").await;
    let listed = listed_row(&db, "MRGX", "XNAS").await;
    let second = listed_row(&db, "MRGX", "XNYS").await;
    let first_holding = holding(&db, account, placeholder, day(1), dec!(1), None).await;
    holding(&db, account, second, day(2), dec!(1), None).await;
    let mut account_ids = BTreeSet::new();

    let counts = merge_group(&db, &[placeholder, second], listed, &mut account_ids)
        .await
        .unwrap();
    assert_eq!(counts.holdings_moved, 2);
    assert_eq!(account_ids, BTreeSet::from([account]));
    assert!(synced_accounts(&db).await.is_empty());

    let third = placeholder_row(&db, "MRGW").await;
    let fourth = placeholder_row(&db, "MRGV").await;
    let third_holding = holding(&db, account, third, day(2), dec!(1), None).await;
    // The second merge of the group fails while moving its tags, after the first has moved holdings.
    let fourth_tag = tag(&db, fam, "boom").await;
    tagging(&db, fourth_tag, fourth).await;
    run(&db, &format!(
        "CREATE FUNCTION fail_tagging() RETURNS trigger AS $$ BEGIN \
           IF OLD.taggable_id = '{fourth}' THEN RAISE EXCEPTION 'boom'; END IF; RETURN NEW; END $$ LANGUAGE plpgsql"
    )).await;
    run(&db, "CREATE TRIGGER fail_tagging BEFORE UPDATE ON taggings FOR EACH ROW EXECUTE FUNCTION fail_tagging()").await;

    let mut rolled_back_ids = BTreeSet::new();
    let result = merge_group(&db, &[third, fourth], listed, &mut rolled_back_ids).await;
    assert!(result.is_err());
    assert!(
        row_exists(&db, "securities", third).await,
        "the first merge is rolled back"
    );
    assert_eq!(holding_security(&db, third_holding).await, third);
    assert_eq!(holding_security(&db, first_holding).await, listed);
    assert!(
        rolled_back_ids.is_empty(),
        "a rolled-back group adds no accounts to sync"
    );
}

/// Sure: test/models/security/merger_test.rb: "a failed sync dispatch is captured in the debug log and the rest still go out"
#[tokio::test]
async fn a_failed_sync_dispatch_is_captured_in_the_debug_log_and_the_rest_still_go_out() {
    let db = test_db().await;
    let fam = family(&db, Some("USD")).await;
    let first = support::account(&db, fam, "First", "USD", "Investment").await;
    let second = support::account(&db, fam, "Second", "USD", "Depository").await;
    let (failing, other) = if first < second {
        (first, second)
    } else {
        (second, first)
    };
    run(&db, &format!(
        "CREATE FUNCTION fail_sync() RETURNS trigger AS $$ BEGIN \
           IF NEW.syncable_id = '{failing}' THEN RAISE EXCEPTION 'queue down'; END IF; RETURN NEW; END $$ LANGUAGE plpgsql"
    )).await;
    run(
        &db,
        "CREATE TRIGGER fail_sync BEFORE INSERT ON syncs FOR EACH ROW EXECUTE FUNCTION fail_sync()",
    )
    .await;

    let before = count(&db, "SELECT count(*) FROM debug_log_entries").await;
    sync_accounts(&db, &BTreeSet::from([failing, other])).await;

    assert_eq!(
        count(&db, "SELECT count(*) FROM debug_log_entries").await - before,
        1
    );
    let (category, level, source, account_id, message): (
        String,
        String,
        String,
        Option<Uuid>,
        String,
    ) = sqlx::query_as(
        "SELECT category, level, source, account_id, message FROM debug_log_entries \
             ORDER BY created_at DESC LIMIT 1",
    )
    .fetch_one(&*db)
    .await
    .unwrap();
    assert_eq!(
        (
            category.as_str(),
            level.as_str(),
            source.as_str(),
            message.as_str()
        ),
        (
            "sync",
            "error",
            "Security::Merger",
            "Sync dispatch failed after a security merge"
        )
    );
    assert_eq!(account_id, Some(failing));
    let error_message: String = sqlx::query_scalar(
        "SELECT metadata->>'error_message' FROM debug_log_entries WHERE account_id = $1",
    )
    .bind(failing)
    .fetch_one(&*db)
    .await
    .unwrap();
    assert!(error_message.contains("queue down"), "{error_message}");
    assert_eq!(synced_accounts(&db).await, BTreeSet::from([other]));
}

/// Sure: test/models/security/merger_test.rb: "a group keeps the most recently written holding when two sources collide"
#[tokio::test]
async fn a_group_keeps_the_most_recently_written_holding_when_two_sources_collide() {
    let db = test_db().await;
    let fam = family(&db, Some("USD")).await;
    let account = support::account(&db, fam, "Brokerage", "USD", "Investment").await;
    let listed = listed_row(&db, "MRGZ", "XNAS").await;

    for order in [["older", "newer"], ["newer", "older"]] {
        let older = security(&db, "MRGA", None, None).await;
        let newer = security(&db, "MRGB", None, None).await;
        let ids = [("older", older), ("newer", newer)];
        holding(&db, account, older, day(1), dec!(1), Some(hours_ago(48))).await;
        holding(&db, account, newer, day(1), dec!(2), Some(hours_ago(1))).await;
        let sources: Vec<Uuid> = order
            .iter()
            .map(|name| ids.iter().find(|(n, _)| n == name).unwrap().1)
            .collect();

        merge_group(&db, &sources, listed, &mut BTreeSet::new())
            .await
            .unwrap();

        let qtys: Vec<Decimal> = sqlx::query_scalar(
            "SELECT qty FROM holdings WHERE account_id = $1 AND security_id = $2",
        )
        .bind(account)
        .bind(listed)
        .fetch_all(&*db)
        .await
        .unwrap();
        assert_eq!(qtys, vec![dec!(2)], "merged {} then {}", order[0], order[1]);
        sqlx::query("DELETE FROM holdings WHERE account_id = $1 AND security_id = $2")
            .bind(account)
            .bind(listed)
            .execute(&*db)
            .await
            .unwrap();
    }
}

/// Sure: test/models/security/merger_test.rb: "moved and repointed holdings keep their original write time"
#[tokio::test]
async fn moved_and_repointed_holdings_keep_their_original_write_time() {
    let db = test_db().await;
    let fam = family(&db, Some("USD")).await;
    let account = support::account(&db, fam, "Brokerage", "USD", "Investment").await;
    let placeholder = placeholder_row(&db, "MRGX").await;
    let listed = listed_row(&db, "MRGX", "XNAS").await;
    let other = listed_row(&db, "MRGY", "XNAS").await;
    // Whole seconds, so the value read back compares equal.
    let written_at = (Utc::now() - Duration::days(3))
        .naive_utc()
        .with_nanosecond(0)
        .unwrap();
    let moved = holding(&db, account, placeholder, day(2), dec!(1), Some(written_at)).await;
    let remapped_to_listed = holding(
        &db,
        account,
        listed,
        Utc::now().date_naive(),
        dec!(1),
        Some(written_at),
    )
    .await;
    let remapped_elsewhere = holding(
        &db,
        account,
        other,
        Utc::now().date_naive(),
        dec!(1),
        Some(written_at),
    )
    .await;
    sqlx::query(
        "UPDATE holdings SET provider_security_id = $2, security_locked = true WHERE id = ANY($1)",
    )
    .bind(vec![remapped_to_listed, remapped_elsewhere])
    .bind(placeholder)
    .execute(&*db)
    .await
    .unwrap();

    Merger::new(placeholder, listed)
        .merge(&db, None, true)
        .await
        .unwrap();

    assert_eq!(holding_security(&db, moved).await, listed);
    assert_eq!(provider_security(&db, remapped_to_listed).await, None);
    assert_eq!(
        provider_security(&db, remapped_elsewhere).await,
        Some(listed)
    );
    let times: Vec<NaiveDateTime> =
        sqlx::query_scalar("SELECT updated_at FROM holdings WHERE id = ANY($1) ORDER BY id")
            .bind(vec![moved, remapped_to_listed, remapped_elsewhere])
            .fetch_all(&*db)
            .await
            .unwrap();
    assert_eq!(times, vec![written_at; 3]);
}

async fn provider_security(db: &Db, id: Uuid) -> Option<Uuid> {
    sqlx::query_scalar("SELECT provider_security_id FROM holdings WHERE id = $1")
        .bind(id)
        .fetch_one(db)
        .await
        .unwrap()
}

/// Sure: test/models/security/merger_test.rb: "keeps every family's tags, and one tagging where the target already has the tag"
///
/// The assertion on `Security#tags_for(family)` is left out: RSure's tags are read through the
/// taxonomy crate, not the security.
#[tokio::test]
async fn keeps_every_familys_tags_and_one_tagging_where_the_target_already_has_the_tag() {
    let db = test_db().await;
    let fam = family(&db, Some("USD")).await;
    let other_family = family(&db, Some("USD")).await;
    let placeholder = placeholder_row(&db, "MRGX").await;
    let listed = listed_row(&db, "MRGX", "XNAS").await;
    let one = tag(&db, fam, "one").await;
    let other_tag = tag(&db, other_family, "Another household's scheme").await;
    tagging(&db, one, listed).await;
    tagging(&db, one, placeholder).await;
    tagging(&db, other_tag, placeholder).await;

    Merger::new(placeholder, listed)
        .merge(&db, None, true)
        .await
        .unwrap();

    let mut expected = vec![one, other_tag];
    expected.sort();
    assert_eq!(tag_ids_of(&db, listed).await, expected);
}

/// Sure: test/models/security/merger_test.rb: "copies a locked manual classification onto an unlocked target"
#[tokio::test]
async fn copies_a_locked_manual_classification_onto_an_unlocked_target() {
    let db = test_db().await;
    let placeholder = placeholder_row(&db, "MRGX").await;
    let listed = listed_row(&db, "MRGX", "XNAS").await;
    lock_classification(
        &db,
        placeholder,
        Classified {
            asset_class: Some("equity"),
            asset_sub_class: Some("etf"),
            sector: Some("Technology"),
            industry: Some("Software"),
            region: Some("europe"),
            ..Default::default()
        },
    )
    .await;
    let before = classification_of(&db, listed).await;
    assert_eq!(before, Classified::default());

    Merger::new(placeholder, listed)
        .merge(&db, None, true)
        .await
        .unwrap();

    assert_eq!(
        classification_of(&db, listed).await,
        Classified {
            asset_class: Some("equity"),
            asset_sub_class: Some("etf"),
            sector: Some("Technology"),
            industry: Some("Software"),
            region: Some("europe"),
            classification_source: Some("manual"),
            classification_locked: true,
        }
    );
}

/// Sure: test/models/security/merger_test.rb: "copies an approved AI classification, unlocked, onto an unclassified target"
#[tokio::test]
async fn copies_an_approved_ai_classification_unlocked_onto_an_unclassified_target() {
    let db = test_db().await;
    let placeholder = placeholder_row(&db, "MRGX").await;
    let listed = listed_row(&db, "MRGX", "XNAS").await;
    classify(
        &db,
        placeholder,
        &Classified {
            asset_class: Some("fixed_income"),
            asset_sub_class: Some("bond"),
            sector: Some("Government"),
            classification_source: Some("ai"),
            ..Default::default()
        },
    )
    .await;

    Merger::new(placeholder, listed)
        .merge(&db, None, true)
        .await
        .unwrap();

    assert_eq!(
        classification_of(&db, listed).await,
        Classified {
            asset_class: Some("fixed_income"),
            asset_sub_class: Some("bond"),
            sector: Some("Government"),
            classification_source: Some("ai"),
            classification_locked: false,
            ..Default::default()
        }
    );
}

/// Sure: test/models/security/merger_test.rb: "a copied classification keeps the target's fields the source left blank"
#[tokio::test]
async fn a_copied_classification_keeps_the_targets_fields_the_source_left_blank() {
    let db = test_db().await;
    let placeholder = placeholder_row(&db, "MRGX").await;
    let listed = listed_row(&db, "MRGX", "XNAS").await;
    classify(
        &db,
        listed,
        &Classified {
            asset_class: Some("equity"),
            asset_sub_class: Some("stock"),
            sector: Some("Financials"),
            industry: Some("Banks"),
            region: Some("north_america"),
            classification_source: Some("ai"),
            ..Default::default()
        },
    )
    .await;
    lock_classification(
        &db,
        placeholder,
        Classified {
            asset_class: Some("fixed_income"),
            asset_sub_class: Some("bond"),
            ..Default::default()
        },
    )
    .await;

    Merger::new(placeholder, listed)
        .merge(&db, None, true)
        .await
        .unwrap();

    assert_eq!(
        classification_of(&db, listed).await,
        Classified {
            asset_class: Some("fixed_income"),
            asset_sub_class: Some("bond"),
            sector: Some("Financials"),
            industry: Some("Banks"),
            region: Some("north_america"),
            classification_source: Some("manual"),
            classification_locked: true,
        }
    );
}

/// Sure: test/models/security/merger_test.rb: "a blank source sub-class keeps the target's under the same asset class only"
#[tokio::test]
async fn a_blank_source_sub_class_keeps_the_targets_under_the_same_asset_class_only() {
    let db = test_db().await;
    let placeholder = placeholder_row(&db, "MRGX").await;
    let listed = listed_row(&db, "MRGX", "XNAS").await;
    classify(
        &db,
        listed,
        &Classified {
            asset_class: Some("equity"),
            asset_sub_class: Some("etf"),
            classification_source: Some("provider"),
            ..Default::default()
        },
    )
    .await;
    lock_classification(
        &db,
        placeholder,
        Classified {
            asset_class: Some("equity"),
            ..Default::default()
        },
    )
    .await;

    Merger::new(placeholder, listed)
        .merge(&db, None, true)
        .await
        .unwrap();

    let after = classification_of(&db, listed).await;
    assert_eq!(
        (
            after.asset_class,
            after.asset_sub_class,
            after.classification_source
        ),
        (Some("equity"), Some("etf"), Some("manual"))
    );

    // Another source with a different asset class clears the sub-class the target had.
    classify(
        &db,
        listed,
        &Classified {
            asset_class: Some("fixed_income"),
            asset_sub_class: Some("bond"),
            classification_source: Some("provider"),
            ..Default::default()
        },
    )
    .await;
    let other = security(&db, "MRGO", None, Some("resolution_pending")).await;
    lock_classification(
        &db,
        other,
        Classified {
            asset_class: Some("equity"),
            ..Default::default()
        },
    )
    .await;

    Merger::new(other, listed)
        .merge(&db, None, true)
        .await
        .unwrap();

    let after = classification_of(&db, listed).await;
    assert_eq!(
        (after.asset_class, after.asset_sub_class),
        (Some("equity"), None)
    );
}

/// Sure: test/models/security/merger_test.rb: "a manual source outranks an AI target, and nothing else outranks the target"
#[tokio::test]
async fn a_manual_source_outranks_an_ai_target_and_nothing_else_outranks_the_target() {
    let cases = [
        ("manual", "ai", true),
        ("ai", "ai", false),
        ("manual", "manual", false),
        ("ai", "manual", false),
    ];
    for (i, (source, target, copies)) in cases.into_iter().enumerate() {
        let db = test_db().await;
        let listed = listed_row(&db, "MRGX", "XNAS").await;
        classify(
            &db,
            listed,
            &Classified {
                asset_class: Some("fixed_income"),
                asset_sub_class: Some("bond"),
                sector: Some("Government"),
                classification_source: Some(target),
                ..Default::default()
            },
        )
        .await;
        let placeholder = security(&db, &format!("MRG{i}"), None, Some("resolution_pending")).await;
        let source_class = match source {
            "manual" => "manual",
            _ => "ai",
        };
        classify(
            &db,
            placeholder,
            &Classified {
                asset_class: Some("equity"),
                asset_sub_class: Some("stock"),
                sector: Some("Technology"),
                classification_source: Some(source_class),
                ..Default::default()
            },
        )
        .await;
        let before = classification_of(&db, listed).await;

        Merger::new(placeholder, listed)
            .merge(&db, None, true)
            .await
            .unwrap();

        let expected = if copies {
            Classified {
                asset_class: Some("equity"),
                asset_sub_class: Some("stock"),
                sector: Some("Technology"),
                classification_source: Some(source_class),
                ..before.clone()
            }
        } else {
            before
        };
        assert_eq!(
            classification_of(&db, listed).await,
            expected,
            "{source} source onto {target} target"
        );
    }
}

/// Sure: test/models/security/merger_test.rb: "classifies a target that fails validation for an unrelated reason"
///
/// RSure's `Security` model has no validations to fail, so the target is made invalid for the
/// Sure model by an unknown provider key only, and the merge still goes through.
#[tokio::test]
async fn classifies_a_target_that_fails_validation_for_an_unrelated_reason() {
    let db = test_db().await;
    let placeholder = placeholder_row(&db, "MRGX").await;
    let listed = listed_row(&db, "MRGX", "XNAS").await;
    sqlx::query("UPDATE securities SET price_provider = 'retired_provider' WHERE id = $1")
        .bind(listed)
        .execute(&*db)
        .await
        .unwrap();
    lock_classification(
        &db,
        placeholder,
        Classified {
            asset_class: Some("equity"),
            asset_sub_class: Some("etf"),
            ..Default::default()
        },
    )
    .await;

    Merger::new(placeholder, listed)
        .merge(&db, None, true)
        .await
        .unwrap();

    assert!(!row_exists(&db, "securities", placeholder).await);
    let after = classification_of(&db, listed).await;
    assert_eq!(
        (
            after.asset_class,
            after.asset_sub_class,
            after.classification_source
        ),
        (Some("equity"), Some("etf"), Some("manual"))
    );
}

/// Sure: test/models/security/merger_test.rb: "a sector-only source leaves the target's classification untouched"
#[tokio::test]
async fn a_sector_only_source_leaves_the_targets_classification_untouched() {
    let db = test_db().await;
    let placeholder = placeholder_row(&db, "MRGX").await;
    let listed = listed_row(&db, "MRGX", "XNAS").await;
    classify(
        &db,
        listed,
        &Classified {
            asset_class: Some("equity"),
            asset_sub_class: Some("stock"),
            classification_source: Some("provider"),
            ..Default::default()
        },
    )
    .await;
    lock_classification(
        &db,
        placeholder,
        Classified {
            sector: Some("Energy"),
            industry: Some("Oil & Gas"),
            ..Default::default()
        },
    )
    .await;
    let before = classification_of(&db, listed).await;

    Merger::new(placeholder, listed)
        .merge(&db, None, true)
        .await
        .unwrap();

    assert_eq!(classification_of(&db, listed).await, before);
}

/// Sure: test/models/security/merger_test.rb: "a locked target keeps its own classification"
#[tokio::test]
async fn a_locked_target_keeps_its_own_classification() {
    let db = test_db().await;
    let placeholder = placeholder_row(&db, "MRGX").await;
    let listed = listed_row(&db, "MRGX", "XNAS").await;
    classify(
        &db,
        listed,
        &Classified {
            asset_class: Some("fixed_income"),
            asset_sub_class: Some("bond"),
            sector: Some("Government"),
            classification_source: Some("provider"),
            classification_locked: true,
            ..Default::default()
        },
    )
    .await;
    lock_classification(
        &db,
        placeholder,
        Classified {
            asset_class: Some("equity"),
            asset_sub_class: Some("stock"),
            sector: Some("Technology"),
            region: Some("europe"),
            ..Default::default()
        },
    )
    .await;
    let before = classification_of(&db, listed).await;

    Merger::new(placeholder, listed)
        .merge(&db, None, true)
        .await
        .unwrap();

    assert_eq!(classification_of(&db, listed).await, before);
}

/// Sure: test/models/security/merger_test.rb: "reads the target's lock under the merge lock, not from a stale target"
///
/// Sure holds a stale `Security` object for the target. RSure's merger takes only ids and reads both
/// rows under the lock, so each merge here sees the target as it is at that moment.
#[tokio::test]
async fn reads_the_targets_lock_under_the_merge_lock_not_from_a_stale_target() {
    let cases = [
        Classified {
            classification_source: Some("provider"),
            classification_locked: true,
            sector: Some("Government"),
            ..Default::default()
        },
        Classified {
            classification_source: Some("manual"),
            sector: Some("Government"),
            ..Default::default()
        },
    ];
    for (i, concurrent) in cases.into_iter().enumerate() {
        let db = test_db().await;
        let placeholder =
            security(&db, &format!("MRGS{i}"), None, Some("resolution_pending")).await;
        lock_classification(
            &db,
            placeholder,
            Classified {
                asset_class: Some("equity"),
                asset_sub_class: Some("stock"),
                sector: Some("Technology"),
                ..Default::default()
            },
        )
        .await;
        let listed = listed_row(&db, "MRGS", "XNAS").await;
        classify(&db, listed, &concurrent).await;
        let before = classification_of(&db, listed).await;

        Merger::new(placeholder, listed)
            .merge(&db, None, true)
            .await
            .unwrap();

        assert_eq!(
            classification_of(&db, listed).await,
            before,
            "{concurrent:?}"
        );
    }
}

/// Sure: test/models/security/merger_test.rb: "an unlocked source leaves the target's classification alone"
#[tokio::test]
async fn an_unlocked_source_leaves_the_targets_classification_alone() {
    let db = test_db().await;
    let placeholder = placeholder_row(&db, "MRGX").await;
    let listed = listed_row(&db, "MRGX", "XNAS").await;
    classify(
        &db,
        placeholder,
        &Classified {
            asset_class: Some("equity"),
            asset_sub_class: Some("stock"),
            sector: Some("Technology"),
            classification_source: Some("provider"),
            ..Default::default()
        },
    )
    .await;
    let before = classification_of(&db, listed).await;

    Merger::new(placeholder, listed)
        .merge(&db, None, true)
        .await
        .unwrap();

    assert_eq!(classification_of(&db, listed).await, before);
}

/// Sure: test/models/security/merger_test.rb: "a group keeps the first asserted classification and the first constituents"
///
/// Only the classification half is ported: fund constituents are not in RSure.
#[tokio::test]
async fn a_group_keeps_the_first_asserted_classification() {
    let db = test_db().await;
    let listed = listed_row(&db, "MRGX", "XNAS").await;
    let first = security(&db, "MRGA", None, Some("resolution_pending")).await;
    let second = security(&db, "MRGB", None, Some("resolution_pending")).await;
    classify(
        &db,
        first,
        &Classified {
            asset_class: Some("equity"),
            asset_sub_class: Some("stock"),
            sector: Some("Technology"),
            classification_source: Some("ai"),
            ..Default::default()
        },
    )
    .await;
    classify(
        &db,
        second,
        &Classified {
            asset_class: Some("fixed_income"),
            asset_sub_class: Some("bond"),
            sector: Some("Government"),
            classification_source: Some("ai"),
            ..Default::default()
        },
    )
    .await;

    merge_group(&db, &[first, second], listed, &mut BTreeSet::new())
        .await
        .unwrap();

    let after = classification_of(&db, listed).await;
    assert_eq!(
        (after.asset_class, after.sector, after.classification_source),
        (Some("equity"), Some("Technology"), Some("ai"))
    );
}

/// `SecurityPlaceholderSettlementJob`: a pending placeholder merges into the listed security.
/// Sure: test/jobs/security_placeholder_settlement_job_test.rb: "merges a pending placeholder into the listed security"
#[tokio::test]
async fn job_merges_a_pending_placeholder_into_the_listed_security() {
    let db = test_db().await;
    let placeholder = placeholder_row(&db, "STLX").await;
    let listed = listed_row(&db, "STLX", "XNAS").await;

    settle_placeholder(
        &db,
        &json!({ "placeholder_id": placeholder, "security_id": listed }),
    )
    .await
    .unwrap();

    assert!(!row_exists(&db, "securities", placeholder).await);
}

/// Sure: test/jobs/security_placeholder_settlement_job_test.rb: "skips a placeholder that was settled another way before the job ran"
#[tokio::test]
async fn job_skips_a_placeholder_that_was_settled_another_way_before_the_job_ran() {
    let db = test_db().await;
    let placeholder = placeholder_row(&db, "STLX").await;
    let listed = listed_row(&db, "STLX", "XNAS").await;
    sqlx::query("UPDATE securities SET offline = false, offline_reason = NULL WHERE id = $1")
        .bind(placeholder)
        .execute(&*db)
        .await
        .unwrap();

    settle_placeholder(
        &db,
        &json!({ "placeholder_id": placeholder, "security_id": listed }),
    )
    .await
    .unwrap();

    assert!(row_exists(&db, "securities", placeholder).await);
}

/// Sure: test/jobs/security_placeholder_settlement_job_test.rb: "does nothing when either security is gone"
#[tokio::test]
async fn job_does_nothing_when_either_security_is_gone() {
    let db = test_db().await;
    let placeholder = placeholder_row(&db, "STLX").await;
    let listed = listed_row(&db, "STLX", "XNAS").await;
    sqlx::query("DELETE FROM securities WHERE id = $1")
        .bind(placeholder)
        .execute(&*db)
        .await
        .unwrap();

    settle_placeholder(
        &db,
        &json!({ "placeholder_id": placeholder, "security_id": listed }),
    )
    .await
    .unwrap();
    assert!(row_exists(&db, "securities", listed).await);
}

/// RSure's condition, beyond Sure's test: a placeholder that has a venue is not a placeholder.
#[tokio::test]
async fn job_leaves_a_security_with_a_venue_alone() {
    let db = test_db().await;
    let venue = security(&db, "STLY", Some("XNYS"), Some("resolution_pending")).await;
    let listed = listed_row(&db, "STLY", "XNAS").await;

    settle_placeholder(
        &db,
        &json!({ "placeholder_id": venue, "security_id": listed }),
    )
    .await
    .unwrap();

    assert!(row_exists(&db, "securities", venue).await);
}

/// RSure's condition, beyond Sure's test: an offline security whose reason is not a pending
/// resolution is left for a person to confirm.
#[tokio::test]
async fn job_leaves_an_offline_security_for_another_reason_alone() {
    let db = test_db().await;
    let offline = security(&db, "STLZ", None, Some("no_match")).await;
    let listed = listed_row(&db, "STLZ", "XNAS").await;

    settle_placeholder(
        &db,
        &json!({ "placeholder_id": offline, "security_id": listed }),
    )
    .await
    .unwrap();

    assert!(row_exists(&db, "securities", offline).await);
}
