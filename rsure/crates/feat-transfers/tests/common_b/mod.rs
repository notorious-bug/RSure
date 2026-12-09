//! Fixtures and SQL helpers for the matching tests (`tests/common_b`). Transactions, transfers and
//! rejections are inserted with SQL, so the candidate tests do not depend on `model.rs`.
#![allow(dead_code)]

use chrono::{Duration, NaiveDate, Utc};
use feat_transfers::auto_match;
use feat_transfers::candidates::{self, Candidate, CandidateOptions};
use kernel::db::Db;
use kernel::test_support::{self, TestDb, identify};
use rust_decimal::Decimal;
use sqlx::{Postgres, pool::PoolConnection};
use uuid::Uuid;

/// The "today" the fixtures' ERB dates are computed from (`Date.current` in Sure's tests).
pub fn today() -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 12, 7).expect("a valid date")
}

/// `n.days.ago.to_date`.
pub fn days_ago(days: i64) -> NaiveDate {
    today() - Duration::days(days)
}

/// The id of a fixture label, as `accounts(:depository)` or `categories(:income)`.
pub fn label(name: &str) -> Uuid {
    identify(name)
}

pub fn dylan_family() -> Uuid {
    label("dylan_family")
}

/// A fresh database with Sure's fixtures and the locale files loaded.
pub async fn fixture_db() -> TestDb {
    kernel::i18n::ensure_loaded();
    let db = test_support::test_db().await;
    test_support::fixtures_at(&db, today().and_hms_opt(10, 0, 0).expect("a valid time"))
        .await
        .expect("fixtures load");
    db
}

pub async fn conn(db: &Db) -> PoolConnection<Postgres> {
    db.acquire().await.expect("a connection")
}

/// An entry and its transaction, as Sure's `create_transaction` returns them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Leg {
    pub entry: Uuid,
    pub transaction: Uuid,
}

/// `create_transaction(date:, account:, amount:)` in USD without a category.
pub async fn tx(db: &Db, account: Uuid, date: NaiveDate, amount: &str) -> Leg {
    tx_full(db, account, date, amount, "USD", None).await
}

/// `create_transaction(..., currency:)`.
pub async fn tx_cur(db: &Db, account: Uuid, date: NaiveDate, amount: &str, currency: &str) -> Leg {
    tx_full(db, account, date, amount, currency, None).await
}

/// `create_transaction(..., category:)` in USD.
pub async fn tx_cat(db: &Db, account: Uuid, date: NaiveDate, amount: &str, category: Uuid) -> Leg {
    tx_full(db, account, date, amount, "USD", Some(category)).await
}

pub async fn tx_full(
    db: &Db,
    account: Uuid,
    date: NaiveDate,
    amount: &str,
    currency: &str,
    category: Option<Uuid>,
) -> Leg {
    let now = Utc::now().naive_utc();
    let transaction: Uuid = sqlx::query_scalar(
        "INSERT INTO transactions (category_id, created_at, updated_at) VALUES ($1, $2, $2) RETURNING id",
    )
    .bind(category)
    .bind(now)
    .fetch_one(db)
    .await
    .expect("transaction inserted");
    let entry: Uuid = sqlx::query_scalar(
        "INSERT INTO entries (account_id, amount, currency, date, name, entryable_type, entryable_id, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, 'Transaction', 'Transaction', $5, $6, $6) RETURNING id",
    )
    .bind(account)
    .bind(Decimal::from_str_exact(amount).expect("a decimal amount"))
    .bind(currency)
    .bind(date)
    .bind(transaction)
    .bind(now)
    .fetch_one(db)
    .await
    .expect("entry inserted");
    Leg { entry, transaction }
}

/// `account.update!(plaid_account_id: ...)`-style linking: a provider row, which is what makes an
/// account `linked` for the cross-currency path.
pub async fn link_account(db: &Db, account: Uuid) {
    let now = Utc::now().naive_utc();
    sqlx::query(
        "INSERT INTO account_providers (account_id, provider_id, provider_type, created_at, updated_at) \
         VALUES ($1, gen_random_uuid(), 'PlaidAccount', $2, $2)",
    )
    .bind(account)
    .bind(now)
    .execute(db)
    .await
    .expect("provider linked");
}

