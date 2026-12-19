//! Ported from `test/models/ibkr_account/funds_and_bonds_test.rb`: the tests that also assert
//! holdings, the materialized history or the statement's balance. The ones that only need the
//! activities are in `activities_processor.rs`.
//!
//! The statement holds a stock, a mutual fund, a bond, a long option and a short stock
//! (`test/fixtures/files/ibkr/flex_statement_funds_bonds.xml`), run through the whole processor the
//! way a sync runs it.

mod common;

#[path = "common/activities_helpers.rs"]
mod activities_helpers;

use activities_helpers::{World, funds_and_bonds_statement, rows_of_category, section_mut, with};
use chrono::NaiveDate;
use feat_investments::engine::materializer::{self, Strategy};
use kernel::models::{Holding, Security};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use serde_json::{Value, json};

const BOND_TICKER: &str = "BOND:SURCO 3 1/2 06/15/30:900003";
const BONDS_MESSAGE: &str = "IBKR bond positions priced to their reported value";
const TRADES_MESSAGE: &str = "IBKR bond trades priced to their reported value";

fn report_date() -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 5, 8).expect("date")
}

/// The bond as a later sync reports it: 10,000 face at 98.50% of par, with IBKR's 0.01 multiplier.
fn bond_position(overrides: Value) -> Value {
    let mut row = json!({
        "asset_category": "BOND", "conid": "900003", "security_id": "XX0000000037",
        "security_id_type": "ISIN", "symbol": "SURCO 3 1/2 06/15/30",
        "description": "SURCO 3 1/2 06/15/30", "position": "10000", "multiplier": "0.01",
        "mark_price": "98.50", "position_value": "9850.00", "currency": "EUR",
        "fx_rate_to_base": "1", "cost_basis_price": "97.25", "cost_basis_money": "9725.00",
        "report_date": "2026-05-20", "side": "Long"
    });
    merge(&mut row, overrides);
    row
}

/// A sale of 5,000 of the bond, with the same multiplier.
fn bond_sale(overrides: Value) -> Value {
    let mut row = json!({
        "asset_category": "BOND", "trade_id": "9106", "transaction_id": "9106a", "conid": "900003",
        "symbol": "SURCO 3 1/2 06/15/30", "quantity": "-5000", "multiplier": "0.01",
        "trade_price": "98.00", "proceeds": "4900.00", "currency": "EUR", "fx_rate_to_base": "1",
        "buy_sell": "SELL", "trade_date": "2026-05-15", "ib_commission": "0",
        "ib_commission_currency": "EUR"
    });
    merge(&mut row, overrides);
    row
}

fn merge(row: &mut Value, overrides: Value) {
    if let Value::Object(overrides) = overrides {
        for (key, value) in overrides {
            row[key] = value;
        }
    }
}

/// A world with the statement written and the whole processor run on it.
async fn processed(statement: &Value) -> World {
    let mut w = World::from_statement(statement).await;
    w.process_all().await;
    w
}

fn bond_rows(statement: &mut Value) -> Vec<&mut Value> {
    let Some(object) = statement.as_object_mut() else {
        return Vec::new();
    };
    object
        .iter_mut()
        .filter(|(key, _)| *key == "open_positions" || *key == "trades")
        .filter_map(|(_, rows)| rows.as_array_mut())
        .flat_map(|rows| rows_of_category(rows, "BOND"))
        .collect()
}

fn bond_position_mut(statement: &mut Value) -> &mut Value {
    rows_of_category(section_mut(statement, "open_positions"), "BOND")
        .into_iter()
        .next()
        .expect("bond position")
}

fn bond_trade_mut(statement: &mut Value) -> &mut Value {
    rows_of_category(section_mut(statement, "trades"), "BOND")
        .into_iter()
        .next()
        .expect("bond trade")
}

/// The position counted per unit, at 0.985 a unit, while the trade is quoted per 100 face as in
/// the fixture.
fn per_unit_position(statement: &mut Value) {
    let row = bond_position_mut(statement);
    row["multiplier"] = json!("1");
    row["mark_price"] = json!("0.985");
    row["cost_basis_price"] = json!("0.9725");
}

fn per_unit_trade(statement: &mut Value) {
    let row = bond_trade_mut(statement);
    row["multiplier"] = json!("1");
    row["trade_price"] = json!("0.9725");
}

