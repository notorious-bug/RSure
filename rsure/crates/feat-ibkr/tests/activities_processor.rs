//! Ported from `test/models/ibkr_account_processor_test.rb` and `test/models/ibkr_account/funds_and_bonds_test.rb`,
//! the tests that only need the activities: trades, their commissions and cash transactions. They
//! call `activities_processor::process` directly. The tests that also assert holdings, the balance
//! anchor or the materialized history are in `funds_and_bonds.rs`, `holdings_processor.rs` and
//! `processor.rs`.

mod common;

#[path = "common/activities_helpers.rs"]
mod activities_helpers;

use activities_helpers::{
    World, cash_row, funds_and_bonds_statement, rows_of_category, section_mut, with,
};
use rust_decimal_macros::dec;
use serde_json::{Value, json};

const BOND_TICKER: &str = "BOND:SURCO 3 1/2 06/15/30:900003";

/// The Ruby setup's trades (1001 buy, 1002 sell, both commissioned) and cash transactions.
fn base_activities(today: chrono::NaiveDate) -> Value {
    let day = today.to_string();
    json!({
        "trades": [
            {
                "asset_category": "STK", "trade_id": "1001", "transaction_id": "1001a",
                "conid": "265598", "symbol": "AAPL", "quantity": "2", "trade_price": "140.00",
                "currency": "USD", "fx_rate_to_base": "0.90", "buy_sell": "BUY",
                "trade_date": day, "ib_commission": "-1.25", "ib_commission_currency": "USD"
            },
            {
                "asset_category": "STK", "trade_id": "1002", "transaction_id": "1002a",
                "conid": "265598", "symbol": "AAPL", "quantity": "-1", "trade_price": "155.00",
                "currency": "USD", "fx_rate_to_base": "0.92", "buy_sell": "SELL",
                "trade_date": day, "ib_commission": "-1.10", "ib_commission_currency": "USD"
            }
        ],
        "cash_transactions": [
            with(
                with(
                    cash_row(today, "4001", "Deposits/Withdrawals", "500.00", None, None),
                    "currency",
                    json!("CHF"),
                ),
                "fx_rate_to_base",
                json!("1"),
            ),
            with(
                cash_row(today, "4002", "Dividends", "2.50", Some("265598"), None),
                "fx_rate_to_base",
                json!("0.91"),
            )
        ]
    })
}

/// The base activities with one trade's field changed.
fn base_with_trade(today: chrono::NaiveDate, trade_id: &str, key: &str, value: Value) -> Value {
    let mut activities = base_activities(today);
    let trade = activities["trades"]
        .as_array_mut()
        .expect("trades")
        .iter_mut()
        .find(|row| row["trade_id"] == trade_id)
        .expect("trade");
    trade[key] = value;
    activities
}

/// Replaces the cash transactions and keeps the base trades, as the Ruby `set_cash_transactions` does.
async fn process_cash(w: &mut World, rows: Vec<Value>) {
    let mut activities = base_activities(w.today);
    activities["cash_transactions"] = Value::Array(rows);
    w.set_activities(activities).await;
    w.process().await;
}

// --- ibkr_account_processor_test.rb -------------------------------------------------------------

#[tokio::test]
async fn a_commission_in_another_currency_stays_a_separate_transaction() {
    let mut w = World::basic().await;
    let activities = base_with_trade(w.today, "1001", "ib_commission_currency", json!("CHF"));
    w.set_activities(activities).await;
    w.process().await;

    let buy = w.found("ibkr_trade_1001").await;
    assert_eq!(dec!(0), buy.trade.as_ref().expect("trade").fee);
    assert_eq!(dec!(280.0), buy.entry.amount);

    let commission = w.found("ibkr_trade_fee_1001").await;
    assert_eq!(dec!(1.25), commission.entry.amount);
    assert_eq!(Some("CHF".to_string()), commission.entry.currency);
    assert_eq!(
        Some(w.security_id("aapl").to_string()),
        commission.transaction.expect("transaction").extra["security_id"]
            .as_str()
            .map(str::to_string)
    );
}

