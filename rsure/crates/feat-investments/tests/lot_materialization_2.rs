//! Port of the tests of test/models/holding_lot_test.rb and test/models/holding_lot_disposal_test.rb
//! that need only the materializer, the calculators, the lots and disposals, and their SQL setup.
//! Tests that call Holding or Trade model methods (avg_cost, realized_gain_loss, lot_choices,
//! remap_security!, reset_security_to_provider!, set_manual_cost_basis!, set_manual_total_cost!,
//! unlock_cost!, Trade lot naming) are not ported here; they are listed by name in the report.
//!
//! Sure's `Entry#destroy` cascades to lots through the database's own foreign key, and
//! `AccountProvider#destroy` nullifies its holdings; both are reproduced in SQL.

mod common;

use chrono::{NaiveDate, NaiveDateTime};
use common::*;
use feat_investments::engine::holding_lots;
use feat_investments::engine::materializer::{self, Strategy};
use feat_investments::engine::portfolio_snapshot::PortfolioSnapshot;
use feat_investments::engine::reverse_calculator;
use kernel::db::Db;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use uuid::Uuid;

/// `Date.new(2024, 6, day)`: the Sure tests run with the clock at June 10th, 2024.
fn d(day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(2024, 6, day).unwrap()
}

fn today() -> NaiveDate {
    d(10)
}

/// `TWO_THIRDS_UP` and `TWO_THIRDS_LAST` of the Sure test.
fn two_thirds_up() -> Decimal {
    dec!(0.666666666666666667)
}

fn two_thirds_last() -> Decimal {
    dec!(0.666666666666666666)
}

/// `families(:empty).accounts.create!(name: "Lots", balance: 20000, currency: "USD", cost_basis_method:)`.
async fn setup_account(db: &Db, method: &str) -> Uuid {
    let account = create_account(db, empty_family(), "Lots", "USD", 20000).await;
    set_method(db, account, method).await;
    account
}

async fn set_method(db: &Db, account: Uuid, method: &str) {
    sqlx::query("UPDATE accounts SET cost_basis_method = $2 WHERE id = $1")
        .bind(account)
        .bind(method)
        .execute(db)
        .await
        .unwrap();
}

/// `Security.create!` with a USD price on each of June 1st to 10th.
async fn priced_security(db: &Db, ticker: &str, price: Decimal) -> Uuid {
    let security = create_ticker(db, ticker, ticker).await;
    for day in 1..=10 {
        create_price(db, security, d(day), price, "USD").await;
    }
    security
}

/// `trade(security, qty, price, day)` in USD; returns the entry id.
async fn trade(
    db: &Db,
    account: Uuid,
    security: Uuid,
    qty: Decimal,
    price: Decimal,
    day: u32,
) -> Uuid {
    create_trade_fx(db, account, security, qty, d(day), price, "USD", dec!(0))
        .await
        .entry_id
}

