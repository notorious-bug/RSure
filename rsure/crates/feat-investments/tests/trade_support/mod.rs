//! Shared setup for the trade tests: the rows Sure's `EntriesTestHelper`, `Holding.create!`,
//! `Security::Split.create!` and `Trade.create!` write, and the lot helpers of
//! test/models/holding_lot_disposal_test.rb.
//!
//! The disposal tests run with the clock frozen at June 10th, 2024, 12:00, as Sure's `travel_to`
//! does: every row they create carries that `created_at`, so same-day order is set explicitly.
#![allow(dead_code)]
#![allow(clippy::too_many_arguments)]

use chrono::{Duration, NaiveDate, NaiveDateTime};
use feat_investments::engine::materializer::{self, Strategy};
use kernel::db::Db;
use rust_decimal::Decimal;
use uuid::Uuid;

// Each test crate that includes this module uses only some of these re-exports.
#[allow(unused_imports)]
pub use crate::common::{
    cache, create_account, create_holding, create_movement, create_price, create_rate,
    create_split, create_ticker, create_trade, create_trade_fx, days_ago, empty_family, fixture_db,
    price_from, provider_link, set_trade_exchange_rate, set_trade_label, today, trade_ids,
};

/// `Date.new(2024, 6, day)`: the clock of the holding lot tests.
pub fn d(day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(2024, 6, day).unwrap()
}

/// `TODAY = Time.zone.local(2024, 6, 10, 12)`: the frozen clock.
pub fn trade_clock() -> NaiveDateTime {
    d(10).and_hms_opt(12, 0, 0).unwrap()
}

/// `families(:empty).accounts.create!(name:, balance:, currency:, cost_basis_method:)`.
pub async fn setup_account(db: &Db, name: &str, currency: &str, method: &str) -> Uuid {
    let account = create_account(db, empty_family(), name, currency, 20000).await;
    set_method(db, account, method).await;
    account
}

/// `account.update!(cost_basis_method:)`.
pub async fn set_method(db: &Db, account: Uuid, method: &str) {
    sqlx::query("UPDATE accounts SET cost_basis_method = $2 WHERE id = $1")
        .bind(account)
        .bind(method)
        .execute(db)
        .await
        .unwrap();
}

/// `Security.create!(ticker:, name:)` with a USD price on each of June 1st to 10th.
pub async fn priced(db: &Db, ticker: &str, price: Decimal) -> Uuid {
    let security = create_ticker(db, ticker, ticker).await;
    for day in 1..=10 {
        create_price(db, security, d(day), price, "USD").await;
    }
    security
}

/// `create_trade(security, account:, qty:, date:, price:)` in USD, entered at the frozen clock:
/// returns the entry id.
pub async fn trade(
    db: &Db,
    account: Uuid,
    security: Uuid,
    qty: Decimal,
    price: Decimal,
    day: u32,
) -> Uuid {
    trade_in(
        db,
        account,
        security,
        qty,
        price,
        d(day),
        "USD",
        Decimal::ZERO,
    )
    .await
}

/// `create_trade(security, account:, qty:, date:, price:, currency:, fee:)` at the frozen clock.
pub async fn trade_in(
    db: &Db,
    account: Uuid,
    security: Uuid,
    qty: Decimal,
    price: Decimal,
    date: NaiveDate,
    currency: &str,
    fee: Decimal,
) -> Uuid {
    let entry = create_trade_fx(db, account, security, qty, date, price, currency, fee)
        .await
        .entry_id;
    set_created_at(db, entry, trade_clock()).await;
    entry
}

/// `trade(..., label: Trade::TRANSFER_LABEL)`: a transfer in, or out when `qty` is negative.
pub async fn transfer(
    db: &Db,
    account: Uuid,
    security: Uuid,
    qty: Decimal,
    price: Decimal,
    day: u32,
) -> Uuid {
    let entry = trade(db, account, security, qty, price, day).await;
    set_trade_label(db, entry, "Transfer").await;
    entry
}

/// `entered_in_order(*entries)`: the frozen clock gives every entry one `created_at`, so the
/// order they were entered is set one second apart.
pub async fn entered_in_order(db: &Db, entries: &[Uuid]) {
    for (index, entry) in entries.iter().enumerate() {
        set_created_at(db, *entry, trade_clock() + Duration::seconds(index as i64)).await;
    }
}

