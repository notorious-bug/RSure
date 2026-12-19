//! Port of `IbkrItem::ReportParser`: reads a Flex statement into the JSON shape Sure stores on
//! `ibkr_accounts`. The XML is streamed with `quick_xml`; only the attributes of the rows that the
//! sections need are kept, and the sections of one `FlexStatement` are finished before the next.

use chrono::{NaiveDate, Utc};
use quick_xml::events::{BytesStart, Event};
use quick_xml::{Reader, XmlVersion};
use rust_decimal::Decimal;
use serde_json::{Value, json};

use crate::data_helpers::{Row, big_decimal_string, field, parse_date, parse_decimal, present};

/// Errors of [`parse`] (`IbkrItem::ReportParser::ParseError`). The messages are Sure's.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ParseError {
    /// The XML is not well formed. Sure's message carries the libxml2 detail; this carries the
    /// quick-xml detail instead.
    #[error("Invalid IBKR Flex XML: {0}")]
    Malformed(String),
    #[error("Invalid IBKR Flex XML: missing FlexQueryResponse root.")]
    MissingRoot,
    #[error("Invalid IBKR Flex XML: no FlexStatement nodes found.")]
    NoStatements,
    #[error("Invalid IBKR Flex XML: missing account identifier in FlexStatement.")]
    MissingAccountId,
}

impl ParseError {
    /// Whether the XML itself is malformed, as opposed to a well-formed statement without the
    /// parts Sure needs.
    pub fn is_malformed(&self) -> bool {
        matches!(self, Self::Malformed(_))
    }
}

/// The element names that feed one statement section, as Sure's `*_CONTAINER_NAMES` and
/// `*_ROW_NAMES` constants. Sections are indexed in the order of [`SECTIONS`]: position values,
/// cash report, equity summary, open positions, trades, cash transactions.
struct Section {
    containers: &'static [&'static str],
    rows: &'static [&'static str],
}

const SECTIONS: [Section; 6] = [
    Section {
        containers: &["ChangeInPositionValues"],
        rows: &["ChangeInPositionValue"],
    },
    Section {
        containers: &["CashReport", "CashReports"],
        rows: &["CashReport", "CashReportCurrency", "CashReportRow"],
    },
    Section {
        containers: &["EquitySummaryInBase"],
        rows: &["EquitySummaryByReportDateInBase"],
    },
    Section {
        containers: &["OpenPositions"],
        rows: &["OpenPosition"],
    },
    Section {
        containers: &["Trades"],
        rows: &["Trade"],
    },
    Section {
        containers: &["CashTransactions"],
        rows: &["CashTransaction"],
    },
];

/// Parses a Flex statement, using today's UTC date where the statement has no report date.
///
/// # Errors
///
/// Returns [`ParseError`] when the XML is malformed, has no `FlexQueryResponse` root or no
/// `FlexStatement`, or a statement has no account identifier.
pub fn parse(xml: &str) -> Result<Value, ParseError> {
    parse_on(xml, Utc::now().date_naive())
}

/// [`parse`] with the date used as the report date when a statement has none, passed in rather
/// than read from the clock.
///
/// # Errors
///
/// The same errors as [`parse`].
pub fn parse_on(xml: &str, today: NaiveDate) -> Result<Value, ParseError> {
    let scan = Scanner::scan(xml)?;

    let metadata = scan.root.ok_or(ParseError::MissingRoot)?;
    if scan.statements.is_empty() {
        return Err(ParseError::NoStatements);
    }

    let accounts = scan
        .statements
        .into_iter()
        .map(|statement| parse_statement(statement, today))
        .collect::<Result<Vec<_>, _>>()?;

    Ok(json!({
        "metadata": Value::Object(metadata),
        "accounts": accounts,
    }))
}

/// One `FlexStatement` while its children are being read.
struct StatementBuilder {
    /// Document order of the `FlexStatement` start tag.
    seq: usize,
    /// Length of the element stack with this statement on top. Its direct children are opened at
    /// `base + 1`, and their children at `base + 2`.
    base: usize,
    attributes: Row,
    account_information: Option<Row>,
    /// Per section: the rows each container yielded, tagged with the container's position in the
    /// section's container list so they can be put back in Sure's order.
    containers: [Vec<(usize, Vec<Row>)>; 6],
    /// Per section: the direct children named as rows, tagged with their row name's position.
    direct: [Vec<(usize, Row)>; 6],
    /// The direct child currently open, when it may be a container.
    open_child: Option<OpenChild>,
}

struct OpenChild {
    name: String,
    section: usize,
    container_index: usize,
    attributes: Row,
    has_element_children: bool,
    /// Element children of the container that are named as rows of its section.
    matched: Vec<Row>,
}

