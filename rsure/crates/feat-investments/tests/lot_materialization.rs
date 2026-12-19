//! Port of the materializer tests of test/models/holding/lot_book_test.rb: the holdings the lot
//! book's materialization writes, checked against the pre-lot tracker, and the lots' effect on the
//! transfer-in position.
//!
//! `ReferenceCalculatorTracker` is Sure's stub (`Holding::LotBook.stub(:new, ...)`): a book that
//! ignores lot arguments, so the calculators run as they did before lots existed.

mod common;

use chrono::NaiveDate;
use common::*;
use feat_investments::engine::cost_book::{CostBook, load_inputs};
use feat_investments::engine::forward_calculator::ForwardCalculator;
use feat_investments::engine::holding_data::{Ratio, scale};
use feat_investments::engine::lot_book::{CostBasisMethod, Disposal, Lot, LotBook};
use feat_investments::engine::materializer::{self, Strategy};
use kernel::db::Db;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use uuid::Uuid;

/// `Date.new(2024, 6, day)`: the materializer runs with `today` as 2024-06-10 (`travel_to`).
fn d(day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(2024, 6, day).unwrap()
}

fn today() -> NaiveDate {
    d(10)
}

/// The pre-lot tracker as a cost book. `apply` ignores the lot arguments, a transfer-in is a no-op
/// and the lot list is empty, which is what the calculators did before lots.
///
/// Sure: `Holding::LotBookTest::ReferenceCalculatorTracker < ReferenceTracker`.
#[derive(Debug, Clone)]
struct ReferenceCalculatorTracker {
    total_cost: Decimal,
    total_qty: Decimal,
    unknown: bool,
}

impl ReferenceCalculatorTracker {
    fn new(_method: CostBasisMethod) -> Self {
        let mut tracker = ReferenceCalculatorTracker {
            total_cost: Decimal::ZERO,
            total_qty: Decimal::ZERO,
            unknown: false,
        };
        tracker.reset();
        tracker
    }

    fn reset(&mut self) {
        self.total_cost = Decimal::ZERO;
        self.total_qty = Decimal::ZERO;
        self.unknown = false;
    }

    fn buy(&mut self, price: Option<Decimal>, qty: Decimal) {
        if qty <= Decimal::ZERO {
            return;
        }
        if price.is_none() {
            self.unknown = true;
        }
        if let Some(price) = price {
            self.total_cost += price * qty;
        }
        self.total_qty += qty;
    }

    fn sell(&mut self, qty: Decimal) {
        if qty.is_zero() || self.total_qty.is_zero() {
            return;
        }
        let relieved_qty = qty.abs().min(self.total_qty);
        self.total_cost -= (self.total_cost / self.total_qty) * relieved_qty;
        self.total_qty -= relieved_qty;
        if self.total_qty <= Decimal::ZERO {
            self.reset();
        }
    }
}

impl CostBook for ReferenceCalculatorTracker {
    /// A user's figure covering every unit held: the pool restarts at it.
    fn restate(
        &mut self,
        unit_cost: Decimal,
        held_qty: Decimal,
        _covered_qty: Option<Decimal>,
        _entered: Option<&feat_investments::engine::lot_book::LotRank<'_>>,
    ) {
        self.reset();
        self.total_qty = held_qty;
        self.total_cost = unit_cost * held_qty;
    }

    fn open_lots(&self) -> Vec<feat_investments::engine::lot_book::Lot> {
        Vec::new()
    }

    fn apply(
        &mut self,
        price: Option<Decimal>,
        qty: Option<Decimal>,
        _source_id: Option<Uuid>,
        _acquired_on: Option<NaiveDate>,
        _lot_source_id: Option<Uuid>,
    ) {
        let Some(qty) = qty else {
            return;
        };
        if qty.is_zero() {
            return;
        }
        if qty.is_sign_positive() {
            self.buy(price, qty);
        } else {
            self.sell(qty);
        }
    }

    fn add_unknown(
        &mut self,
        _qty: Option<Decimal>,
        _source_id: Option<Uuid>,
        _acquired_on: Option<NaiveDate>,
    ) {
    }