/// The next sync's report: only the given positions and trades, a later report date, no cash.
fn next_window(statement: &mut Value, positions: Vec<Value>, trades: Vec<Value>) {
    statement["open_positions"] = Value::Array(positions);
    statement["trades"] = Value::Array(trades);
    statement["cash_transactions"] = json!([]);
    statement["report_date"] = json!("2026-05-20");
}

async fn holding_on(w: &World, ticker: &str, date: NaiveDate) -> Holding {
    sqlx::query_as(
        "SELECT h.* FROM holdings h JOIN securities s ON s.id = h.security_id \
         WHERE h.account_id = $1 AND s.ticker = $2 AND h.date = $3",
    )
    .bind(w.account.id)
    .bind(ticker)
    .bind(date)
    .fetch_one(w.pool())
    .await
    .unwrap_or_else(|error| panic!("no holding of {ticker} on {date}: {error}"))
}

async fn holding_for(w: &World, ticker: &str) -> Holding {
    holding_on(w, ticker, report_date()).await
}

async fn latest_holding(w: &World, ticker: &str) -> Holding {
    sqlx::query_as(
        "SELECT h.* FROM holdings h JOIN securities s ON s.id = h.security_id \
         WHERE h.account_id = $1 AND s.ticker = $2 ORDER BY h.date DESC LIMIT 1",
    )
    .bind(w.account.id)
    .bind(ticker)
    .fetch_one(w.pool())
    .await
    .expect("a holding")
}

async fn security(w: &World, ticker: &str) -> Option<Security> {
    sqlx::query_as("SELECT * FROM securities WHERE ticker = $1")
        .bind(ticker)
        .fetch_optional(w.pool())
        .await
        .expect("security read")
}

async fn materialize(w: &World) {
    materializer::materialize_holdings(w.pool(), w.account.id, Strategy::Reverse, w.today, None)
        .await
        .expect("holdings materialized");
}

/// Undoing the one purchase from today's position leaves nothing: no opening lot of units that no
/// trade explains.
async fn assert_no_units_before_the_purchase(w: &World, ticker: &str) {
    let opening: Decimal = sqlx::query_scalar(
        "SELECT COALESCE(SUM(l.qty), 0) FROM holding_lots l JOIN securities s ON s.id = l.security_id \
         WHERE l.account_id = $1 AND s.ticker = $2 AND l.source_entry_id IS NULL",
    )
    .bind(w.account.id)
    .bind(ticker)
    .fetch_one(w.pool())
    .await
    .expect("opening lots");
    assert_eq!(
        Decimal::ZERO,
        opening,
        "undoing the purchase leaves {opening} units"
    );
}

async fn trade_of(w: &World, external_id: &str) -> (Decimal, Decimal) {
    let trade = w.found(external_id).await.trade.expect("trade");
    (trade.qty.expect("qty"), trade.price.expect("price"))
}

async fn log_messages(w: &World) -> Vec<String> {
    w.ibkr_logs()
        .await
        .into_iter()
        .map(|log| log.message)
        .collect()
}

async fn log_named(w: &World, message: &str) -> Option<activities_helpers::DebugLog> {
    w.ibkr_logs()
        .await
        .into_iter()
        .find(|log| log.message == message)
}

#[tokio::test]
async fn fund_and_bond_positions_are_imported_at_ibkrs_value_and_cost() {
    let w = processed(&funds_and_bonds_statement()).await;

    let fund = holding_for(&w, "SURFUND").await;
    assert_eq!(dec!(12.5), fund.qty);
    assert_eq!(dec!(200), fund.price);
    assert_eq!(dec!(2500), fund.amount);
    assert_eq!(Some(dec!(180)), fund.cost_basis);

    // 10,000 face at 98.50% of par, counted in units of 100 face.
    let bond = holding_for(&w, BOND_TICKER).await;
    assert_eq!(dec!(100), bond.qty);
    assert_eq!(dec!(98.5), bond.price);
    assert_eq!(dec!(9850), bond.amount);
    assert_eq!(Some(dec!(97.25)), bond.cost_basis);
    assert_eq!(dec!(9725), bond.qty * bond.cost_basis.expect("cost basis"));

    assert_eq!(dec!(2000), holding_for(&w, "SURETST").await.amount);
}