/// `entry.update_columns(created_at:)`.
pub async fn set_created_at(db: &Db, entry: Uuid, created_at: NaiveDateTime) {
    sqlx::query("UPDATE entries SET created_at = $2 WHERE id = $1")
        .bind(entry)
        .bind(created_at)
        .execute(db)
        .await
        .unwrap();
}

/// The `created_at` of an entry.
pub async fn entry_created_at(db: &Db, entry: Uuid) -> NaiveDateTime {
    sqlx::query_scalar("SELECT created_at FROM entries WHERE id = $1")
        .bind(entry)
        .fetch_one(db)
        .await
        .unwrap()
}

/// `Trade.find(entry.entryable_id)`: the trade row of an entry.
pub async fn trade_row_of(db: &Db, entry: Uuid) -> Uuid {
    sqlx::query_scalar("SELECT entryable_id FROM entries WHERE id = $1")
        .bind(entry)
        .fetch_one(db)
        .await
        .unwrap()
}

/// `Trade.find(...).update_columns(lot_source_entry_id:)`.
pub async fn set_lot_column(db: &Db, sale: Uuid, lot: Option<Uuid>) {
    sqlx::query(
        "UPDATE trades SET lot_source_entry_id = $2 WHERE id = (SELECT entryable_id FROM entries WHERE id = $1)",
    )
    .bind(sale)
    .bind(lot)
    .execute(db)
    .await
    .unwrap();
}

/// `Trade.where(...).update_all(qty:)`.
pub async fn set_trade_qty(db: &Db, entry: Uuid, qty: Decimal) {
    sqlx::query(
        "UPDATE trades SET qty = $2 WHERE id = (SELECT entryable_id FROM entries WHERE id = $1)",
    )
    .bind(entry)
    .bind(qty)
    .execute(db)
    .await
    .unwrap();
}

/// `Trade.where(...).update_all(security_id:)`.
pub async fn set_trade_security(db: &Db, entry: Uuid, security: Uuid) {
    sqlx::query("UPDATE trades SET security_id = $2 WHERE id = (SELECT entryable_id FROM entries WHERE id = $1)")
        .bind(entry)
        .bind(security)
        .execute(db)
        .await
        .unwrap();
}

/// `entry.destroy!`: the entry and its trade. The lots go with the entry, and the sales that
/// named it keep their choice empty.
pub async fn destroy_entry(db: &Db, entry: Uuid) {
    sqlx::query("DELETE FROM trades WHERE id = (SELECT entryable_id FROM entries WHERE id = $1)")
        .bind(entry)
        .execute(db)
        .await
        .unwrap();
    sqlx::query("DELETE FROM entries WHERE id = $1")
        .bind(entry)
        .execute(db)
        .await
        .unwrap();
}

/// `Holding.create!` with a cost basis, which `create_holding` cannot set. Returns the row id.
pub async fn holding_with_basis(
    db: &Db,
    account: Uuid,
    security: Uuid,
    date: NaiveDate,
    qty: Decimal,
    price: Decimal,
    amount: Decimal,
    currency: &str,
    cost_basis: Option<Decimal>,
) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO holdings (account_id, security_id, date, qty, price, amount, currency, cost_basis, \
           created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, now(), now()) RETURNING id",
    )
    .bind(account)
    .bind(security)
    .bind(date)
    .bind(qty)
    .bind(price)
    .bind(amount)
    .bind(currency)
    .bind(cost_basis)
    .fetch_one(db)
    .await
    .unwrap()
}

/// `closed_snapshot(account, security, date)`: the snapshot written the day a position closes.
pub async fn closed_snapshot(db: &Db, account: Uuid, security: Uuid, date: NaiveDate) -> Uuid {
    holding_with_basis(
        db,
        account,
        security,
        date,
        Decimal::ZERO,
        Decimal::ZERO,
        Decimal::ZERO,
        "USD",
        None,
    )
    .await
}

/// `Security::Split.create!(ex_date:, numerator:, denominator:, source: "manual")`.
pub async fn split(db: &Db, security: Uuid, ex_date: NaiveDate, numerator: i32, denominator: i32) {
    create_split(db, security, ex_date, numerator, denominator).await;
}