    fn split(&mut self, ratio: Ratio) {
        self.total_qty = scale(self.total_qty, ratio);
    }

    fn average_cost(&self) -> Option<Decimal> {
        if self.total_qty.is_zero() || self.unknown {
            return None;
        }
        Some(self.total_cost / self.total_qty)
    }

    fn unpriced(&self) -> bool {
        self.unknown
    }

    fn unknown_cost(&self) -> bool {
        self.unknown
    }

    fn settle_opening(&mut self, _target: Decimal, _bound: Decimal) {}

    /// Not read by the materializer; the observer hook is the only caller.
    fn open_qty(&self) -> Decimal {
        self.total_qty
    }

    fn shortfall(&self) -> Decimal {
        Decimal::ZERO
    }

    fn ledger(&self) -> Vec<Lot> {
        Vec::new()
    }

    fn disposals(&self) -> Vec<Disposal> {
        Vec::new()
    }
}

/// `families(:empty).accounts.create!(name: "Lots", balance: 20000, currency: "USD", accountable: Investment.new)`.
async fn setup_account(db: &Db) -> Uuid {
    create_account(db, empty_family(), "Lots", "USD", 20000).await
}

/// `Security.create!` with a price of `price` on each of June 1st to 10th.
async fn priced_security(db: &Db, ticker: &str, price: Decimal) -> Uuid {
    let security = create_ticker(db, ticker, ticker).await;
    for day in 1..=10 {
        create_price(db, security, d(day), price, "USD").await;
    }
    security
}

/// `trade(security, qty, price, day, label:, fee:)`: the entry's id, labelled when asked.
// Every field of a Sure trade is a separate argument here, so the helper takes eight.
#[allow(clippy::too_many_arguments)]
async fn trade(
    db: &Db,
    account: Uuid,
    security: Uuid,
    qty: Decimal,
    price: Decimal,
    day: u32,
    label: Option<&str>,
    fee: Decimal,
) -> Uuid {
    let entry = create_trade_fx(db, account, security, qty, d(day), price, "USD", fee).await;
    if let Some(label) = label {
        set_trade_label(db, entry.entry_id, label).await;
    }
    entry.entry_id
}

/// `entry.update!(name:)`.
async fn rename_entry(db: &Db, entry: Uuid, name: &str) {
    sqlx::query("UPDATE entries SET name = $2 WHERE id = $1")
        .bind(entry)
        .bind(name)
        .execute(db)
        .await
        .unwrap();
}

/// The fixture's entries the tests name.
struct ForwardFixture {
    account: Uuid,
    parcels: Uuid,
    transferred: Uuid,
    transfer_in: Uuid,
    rebuy: Uuid,
}