/// `trade(..., label: Trade::TRANSFER_LABEL)`.
async fn transfer_in(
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

/// `Trade#update!(qty:)`.
async fn set_trade_qty(db: &Db, entry: Uuid, qty: Decimal) {
    sqlx::query(
        "UPDATE trades SET qty = $2 WHERE id = (SELECT entryable_id FROM entries WHERE id = $1)",
    )
    .bind(entry)
    .bind(qty)
    .execute(db)
    .await
    .unwrap();
}

/// `Trade.where(id: entry.entryable_id).update_all(security_id:)`.
async fn set_trade_security(db: &Db, entry: Uuid, security: Uuid) {
    sqlx::query("UPDATE trades SET security_id = $2 WHERE id = (SELECT entryable_id FROM entries WHERE id = $1)")
        .bind(entry)
        .bind(security)
        .execute(db)
        .await
        .unwrap();
}

/// `entry.destroy!`: the entry and its trade. Its lots go with it through the database's cascade
/// on `holding_lots.source_entry_id`.
async fn destroy_entry(db: &Db, entry: Uuid) {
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

/// `@account_provider.destroy!`: the provider's holdings are nullified, then the link goes.
async fn destroy_provider(db: &Db, provider: Uuid) {
    sqlx::query("UPDATE holdings SET account_provider_id = NULL WHERE account_provider_id = $1")
        .bind(provider)
        .execute(db)
        .await
        .unwrap();
    sqlx::query("DELETE FROM account_providers WHERE id = $1")
        .bind(provider)
        .execute(db)
        .await
        .unwrap();
}

/// `@account.holdings.create!(security:, date:, qty:, price: 30, amount: qty * 30, currency: "USD",
/// cost_basis:, cost_basis_source: basis && "provider", account_provider:)`.
async fn provider_row(
    db: &Db,
    account: Uuid,
    provider: Uuid,
    security: Uuid,
    date: NaiveDate,
    qty: Decimal,
    basis: Option<Decimal>,
) {
    sqlx::query(
        "INSERT INTO holdings (account_id, security_id, date, qty, price, amount, currency, \
           cost_basis, cost_basis_source, account_provider_id, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, 30, $5, 'USD', $6, $7, $8, now(), now())",
    )
    .bind(account)
    .bind(security)
    .bind(date)
    .bind(qty)
    .bind(qty * dec!(30))
    .bind(basis)
    .bind(basis.map(|_| "provider"))
    .bind(provider)
    .execute(db)
    .await
    .unwrap();
}

/// `@account.holdings.find_by!(security:, date: d(10)).update!(qty:, amount: qty * 30)`.
async fn set_provider_qty(db: &Db, account: Uuid, security: Uuid, qty: Decimal) {
    sqlx::query(
        "UPDATE holdings SET qty = $3, amount = $3 * 30 \
         WHERE account_id = $1 AND security_id = $2 AND date = $4",
    )
    .bind(account)
    .bind(security)
    .bind(qty)
    .bind(d(10))
    .execute(db)
    .await
    .unwrap();
}

/// `@account.holdings.find_by!(security:, date:).cost_basis`.
async fn cost_on(db: &Db, account: Uuid, security: Uuid, date: NaiveDate) -> Option<Decimal> {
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

/// `@account.holdings.find_by!(security:, date:).qty`.
async fn qty_on(db: &Db, account: Uuid, security: Uuid, date: NaiveDate) -> Decimal {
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
async fn lot_qty_sum(db: &Db, security: Uuid) -> Decimal {
    sqlx::query_scalar::<_, Option<Decimal>>(
        "SELECT SUM(qty) FROM holding_lots WHERE security_id = $1",
    )
    .bind(security)
    .fetch_one(db)
    .await
    .unwrap()
    .unwrap_or(Decimal::ZERO)
}

/// `HoldingLot.where(security:).order(:acquired_on).pluck(:qty)`.
async fn lot_qtys(db: &Db, security: Uuid) -> Vec<Decimal> {
    sqlx::query_scalar(
        "SELECT qty FROM holding_lots WHERE security_id = $1 ORDER BY acquired_on, id",
    )
    .bind(security)
    .fetch_all(db)
    .await
    .unwrap()
}

/// `HoldingLot.find_by!(source_entry: entry).id`.
async fn lot_of_entry(db: &Db, entry: Uuid) -> Uuid {
    sqlx::query_scalar("SELECT id FROM holding_lots WHERE source_entry_id = $1")
        .bind(entry)
        .fetch_one(db)
        .await
        .unwrap()
}

/// `HoldingLot.where(security:).opening`: the opening lots of a security, by id.
async fn opening_ids(db: &Db, security: Uuid) -> Vec<Uuid> {
    sqlx::query_scalar("SELECT id FROM holding_lots WHERE security_id = $1 AND source_entry_id IS NULL ORDER BY id")
        .bind(security)
        .fetch_all(db)
        .await
        .unwrap()
}

/// `HoldingLot.where(security:).opening.sole.qty`.
async fn opening_qty(db: &Db, security: Uuid) -> Decimal {
    sqlx::query_scalar(
        "SELECT qty FROM holding_lots WHERE security_id = $1 AND source_entry_id IS NULL",
    )
    .bind(security)
    .fetch_one(db)
    .await
    .unwrap()
}

/// `HoldingLot.where(security:).derived.sole.qty`.
async fn derived_qty(db: &Db, security: Uuid) -> Decimal {
    sqlx::query_scalar(
        "SELECT qty FROM holding_lots WHERE security_id = $1 AND source_entry_id IS NOT NULL",
    )
    .bind(security)
    .fetch_one(db)
    .await
    .unwrap()
}

/// `HoldingLot.pluck(:source_entry_id)`, by lot id.
async fn lot_sources(db: &Db) -> Vec<Option<Uuid>> {
    sqlx::query_scalar("SELECT source_entry_id FROM holding_lots ORDER BY id")
        .fetch_all(db)
        .await
        .unwrap()
}

/// `HoldingLot.count`.
async fn lot_count(db: &Db) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM holding_lots")
        .fetch_one(db)
        .await
        .unwrap()
}

/// `HoldingLotDisposal.count`.
async fn disposal_count(db: &Db) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM holding_lot_disposals")
        .fetch_one(db)
        .await
        .unwrap()
}

/// The disposal rows of one sale, by id.
async fn disposal_ids(db: &Db, sale: Uuid) -> Vec<Uuid> {
    sqlx::query_scalar("SELECT id FROM holding_lot_disposals WHERE sale_entry_id = $1 ORDER BY id")
        .bind(sale)
        .fetch_all(db)
        .await
        .unwrap()
}

/// `HoldingLot.in_partition([account.id], [security.id]).include?([account.id, security.id])`.
async fn in_partition(db: &Db, account: Uuid, security: Uuid) -> bool {
    holding_lots::in_partition(db, &[account], &[security])
        .await
        .unwrap()
        .contains(&(account, security))
}

/// `Holding::Materializer.new(@account.reload, strategy:, security_ids:).materialize_holdings`
/// with the clock at June 10th.
async fn materialize(db: &Db, account: Uuid, strategy: Strategy, security_ids: Option<&[Uuid]>) {
    materializer::materialize_holdings(db, account, strategy, today(), security_ids)
        .await
        .unwrap();
}

/// `updated_at` of one lot.
async fn lot_updated_at(db: &Db, lot: Uuid) -> NaiveDateTime {
    sqlx::query_scalar("SELECT updated_at FROM holding_lots WHERE id = $1")
        .bind(lot)
        .fetch_one(db)
        .await
        .unwrap()
}

/// `(qty, clamped)` of one lot.
async fn lot_qty_clamped(db: &Db, lot: Uuid) -> (Decimal, bool) {
    sqlx::query_as("SELECT qty, clamped FROM holding_lots WHERE id = $1")
        .bind(lot)
        .fetch_one(db)
        .await
        .unwrap()
}

/// The fixture of `build_reverse_fixture`: a provider-only position, a position with 2 units held
/// before its first imported trade, and an import whose trades add up to more than the provider
/// reports.
struct ReverseFixture {
    account: Uuid,
    provider: Uuid,
    provider_only: Uuid,
    opening: Uuid,
    gapped: Uuid,
}

async fn build_reverse_fixture(db: &Db) -> ReverseFixture {
    let account = setup_account(db, "average").await;
    let provider = provider_link(db, empty_family(), account).await;
    let provider_only = priced_security(db, "LOTF", dec!(30)).await;
    let opening = priced_security(db, "LOTG", dec!(30)).await;
    let gapped = priced_security(db, "LOTH", dec!(30)).await;

    trade(db, account, opening, dec!(10), dec!(100), 3).await;
    trade(db, account, opening, dec!(-4), dec!(30), 5).await;
    trade(db, account, opening, dec!(2), dec!(110), 7).await;
    trade(db, account, gapped, dec!(5), dec!(100), 2).await;
    trade(db, account, gapped, dec!(5), dec!(150), 4).await;

    provider_row(
        db,
        account,
        provider,
        provider_only,
        d(10),
        dec!(10),
        Some(dec!(50)),
    )
    .await;
    provider_row(db, account, provider, opening, d(10), dec!(10), None).await;
    provider_row(db, account, provider, gapped, d(10), dec!(3), None).await;

    ReverseFixture {
        account,
        provider,
        provider_only,
        opening,
        gapped,
    }
}

// --- The book ---------------------------------------------------------------

// --- Stored lots ------------------------------------------------------------

/// Sure: test/models/holding_lot_test.rb: "a buy after lots exist adds one derived lot and leaves the earlier one alone"
#[tokio::test]
async fn a_buy_after_lots_exist_adds_one_derived_lot_and_leaves_the_earlier_one_alone() {
    let db = fixture_db().await;
    let account = setup_account(&db, "average").await;
    let security = priced_security(&db, "LOTA", dec!(30)).await;
    let first = trade(&db, account, security, dec!(60), dec!(12), 2).await;
    materialize(&db, account, Strategy::Forward, None).await;
    let first_lot = lot_of_entry(&db, first).await;

    let before = lot_count(&db).await;
    trade(&db, account, security, dec!(40), dec!(20), 4).await;
    materialize(&db, account, Strategy::Forward, None).await;
    assert_eq!(lot_count(&db).await - before, 1);

    let (qty, unit_cost, acquired_on): (Decimal, Option<Decimal>, Option<NaiveDate>) =
        sqlx::query_as("SELECT qty, unit_cost, acquired_on FROM holding_lots WHERE id = $1")
            .bind(first_lot)
            .fetch_one(&*db)
            .await
            .unwrap();
    assert_eq!(
        (qty, unit_cost, acquired_on),
        (dec!(60), Some(dec!(12)), Some(d(2)))
    );
    let (qty, unit_cost): (Decimal, Option<Decimal>) =
        sqlx::query_as("SELECT qty, unit_cost FROM holding_lots WHERE id <> $1")
            .bind(first_lot)
            .fetch_one(&*db)
            .await
            .unwrap();
    assert_eq!((qty, unit_cost), (dec!(40), Some(dec!(20))));
}

/// Sure: test/models/holding_lot_test.rb: "re-materializing moves a lot's updated_at only when the lot changes"
#[tokio::test]
async fn re_materializing_moves_a_lots_updated_at_only_when_the_lot_changes() {
    let db = fixture_db().await;
    let fixture = build_reverse_fixture(&db).await;
    materialize(&db, fixture.account, Strategy::Reverse, None).await;
    let derived: Uuid = sqlx::query_scalar(
        "SELECT id FROM holding_lots WHERE security_id = $1 AND acquired_on = $2 AND source_entry_id IS NOT NULL",
    )
    .bind(fixture.opening)
    .bind(d(3))
    .fetch_one(&*db)
    .await
    .unwrap();
    let opening = opening_ids(&db, fixture.opening).await[0];
    // 1.day.ago.change(usec: 0) with the clock at June 10th, 12:00.
    let stale = d(9).and_hms_opt(12, 0, 0).unwrap();
    sqlx::query("UPDATE holding_lots SET updated_at = $1 WHERE id = $2 OR id = $3")
        .bind(stale)
        .bind(derived)
        .bind(opening)
        .execute(&*db)
        .await
        .unwrap();

    materialize(&db, fixture.account, Strategy::Reverse, None).await;
    assert_eq!(
        (
            lot_updated_at(&db, derived).await,
            lot_updated_at(&db, opening).await
        ),
        (stale, stale),
        "nothing changed"
    );

    trade(&db, fixture.account, fixture.opening, dec!(-2), dec!(30), 8).await;
    set_provider_qty(&db, fixture.account, fixture.opening, dec!(12)).await;
    materialize(&db, fixture.account, Strategy::Reverse, None).await;
    assert!(
        lot_updated_at(&db, derived).await > stale,
        "the sale relieved the lot"
    );
    assert!(
        lot_updated_at(&db, opening).await > stale,
        "the opening lot was restated"
    );
}

/// Sure: test/models/holding_lot_test.rb: "a sale with nothing held, then a transfer-in, keeps the stored lots equal to the position"
#[tokio::test]
async fn a_sale_with_nothing_held_then_a_transfer_in_keeps_the_stored_lots_equal_to_the_position() {
    let db = fixture_db().await;
    let account = setup_account(&db, "average").await;
    let security = priced_security(&db, "LOTC", dec!(30)).await;
    trade(&db, account, security, dec!(-5), dec!(30), 2).await;
    let transfer = transfer_in(&db, account, security, dec!(5), dec!(30), 3).await;
    trade(&db, account, security, dec!(10), dec!(10), 4).await;

    materialize(&db, account, Strategy::Forward, None).await;

    assert_eq!(qty_on(&db, account, security, d(10)).await, dec!(10));
    assert_eq!(lot_qty_sum(&db, security).await, dec!(10));
    assert_eq!(
        lot_qty_clamped(&db, lot_of_entry(&db, transfer).await)
            .await
            .0,
        dec!(0)
    );
}

/// Sure: test/models/holding_lot_test.rb: "a pro-rata rounding residual lands on the last open lot"
#[tokio::test]
async fn a_pro_rata_rounding_residual_lands_on_the_last_open_lot() {
    let db = fixture_db().await;
    let account = setup_account(&db, "average").await;
    let security = priced_security(&db, "LOTR", dec!(30)).await;
    trade(&db, account, security, dec!(1), dec!(10), 2).await;
    trade(&db, account, security, dec!(1), dec!(10), 3).await;
    trade(&db, account, security, dec!(1), dec!(10), 4).await;
    trade(&db, account, security, dec!(-1), dec!(30), 5).await;

    materialize(&db, account, Strategy::Forward, None).await;

    assert_eq!(
        lot_qtys(&db, security).await,
        vec![two_thirds_up(), two_thirds_up(), two_thirds_last()]
    );
}

/// Sure: test/models/holding_lot_test.rb: "sum of open lot qty equals snapshot qty on every date"
#[tokio::test]
async fn sum_of_open_lot_qty_equals_snapshot_qty_on_every_date() {
    let db = fixture_db().await;
    let account = setup_account(&db, "average").await;
    let parcels = priced_security(&db, "LOTP", dec!(30)).await;
    let split = priced_security(&db, "LOTS", dec!(30)).await;
    let moved = priced_security(&db, "LOTT", dec!(30)).await;
    trade(&db, account, parcels, dec!(60), dec!(12), 2).await;
    trade(&db, account, parcels, dec!(40), dec!(20), 4).await;
    trade(&db, account, parcels, dec!(-40), dec!(25), 6).await;
    trade(&db, account, split, dec!(10), dec!(10), 2).await;
    trade(&db, account, split, dec!(20), dec!(13.37), 3).await;
    create_split(&db, split, d(4), 3, 1).await;
    trade(&db, account, split, dec!(-7), dec!(30), 5).await;
    transfer_in(&db, account, moved, dec!(5), dec!(30), 3).await;
    trade(&db, account, moved, dec!(10), dec!(10), 4).await;
    trade(&db, account, moved, dec!(-4), dec!(30), 8).await;

    for day in 2..=10 {
        materializer::materialize_holdings(&db, account, Strategy::Forward, d(day), None)
            .await
            .unwrap();
        for security in [parcels, split, moved] {
            assert_eq!(
                qty_on(&db, account, security, d(day)).await,
                lot_qty_sum(&db, security).await,
                "{security} on {}",
                d(day)
            );
        }
    }
    assert_eq!(
        qty_on(&db, account, split, d(10)).await,
        dec!(83),
        "the split and a sale are crossed"
    );
}

/// Sure: test/models/holding_lot_test.rb: "a split that does not divide evenly leaves the lots adding up to the provider's quantity"
#[tokio::test]
async fn a_split_that_does_not_divide_evenly_leaves_the_lots_adding_up_to_the_providers_quantity() {
    let db = fixture_db().await;
    let account = setup_account(&db, "average").await;
    let provider = provider_link(&db, empty_family(), account).await;
    let security = priced_security(&db, "SPL3", dec!(30)).await;
    trade(&db, account, security, dec!(2), dec!(10), 2).await;
    create_split(&db, security, d(4), 3, 2).await;
    provider_row(&db, account, provider, security, d(10), dec!(10), None).await;

    materialize(&db, account, Strategy::Reverse, None).await;

    assert_eq!(lot_qty_sum(&db, security).await, dec!(10));
    assert!(in_partition(&db, account, security).await);
    assert_eq!(
        (
            opening_qty(&db, security).await,
            derived_qty(&db, security).await
        ),
        (dec!(7), dec!(3)),
        "only the opening lot moved"
    );
}

/// Sure: test/models/holding_lot_test.rb: "absorbing the residual records no disposal and moves no other lot under the average method"
#[tokio::test]
async fn absorbing_the_residual_records_no_disposal_and_moves_no_other_lot_under_the_average_method()
 {
    let db = fixture_db().await;
    let account = setup_account(&db, "average").await;
    let provider = provider_link(&db, empty_family(), account).await;
    let security = priced_security(&db, "SPL4", dec!(30)).await;
    trade(&db, account, security, dec!(2), dec!(10), 2).await;
    create_split(&db, security, d(4), 3, 2).await;
    provider_row(&db, account, provider, security, d(10), dec!(10), None).await;

    let disposals_before = disposal_count(&db).await;
    materialize(&db, account, Strategy::Reverse, None).await;

    assert_eq!(
        disposal_count(&db).await,
        disposals_before,
        "no disposal recorded"
    );
    assert_eq!(derived_qty(&db, security).await, dec!(3));
    assert_eq!(lot_qty_sum(&db, security).await, dec!(10));
    assert!(in_partition(&db, account, security).await);
}

/// Sure: test/models/holding_lot_test.rb: "once a fifo sale has taken the opening lot, the last open lot takes the residual"
#[tokio::test]
async fn once_a_fifo_sale_has_taken_the_opening_lot_the_last_open_lot_takes_the_residual() {
    let db = fixture_db().await;
    let account = setup_account(&db, "fifo").await;
    let provider = provider_link(&db, empty_family(), account).await;
    let security = priced_security(&db, "SPL5", dec!(30)).await;
    trade(&db, account, security, dec!(2), dec!(10), 2).await;
    create_split(&db, security, d(4), 3, 2).await;
    trade(&db, account, security, dec!(-8), dec!(30), 5).await;
    provider_row(&db, account, provider, security, d(10), dec!(2), None).await;

    materialize(&db, account, Strategy::Reverse, None).await;

    assert_eq!(lot_qty_sum(&db, security).await, dec!(2));
    assert!(in_partition(&db, account, security).await);
}

/// Sure: test/models/holding_lot_test.rb: "sum of open lot qty equals the provider snapshot, opening lot included"
#[tokio::test]
async fn sum_of_open_lot_qty_equals_the_provider_snapshot_opening_lot_included() {
    let db = fixture_db().await;
    let fixture = build_reverse_fixture(&db).await;

    materialize(&db, fixture.account, Strategy::Reverse, None).await;

    for security in [fixture.provider_only, fixture.opening] {
        assert_eq!(
            lot_qty_sum(&db, security).await,
            dec!(10),
            "security {security}"
        );
        assert_eq!(opening_ids(&db, security).await.len(), 1);
    }
}

/// Sure: test/models/holding_lot_test.rb: "provider-only position with no trades keeps its provider basis"
#[tokio::test]
async fn provider_only_position_with_no_trades_keeps_its_provider_basis() {
    let db = fixture_db().await;
    let fixture = build_reverse_fixture(&db).await;

    materialize(&db, fixture.account, Strategy::Reverse, None).await;

    let (cost, source): (Option<Decimal>, Option<String>) = sqlx::query_as(
        "SELECT cost_basis, cost_basis_source FROM holdings WHERE account_id = $1 AND security_id = $2 AND date = $3",
    )
    .bind(fixture.account)
    .bind(fixture.provider_only)
    .bind(d(10))
    .fetch_one(&*db)
    .await
    .unwrap();
    assert_eq!(
        (cost, source.as_deref()),
        (Some(dec!(50)), Some("provider"))
    );
    let lot: (Option<Uuid>, Decimal, Option<Decimal>, String, bool) = sqlx::query_as(
        "SELECT source_entry_id, qty, unit_cost, currency, clamped FROM holding_lots WHERE security_id = $1",
    )
    .bind(fixture.provider_only)
    .fetch_one(&*db)
    .await
    .unwrap();
    assert_eq!(
        lot,
        (None, dec!(10), Some(dec!(50)), "USD".to_string(), false),
        "an opening lot"
    );
}

/// Sure: test/models/holding_lot_test.rb: "an opening lot takes the provider cost when the position has no calculated holdings"
#[tokio::test]
async fn an_opening_lot_takes_the_provider_cost_when_the_position_has_no_calculated_holdings() {
    let db = fixture_db().await;
    let account = setup_account(&db, "average").await;
    let provider = provider_link(&db, empty_family(), account).await;
    // No market prices: the position has no calculated holdings.
    let security = create_ticker(&db, "LOTU", "LOTU").await;
    sqlx::query(
        "INSERT INTO holdings (account_id, security_id, date, qty, price, amount, currency, \
           cost_basis, cost_basis_source, account_provider_id, created_at, updated_at) \
         VALUES ($1, $2, $3, 10, 100, 1000, 'USD', 50, 'provider', $4, now(), now())",
    )
    .bind(account)
    .bind(security)
    .bind(d(5))
    .bind(provider)
    .execute(&*db)
    .await
    .unwrap();

    materialize(&db, account, Strategy::Reverse, None).await;

    let unit_cost: Option<Decimal> = sqlx::query_scalar(
        "SELECT unit_cost FROM holding_lots WHERE security_id = $1 AND source_entry_id IS NULL",
    )
    .bind(security)
    .fetch_one(&*db)
    .await
    .unwrap();
    assert_eq!(unit_cost, Some(dec!(50)));
}

/// Sure: test/models/holding_lot_test.rb: "the opening lot does not move the calculated figure"
#[tokio::test]
async fn the_opening_lot_does_not_move_the_calculated_figure() {
    let db = fixture_db().await;
    let fixture = build_reverse_fixture(&db).await;

    materialize(&db, fixture.account, Strategy::Reverse, None).await;

    assert_eq!(
        cost_on(&db, fixture.account, fixture.opening, d(8)).await,
        Some(dec!(102.5))
    );
    let (qty, unit_cost, origin): (Decimal, Option<Decimal>, Option<Uuid>) = sqlx::query_as(
        "SELECT qty, unit_cost, origin_security_id FROM holding_lots WHERE security_id = $1 AND source_entry_id IS NULL",
    )
    .bind(fixture.opening)
    .fetch_one(&*db)
    .await
    .unwrap();
    assert_eq!(
        (qty, unit_cost, origin),
        (dec!(1.333333333333333333), None, Some(fixture.opening))
    );
    let derived: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM holding_lots WHERE security_id = $1 AND source_entry_id IS NOT NULL",
    )
    .bind(fixture.opening)
    .fetch_one(&*db)
    .await
    .unwrap();
    assert_eq!(derived, 2, "one per buy");
}

/// Sure: test/models/holding_lot_test.rb: "provider quantity below trade-derived quantity clamps the opening lot and records it"
#[tokio::test]
async fn provider_quantity_below_trade_derived_quantity_clamps_the_opening_lot_and_records_it() {
    let db = fixture_db().await;
    let fixture = build_reverse_fixture(&db).await;

    materialize(&db, fixture.account, Strategy::Reverse, None).await;

    let lot = opening_ids(&db, fixture.gapped).await[0];
    assert_eq!(lot_qty_clamped(&db, lot).await, (dec!(0), true));
    let clamped: Vec<Uuid> =
        sqlx::query_scalar("SELECT security_id FROM holding_lots WHERE clamped")
            .fetch_all(&*db)
            .await
            .unwrap();
    assert_eq!(
        clamped,
        vec![fixture.gapped],
        "nothing flagged on the controls"
    );
}

/// Sure: test/models/holding_lot_test.rb: "provider quantity below trade-derived quantity makes the position unknown"
#[tokio::test]
async fn provider_quantity_below_trade_derived_quantity_makes_the_position_unknown() {
    let db = fixture_db().await;
    let fixture = build_reverse_fixture(&db).await;

    materialize(&db, fixture.account, Strategy::Reverse, None).await;

    assert_eq!(
        cost_on(&db, fixture.account, fixture.gapped, d(9)).await,
        None,
        "trades alone give 125"
    );
    assert_eq!(
        cost_on(&db, fixture.account, fixture.opening, d(9)).await,
        Some(dec!(102.5)),
        "the control keeps its figure"
    );
}

/// Sure: test/models/holding_lot_test.rb: "split rounding does not clamp a position the trades fully explain"
#[tokio::test]
async fn split_rounding_does_not_clamp_a_position_the_trades_fully_explain() {
    let db = fixture_db().await;
    let account = setup_account(&db, "average").await;
    let provider = provider_link(&db, empty_family(), account).await;
    let security = priced_security(&db, "ROUND", dec!(30)).await;
    trade(&db, account, security, dec!(1), dec!(30), 2).await;
    create_split(&db, security, d(5), 1, 3).await;
    provider_row(
        &db,
        account,
        provider,
        security,
        d(10),
        dec!(0.333333333333333333),
        None,
    )
    .await;

    materialize(&db, account, Strategy::Reverse, None).await;

    let clamped: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM holding_lots WHERE security_id = $1 AND clamped)",
    )
    .bind(security)
    .fetch_one(&*db)
    .await
    .unwrap();
    assert!(!clamped, "rounding read as a short position");
}