#[tokio::test]
async fn imported_holdings_and_the_skipped_positions_add_up_to_the_balance() {
    let w = processed(&funds_and_bonds_statement()).await;

    assert_eq!(Some(dec!(15150)), w.account.balance);
    let (count, holdings_value): (i64, Decimal) = sqlx::query_as(
        "SELECT count(*), COALESCE(SUM(amount), 0) FROM holdings WHERE account_id = $1 AND date = $2",
    )
    .bind(w.account.id)
    .bind(report_date())
    .fetch_one(w.pool())
    .await
    .expect("holdings");
    assert_eq!(3, count);
    assert_eq!(dec!(14350), holdings_value);

    // What is left of the balance is IBKR's cash plus the skipped long call (+300) and short
    // stock (-500).
    assert_eq!(
        dec!(1000) + dec!(300) - dec!(500),
        w.account.balance.expect("balance") - holdings_value
    );
}

#[tokio::test]
async fn a_bond_is_its_own_offline_security_not_a_listed_one_sharing_its_symbol() {
    let statement = funds_and_bonds_statement();
    let mut w = World::from_statement(&statement).await;
    sqlx::query(
        "INSERT INTO securities (ticker, name, kind, offline, created_at, updated_at) \
         VALUES ('SURCO 3 1/2 06/15/30', 'Listed lookalike', 'standard', false, now(), now())",
    )
    .execute(w.pool())
    .await
    .expect("listed security");
    w.process_all().await;

    let listed = security(&w, "SURCO 3 1/2 06/15/30").await.expect("listed");
    let bond = security(&w, BOND_TICKER).await.expect("bond");
    assert_ne!(listed.id, bond.id);
    assert!(bond.offline);
    assert_eq!(Some("ibkr_bond".to_string()), bond.offline_reason);
    assert_eq!(Some("SURCO 3 1/2 06/15/30".to_string()), bond.name);
    let held: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM holdings WHERE account_id = $1 AND security_id = $2",
    )
    .bind(w.account.id)
    .bind(listed.id)
    .fetch_one(w.pool())
    .await
    .expect("count");
    assert_eq!(0, held);
}

#[tokio::test]
async fn two_bonds_sharing_a_symbol_are_kept_apart_by_their_contract_id() {
    let mut statement = funds_and_bonds_statement();
    let position = bond_position_mut(&mut statement).clone();
    let mut second = position.clone();
    merge(
        &mut second,
        json!({
            "conid": "900007", "security_id": "XX0000000052", "position": "5000",
            "mark_price": "101.00", "position_value": "5050.00",
            "cost_basis_price": "99.00", "cost_basis_money": "4950.00"
        }),
    );
    section_mut(&mut statement, "open_positions").push(second);
    let mut trade = bond_trade_mut(&mut statement).clone();
    merge(
        &mut trade,
        json!({
            "trade_id": "9105", "transaction_id": "9105a", "conid": "900007",
            "quantity": "5000", "trade_price": "99.00", "proceeds": "-4950.00"
        }),
    );
    section_mut(&mut statement, "trades").push(trade);
    let cash = section_mut(&mut statement, "cash_transactions")[0].clone();
    section_mut(&mut statement, "cash_transactions").push(with(
        with(
            with(cash, "transaction_id", json!("9202")),
            "amount",
            json!("-7.00"),
        ),
        "conid",
        json!("900007"),
    ));

    let w = processed(&statement).await;

    let mut amounts: Vec<Decimal> = sqlx::query_scalar(
        "SELECT h.amount FROM holdings h JOIN securities s ON s.id = h.security_id \
         WHERE h.account_id = $1 AND h.date = $2 AND s.offline_reason = 'ibkr_bond'",
    )
    .bind(w.account.id)
    .bind(report_date())
    .fetch_all(w.pool())
    .await
    .expect("bond holdings");
    amounts.sort();
    assert_eq!(vec![dec!(5050), dec!(9850)], amounts);

    let first = holding_for(&w, BOND_TICKER).await;
    assert_eq!((dec!(100), dec!(9850)), (first.qty, first.amount));
    assert_eq!(Some(dec!(97.25)), first.cost_basis);
    let second = holding_for(&w, "BOND:SURCO 3 1/2 06/15/30:900007").await;
    assert_eq!((dec!(50), dec!(5050)), (second.qty, second.amount));
    assert_eq!(Some(dec!(99)), second.cost_basis);
    assert_ne!(first.security_id, second.security_id);

    for (external_id, expected) in [
        ("ibkr_trade_9102", first.security_id),
        ("ibkr_trade_9105", second.security_id),
    ] {
        assert_eq!(
            expected,
            w.found(external_id).await.trade.expect("trade").security_id,
            "{external_id}"
        );
    }
    for (external_id, expected) in [
        ("ibkr_cash_9201", first.security_id),
        ("ibkr_cash_9202", second.security_id),
    ] {
        let extra = w
            .found(external_id)
            .await
            .transaction
            .expect("transaction")
            .extra;
        assert_eq!(
            json!(expected.to_string()),
            extra["security_id"],
            "{external_id}"
        );
    }
}