/// Four positions on one forward account: the two-parcel example, a transfer-in that is sold out
/// and bought back, a negative position a transfer brings back to zero, and a 3-for-1 split with
/// non-terminating sales and a fee.
async fn build_forward_fixture(db: &Db) -> ForwardFixture {
    let account = setup_account(db).await;
    let parcels = priced_security(db, "LOTA", dec!(30)).await;
    let transferred = priced_security(db, "LOTB", dec!(30)).await;
    let negative = priced_security(db, "LOTC", dec!(30)).await;
    let split = priced_security(db, "LOTD", dec!(30)).await;

    trade(db, account, parcels, dec!(60), dec!(12), 2, None, dec!(0)).await;
    trade(db, account, parcels, dec!(40), dec!(20), 4, None, dec!(0)).await;
    trade(db, account, parcels, dec!(-40), dec!(25), 6, None, dec!(0)).await;

    let transfer_in = trade(
        db,
        account,
        transferred,
        dec!(5),
        dec!(30),
        2,
        Some("Transfer"),
        dec!(0),
    )
    .await;
    rename_entry(db, transfer_in, "Transfer in").await;
    trade(
        db,
        account,
        transferred,
        dec!(10),
        dec!(10),
        3,
        None,
        dec!(0),
    )
    .await;
    trade(
        db,
        account,
        transferred,
        dec!(-15),
        dec!(30),
        5,
        None,
        dec!(0),
    )
    .await;
    let rebuy = trade(
        db,
        account,
        transferred,
        dec!(8),
        dec!(15),
        7,
        None,
        dec!(0),
    )
    .await;

    trade(db, account, negative, dec!(-5), dec!(30), 2, None, dec!(0)).await;
    trade(
        db,
        account,
        negative,
        dec!(5),
        dec!(30),
        3,
        Some("Transfer"),
        dec!(0),
    )
    .await;
    trade(db, account, negative, dec!(10), dec!(10), 4, None, dec!(0)).await;
    trade(db, account, negative, dec!(-10), dec!(30), 6, None, dec!(0)).await;
    trade(db, account, negative, dec!(10), dec!(20), 8, None, dec!(0)).await;

    trade(db, account, split, dec!(10), dec!(10), 2, None, dec!(0)).await;
    trade(db, account, split, dec!(20), dec!(13.37), 3, None, dec!(0)).await;
    create_split(db, split, d(4), 3, 1).await;
    trade(db, account, split, dec!(-6), dec!(30), 5, None, dec!(0)).await;
    trade(db, account, split, dec!(-3), dec!(30), 6, None, dec!(0)).await;
    trade(db, account, split, dec!(1), dec!(7.77), 7, None, dec!(1.5)).await;

    ForwardFixture {
        account,
        parcels,
        transferred,
        transfer_in,
        rebuy,
    }
}

/// `@account.holdings.create!(security: @parcels, date: d(5), qty: 100, price: 30, amount: 3000, cost_basis: 99, cost_basis_source: "manual", cost_basis_locked: true)`.
async fn seed_locked_row(db: &Db, account: Uuid, security: Uuid) {
    sqlx::query(
        "INSERT INTO holdings (account_id, security_id, date, qty, price, amount, currency, \
           cost_basis, cost_basis_source, cost_basis_locked, created_at, updated_at) \
         VALUES ($1, $2, $3, 100, 30, 3000, 'USD', 99, 'manual', true, now(), now())",
    )
    .bind(account)
    .bind(security)
    .bind(d(5))
    .execute(db)
    .await
    .unwrap();
}

/// The fixture's provider-linked account.
struct ReverseFixture {
    account: Uuid,
    provider_only: Uuid,
    opening: Uuid,
    gapped: Uuid,
    provider: Uuid,
}

/// A linked account: a provider-only position with no trades, a position with units held before
/// its first imported trade, and a gapped import whose trades net to more than the provider
/// reports.
async fn build_reverse_fixture(db: &Db) -> ReverseFixture {
    let account = setup_account(db).await;
    let provider_only = priced_security(db, "LOTE", dec!(30)).await;
    let opening = priced_security(db, "LOTF", dec!(30)).await;
    let gapped = priced_security(db, "LOTG", dec!(30)).await;

    trade(db, account, opening, dec!(10), dec!(100), 3, None, dec!(0)).await;
    trade(db, account, opening, dec!(-4), dec!(30), 5, None, dec!(0)).await;
    trade(db, account, opening, dec!(2), dec!(110), 7, None, dec!(0)).await;

    trade(
        db,
        account,
        gapped,
        dec!(5),
        dec!(30),
        2,
        Some("Transfer"),
        dec!(0),
    )
    .await;
    trade(db, account, gapped, dec!(5), dec!(150), 4, None, dec!(0)).await;

    let provider = provider_link(db, empty_family(), account).await;

    ReverseFixture {
        account,
        provider_only,
        opening,
        gapped,
        provider,
    }
}