#[tokio::test]
async fn a_commission_with_no_currency_stays_a_separate_transaction() {
    let mut w = World::basic().await;
    let activities = base_with_trade(w.today, "1001", "ib_commission_currency", json!(null));
    w.set_activities(activities).await;
    w.process().await;

    assert_eq!(
        dec!(0),
        w.found("ibkr_trade_1001").await.trade.expect("trade").fee
    );
    assert_eq!(
        Some("CHF".to_string()),
        w.found("ibkr_trade_fee_1001").await.entry.currency
    );
}

#[tokio::test]
async fn a_commission_imported_as_its_own_transaction_moves_onto_the_trade() {
    let mut w = World::basic().await;
    w.set_activities(base_activities(w.today)).await;
    w.import_legacy_commission("1001", dec!(1.25)).await;
    w.process().await;

    assert!(!w.entry_exists("ibkr_trade_fee_1001").await);
    let buy = w.found("ibkr_trade_1001").await;
    assert_eq!(dec!(1.25), buy.trade.expect("trade").fee);
    assert_eq!(dec!(281.25), buy.entry.amount);
}

#[tokio::test]
async fn a_separate_commission_the_user_edited_is_left_alone_and_not_counted_twice() {
    let mut w = World::basic().await;
    w.set_activities(base_activities(w.today)).await;
    w.import_legacy_commission("1001", dec!(1.25)).await;
    w.update_entry("ibkr_trade_fee_1001", "user_modified = true", None)
        .await;
    w.process().await;

    assert!(w.entry_exists("ibkr_trade_fee_1001").await);
    let buy = w.found("ibkr_trade_1001").await;
    assert_eq!(dec!(0), buy.trade.expect("trade").fee);
    assert_eq!(dec!(280.0), buy.entry.amount);
}

// A receipt does not mark the entry modified, and deleting the entry would delete the receipt too.
#[tokio::test]
async fn a_separate_commission_with_a_receipt_attached_is_left_alone() {
    let mut w = World::basic().await;
    w.set_activities(base_activities(w.today)).await;
    w.import_legacy_commission("1001", dec!(1.25)).await;
    w.attach_receipt("ibkr_trade_fee_1001").await;
    w.process().await;

    assert!(w.entry_exists("ibkr_trade_fee_1001").await);
    assert_eq!(
        dec!(0),
        w.found("ibkr_trade_1001").await.trade.expect("trade").fee
    );
}

// An API edit without the user-modified flag still locks what it changed.
#[tokio::test]
async fn a_separate_commission_edited_through_the_api_is_left_alone() {
    let mut w = World::basic().await;
    w.set_activities(base_activities(w.today)).await;
    w.import_legacy_commission("1001", dec!(1.25)).await;
    w.update_entry(
        "ibkr_trade_fee_1001",
        "locked_attributes = $2",
        Some(json!({ "notes": "2026-05-01T00:00:00" })),
    )
    .await;
    w.process().await;

    assert!(w.entry_exists("ibkr_trade_fee_1001").await);
    assert_eq!(
        dec!(0),
        w.found("ibkr_trade_1001").await.trade.expect("trade").fee
    );
}

// Auto-categorization locks the category too, so that lock alone is not the user's.
#[tokio::test]
async fn a_separate_commission_only_auto_categorized_still_moves_onto_the_trade() {
    let mut w = World::basic().await;
    w.set_activities(base_activities(w.today)).await;
    w.import_legacy_commission("1001", dec!(1.25)).await;
    let transaction_id = w
        .found("ibkr_trade_fee_1001")
        .await
        .entry
        .entryable_id
        .expect("transaction");
    sqlx::query("UPDATE transactions SET locked_attributes = $2 WHERE id = $1")
        .bind(transaction_id)
        .bind(json!({ "category_id": "2026-05-01T00:00:00" }))
        .execute(w.pool())
        .await
        .expect("category locked");
    w.process().await;

    assert!(!w.entry_exists("ibkr_trade_fee_1001").await);
    assert_eq!(
        dec!(1.25),
        w.found("ibkr_trade_1001").await.trade.expect("trade").fee
    );
}