#[tokio::test]
async fn a_bond_without_the_multiplier_field_is_counted_per_100_face() {
    let mut statement = funds_and_bonds_statement();
    for section in ["open_positions", "trades"] {
        for row in section_mut(&mut statement, section) {
            row.as_object_mut().expect("row").remove("multiplier");
        }
    }

    let w = processed(&statement).await;

    let bond = holding_for(&w, BOND_TICKER).await;
    assert_eq!((dec!(100), dec!(9850)), (bond.qty, bond.amount));
    assert_eq!(dec!(100), trade_of(&w, "ibkr_trade_9102").await.0);
}

#[tokio::test]
async fn a_bond_reported_with_multiplier_1_is_still_counted_per_100_face() {
    let mut statement = funds_and_bonds_statement();
    for row in bond_rows(&mut statement) {
        row["multiplier"] = json!("1");
    }

    let w = processed(&statement).await;

    let bond = holding_for(&w, BOND_TICKER).await;
    assert_eq!(dec!(100), bond.qty);
    assert_eq!(dec!(98.5), bond.price);
    assert_eq!(dec!(9850), bond.amount);
    assert_eq!(dec!(9725), bond.qty * bond.cost_basis.expect("cost basis"));
}

#[tokio::test]
async fn a_bond_reported_with_multiplier_0_01_is_counted_per_100_face() {
    let mut statement = funds_and_bonds_statement();
    for row in bond_rows(&mut statement) {
        row["multiplier"] = json!("0.01");
    }

    let w = processed(&statement).await;

    let bond = holding_for(&w, BOND_TICKER).await;
    assert_eq!((dec!(100), dec!(9850)), (bond.qty, bond.amount));
}

#[tokio::test]
async fn a_bond_price_quoted_per_unit_is_carried_into_100_face_at_the_same_value() {
    // positionValue = position x markPrice, so the face value is the quantity, and the price is
    // carried to per 100 face: 0.985 a unit is 98.50.
    let mut statement = funds_and_bonds_statement();
    per_unit_position(&mut statement);

    let w = processed(&statement).await;

    let bond = holding_for(&w, BOND_TICKER).await;
    assert_eq!(dec!(100), bond.qty);
    assert_eq!(dec!(98.5), bond.price);
    assert_eq!(dec!(9850), bond.amount);
    assert_eq!(Some(dec!(97.25)), bond.cost_basis);
}

// A bond is always counted per 100 face, whatever its position says, so its trades and its
// position share a unit in every sync.
#[tokio::test]
async fn a_bonds_trade_is_counted_per_100_face_whatever_unit_its_open_position_is_quoted_in() {
    let mut statement = funds_and_bonds_statement();
    per_unit_position(&mut statement);

    let w = processed(&statement).await;

    let trade = w.found("ibkr_trade_9102").await;
    let row = trade.trade.expect("trade");
    assert_eq!(dec!(100), row.qty.expect("qty"));
    assert_eq!(dec!(97.25), row.price.expect("price"));
    assert_eq!(dec!(9730), trade.entry.amount);
    assert_eq!(
        Some(dec!(97.25)),
        holding_for(&w, BOND_TICKER).await.cost_basis
    );
}