struct Scanner {
    stack: Vec<String>,
    root: Option<Row>,
    root_closed: bool,
    seen_element: bool,
    open: Vec<StatementBuilder>,
    finished: Vec<StatementBuilder>,
    statement_count: usize,
}

/// What a scan leaves behind: the root's attributes and each statement's collected sections.
struct Scan {
    root: Option<Row>,
    statements: Vec<Statement>,
}

struct Statement {
    attributes: Row,
    account_information: Row,
    /// Section rows in [`SECTIONS`] order, already without empty rows.
    sections: [Vec<Row>; 6],
}

impl Scanner {
    fn scan(xml: &str) -> Result<Scan, ParseError> {
        let mut reader = Reader::from_str(xml);
        let mut scanner = Scanner {
            stack: Vec::new(),
            root: None,
            root_closed: false,
            seen_element: false,
            open: Vec::new(),
            finished: Vec::new(),
            statement_count: 0,
        };

        loop {
            match reader.read_event().map_err(malformed)? {
                Event::Start(start) => scanner.start(&start, false)?,
                Event::Empty(start) => scanner.start(&start, true)?,
                Event::End(_) => scanner.end(),
                Event::Text(text) => {
                    if scanner.stack.is_empty() && !text.as_ref().chars().all(char::is_whitespace) {
                        return Err(ParseError::Malformed(
                            "Start tag expected, '<' not found".to_string(),
                        ));
                    }
                }
                Event::Eof => break,
                _ => {}
            }
        }

        if let Some(open) = scanner.stack.last() {
            return Err(ParseError::Malformed(format!(
                "Premature end of data in tag {open}"
            )));
        }
        if !scanner.seen_element {
            return Err(ParseError::Malformed("Document is empty".to_string()));
        }

        scanner.finished.sort_by_key(|builder| builder.seq);
        let statements = scanner.finished.into_iter().map(finish_statement).collect();
        Ok(Scan {
            root: scanner.root,
            statements,
        })
    }

    fn start(&mut self, start: &BytesStart<'_>, empty: bool) -> Result<(), ParseError> {
        let name = start.name().into_inner().to_string();

        if self.stack.is_empty() {
            if self.root_closed {
                return Err(ParseError::Malformed(
                    "Extra content at the end of the document".to_string(),
                ));
            }
            self.seen_element = true;
        }

        self.stack.push(name.clone());
        let depth = self.stack.len();

        if name == "FlexQueryResponse" && self.root.is_none() {
            self.root = Some(attributes(start)?);
        }
        if name == "FlexStatement" {
            self.statement_count += 1;
            self.open.push(StatementBuilder {
                seq: self.statement_count,
                base: depth,
                attributes: attributes(start)?,
                account_information: None,
                containers: Default::default(),
                direct: Default::default(),
                open_child: None,
            });
        }

        // A statement's children sit one level below its start tag (`base + 1`) and their children
        // two levels below (`base + 2`).
        let row_slots = row_positions(&name);
        let container = container_position(&name);
        for builder in self.open.iter_mut() {
            if depth == builder.base + 1 {
                if name == "AccountInformation" && builder.account_information.is_none() {
                    builder.account_information = Some(attributes(start)?);
                }
                if !row_slots.is_empty() {
                    let row = attributes(start)?;
                    for &(section, index) in &row_slots {
                        builder.direct[section].push((index, row.clone()));
                    }
                }
                builder.open_child = match container {
                    Some((section, container_index)) => Some(OpenChild {
                        name: name.clone(),
                        section,
                        container_index,
                        attributes: attributes(start)?,
                        has_element_children: false,
                        matched: Vec::new(),
                    }),
                    None => None,
                };
            } else if depth == builder.base + 2
                && let Some(child) = builder.open_child.as_mut()
            {
                child.has_element_children = true;
                if SECTIONS[child.section].rows.contains(&name.as_str()) {
                    child.matched.push(attributes(start)?);
                }
            }
        }

        if empty {
            self.end();
        }
        Ok(())
    }

    fn end(&mut self) {
        let depth = self.stack.len();
        for builder in self.open.iter_mut() {
            if depth == builder.base + 1
                && let Some(child) = builder.open_child.take()
            {
                // A container with children yields the children named as rows; an empty one
                // yields itself when it is a row name too (`CashReport`).
                let rows = if child.has_element_children {
                    child.matched
                } else if SECTIONS[child.section].rows.contains(&child.name.as_str()) {
                    vec![child.attributes]
                } else {
                    Vec::new()
                };
                builder.containers[child.section].push((child.container_index, rows));
            }
        }

        if let Some(index) = self.open.iter().rposition(|builder| builder.base == depth) {
            let builder = self.open.remove(index);
            self.finished.push(builder);
        }

        self.stack.pop();
        if self.stack.is_empty() {
            self.root_closed = true;
        }
    }
}