/// Sure: test/models/holding_lot_test.rb: "a clamped position that the provider brings back above its trades is unclamped"
#[tokio::test]
async fn a_clamped_position_that_the_provider_brings_back_above_its_trades_is_unclamped() {
    let db = fixture_db().await;
    let fixture = build_reverse_fixture(&db).await;
    materialize(&db, fixture.account, Strategy::Reverse, None).await;
    let lot = opening_ids(&db, fixture.gapped).await[0];
    assert_eq!(lot_qty_clamped(&db, lot).await, (dec!(0), true));

    set_provider_qty(&db, fixture.account, fixture.gapped, dec!(12)).await;
    materialize(&db, fixture.account, Strategy::Reverse, None).await;

    assert_eq!(
        lot_qty_clamped(&db, lot).await,
        (dec!(2), false),
        "12 reported against 10 traded"
    );
}

/// Sure: test/models/holding_lot_test.rb: "an unclamped position that the provider drops below its trades is clamped"
#[tokio::test]
async fn an_unclamped_position_that_the_provider_drops_below_its_trades_is_clamped() {
    let db = fixture_db().await;
    let fixture = build_reverse_fixture(&db).await;
    materialize(&db, fixture.account, Strategy::Reverse, None).await;
    let lot = opening_ids(&db, fixture.opening).await[0];
    assert_eq!(
        lot_qty_clamped(&db, lot).await,
        (dec!(1.333333333333333333), false)
    );
    assert_eq!(
        cost_on(&db, fixture.account, fixture.opening, d(9)).await,
        Some(dec!(102.5))
    );

    set_provider_qty(&db, fixture.account, fixture.opening, dec!(5)).await;
    materialize(&db, fixture.account, Strategy::Reverse, None).await;

    assert_eq!(
        lot_qty_clamped(&db, lot).await,
        (dec!(0), true),
        "5 reported against 8 traded"
    );
    assert_eq!(
        cost_on(&db, fixture.account, fixture.opening, d(9)).await,
        None,
        "the stored figure is cleared"
    );
}