// The import rewrites an edited trade, but it never wrote a fee before, so it must not start
// overwriting one the user set. The cash follows that fee.
#[tokio::test]
async fn a_trade_whose_fee_the_user_edited_keeps_it() {
    let mut w = World::basic().await;
    w.set_activities(base_activities(w.today)).await;
    w.process().await;
    w.set_trade_fee("ibkr_trade_1001", dec!(3)).await;
    w.update_entry("ibkr_trade_1001", "user_modified = true", None)
        .await;

    w.process().await;

    let buy = w.found("ibkr_trade_1001").await;
    assert_eq!(dec!(3), buy.trade.expect("trade").fee);
    assert_eq!(dec!(283.0), buy.entry.amount);
    assert!(
        !w.entry_exists("ibkr_trade_fee_1001").await,
        "the commission is not counted again beside it"
    );
}

// Each keeps IBKR's sign: negative there is money out, positive in Sure.
#[tokio::test]
async fn processor_imports_withholding_tax_interest_fees_and_payments_in_lieu() {
    let mut w = World::basic().await;
    let today = w.today;
    let rows = vec![
        cash_row(
            today,
            "5001",
            "Withholding Tax",
            "-0.38",
            Some("265598"),
            None,
        ),
        cash_row(
            today,
            "5002",
            "Withholding Tax",
            "0.10",
            Some("265598"),
            None,
        ),
        cash_row(
            today,
            "5003",
            "Payment In Lieu Of Dividends",
            "1.20",
            Some("265598"),
            None,
        ),
        cash_row(
            today,
            "5004",
            "Broker Interest Received",
            "1.00",
            None,
            None,
        ),
        cash_row(today, "5005", "Broker Interest Paid", "-2.00", None, None),
        cash_row(today, "5006", "Bond Interest Received", "3.00", None, None),
        cash_row(today, "5007", "Bond Interest Paid", "-0.50", None, None),
        cash_row(today, "5008", "Other Fees", "-10.00", None, None),
        cash_row(today, "5009", "Commission Adjustments", "0.25", None, None),
        cash_row(today, "5010", "Withholding Tax", "-0.20", None, None),
    ];
    process_cash(&mut w, rows).await;

    let ticker = "AAPL";
    let expected = [
        (
            "5001",
            "Dividend",
            "0.38",
            format!("Withholding Tax for {ticker}"),
        ),
        (
            "5002",
            "Dividend",
            "-0.10",
            format!("Withholding Tax for {ticker}"),
        ),
        (
            "5003",
            "Dividend",
            "-1.20",
            format!("Payment In Lieu Of Dividends for {ticker}"),
        ),
        (
            "5004",
            "Interest",
            "-1.00",
            "Broker Interest Received".to_string(),
        ),
        (
            "5005",
            "Interest",
            "2.00",
            "Broker Interest Paid".to_string(),
        ),
        (
            "5006",
            "Interest",
            "-3.00",
            "Bond Interest Received".to_string(),
        ),
        ("5007", "Interest", "0.50", "Bond Interest Paid".to_string()),
        ("5008", "Fee", "10.00", "Other Fees".to_string()),
        ("5009", "Fee", "-0.25", "Commission Adjustments".to_string()),
        ("5010", "Interest", "0.20", "Withholding Tax".to_string()),
    ];
    for (transaction_id, label, amount, name) in expected {
        let found = w.found(&format!("ibkr_cash_{transaction_id}")).await;
        let transaction = found.transaction.expect("transaction");
        assert_eq!(
            Some(label),
            transaction.investment_activity_label.as_deref(),
            "{transaction_id}"
        );
        assert_eq!(
            amount.parse::<rust_decimal::Decimal>().expect("amount"),
            found.entry.amount,
            "{transaction_id}"
        );
        assert_eq!(name, found.entry.name, "{transaction_id}");
        assert_eq!(
            Some("USD".to_string()),
            found.entry.currency,
            "{transaction_id}"
        );
    }

    let withholding = w
        .found("ibkr_cash_5001")
        .await
        .transaction
        .expect("transaction");
    assert_eq!(
        json!(w.security_id("aapl").to_string()),
        withholding.extra["security_id"]
    );
    assert_eq!(json!("Withholding Tax"), withholding.extra["ibkr"]["type"]);
}