/// `ExchangeRate.create!` (EUR to USD and any other pair); a second row for the same pair and
/// date is refused by the table's unique index.
pub async fn rate(db: &Db, from: &str, to: &str, date: NaiveDate, value: Decimal) {
    create_rate(db, from, to, date, value).await;
}

/// `ExchangeRate.where(from_currency:, to_currency:).delete_all`.
pub async fn delete_rates(db: &Db, from: &str, to: &str) {
    sqlx::query("DELETE FROM exchange_rates WHERE from_currency = $1 AND to_currency = $2")
        .bind(from)
        .bind(to)
        .execute(db)
        .await
        .unwrap();
}

/// `Security::Price` rows are not needed by the realized-gain tests; this is the list of
/// holdings of an account, as Sure's `account.holdings.to_a`.
pub async fn account_holdings(db: &Db, account: Uuid) -> Vec<kernel::models::Holding> {
    sqlx::query_as("SELECT * FROM holdings WHERE account_id = $1 ORDER BY date, id")
        .bind(account)
        .fetch_all(db)
        .await
        .unwrap()
}

/// `Trade.create!` without an entry: a trade row alone, as Sure's model spec creates it.
pub async fn insert_bare_trade(
    db: &Db,
    security: Uuid,
    price: Option<Decimal>,
    qty: Option<Decimal>,
    currency: &str,
    label: &str,
) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO trades (security_id, price, qty, currency, investment_activity_label, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, now(), now()) RETURNING id",
    )
    .bind(security)
    .bind(price)
    .bind(qty)
    .bind(currency)
    .bind(label)
    .fetch_one(db)
    .await
    .unwrap()
}

/// The rows of `holdings` the disposal tests read back: the holding's cost basis on a date.
pub async fn cost_basis_on(
    db: &Db,
    account: Uuid,
    security: Uuid,
    date: NaiveDate,
) -> Option<Decimal> {
    sqlx::query_scalar(
        "SELECT cost_basis FROM holdings WHERE account_id = $1 AND security_id = $2 AND date = $3 \
         ORDER BY currency LIMIT 1",
    )
    .bind(account)
    .bind(security)
    .bind(date)
    .fetch_one(db)
    .await
    .unwrap()
}

/// `Holding.find_by!(security:, date:).qty`.
pub async fn qty_on(db: &Db, account: Uuid, security: Uuid, date: NaiveDate) -> Decimal {
    sqlx::query_scalar(
        "SELECT qty FROM holdings WHERE account_id = $1 AND security_id = $2 AND date = $3 \
         ORDER BY currency LIMIT 1",
    )
    .bind(account)
    .bind(security)
    .bind(date)
    .fetch_one(db)
    .await
    .unwrap()
}

/// `HoldingLot.where(security:).sum(:qty)`.
pub async fn lot_qty_sum(db: &Db, security: Uuid) -> Decimal {
    sqlx::query_scalar::<_, Option<Decimal>>(
        "SELECT SUM(qty) FROM holding_lots WHERE security_id = $1",
    )
    .bind(security)
    .fetch_one(db)
    .await
    .unwrap()
    .unwrap_or(Decimal::ZERO)
}

/// `HoldingLot.find_by!(source_entry: entry).id`.
pub async fn lot_of_entry(db: &Db, entry: Uuid) -> Uuid {
    sqlx::query_scalar("SELECT id FROM holding_lots WHERE source_entry_id = $1")
        .bind(entry)
        .fetch_one(db)
        .await
        .unwrap()
}

/// `HoldingLot.derived.find_by!(source_entry_id:).qty`.
pub async fn lot_qty_of_entry(db: &Db, entry: Uuid) -> Decimal {
    sqlx::query_scalar("SELECT qty FROM holding_lots WHERE source_entry_id = $1")
        .bind(entry)
        .fetch_one(db)
        .await
        .unwrap()
}

/// `HoldingLot.count`.
pub async fn lot_count(db: &Db) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM holding_lots")
        .fetch_one(db)
        .await
        .unwrap()
}

/// `HoldingLot.where(security:).opening.sole.qty`.
pub async fn opening_qty(db: &Db, security: Uuid) -> Decimal {
    sqlx::query_scalar(
        "SELECT qty FROM holding_lots WHERE security_id = $1 AND source_entry_id IS NULL",
    )
    .bind(security)
    .fetch_one(db)
    .await
    .unwrap()
}