/// Sure: test/models/holding_lot_test.rb: "an opening lot goes once the trades explain the whole position"
#[tokio::test]
async fn an_opening_lot_goes_once_the_trades_explain_the_whole_position() {
    let db = fixture_db().await;
    let fixture = build_reverse_fixture(&db).await;
    materialize(&db, fixture.account, Strategy::Reverse, None).await;
    assert_eq!(opening_ids(&db, fixture.opening).await.len(), 1);

    set_provider_qty(&db, fixture.account, fixture.opening, dec!(8)).await;
    materialize(&db, fixture.account, Strategy::Reverse, None).await;

    assert!(
        opening_ids(&db, fixture.opening).await.is_empty(),
        "8 reported against 8 traded"
    );
    assert_eq!(lot_qty_sum(&db, fixture.opening).await, dec!(8));
}

/// Sure: test/models/holding_lot_test.rb: "a scheduled sale does not open a lot"
#[tokio::test]
async fn a_scheduled_sale_does_not_open_a_lot() {
    let db = fixture_db().await;
    let account = setup_account(&db, "average").await;
    let provider = provider_link(&db, empty_family(), account).await;
    let security = priced_security(&db, "LOTZ", dec!(30)).await;
    trade(&db, account, security, dec!(60), dec!(12), 2).await;
    trade(&db, account, security, dec!(40), dec!(20), 4).await;
    trade(&db, account, security, dec!(-40), dec!(25), 6).await;
    trade(&db, account, security, dec!(-10), dec!(30), 15).await;
    provider_row(&db, account, provider, security, d(10), dec!(60), None).await;

    materialize(&db, account, Strategy::Reverse, None).await;

    assert!(opening_ids(&db, security).await.is_empty());
    assert_eq!(lot_qty_sum(&db, security).await, dec!(60));
}