#[tokio::test]
async fn a_trade_quoted_per_unit_is_carried_into_100_face() {
    // This trade says 10,000 face at 0.9725 a unit: 100 units at 97.25.
    let mut statement = funds_and_bonds_statement();
    per_unit_trade(&mut statement);

    let w = processed(&statement).await;

    assert_eq!(
        (dec!(100), dec!(97.25)),
        trade_of(&w, "ibkr_trade_9102").await
    );
    assert_eq!(dec!(100), holding_for(&w, BOND_TICKER).await.qty);
}

#[tokio::test]
async fn a_position_quoted_per_unit_and_a_trade_per_100_face_reverse_to_nothing_before_the_purchase()
 {
    let mut statement = funds_and_bonds_statement();
    per_unit_position(&mut statement);

    let w = processed(&statement).await;
    materialize(&w).await;

    assert_no_units_before_the_purchase(&w, BOND_TICKER).await;
    let purchase_day = NaiveDate::from_ymd_opt(2026, 4, 2).expect("date");
    let on_trade_day = holding_on(&w, BOND_TICKER, purchase_day).await;
    assert_eq!(dec!(100), on_trade_day.qty);
    // The trade's price is the day's price; units x price is what was paid.
    assert_eq!(dec!(9725), on_trade_day.amount);
    assert_eq!(dec!(100), latest_holding(&w, BOND_TICKER).await.qty);
}

#[tokio::test]
async fn a_trade_quoted_per_unit_leaves_the_holding_history_in_one_unit_with_a_position_per_100_face()
 {
    let mut statement = funds_and_bonds_statement();
    per_unit_trade(&mut statement);

    let w = processed(&statement).await;
    materialize(&w).await;

    assert_no_units_before_the_purchase(&w, BOND_TICKER).await;
    let purchase_day = NaiveDate::from_ymd_opt(2026, 4, 2).expect("date");
    let on_trade_day = holding_on(&w, BOND_TICKER, purchase_day).await;
    assert_eq!(dec!(100), on_trade_day.qty);
    assert_eq!(dec!(9725), on_trade_day.amount);
}

#[tokio::test]
async fn a_bond_position_whose_value_carries_a_value_factor_is_imported_at_the_position_value() {
    let mut statement = funds_and_bonds_statement();
    let position = bond_position_mut(&mut statement);
    position["mark_price"] = json!("97.25");
    position["position_value"] = json!("11670.00");
    position["cost_basis_price"] = json!("97.25");
    position["cost_basis_money"] = json!("9725.00");
    let trade = bond_trade_mut(&mut statement);
    trade["proceeds"] = json!("-11670.00");
    trade["ib_commission"] = json!("0");

    let w = processed(&statement).await;
    materialize(&w).await;

    let bond = holding_for(&w, BOND_TICKER).await;
    assert_eq!(dec!(100), bond.qty);
    assert_eq!(dec!(11670), bond.amount);
    // What was paid stays IBKR's cost, not the value factor's.
    assert_eq!(dec!(9725), bond.qty * bond.cost_basis.expect("cost basis"));

    assert_no_units_before_the_purchase(&w, BOND_TICKER).await;
    let purchase_day = NaiveDate::from_ymd_opt(2026, 4, 2).expect("date");
    assert_eq!(
        dec!(11670),
        holding_on(&w, BOND_TICKER, purchase_day).await.amount
    );

    let entry = log_named(&w, BONDS_MESSAGE).await.expect("a log entry");
    assert_eq!(
        json!(["1.2"]),
        entry.metadata["bonds"][0]["row_price_factors"]
    );
}

#[tokio::test]
async fn a_value_that_is_zero_or_not_a_number_leaves_the_quoted_price() {
    let mut statement = funds_and_bonds_statement();
    bond_position_mut(&mut statement)["position_value"] = json!("NaN");
    let trade = bond_trade_mut(&mut statement);
    trade["proceeds"] = json!("0");
    trade["trade_money"] = json!("0");

    let w = processed(&statement).await;

    let bond = holding_for(&w, BOND_TICKER).await;
    assert_eq!((dec!(100), dec!(98.5)), (bond.qty, bond.price));
    assert_eq!(dec!(97.25), trade_of(&w, "ibkr_trade_9102").await.1);
}