/// The section and position of a container name.
fn container_position(name: &str) -> Option<(usize, usize)> {
    SECTIONS.iter().enumerate().find_map(|(section, spec)| {
        spec.containers
            .iter()
            .position(|c| *c == name)
            .map(|index| (section, index))
    })
}

/// Every section that reads this name as a row, with the name's position in that section's list.
fn row_positions(name: &str) -> Vec<(usize, usize)> {
    SECTIONS
        .iter()
        .enumerate()
        .filter_map(|(section, spec)| {
            spec.rows
                .iter()
                .position(|r| *r == name)
                .map(|index| (section, index))
        })
        .collect()
}

fn attributes(start: &BytesStart<'_>) -> Result<Row, ParseError> {
    let mut row = Row::new();
    for attribute in start.attributes() {
        let attribute = attribute.map_err(malformed)?;
        let key = attribute.key.into_inner();
        let value = attribute
            .normalized_value(XmlVersion::Implicit1_0)
            .map_err(malformed)?;
        row.insert(underscore(key), Value::String(value.into_owned()));
    }
    Ok(row)
}

fn malformed(error: impl std::fmt::Display) -> ParseError {
    ParseError::Malformed(error.to_string())
}

/// Rails' `String#underscore` for attribute names: `fxRateToBase` becomes `fx_rate_to_base`,
/// `securityIDType` becomes `security_id_type`.
pub(crate) fn underscore(name: &str) -> String {
    split_capital_runs(name).replace('-', "_").to_lowercase()
}

/// `gsub(/([A-Z\d]+)([A-Z][a-z])/, '\1_\2')` followed by `gsub(/([a-z\d])([A-Z])/, '\1_\2')`.
fn split_capital_runs(name: &str) -> String {
    let chars: Vec<char> = name.chars().collect();
    let is_run = |c: char| c.is_ascii_uppercase() || c.is_ascii_digit();

    let mut first_pass = String::new();
    let mut i = 0;
    while i < chars.len() {
        if !is_run(chars[i]) {
            first_pass.push(chars[i]);
            i += 1;
            continue;
        }
        let mut end = i;
        while end < chars.len() && is_run(chars[end]) {
            end += 1;
        }
        // The run is split before its last capital when a lowercase letter follows the run.
        let split = end < chars.len()
            && chars[end].is_ascii_lowercase()
            && end - i >= 2
            && chars[end - 1].is_ascii_uppercase();
        if split {
            first_pass.extend(&chars[i..end - 1]);
            first_pass.push('_');
            first_pass.push(chars[end - 1]);
        } else {
            first_pass.extend(&chars[i..end]);
        }
        i = end;
    }

    let mut out = String::new();
    let chars: Vec<char> = first_pass.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        if i > 0
            && c.is_ascii_uppercase()
            && (chars[i - 1].is_ascii_lowercase() || chars[i - 1].is_ascii_digit())
        {
            out.push('_');
        }
        out.push(c);
    }
    out
}

fn finish_statement(builder: StatementBuilder) -> Statement {
    let mut sections: [Vec<Row>; 6] = Default::default();
    for (section, slot) in sections.iter_mut().enumerate() {
        let mut containers = builder.containers[section].clone();
        containers.sort_by_key(|(index, _)| *index);
        let mut rows: Vec<Row> = containers.into_iter().flat_map(|(_, rows)| rows).collect();

        if rows.is_empty() {
            let mut direct = builder.direct[section].clone();
            direct.sort_by_key(|(index, _)| *index);
            rows = direct.into_iter().map(|(_, row)| row).collect();
        }

        *slot = rows.into_iter().filter(|row| !row.is_empty()).collect();
    }

    Statement {
        attributes: builder.attributes,
        account_information: builder.account_information.unwrap_or_default(),
        sections,
    }
}