/// Sure: test/models/holding_lot_test.rb: "a forward sync after unlinking leaves the opening lots alone"
#[tokio::test]
async fn a_forward_sync_after_unlinking_leaves_the_opening_lots_alone() {
    let db = fixture_db().await;
    let fixture = build_reverse_fixture(&db).await;
    materialize(&db, fixture.account, Strategy::Reverse, None).await;
    let openings = opening_ids(&db, fixture.provider_only).await;
    let openings: Vec<Uuid> = openings
        .into_iter()
        .chain(opening_ids(&db, fixture.opening).await)
        .chain(opening_ids(&db, fixture.gapped).await)
        .collect();
    assert_eq!(openings.len(), 3);

    destroy_provider(&db, fixture.provider).await;
    materialize(&db, fixture.account, Strategy::Forward, None).await;

    let after: Vec<Uuid> = opening_ids(&db, fixture.provider_only)
        .await
        .into_iter()
        .chain(opening_ids(&db, fixture.opening).await)
        .chain(opening_ids(&db, fixture.gapped).await)
        .collect();
    assert_eq!(after, openings);
    let derived: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM holding_lots WHERE source_entry_id IS NOT NULL")
            .fetch_one(&*db)
            .await
            .unwrap();
    assert_eq!(derived, 4, "the derived lots are still the forward path's");
}