pub async fn exclude(db: &Db, leg: Leg) {
    sqlx::query("UPDATE entries SET excluded = TRUE WHERE id = $1")
        .bind(leg.entry)
        .execute(db)
        .await
        .expect("excluded");
}

pub async fn set_category(db: &Db, leg: Leg, category: Option<Uuid>) {
    sqlx::query("UPDATE transactions SET category_id = $2 WHERE id = $1")
        .bind(leg.transaction)
        .bind(category)
        .execute(db)
        .await
        .expect("category set");
}

/// `Transfer.create!` in SQL. The amount is the outflow's absolute amount, as `Transfer::Creator`
/// sets it. Returns the transfer id.
pub async fn insert_transfer(db: &Db, inflow: Uuid, outflow: Uuid, status: &str) -> Uuid {
    let now = Utc::now().naive_utc();
    sqlx::query_scalar(
        "INSERT INTO transfers (inflow_transaction_id, outflow_transaction_id, amount, status, created_at, updated_at) \
         VALUES ($1, $2, COALESCE((SELECT ABS(amount) FROM entries WHERE entryable_type = 'Transaction' AND entryable_id = $2), 0), $3, $4, $4) \
         RETURNING id",
    )
    .bind(inflow)
    .bind(outflow)
    .bind(status)
    .bind(now)
    .fetch_one(db)
    .await
    .expect("transfer inserted")
}

pub async fn insert_rejected(db: &Db, inflow: Uuid, outflow: Uuid) {
    let now = Utc::now().naive_utc();
    sqlx::query(
        "INSERT INTO rejected_transfers (inflow_transaction_id, outflow_transaction_id, created_at, updated_at) \
         VALUES ($1, $2, $3, $3)",
    )
    .bind(inflow)
    .bind(outflow)
    .bind(now)
    .execute(db)
    .await
    .expect("rejection inserted");
}

/// `exchange_rates` rows: (from, to, date, rate).
pub async fn exchange_rate(db: &Db, from: &str, to: &str, date: NaiveDate, rate: &str) {
    let now = Utc::now().naive_utc();
    sqlx::query(
        "INSERT INTO exchange_rates (from_currency, to_currency, date, rate, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $5)",
    )
    .bind(from)
    .bind(to)
    .bind(date)
    .bind(Decimal::from_str_exact(rate).expect("a decimal rate"))
    .bind(now)
    .execute(db)
    .await
    .expect("rate inserted");
}

/// Sure's `load_family_currency_rates`: rates to the family currency only.
pub async fn load_family_currency_rates(db: &Db) {
    exchange_rate(db, "GBP", "USD", days_ago(1), "1.25").await;
    exchange_rate(db, "CAD", "USD", days_ago(1), "0.72").await;
}

/// Sure's `load_exchange_prices`: USD to CAD around 1.40, with the inverse rates.
pub async fn load_exchange_prices(db: &Db) {
    let rates = [
        (days_ago(4), "1.36"),
        (days_ago(3), "1.37"),
        (days_ago(2), "1.38"),
        (days_ago(1), "1.39"),
        (today(), "1.40"),
    ];
    for (date, rate) in rates {
        exchange_rate(db, "USD", "CAD", date, rate).await;
        let inverse = Decimal::from_str_exact(rate).expect("a decimal rate");
        let inverse = (Decimal::ONE / inverse).round_dp(6);
        exchange_rate(db, "CAD", "USD", date, &inverse.to_string()).await;
    }
}

/// The family's candidates with Sure's defaults (`@family.transfer_match_candidates`).
pub async fn candidates_default(db: &Db) -> Vec<Candidate> {
    let mut conn = conn(db).await;
    candidates::transfer_match_candidates(&mut conn, dylan_family(), &CandidateOptions::default())
        .await
        .expect("candidates")
}

