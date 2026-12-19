// Port of test/models/ibkr_item_report_parser_test.rb, plus a snapshot of one parsed account.

use std::str::FromStr;

use chrono::NaiveDate;
use feat_ibkr::report_parser::{ParseError, parse, parse_on};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use serde_json::Value;

const FLEX_STATEMENT: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../test/fixtures/files/ibkr/flex_statement.xml"
);

fn fixture() -> String {
    std::fs::read_to_string(FLEX_STATEMENT).expect("the flex_statement.xml fixture is readable")
}

fn decimal(value: &Value) -> Decimal {
    Decimal::from_str(value.as_str().expect("decimals are stored as strings"))
        .expect("a decimal string")
}

fn account(parsed: &Value, index: usize) -> &Value {
    &parsed["accounts"][index]
}

fn rows<'a>(account: &'a Value, key: &str) -> &'a Vec<Value> {
    account[key].as_array().expect("a section is an array")
}

#[test]
fn parses_accounts_balances_and_positions_from_flex_xml() {
    let parsed = parse(&fixture()).expect("the fixture parses");

    assert_eq!(parsed["metadata"]["query_name"], "Sure Test");
    assert_eq!(rows(&parsed, "accounts").len(), 2);

    let first = account(&parsed, 0);
    assert_eq!(first["ibkr_account_id"], "U1234567");
    assert_eq!(first["currency"], "CHF");
    assert_eq!(decimal(&first["cash_balance"]), dec!(1000.50));
    assert_eq!(decimal(&first["current_balance"]), dec!(3351.00));
    assert_eq!(rows(first, "equity_summary_in_base").len(), 2);
    assert_eq!(rows(first, "open_positions").len(), 1);
    assert_eq!(rows(first, "trades").len(), 2);
    assert_eq!(rows(first, "cash_transactions").len(), 3);
    let last_cash = rows(first, "cash_transactions")
        .last()
        .expect("a last transaction");
    assert_eq!(last_cash["type"], "Withholding Tax");
    assert_eq!(last_cash["amount"], "-0.38");

    let second = account(&parsed, 1);
    assert_eq!(second["ibkr_account_id"], "U7654321");
    assert_eq!(decimal(&second["cash_balance"]), dec!(250));
    assert_eq!(decimal(&second["current_balance"]), dec!(250));
    assert_eq!(rows(second, "equity_summary_in_base").len(), 1);
}

#[test]
fn parses_one_account_section_in_full() {
    let parsed = parse(&fixture()).expect("the fixture parses");

    insta::assert_snapshot!(
        "flex_statement_first_account",
        serde_json::to_string_pretty(account(&parsed, 0)).expect("the account serialises")
    );
}

// ChangeInPositionValues covers the listed positions only, so a statement that also holds crypto
// or spot metals totals short of IBKR's own NAV.
#[test]
fn reads_the_current_balance_from_latest_nav_row() {
    let parsed = parse(&nav_statement_xml("")).expect("the statement parses");
    let first = account(&parsed, 0);

    assert_eq!(decimal(&first["current_balance"]), dec!(1500.00));
    assert_eq!(decimal(&first["cash_balance"]), dec!(200.00));
}

// The balance is anchored on the statement's report date, so the figure has to be the NAV of
// that date rather than of whichever row is newest.
#[test]
fn prefers_the_nav_row_dated_with_the_statement_report_date() {
    let xml = nav_statement_xml(&open_positions_on("2026-05-07"));

    let parsed = parse(&xml).expect("the statement parses");
    let first = account(&parsed, 0);

    assert_eq!(first["report_date"], "2026-05-07");
    assert_eq!(decimal(&first["current_balance"]), dec!(1400.00));
}

// A NAV dated after report_date is a value the account did not hold on that date, and the
// balance is written to report_date.
#[test]
fn ignores_a_nav_row_dated_after_the_statement_report_date() {
    let xml = nav_statement_xml(&open_positions_on("2026-05-06"));

    let parsed = parse(&xml).expect("the statement parses");
    let first = account(&parsed, 0);

    assert_eq!(first["report_date"], "2026-05-06");
    assert_eq!(decimal(&first["current_balance"]), dec!(1000.00));
}

#[test]
fn falls_back_to_position_values_plus_cash_when_the_statement_carries_no_nav() {
    let xml = nav_statement_xml("");
    let start = xml
        .find("<EquitySummaryInBase>")
        .expect("the equity summary opens");
    let end = xml
        .find("</EquitySummaryInBase>")
        .expect("the equity summary closes")
        + "</EquitySummaryInBase>".len();
    let xml = format!("{}{}", &xml[..start], &xml[end..]);

    let parsed = parse(&xml).expect("the statement parses");

    assert_eq!(
        decimal(&account(&parsed, 0)["current_balance"]),
        dec!(1000.00)
    );
}

#[test]
fn raises_parse_error_for_malformed_xml() {
    let error = parse("<FlexQueryResponse><FlexStatement>").expect_err("truncated XML is rejected");

    assert!(error.is_malformed());
    assert!(error.to_string().contains("Invalid IBKR Flex XML"));
}