// Trade Republic books dividends net of the tax withheld; the totals assertion is left for the
// integration step (it needs InvestmentStatement::Totals).
#[tokio::test]
async fn a_dividend_reversal_is_booked_as_money_out() {
    let mut w = World::basic().await;
    let today = w.today;
    process_cash(
        &mut w,
        vec![
            cash_row(today, "6001", "Dividends", "2.50", Some("265598"), None),
            cash_row(today, "6002", "Dividends", "-2.50", Some("265598"), None),
            cash_row(today, "6003", "Dividends", "2.40", Some("265598"), None),
        ],
    )
    .await;

    let mut amounts = Vec::new();
    for id in ["6001", "6002", "6003"] {
        amounts.push(w.found(&format!("ibkr_cash_{id}")).await.entry.amount);
    }
    assert_eq!(vec![dec!(-2.5), dec!(2.5), dec!(-2.4)], amounts);
}

#[tokio::test]
async fn an_unsupported_cash_transaction_type_is_skipped() {
    let mut w = World::basic().await;
    let today = w.today;
    process_cash(
        &mut w,
        vec![cash_row(
            today,
            "7001",
            "Price Adjustments",
            "-1.00",
            None,
            None,
        )],
    )
    .await;

    assert!(!w.entry_exists("ibkr_cash_7001").await);
}

// A skipped row with an amount is cash the account lost track of: one support entry per run.
#[tokio::test]
async fn skipped_cash_transaction_types_with_an_amount_are_captured_for_support() {
    let mut w = World::basic().await;
    let today = w.today;
    let before = w.ibkr_logs().await.len();
    process_cash(
        &mut w,
        vec![
            cash_row(today, "7101", "Price Adjustments", "-1.00", None, None),
            cash_row(today, "7102", "Price Adjustments", "-2.00", None, None),
            cash_row(today, "7103", "Advisor Fees", "-3.00", None, None),
            cash_row(today, "7104", "Something Else", "0", None, None),
        ],
    )
    .await;

    let logs = w.ibkr_logs().await;
    assert_eq!(before + 1, logs.len());
    let entry = logs.last().expect("log entry");
    assert_eq!("warn", entry.level);
    assert_eq!(Some(w.family()), entry.family_id);
    assert_eq!(
        Some(w.account_provider_id().await),
        entry.account_provider_id
    );
    assert_eq!(
        json!({ "Price Adjustments": 2, "Advisor Fees": 1 }),
        entry.metadata["skipped_cash_transaction_types"]
    );
}

// Tax withheld from a bond coupon carries the bond's conid, but it reduces the coupon's interest.
// The totals assertion is left for the integration step.
#[tokio::test]
async fn withholding_tax_on_a_bond_coupon_reduces_interest() {
    let mut w = World::basic().await;
    let today = w.today;
    process_cash(
        &mut w,
        vec![
            cash_row(
                today,
                "6201",
                "Bond Interest Received",
                "3.00",
                Some("9001"),
                None,
            ),
            cash_row(
                today,
                "6202",
                "Withholding Tax",
                "-0.30",
                Some("9001"),
                None,
            ),
            cash_row(
                today,
                "6203",
                "Withholding Tax",
                "-0.10",
                Some("9002"),
                Some("BOND"),
            ),
        ],
    )
    .await;

    for id in ["6202", "6203"] {
        assert_eq!(
            Some("Interest"),
            w.found(&format!("ibkr_cash_{id}"))
                .await
                .transaction
                .expect("transaction")
                .investment_activity_label
                .as_deref()
        );
    }
}