/// `seed_provider_rows`: provider holdings on June 10th, with a cost basis where the fixture gives one.
async fn seed_provider_rows(db: &Db, fixture: &ReverseFixture) {
    let rows = [
        (fixture.provider_only, dec!(10), Some(dec!(50))),
        (fixture.opening, dec!(10), None),
        (fixture.gapped, dec!(3), None),
    ];
    for (security, qty, basis) in rows {
        sqlx::query(
            "INSERT INTO holdings (account_id, security_id, date, qty, price, amount, currency, \
               cost_basis, cost_basis_source, account_provider_id, created_at, updated_at) \
             VALUES ($1, $2, $3, $4, 30, $5, 'USD', $6, $7, $8, now(), now())",
        )
        .bind(fixture.account)
        .bind(security)
        .bind(d(10))
        .bind(qty)
        .bind(qty * dec!(30))
        .bind(basis)
        .bind(basis.map(|_| "provider"))
        .bind(fixture.provider)
        .execute(db)
        .await
        .unwrap();
    }
}

/// One stored holding as `dump_after` reads it: date, security, qty, cost basis, source, locked, currency.
type DumpRow = (
    NaiveDate,
    Uuid,
    Decimal,
    Option<Decimal>,
    Option<String>,
    bool,
    String,
);

/// Deletes the account's holdings, runs `seed`, materializes, and dumps the result. With
/// `reference`, the calculators' books are the pre-lot tracker.
async fn dump_after<S, Fut>(
    db: &Db,
    account: Uuid,
    strategy: Strategy,
    reference: bool,
    seed: S,
) -> Vec<DumpRow>
where
    S: FnOnce() -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    sqlx::query("DELETE FROM holdings WHERE account_id = $1")
        .bind(account)
        .execute(db)
        .await
        .unwrap();
    seed().await;

    if reference {
        materializer::materialize_holdings_with_books(
            db,
            account,
            strategy,
            today(),
            None,
            ReferenceCalculatorTracker::new,
        )
        .await
        .unwrap();
    } else {
        materializer::materialize_holdings(db, account, strategy, today(), None)
            .await
            .unwrap();
    }

    sqlx::query_as(
        "SELECT date, security_id, qty, cost_basis, cost_basis_source, cost_basis_locked, currency \
         FROM holdings WHERE account_id = $1 ORDER BY security_id, date, currency",
    )
    .bind(account)
    .fetch_all(db)
    .await
    .unwrap()
}

/// The fixture is big enough to mean something, and has both unknown and calculated rows.
fn assert_fixture_not_vacuous(rows: &[DumpRow]) {
    assert!(rows.len() > 20, "{} rows", rows.len());
    assert!(
        rows.iter().any(|row| row.3.is_none()),
        "some rows are unknown"
    );
    assert!(
        rows.iter()
            .any(|row| row.3.is_some() && row.4.as_deref() == Some("calculated")),
        "some rows are calculated"
    );
}

/// `cost_basis_on(security, date)`: `@account.holdings.find_by!(security:, date:).cost_basis`.
async fn cost_basis_on(db: &Db, account: Uuid, security: Uuid, date: NaiveDate) -> Option<Decimal> {
    sqlx::query_scalar(
        "SELECT cost_basis FROM holdings WHERE account_id = $1 AND security_id = $2 AND date = $3",
    )
    .bind(account)
    .bind(security)
    .bind(date)
    .fetch_one(db)
    .await
    .unwrap()
}

/// Sure: test/models/holding/lot_book_test.rb: "materialize writes identical holdings with lots on the forward strategy"
#[tokio::test]
async fn materialize_writes_identical_holdings_with_lots_on_the_forward_strategy() {
    let db = fixture_db().await;
    let fixture = build_forward_fixture(&db).await;
    let parcels = fixture.parcels;
    let account = fixture.account;

    let reference = dump_after(&db, account, Strategy::Forward, true, || async {
        seed_locked_row(&db, account, parcels).await;
    })
    .await;
    let actual = dump_after(&db, account, Strategy::Forward, false, || async {
        seed_locked_row(&db, account, parcels).await;
    })
    .await;

    assert_eq!(reference, actual);
    assert_fixture_not_vacuous(&actual);
}