#[tokio::test]
async fn a_row_priced_to_a_value_other_than_its_quoted_price_is_reported() {
    let mut statement = funds_and_bonds_statement();
    per_unit_position(&mut statement);

    let w = processed(&statement).await;

    let entry = log_named(&w, BONDS_MESSAGE).await.expect("a log entry");
    assert_eq!("warn", entry.level);
    let bond = &entry.metadata["bonds"][0];
    assert_eq!(1, entry.metadata["bonds"].as_array().expect("bonds").len());
    assert_eq!(json!(BOND_TICKER), bond["ticker"]);
    assert_eq!(json!("0.01"), bond["unit_factor"]);
    assert_eq!(json!(["100.0"]), bond["row_price_factors"]);
    assert!(log_named(&w, TRADES_MESSAGE).await.is_none());
}

#[tokio::test]
async fn rows_quoted_per_100_face_report_nothing() {
    let w = processed(&funds_and_bonds_statement()).await;

    let messages = log_messages(&w).await;
    assert!(
        !messages
            .iter()
            .any(|m| m == BONDS_MESSAGE || m == TRADES_MESSAGE)
    );
}

#[tokio::test]
async fn two_lots_of_one_bond_quoted_in_different_units_are_carried_into_one() {
    // 10,000 face at 98.50 per 100 face (the fixture), plus 5,000 at 1.01 a unit.
    let mut statement = funds_and_bonds_statement();
    let mut lot = bond_position_mut(&mut statement).clone();
    merge(
        &mut lot,
        json!({
            "position": "5000", "multiplier": "1", "mark_price": "1.01",
            "position_value": "5050.00", "cost_basis_price": "0.99", "cost_basis_money": "4950.00"
        }),
    );
    section_mut(&mut statement, "open_positions").push(lot);

    let w = processed(&statement).await;

    let bond = holding_for(&w, BOND_TICKER).await;
    assert_eq!(dec!(150), bond.qty);
    assert_eq!(dec!(14900), bond.amount);
    let cost = (bond.qty * bond.cost_basis.expect("cost basis") - dec!(14675)).abs();
    assert!(cost <= dec!(0.01), "cost off by {cost}");

    let entry = log_named(&w, BONDS_MESSAGE).await.expect("a log entry");
    assert_eq!(
        json!(["100.0"]),
        entry.metadata["bonds"][0]["row_price_factors"]
    );
    assert_eq!(json!("0.01"), entry.metadata["bonds"][0]["unit_factor"]);
}

#[tokio::test]
async fn a_short_bond_position_which_is_not_imported_is_not_reported() {
    let mut statement = funds_and_bonds_statement();
    let positions = section_mut(&mut statement, "open_positions");
    let index = positions
        .iter()
        .position(|row| row["asset_category"] == "BOND")
        .expect("bond position");
    let mut short = positions.remove(index);
    merge(
        &mut short,
        json!({
            "side": "Short", "position": "-10000", "multiplier": "1",
            "mark_price": "0.985", "position_value": "-9850.00"
        }),
    );
    positions.push(short);

    let w = processed(&statement).await;

    assert_eq!(
        (dec!(100), dec!(97.25)),
        trade_of(&w, "ibkr_trade_9102").await
    );
    assert!(log_named(&w, BONDS_MESSAGE).await.is_none());
}

#[tokio::test]
async fn a_bond_row_with_nothing_to_check_the_unit_against_falls_back_to_100_face() {
    let mut statement = funds_and_bonds_statement();
    for row in bond_rows(&mut statement) {
        row["multiplier"] = json!("1");
        let row = row.as_object_mut().expect("row");
        row.remove("position_value");
        row.remove("proceeds");
    }

    let w = processed(&statement).await;

    assert_eq!(dec!(100), holding_for(&w, BOND_TICKER).await.qty);
    assert_eq!(dec!(100), trade_of(&w, "ibkr_trade_9102").await.0);
}

#[tokio::test]
async fn a_multiplier_on_a_fund_or_stock_changes_nothing() {
    let mut statement = funds_and_bonds_statement();
    for row in section_mut(&mut statement, "open_positions") {
        if row["asset_category"] == "STK" || row["asset_category"] == "FUND" {
            row["multiplier"] = json!("0.01");
        }
    }
    for row in section_mut(&mut statement, "trades") {
        if row["asset_category"] == "FUND" {
            row["multiplier"] = json!("0.01");
        }
    }

    let w = processed(&statement).await;

    assert_eq!(dec!(12.5), holding_for(&w, "SURFUND").await.qty);
    assert_eq!(dec!(20), holding_for(&w, "SURETST").await.qty);
    assert_eq!(dec!(12.5), trade_of(&w, "ibkr_trade_9101").await.0);
}