/// `HoldingLot.derived.where(account:)`: the derived lots of an account.
pub async fn derived_lots(db: &Db, account: Uuid) -> Vec<(Uuid, Option<Uuid>, Decimal)> {
    sqlx::query_as(
        "SELECT id, source_entry_id, qty FROM holding_lots WHERE account_id = $1 AND source_entry_id IS NOT NULL ORDER BY id",
    )
    .bind(account)
    .fetch_all(db)
    .await
    .unwrap()
}

/// `HoldingLot.create!(account:, security:, origin_security:, qty:, currency:, clamped:)` with no
/// source entry: an opening lot.
pub async fn opening_lot(
    db: &Db,
    account: Uuid,
    security: Uuid,
    qty: Decimal,
    currency: &str,
    clamped: bool,
) {
    sqlx::query(
        "INSERT INTO holding_lots (account_id, security_id, origin_security_id, qty, currency, clamped, \
           created_at, updated_at) VALUES ($1, $2, $2, $3, $4, $5, now(), now())",
    )
    .bind(account)
    .bind(security)
    .bind(qty)
    .bind(currency)
    .bind(clamped)
    .execute(db)
    .await
    .unwrap();
}

/// `HoldingLotDisposal.where(sale_entry: sale)`: `(lot source entry, qty, unit cost)` per row.
pub async fn disposals_of(db: &Db, sale: Uuid) -> Vec<(Option<Uuid>, Decimal, Option<Decimal>)> {
    sqlx::query_as(
        "SELECT lot_source_entry_id, qty, unit_cost FROM holding_lot_disposals WHERE sale_entry_id = $1 ORDER BY id",
    )
    .bind(sale)
    .fetch_all(db)
    .await
    .unwrap()
}

/// `HoldingLotDisposal.count`.
pub async fn disposal_count(db: &Db) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM holding_lot_disposals")
        .fetch_one(db)
        .await
        .unwrap()
}

/// `HoldingLotDisposal.where(sale_entry:).sum("qty * unit_cost")`.
pub async fn disposal_cost_of(db: &Db, sale: Uuid) -> Decimal {
    sqlx::query_scalar::<_, Option<Decimal>>(
        "SELECT SUM(qty * unit_cost) FROM holding_lot_disposals WHERE sale_entry_id = $1",
    )
    .bind(sale)
    .fetch_one(db)
    .await
    .unwrap()
    .unwrap_or(Decimal::ZERO)
}

/// `HoldingLotDisposal.where(sale_entry:).pluck(:id)`.
pub async fn disposal_ids(db: &Db, sale: Uuid) -> Vec<Uuid> {
    sqlx::query_scalar("SELECT id FROM holding_lot_disposals WHERE sale_entry_id = $1 ORDER BY id")
        .bind(sale)
        .fetch_all(db)
        .await
        .unwrap()
}

/// `HoldingLot.in_partition([account.id], [security.id]).include?(...)`.
pub async fn lots_in_partition(db: &Db, account: Uuid, security: Uuid) -> bool {
    feat_investments::engine::holding_lots::in_partition(db, &[account], &[security])
        .await
        .unwrap()
        .contains(&(account, security))
}

/// `Holding::Materializer.new(account, strategy:, security_ids:).materialize_holdings`, with the
/// clock at June 10th.
pub async fn materialize(
    db: &Db,
    account: Uuid,
    strategy: Strategy,
    security_ids: Option<&[Uuid]>,
) {
    materializer::materialize_holdings(db, account, strategy, d(10), security_ids)
        .await
        .unwrap();
}

/// `HoldingLot.where(security:).sum(:qty)` of the stored lots of one security, rows only.
pub async fn lot_qtys(db: &Db, security: Uuid) -> Vec<Decimal> {
    sqlx::query_scalar(
        "SELECT qty FROM holding_lots WHERE security_id = $1 ORDER BY acquired_on, id",
    )
    .bind(security)
    .fetch_all(db)
    .await
    .unwrap()
}

/// The calendar of Sure's trade tests (`Date.new(2026, 3, day)`), moved onto the real calendar
/// with the same day offsets, so the tests never depend on a fixed date.
pub fn sure_day(day: u32) -> NaiveDate {
    today() - Duration::days(60) + Duration::days(i64::from(day) - 1)
}