/// Sure: test/models/holding_lot_test.rb: "deleting a trade deletes its derived lot"
#[tokio::test]
async fn deleting_a_trade_deletes_its_derived_lot() {
    let db = fixture_db().await;
    let account = setup_account(&db, "average").await;
    let security = priced_security(&db, "LOTD", dec!(30)).await;
    let keep = trade(&db, account, security, dec!(10), dec!(12), 2).await;
    let gone = trade(&db, account, security, dec!(5), dec!(20), 4).await;
    materialize(&db, account, Strategy::Forward, None).await;

    destroy_entry(&db, gone).await;

    assert_eq!(lot_sources(&db).await, vec![Some(keep)]);
}

/// Sure: test/models/holding_lot_test.rb: "a buy edited into a sale loses its lot on the next materialization"
#[tokio::test]
async fn a_buy_edited_into_a_sale_loses_its_lot_on_the_next_materialization() {
    let db = fixture_db().await;
    let account = setup_account(&db, "average").await;
    let security = priced_security(&db, "LOTE", dec!(30)).await;
    let keep = trade(&db, account, security, dec!(10), dec!(12), 2).await;
    let edited = trade(&db, account, security, dec!(5), dec!(20), 4).await;
    materialize(&db, account, Strategy::Forward, None).await;

    set_trade_qty(&db, edited, dec!(-5)).await;
    materialize(&db, account, Strategy::Forward, None).await;

    assert_eq!(lot_sources(&db).await, vec![Some(keep)]);
    let qty: Decimal = sqlx::query_scalar("SELECT qty FROM holding_lots")
        .fetch_one(&*db)
        .await
        .unwrap();
    assert_eq!(qty, dec!(5));
}