fn parse_statement(statement: Statement, today: NaiveDate) -> Result<Value, ParseError> {
    let Statement {
        attributes: statement_data,
        account_information,
        sections,
    } = statement;
    let [
        position_values,
        cash_report,
        equity_summary,
        open_positions,
        trades,
        cash_transactions,
    ] = sections;

    let account_id = present(field(&account_information, "account_id"))
        .or(field(&statement_data, "account_id"))
        .filter(|id| !id.trim().is_empty())
        .ok_or(ParseError::MissingAccountId)?
        .to_string();

    let currency = present(field(&account_information, "currency"))
        .map(str::to_uppercase)
        .unwrap_or_else(|| "USD".to_string());

    let report_date = open_positions
        .iter()
        .filter_map(|row| parse_date(field(row, "report_date")))
        .max()
        .or_else(|| {
            equity_summary
                .iter()
                .filter_map(|row| parse_date(field(row, "report_date")))
                .max()
        })
        .or_else(|| parse_date(field(&statement_data, "to_date")))
        .unwrap_or(today);

    let cash_balance = extract_cash_balance(&cash_report, &currency);
    let current_balance = extract_nav_balance(&equity_summary, &currency, report_date)
        .unwrap_or_else(|| extract_total_balance(&position_values, &cash_report, &currency));

    let statement_value = Value::Object(statement_data);
    let cash_report_value = rows_to_value(&cash_report);
    let equity_value = rows_to_value(&equity_summary);
    let open_positions_value = rows_to_value(&open_positions);
    let trades_value = rows_to_value(&trades);
    let cash_transactions_value = rows_to_value(&cash_transactions);

    Ok(json!({
        "ibkr_account_id": account_id.clone(),
        "name": account_id,
        "currency": currency,
        "cash_balance": big_decimal_string(cash_balance),
        "current_balance": big_decimal_string(current_balance),
        "report_date": report_date.to_string(),
        "statement": statement_value.clone(),
        "cash_report": cash_report_value.clone(),
        "equity_summary_in_base": equity_value.clone(),
        "open_positions": open_positions_value.clone(),
        "trades": trades_value.clone(),
        "cash_transactions": cash_transactions_value.clone(),
        "raw_payload": {
            "statement": statement_value,
            "cash_report": cash_report_value,
            "equity_summary_in_base": equity_value,
            "open_positions": open_positions_value,
            "trades": trades_value,
            "cash_transactions": cash_transactions_value,
        },
    }))
}

fn rows_to_value(rows: &[Row]) -> Value {
    Value::Array(rows.iter().map(|row| Value::Object(row.clone())).collect())
}

/// The cash balance: the statement's base-currency summary row, else the account currency's row.
fn extract_cash_balance(cash_rows: &[Row], account_currency: &str) -> Decimal {
    let base_summary = cash_rows
        .iter()
        .find(|row| field(row, "currency") == Some("BASE_SUMMARY"));
    let account_row = cash_rows
        .iter()
        .find(|row| field(row, "currency") == Some(account_currency));
    base_summary
        .or(account_row)
        .and_then(|row| parse_decimal(field(row, "ending_cash")))
        .unwrap_or(Decimal::ZERO)
}

/// The positions' value: the base-currency summary (or the account currency's rows), reduced to
/// the total row when IBKR gives one, otherwise the sum of the category rows.
fn extract_current_balance(position_values: &[Row], account_currency: &str) -> Decimal {
    let mut rows: Vec<&Row> = position_values
        .iter()
        .filter(|row| field(row, "currency") == Some("BASE_SUMMARY"))
        .collect();
    if rows.is_empty() {
        rows = position_values
            .iter()
            .filter(|row| field(row, "currency") == Some(account_currency))
            .collect();
    }
    if let Some(total) = rows
        .iter()
        .find(|row| present(field(row, "asset_category")).is_none())
    {
        rows = vec![total];
    }

    rows.into_iter().fold(Decimal::ZERO, |sum, row| {
        sum.saturating_add(
            parse_decimal(field(row, "end_of_period_value")).unwrap_or(Decimal::ZERO),
        )
    })
}

/// IBKR's net asset value for the latest row on or before the report date, in the account
/// currency. BASE_SUMMARY rows aggregate across currencies and are skipped; a row with no
/// currency counts as base currency.
fn extract_nav_balance(
    equity_rows: &[Row],
    account_currency: &str,
    report_date: NaiveDate,
) -> Option<Decimal> {
    let mut totals: std::collections::BTreeMap<NaiveDate, Decimal> =
        std::collections::BTreeMap::new();
    for row in equity_rows {
        if !nav_row_in_currency(row, account_currency) {
            continue;
        }
        let (Some(date), Some(total)) = (
            parse_date(field(row, "report_date")),
            parse_decimal(field(row, "total")),
        ) else {
            continue;
        };
        totals.insert(date, total);
    }

    totals
        .range(..=report_date)
        .next_back()
        .map(|(_, total)| *total)
}

fn nav_row_in_currency(row: &Row, account_currency: &str) -> bool {
    match present(field(row, "currency")).map(str::to_uppercase) {
        Some(currency) if currency == "BASE_SUMMARY" => false,
        Some(currency) => currency == account_currency,
        None => true,
    }
}

/// Positions plus cash, the fallback for a statement without an equity summary.
fn extract_total_balance(
    position_values: &[Row],
    cash_rows: &[Row],
    account_currency: &str,
) -> Decimal {
    extract_current_balance(position_values, account_currency)
        .saturating_add(extract_cash_balance(cash_rows, account_currency))
}