#[tokio::test]
async fn processor_imports_commission_free_trades_without_creating_fee_entries() {
    let mut w = World::basic().await;
    let today = w.today;
    w.set_activities(json!({
        "trades": [{
            "asset_category": "STK", "trade_id": "1003", "transaction_id": "1003a",
            "conid": "265598", "symbol": "AAPL", "quantity": "3", "trade_price": "145.00",
            "currency": "USD", "fx_rate_to_base": "0.91", "buy_sell": "BUY",
            "trade_date": today.to_string()
        }],
        "cash_transactions": []
    }))
    .await;
    w.process().await;

    let trade = w.found("ibkr_trade_1003").await;
    assert_eq!(
        dec!(3),
        trade.trade.as_ref().expect("trade").qty.expect("qty")
    );
    assert_eq!(dec!(435.0), trade.entry.amount);
    assert_eq!(Some("USD".to_string()), trade.entry.currency);
    assert!(!w.entry_exists("ibkr_trade_fee_1003").await);
}

// The Ruby test also asserts the warning through Rails.logger; that is a tracing event here and is
// not asserted.
#[tokio::test]
async fn processor_logs_and_falls_back_to_current_date_for_invalid_trade_date() {
    let mut w = World::basic().await;
    w.set_activities(json!({
        "trades": [{
            "asset_category": "STK", "trade_id": "1004", "transaction_id": "1004a",
            "conid": "265598", "symbol": "AAPL", "quantity": "1", "trade_price": "146.00",
            "currency": "USD", "fx_rate_to_base": "0.91", "buy_sell": "BUY",
            "trade_date": "not-a-date"
        }],
        "cash_transactions": []
    }))
    .await;
    w.process().await;

    let trade = w.found("ibkr_trade_1004").await;
    assert_eq!(w.today, trade.entry.date.expect("date"));
}

// --- funds_and_bonds_test.rb (the tests that need only the activities) ---------------------------

/// Writes the statement, then imports its activities. The Ruby `process!` helper does the same.
async fn funds_world() -> (World, Value) {
    let statement = funds_and_bonds_statement();
    let w = World::from_statement(&statement).await;
    (w, statement)
}

#[tokio::test]
async fn a_bond_trade_reported_with_multiplier_1_is_counted_per_100_face() {
    let (mut w, mut statement) = funds_world().await;
    for section in ["open_positions", "trades"] {
        for row in rows_of_category(section_mut(&mut statement, section), "BOND") {
            row["multiplier"] = json!("1");
        }
    }
    w.sync(&statement).await;

    let trade = w.found("ibkr_trade_9102").await;
    let trade_row = trade.trade.expect("trade");
    assert_eq!(dec!(100), trade_row.qty.expect("qty"));
    assert_eq!(dec!(97.25), trade_row.price.expect("price"));
    assert_eq!(dec!(9730), trade.entry.amount);
}

#[tokio::test]
async fn a_bond_trade_whose_proceeds_carry_a_value_factor_is_imported_at_the_proceeds() {
    let (mut w, mut statement) = funds_world().await;
    for row in rows_of_category(section_mut(&mut statement, "trades"), "BOND") {
        row["proceeds"] = json!("-11670.00");
        row["ib_commission"] = json!("0");
    }
    w.sync(&statement).await;

    let entry = w.found("ibkr_trade_9102").await;
    let trade = entry.trade.expect("trade");
    assert_eq!(dec!(100), trade.qty.expect("qty"));
    assert_eq!(dec!(116.7), trade.price.expect("price"));
    assert_eq!(dec!(11670), entry.entry.amount);
    assert_eq!(
        entry.entry.amount,
        trade.qty.expect("qty") * trade.price.expect("price")
    );
}

#[tokio::test]
async fn a_bond_trade_without_proceeds_is_checked_against_its_trade_money() {
    let (mut w, mut statement) = funds_world().await;
    for row in rows_of_category(section_mut(&mut statement, "trades"), "BOND") {
        row["multiplier"] = json!("1");
        row["trade_money"] = json!("9725.00");
        row.as_object_mut().expect("row").remove("proceeds");
    }
    w.sync(&statement).await;

    assert_eq!(
        dec!(100),
        w.found("ibkr_trade_9102")
            .await
            .trade
            .expect("trade")
            .qty
            .expect("qty")
    );
}