/// Sure: test/models/holding/lot_book_test.rb: "materialize writes identical holdings with lots on the reverse strategy"
#[tokio::test]
async fn materialize_writes_identical_holdings_with_lots_on_the_reverse_strategy() {
    let db = fixture_db().await;
    let fixture = build_reverse_fixture(&db).await;
    let account = fixture.account;

    let reference = dump_after(&db, account, Strategy::Reverse, true, || async {
        seed_provider_rows(&db, &fixture).await;
    })
    .await;
    let actual = dump_after(&db, account, Strategy::Reverse, false, || async {
        seed_provider_rows(&db, &fixture).await;
    })
    .await;

    assert_eq!(reference, actual);
    assert_fixture_not_vacuous(&actual);
    assert!(
        actual
            .iter()
            .any(|row| row.4.as_deref() == Some("provider")),
        "a provider-only position is in the dump"
    );
}

/// Sure: test/models/holding/lot_book_test.rb: "locked manual row keeps its value through re-materialization with lots present"
#[tokio::test]
async fn locked_manual_row_keeps_its_value_through_re_materialization_with_lots_present() {
    let db = fixture_db().await;
    let fixture = build_forward_fixture(&db).await;
    seed_locked_row(&db, fixture.account, fixture.parcels).await;

    materializer::materialize_holdings(&db, fixture.account, Strategy::Forward, today(), None)
        .await
        .unwrap();

    let locked: (Option<Decimal>, Option<String>, bool) = sqlx::query_as(
        "SELECT cost_basis, cost_basis_source, cost_basis_locked FROM holdings \
         WHERE account_id = $1 AND security_id = $2 AND date = $3",
    )
    .bind(fixture.account)
    .bind(fixture.parcels)
    .bind(d(5))
    .fetch_one(&*db)
    .await
    .unwrap();
    assert_eq!(locked.0, Some(dec!(99)));
    assert_eq!(locked.1.as_deref(), Some("manual"));
    assert!(locked.2);
    assert_eq!(
        cost_basis_on(&db, fixture.account, fixture.parcels, d(4)).await,
        Some(dec!(15.2)),
        "the neighbouring unlocked row still takes the calculated figure"
    );
}

/// Sure: test/models/holding/lot_book_test.rb: "transfer-in leaves the position unknown while its lot is held, and known once sold out"
#[tokio::test]
async fn transfer_in_leaves_the_position_unknown_while_its_lot_is_held_and_known_once_sold_out() {
    let db = fixture_db().await;
    let fixture = build_forward_fixture(&db).await;
    let account = fixture.account;
    let transferred = fixture.transferred;

    // `Holding::ForwardCalculator.new(@account).calculate`, then the lots it holds.
    let inputs = load_inputs(&db, account, today(), false, None)
        .await
        .unwrap();
    let mut calculator = ForwardCalculator::new(&inputs, None, today(), LotBook::new);
    let result = calculator.calculate();

    materializer::materialize_holdings(&db, account, Strategy::Forward, today(), None)
        .await
        .unwrap();

    assert_eq!(
        cost_basis_on(&db, account, transferred, d(3)).await,
        None,
        "the transfer lot is held"
    );
    assert_eq!(cost_basis_on(&db, account, transferred, d(4)).await, None);
    assert_eq!(
        cost_basis_on(&db, account, transferred, d(7)).await,
        Some(dec!(15)),
        "sold out on d5, then bought back at 15"
    );

    // The open lots: a sold-out lot is kept in the ledger at quantity zero.
    type OpenLot = (Option<Uuid>, Option<NaiveDate>, Decimal, Option<Decimal>);
    let lots: Vec<OpenLot> = result.lots_by_security[&transferred]
        .iter()
        .filter(|lot| !lot.qty.is_zero())
        .map(|lot| (lot.source_id, lot.acquired_on, lot.qty, lot.unit_cost))
        .collect();
    assert_eq!(
        lots,
        vec![(Some(fixture.rebuy), Some(d(7)), dec!(8), Some(dec!(15)))],
        "the transfer lot and the first buy closed with the sell-out; only the rebuy is open"
    );
    assert!(!lots.iter().any(|lot| lot.0 == Some(fixture.transfer_in)));
}