fn metal_position(category: &str) -> Value {
    json!({
        "asset_category": category, "conid": "900006", "security_id": "", "security_id_type": "",
        "symbol": "SURMETAL", "description": "SURE TEST METAL", "position": "3", "multiplier": "0.01",
        "mark_price": "50.00", "position_value": "150.00", "currency": "EUR", "fx_rate_to_base": "1",
        "cost_basis_price": "40.00", "report_date": "2026-05-08", "side": "Long"
    })
}

#[tokio::test]
async fn bond_fund_stock_and_commodity_in_one_account_each_keep_their_own_unit() {
    let mut statement = funds_and_bonds_statement();
    section_mut(&mut statement, "open_positions").push(metal_position("CMDTY"));
    for row in bond_rows(&mut statement) {
        row["multiplier"] = json!("1");
    }

    let w = processed(&statement).await;

    assert_eq!(dec!(100), holding_for(&w, BOND_TICKER).await.qty);
    assert_eq!(dec!(12.5), holding_for(&w, "SURFUND").await.qty);
    assert_eq!(dec!(20), holding_for(&w, "SURETST").await.qty);
    let metal = holding_for(&w, "CMDTY:SURMETAL").await;
    assert_eq!((dec!(3), dec!(150)), (metal.qty, metal.amount));
}

#[tokio::test]
async fn a_lowercase_category_is_treated_like_its_upper_case_form() {
    let mut statement = funds_and_bonds_statement();
    let mut metal = metal_position("cmdty");
    metal["multiplier"] = json!("1");
    section_mut(&mut statement, "open_positions").push(metal);

    let w = processed(&statement).await;

    assert_eq!(dec!(3), holding_for(&w, "CMDTY:SURMETAL").await.qty);
    assert!(security(&w, "SURMETAL").await.is_none());
}

#[tokio::test]
async fn fund_and_bond_trades_are_imported_in_the_holdings_units_with_their_fees() {
    let w = processed(&funds_and_bonds_statement()).await;

    let fund = w.found("ibkr_trade_9101").await;
    let row = fund.trade.expect("trade");
    assert_eq!(
        (dec!(12.5), dec!(180)),
        (row.qty.expect("qty"), row.price.expect("price"))
    );
    assert_eq!(dec!(2250), fund.entry.amount);
    let ticker = security_ticker(&w, row.security_id).await;
    assert_eq!("SURFUND", ticker);

    let bond = w.found("ibkr_trade_9102").await;
    let row = bond.trade.expect("trade");
    assert_eq!(
        (dec!(100), dec!(97.25)),
        (row.qty.expect("qty"), row.price.expect("price"))
    );
    assert_eq!(dec!(5), row.fee);
    // IBKR's proceeds (9725) plus the commission.
    assert_eq!(dec!(9730), bond.entry.amount);
    assert_eq!(format!("Buy 100.0 units of {BOND_TICKER}"), bond.entry.name);
    assert_eq!(
        holding_for(&w, BOND_TICKER).await.security_id,
        row.security_id
    );
}

async fn security_ticker(w: &World, id: uuid::Uuid) -> String {
    sqlx::query_scalar("SELECT ticker FROM securities WHERE id = $1")
        .bind(id)
        .fetch_one(w.pool())
        .await
        .expect("ticker")
}

#[tokio::test]
async fn positions_and_trades_of_unsupported_types_are_reported_one_entry_each() {
    let w = processed(&funds_and_bonds_statement()).await;

    let logs = w.ibkr_logs().await;
    assert_eq!(
        2,
        logs.iter()
            .filter(|log| log.message.starts_with("Skipped IBKR "))
            .count()
    );
    let positions = log_named(&w, "Skipped IBKR positions of unsupported types")
        .await
        .expect("positions log");
    assert_eq!("warn", positions.level);
    assert_eq!(Some(w.family_id), positions.family_id);
    assert_eq!(
        json!({ "OPT": 1, "STK Short": 1 }),
        positions.metadata["skipped_position_types"]
    );
    let trades = log_named(&w, "Skipped IBKR trades of unsupported types")
        .await
        .expect("trades log");
    assert_eq!(json!({ "OPT": 1 }), trades.metadata["skipped_trade_types"]);

    assert!(!w.entry_exists("ibkr_trade_9103").await);
    assert!(security(&w, "SURETST 260619C00110000").await.is_none());
}