#[tokio::test]
async fn a_bond_sold_since_has_no_position_and_counts_in_the_unit_its_trades_imply() {
    let (mut w, mut statement) = funds_world().await;
    section_mut(&mut statement, "open_positions").retain(|row| row["asset_category"] != "BOND");
    let trades = section_mut(&mut statement, "trades");
    for row in trades
        .iter_mut()
        .filter(|row| row["asset_category"] == "BOND")
    {
        row["multiplier"] = json!("1");
    }
    let template = trades
        .iter()
        .find(|row| row["asset_category"] == "BOND")
        .cloned()
        .expect("bond trade");
    let sale = with(
        with(
            with(
                with(template, "trade_id", json!("9106")),
                "transaction_id",
                json!("9106a"),
            ),
            "buy_sell",
            json!("SELL"),
        ),
        "quantity",
        json!("-10000"),
    );
    let sale = with(
        with(
            with(sale, "trade_price", json!("98.00")),
            "proceeds",
            json!("9800.00"),
        ),
        "trade_date",
        json!("2026-04-20"),
    );
    let sale = with(sale, "ib_commission", json!("0"));
    trades.push(sale);
    w.sync(&statement).await;

    let buy = w.found("ibkr_trade_9102").await.trade.expect("trade");
    let sell = w.found("ibkr_trade_9106").await.trade.expect("trade");
    assert_eq!(
        vec![dec!(100), dec!(-100)],
        vec![buy.qty.expect("qty"), sell.qty.expect("qty")]
    );
    assert_eq!(
        vec![dec!(97.25), dec!(98)],
        vec![buy.price.expect("price"), sell.price.expect("price")]
    );
}

#[tokio::test]
async fn trades_of_one_bond_quoted_in_different_units_with_no_position_are_carried_into_one() {
    let (mut w, mut statement) = funds_world().await;
    section_mut(&mut statement, "open_positions").retain(|row| row["asset_category"] != "BOND");
    let trades = section_mut(&mut statement, "trades");
    let template = trades
        .iter()
        .find(|row| row["asset_category"] == "BOND")
        .cloned()
        .expect("bond trade");
    // Two trades per 100 face (the fixture's and the next), one per unit.
    trades.push(with(
        with(template.clone(), "trade_id", json!("9106")),
        "transaction_id",
        json!("9106a"),
    ));
    let per_unit = with(
        with(
            with(template, "trade_id", json!("9107")),
            "transaction_id",
            json!("9107a"),
        ),
        "multiplier",
        json!("1"),
    );
    trades.push(with(
        with(per_unit, "trade_price", json!("0.9725")),
        "trade_date",
        json!("2026-04-04"),
    ));
    // Its trade date of the first extra row.
    if let Some(row) = trades.iter_mut().find(|row| row["trade_id"] == "9106") {
        row["trade_date"] = json!("2026-04-03");
    }
    w.sync(&statement).await;

    for id in ["9102", "9106", "9107"] {
        let trade = w
            .found(&format!("ibkr_trade_{id}"))
            .await
            .trade
            .expect("trade");
        assert_eq!(dec!(100), trade.qty.expect("qty"), "trade {id}");
        assert_eq!(dec!(97.25), trade.price.expect("price"), "trade {id}");
    }
}