/// Sure: test/models/holding_lot_test.rb: "a trade moved to another security without its lot takes the lot along at the next materialization"
#[tokio::test]
async fn a_trade_moved_to_another_security_without_its_lot_takes_the_lot_along_at_the_next_materialization()
 {
    let db = fixture_db().await;
    let account = setup_account(&db, "average").await;
    let from = priced_security(&db, "LOTJ", dec!(30)).await;
    let to = priced_security(&db, "LOTK", dec!(30)).await;
    let entry = trade(&db, account, from, dec!(10), dec!(12), 2).await;
    materialize(&db, account, Strategy::Forward, None).await;
    let lot = lot_of_entry(&db, entry).await;

    set_trade_security(&db, entry, to).await;
    materialize(&db, account, Strategy::Forward, None).await;

    let (moved, security): (Uuid, Uuid) =
        sqlx::query_as("SELECT id, security_id FROM holding_lots")
            .fetch_one(&*db)
            .await
            .unwrap();
    assert_eq!((moved, security), (lot, to));
}

/// Sure: test/models/holding_lot_test.rb: "a reverse run scoped to one security books lots for that security only"
#[tokio::test]
async fn a_reverse_run_scoped_to_one_security_books_lots_for_that_security_only() {
    let db = fixture_db().await;
    let fixture = build_reverse_fixture(&db).await;
    let snapshot = PortfolioSnapshot::load(&db, fixture.account).await.unwrap();

    let result = reverse_calculator::calculate(
        &db,
        fixture.account,
        today(),
        Some(&[fixture.opening]),
        &snapshot,
    )
    .await
    .unwrap();

    let keys: Vec<Uuid> = result.lots_by_security.keys().copied().collect();
    assert_eq!(keys, vec![fixture.opening]);
}