#[tokio::test]
async fn a_statement_with_only_supported_positions_and_trades_reports_nothing() {
    let mut statement = funds_and_bonds_statement();
    section_mut(&mut statement, "open_positions")
        .retain(|row| row["asset_category"] != "OPT" && row["side"] != "Short");
    section_mut(&mut statement, "trades").retain(|row| row["asset_category"] != "OPT");

    let w = processed(&statement).await;

    assert_eq!(Vec::<String>::new(), log_messages(&w).await);
}

// A sync imports only its own window: the trades already stored are not imported again, and are
// not rescaled. So a bond's unit must come from the row alone, or one window would count a bond in
// another unit than the last.
#[tokio::test]
async fn a_later_window_counts_a_bond_in_the_unit_of_the_earlier_one() {
    let mut statement = funds_and_bonds_statement();
    per_unit_position(&mut statement);
    per_unit_trade(&mut statement);
    let mut w = World::from_statement(&statement).await;
    w.process_all().await;

    next_window(
        &mut statement,
        vec![bond_position(json!({
            "position": "5000", "mark_price": "98.50", "position_value": "4925.00",
            "cost_basis_price": "97.25"
        }))],
        vec![bond_sale(json!({
            "quantity": "-5000", "trade_price": "98.00", "proceeds": "4900.00"
        }))],
    );
    w.sync_all(&statement).await;
    materialize(&w).await;

    assert_eq!(
        (dec!(100), dec!(97.25)),
        trade_of(&w, "ibkr_trade_9102").await
    );
    assert_eq!((dec!(-50), dec!(98)), trade_of(&w, "ibkr_trade_9106").await);

    assert_no_units_before_the_purchase(&w, BOND_TICKER).await;
    let purchase_day = NaiveDate::from_ymd_opt(2026, 4, 2).expect("date");
    assert_eq!(
        dec!(100),
        holding_on(&w, BOND_TICKER, purchase_day).await.qty
    );
    assert_eq!(dec!(50), latest_holding(&w, BOND_TICKER).await.qty);
}

#[tokio::test]
async fn a_later_window_with_only_a_sale_quoted_per_unit_is_counted_per_100_face_like_the_purchase()
{
    let mut statement = funds_and_bonds_statement();
    let mut w = World::from_statement(&statement).await;
    w.process_all().await;

    next_window(
        &mut statement,
        vec![],
        vec![bond_sale(json!({
            "quantity": "-5000", "trade_price": "0.98", "proceeds": "4900.00", "multiplier": "1"
        }))],
    );
    w.sync_all(&statement).await;

    let sale = w.found("ibkr_trade_9106").await;
    let row = sale.trade.expect("trade");
    assert_eq!(
        (dec!(-50), dec!(98)),
        (row.qty.expect("qty"), row.price.expect("price"))
    );
    assert_eq!(dec!(-4900), sale.entry.amount);
    assert_eq!(dec!(50), w.trade_qty_sum(BOND_TICKER).await);
}

#[tokio::test]
async fn a_bond_first_imported_by_its_trades_only_and_later_by_its_position_is_in_one_unit() {
    let mut statement = funds_and_bonds_statement();
    section_mut(&mut statement, "open_positions").retain(|row| row["asset_category"] != "BOND");
    let mut w = World::from_statement(&statement).await;
    w.process_all().await;

    let per_unit = bond_position(json!({
        "multiplier": "1", "mark_price": "0.985", "cost_basis_price": "0.9725"
    }));
    next_window(&mut statement, vec![per_unit], vec![]);
    w.sync_all(&statement).await;
    materialize(&w).await;

    assert_eq!(dec!(100), trade_of(&w, "ibkr_trade_9102").await.0);
    let today = latest_holding(&w, BOND_TICKER).await;
    assert_eq!(
        (dec!(100), dec!(98.5), dec!(9850)),
        (today.qty, today.price, today.amount)
    );
    assert_no_units_before_the_purchase(&w, BOND_TICKER).await;
}