#[test]
fn raises_parse_error_when_flex_statements_are_missing() {
    let error = parse(r#"<FlexQueryResponse queryName="Sure Test" />"#).expect_err("no statements");

    assert_eq!(error, ParseError::NoStatements);
    assert_eq!(
        error.to_string(),
        "Invalid IBKR Flex XML: no FlexStatement nodes found."
    );
}

#[test]
fn raises_parse_error_when_flex_statement_account_id_is_missing() {
    let xml = r#"<FlexQueryResponse queryName="Sure Test">
  <FlexStatement>
    <AccountInformation currency="CHF" />
  </FlexStatement>
</FlexQueryResponse>
"#;

    let error = parse(xml).expect_err("no account id");

    assert_eq!(error, ParseError::MissingAccountId);
    assert_eq!(
        error.to_string(),
        "Invalid IBKR Flex XML: missing account identifier in FlexStatement."
    );
}

#[test]
fn reads_a_report_date_from_the_statement_when_no_row_has_one() {
    let xml = r#"<FlexQueryResponse><FlexStatement accountId="U1" toDate="2026-03-31">
  <AccountInformation currency="eur" />
</FlexStatement></FlexQueryResponse>"#;
    let today = NaiveDate::from_ymd_opt(2030, 1, 1).expect("a valid date");

    let parsed = parse_on(xml, today).expect("the statement parses");

    assert_eq!(account(&parsed, 0)["report_date"], "2026-03-31");
    assert_eq!(account(&parsed, 0)["currency"], "EUR");
}

fn nav_statement_xml(open_positions: &str) -> String {
    format!(
        r#"<FlexQueryResponse queryName="Sure Test">
  <FlexStatement accountId="U1234567" fromDate="2026-05-07" toDate="2026-05-08">
    <AccountInformation accountId="U1234567" currency="USD" />
    <ChangeInPositionValues>
      <ChangeInPositionValue accountId="U1234567" currency="BASE_SUMMARY" endOfPeriodValue="800.00" />
    </ChangeInPositionValues>
    <CashReport>
      <CashReportCurrency currency="BASE_SUMMARY" endingCash="200.00" />
    </CashReport>
    {open_positions}
    <EquitySummaryInBase>
      <EquitySummaryByReportDateInBase currency="USD" reportDate="2026-05-07" total="1400.00" />
      <EquitySummaryByReportDateInBase currency="USD" reportDate="2026-05-08" total="1500.00" />
      <EquitySummaryByReportDateInBase currency="BASE_SUMMARY" reportDate="2026-05-08" total="9999.00" />
    </EquitySummaryInBase>
  </FlexStatement>
</FlexQueryResponse>
"#
    )
}

fn open_positions_on(date: &str) -> String {
    format!(
        r#"<OpenPositions>
  <OpenPosition assetCategory="STK" conid="265598" securityID="US0378331005" securityIDType="ISIN" symbol="AAPL" position="10" markPrice="150.00" currency="USD" fxRateToBase="1" costBasisPrice="125.50" reportDate="{date}" side="Long" />
</OpenPositions>
"#
    )
}

// Sure: test/models/ibkr_account/funds_and_bonds_test.rb: "the current balance sums every asset
// category's position value"
#[test]
fn the_current_balance_sums_every_asset_categorys_position_value() {
    let xml = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../test/fixtures/files/ibkr/flex_statement_funds_bonds.xml"
    ))
    .expect("the funds and bonds fixture is readable");

    let parsed = parse(&xml).expect("the statement parses");

    // 9850 bond + 2500 fund + 300 option + 1500 stock, plus 1000 cash: IBKR's NAV.
    assert_eq!(
        decimal(&account(&parsed, 0)["current_balance"]),
        dec!(15150.00)
    );
}

// Sure: test/models/ibkr_account/funds_and_bonds_test.rb: "a position value row with no category is
// taken as the total"
#[test]
fn a_position_value_row_with_no_category_is_taken_as_the_total() {
    let xml = nav_statement_xml("");
    let xml = xml.replace(
        r#"<ChangeInPositionValue accountId="U1234567" currency="BASE_SUMMARY" endOfPeriodValue="800.00" />"#,
        r#"<ChangeInPositionValue accountId="U1234567" currency="BASE_SUMMARY" assetCategory="STK" endOfPeriodValue="1500" />
      <ChangeInPositionValue accountId="U1234567" currency="BASE_SUMMARY" assetCategory="" endOfPeriodValue="1800" />
      <ChangeInPositionValue accountId="U1234567" currency="BASE_SUMMARY" assetCategory="BOND" endOfPeriodValue="300" />"#,
    );
    // Without the NAV rows the balance is the positions' value plus cash (200).
    let start = xml.find("<EquitySummaryInBase>").expect("opens");
    let end = xml.find("</EquitySummaryInBase>").expect("closes") + "</EquitySummaryInBase>".len();
    let xml = format!("{}{}", &xml[..start], &xml[end..]);

    let parsed = parse(&xml).expect("the statement parses");

    assert_eq!(decimal(&account(&parsed, 0)["current_balance"]), dec!(2000));
}