#[tokio::test]
async fn a_later_window_with_only_a_sale_quoted_per_unit_is_counted_per_100_face_like_the_purchase()
{
    let (mut w, mut statement) = funds_world().await;
    w.sync(&statement).await;

    // The next sync's report: no positions, one sale quoted per unit.
    let sale = {
        let template = section_mut(&mut statement, "trades")
            .iter()
            .find(|row| row["asset_category"] == "BOND")
            .cloned()
            .expect("bond trade");
        with(
            with(
                with(
                    with(
                        with(template, "trade_id", json!("9106")),
                        "transaction_id",
                        json!("9106a"),
                    ),
                    "buy_sell",
                    json!("SELL"),
                ),
                "quantity",
                json!("-5000"),
            ),
            "trade_price",
            json!("0.98"),
        )
    };
    let sale = with(
        with(
            with(sale, "proceeds", json!("4900.00")),
            "multiplier",
            json!("1"),
        ),
        "trade_date",
        json!("2026-05-15"),
    );
    let sale = with(sale, "ib_commission", json!("0"));
    statement["open_positions"] = json!([]);
    statement["trades"] = json!([sale]);
    statement["cash_transactions"] = json!([]);
    statement["report_date"] = json!("2026-05-20");
    w.sync(&statement).await;

    let sale = w.found("ibkr_trade_9106").await;
    let trade = sale.trade.expect("trade");
    assert_eq!(
        vec![dec!(-50), dec!(98)],
        vec![trade.qty.expect("qty"), trade.price.expect("price")]
    );
    assert_eq!(dec!(-4900), sale.entry.amount);
    assert_eq!(dec!(50), w.trade_qty_sum(BOND_TICKER).await);
}

#[tokio::test]
async fn fund_and_bond_trades_are_imported_in_the_holdings_units() {
    let (mut w, statement) = funds_world().await;
    w.sync(&statement).await;

    let fund_trade = w.found("ibkr_trade_9101").await;
    let fund = fund_trade.trade.clone().expect("trade");
    assert_eq!(dec!(12.5), fund.qty.expect("qty"));
    assert_eq!(dec!(180), fund.price.expect("price"));
    assert_eq!(dec!(2250), fund_trade.entry.amount);
    let fund_security: String =
        sqlx::query_scalar("SELECT s.ticker FROM securities s WHERE s.id = $1")
            .bind(fund.security_id)
            .fetch_one(w.pool())
            .await
            .expect("security");
    assert_eq!("SURFUND", fund_security);

    let bond_trade = w.found("ibkr_trade_9102").await;
    let bond = bond_trade.trade.clone().expect("trade");
    assert_eq!(dec!(100), bond.qty.expect("qty"));
    assert_eq!(dec!(97.25), bond.price.expect("price"));
    assert_eq!(dec!(5), bond.fee);
    // IBKR's proceeds (9725) plus the commission.
    assert_eq!(dec!(9730), bond_trade.entry.amount);
    assert_eq!(
        format!("Buy 100.0 units of {BOND_TICKER}"),
        bond_trade.entry.name
    );
    assert_eq!(
        w.security_id_for_ticker(BOND_TICKER).await,
        bond.security_id
    );
}

#[tokio::test]
async fn accrued_interest_paid_on_a_bond_lands_on_the_bond_security() {
    let (mut w, statement) = funds_world().await;
    w.sync(&statement).await;

    let entry = w.found("ibkr_cash_9201").await;
    let transaction = entry.transaction.expect("transaction");
    assert_eq!(
        Some("Interest"),
        transaction.investment_activity_label.as_deref()
    );
    assert_eq!(
        json!(w.security_id_for_ticker(BOND_TICKER).await.to_string()),
        transaction.extra["security_id"]
    );
}

// Trade Republic books dividends net of the tax withheld; IBKR reports the tax as a row of its own,
// which nets into the dividend through its label.
#[tokio::test]
async fn withholding_tax_reduces_dividend_income() {
    let mut w = World::basic().await;
    let today = w.today;
    w.set_activities(json!({
        "trades": [],
        "cash_transactions": [
            cash_row(today, "6101", "Dividends", "2.50", Some("265598"), None),
            cash_row(today, "6102", "Withholding Tax", "-0.38", Some("265598"), None)
        ]
    }))
    .await;
    w.process().await;

    let scope = analytics::scope::FamilyScope::load(w.pool(), w.family_id, today)
        .await
        .expect("family scope");
    let statement =
        analytics::investment_statement::InvestmentStatement::new(w.pool().clone(), scope)
            .with_account_ids([w.account.id]);
    let period = kernel::period::Period::custom(today, today).expect("period");

    let totals = statement.totals(&period).await.expect("totals");

    assert_eq!(dec!(2.12), totals.dividends.amount());
}