/// `candidate_pairs`: [inflow transaction, outflow transaction] of each default candidate.
pub async fn candidate_pairs(db: &Db) -> Vec<(Uuid, Uuid)> {
    candidates_default(db)
        .await
        .into_iter()
        .map(|row| (row.inflow_transaction_id, row.outflow_transaction_id))
        .collect()
}

/// `@family.transfer_match_candidates(include_rejected: false, displace_pending_cross_currency: true)`.
pub async fn displacing_candidates(db: &Db) -> Vec<Candidate> {
    let mut conn = conn(db).await;
    candidates::transfer_match_candidates(
        &mut conn,
        dylan_family(),
        &CandidateOptions {
            include_rejected: false,
            displace_pending_cross_currency: true,
            ..Default::default()
        },
    )
    .await
    .expect("candidates")
}

/// `@family.auto_match_transfers!(account:)` with the default tolerance. Returns the created ids.
pub async fn auto_match(db: &Db, account: Option<Uuid>) -> Vec<Uuid> {
    auto_match::auto_match_transfers(
        db,
        dylan_family(),
        account,
        candidates::exchange_rate_tolerance(),
    )
    .await
    .expect("auto match")
}

pub async fn transfer_count(db: &Db) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM transfers")
        .fetch_one(db)
        .await
        .expect("count")
}

pub async fn transfer_exists(db: &Db, inflow: Uuid, outflow: Uuid) -> bool {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM transfers WHERE inflow_transaction_id = $1 AND outflow_transaction_id = $2)",
    )
    .bind(inflow)
    .bind(outflow)
    .fetch_one(db)
    .await
    .expect("exists")
}

pub async fn transfer_exists_by_id(db: &Db, id: Uuid) -> bool {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM transfers WHERE id = $1)")
        .bind(id)
        .fetch_one(db)
        .await
        .expect("exists")
}

pub async fn transfer_status(db: &Db, id: Uuid) -> String {
    sqlx::query_scalar("SELECT status FROM transfers WHERE id = $1")
        .bind(id)
        .fetch_one(db)
        .await
        .expect("status")
}

pub async fn transfer_id_for_outflow(db: &Db, outflow: Uuid) -> Option<Uuid> {
    sqlx::query_scalar("SELECT id FROM transfers WHERE outflow_transaction_id = $1")
        .bind(outflow)
        .fetch_optional(db)
        .await
        .expect("transfer lookup")
}

pub async fn transfer_between(db: &Db, inflow: Uuid, outflow: Uuid) -> Option<Uuid> {
    sqlx::query_scalar(
        "SELECT id FROM transfers WHERE inflow_transaction_id = $1 AND outflow_transaction_id = $2",
    )
    .bind(inflow)
    .bind(outflow)
    .fetch_optional(db)
    .await
    .expect("transfer lookup")
}

pub async fn rejected_count(db: &Db) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM rejected_transfers")
        .fetch_one(db)
        .await
        .expect("count")
}

pub async fn kind_of(db: &Db, transaction: Uuid) -> String {
    sqlx::query_scalar("SELECT kind FROM transactions WHERE id = $1")
        .bind(transaction)
        .fetch_one(db)
        .await
        .expect("kind")
}

pub async fn transaction_exists(db: &Db, transaction: Uuid) -> bool {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM transactions WHERE id = $1)")
        .bind(transaction)
        .fetch_one(db)
        .await
        .expect("exists")
}

pub fn assert_pair(pairs: &[(Uuid, Uuid)], inflow: Uuid, outflow: Uuid) {
    assert!(
        pairs.contains(&(inflow, outflow)),
        "pair ({inflow}, {outflow}) missing from {pairs:?}"
    );
}

pub fn assert_no_pair(pairs: &[(Uuid, Uuid)], inflow: Uuid, outflow: Uuid) {
    assert!(
        !pairs.contains(&(inflow, outflow)),
        "pair ({inflow}, {outflow}) unexpectedly present"
    );
}