/// Sure: test/models/holding_lot_test.rb: "a fifo sale of a position costing 10^9 or more a unit stores its disposal"
#[tokio::test]
async fn a_fifo_sale_of_a_position_costing_10_9_or_more_a_unit_stores_its_disposal() {
    let db = fixture_db().await;
    let account = create_account(&db, empty_family(), "VND", "VND", 0).await;
    set_method(&db, account, "fifo").await;
    let security = priced_security(&db, "BRKD", dec!(700000)).await;
    for day in 1..=10 {
        create_rate(&db, "USD", "VND", d(day), dec!(25000)).await;
    }
    trade(&db, account, security, dec!(2), dec!(700000), 2).await;
    let sale = trade(&db, account, security, dec!(-1), dec!(700000), 3).await;

    materialize(&db, account, Strategy::Forward, None).await;

    let unit_cost: Option<Decimal> =
        sqlx::query_scalar("SELECT unit_cost FROM holding_lot_disposals WHERE sale_entry_id = $1")
            .bind(sale)
            .fetch_one(&*db)
            .await
            .unwrap();
    assert_eq!(unit_cost, Some(dec!(17500000000)));
}

// --- Disposals ---------------------------------------------------------------

/// Sure: test/models/holding_lot_disposal_test.rb: "a transfer-in sold under fifo leaves the remaining position's basis known, forward and reverse"
#[tokio::test]
async fn a_transfer_in_sold_under_fifo_leaves_the_remaining_positions_basis_known_forward_and_reverse()
 {
    let db = fixture_db().await;
    for strategy in [Strategy::Forward, Strategy::Reverse] {
        let mut figures = Vec::new();
        for method in ["average", "fifo"] {
            let account = setup_account(&db, method).await;
            let label = format!("FIFT{strategy:?}{method}");
            let security = priced_security(&db, &label, dec!(30)).await;
            transfer_in(&db, account, security, dec!(10), dec!(30), 2).await;
            trade(&db, account, security, dec!(10), dec!(12), 3).await;
            trade(&db, account, security, dec!(-10), dec!(30), 5).await;
            if strategy == Strategy::Reverse {
                let provider = provider_link(&db, empty_family(), account).await;
                provider_row(&db, account, provider, security, d(10), dec!(10), None).await;
            }
            materialize(&db, account, strategy, None).await;
            figures.push(cost_on(&db, account, security, d(9)).await);
        }

        assert_eq!(
            figures,
            vec![None, Some(dec!(12))],
            "{strategy:?}: average stays unknown until the position closes"
        );
    }
}

/// Sure: test/models/holding_lot_disposal_test.rb: "a materialization scoped to one security restates only that security's disposals"
#[tokio::test]
async fn a_materialization_scoped_to_one_security_restates_only_that_securitys_disposals() {
    let db = fixture_db().await;
    let account = setup_account(&db, "fifo").await;
    let kept = priced_security(&db, "FIFK", dec!(30)).await;
    let restated = priced_security(&db, "FIFS", dec!(30)).await;
    trade(&db, account, kept, dec!(10), dec!(12), 2).await;
    trade(&db, account, restated, dec!(10), dec!(12), 2).await;
    let kept_sale = trade(&db, account, kept, dec!(-4), dec!(25), 5).await;
    let restated_sale = trade(&db, account, restated, dec!(-4), dec!(25), 5).await;
    materialize(&db, account, Strategy::Forward, None).await;
    let kept_ids = disposal_ids(&db, kept_sale).await;

    set_trade_qty(&db, restated_sale, dec!(-6)).await;
    materialize(&db, account, Strategy::Forward, Some(&[restated])).await;

    assert_eq!(disposal_ids(&db, kept_sale).await, kept_ids);
    let restated_qty: Vec<Decimal> =
        sqlx::query_scalar("SELECT qty FROM holding_lot_disposals WHERE sale_entry_id = $1")
            .bind(restated_sale)
            .fetch_all(&*db)
            .await
            .unwrap();
    assert_eq!(restated_qty, vec![dec!(6)]);
}
