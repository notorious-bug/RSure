//! Port of `IbkrAccount::DataHelpers`: parsing the strings of a Flex statement, bond handling and
//! security resolution. Rows are the attribute maps the report parser produces (keys already
//! underscored, values as written in the XML).

use std::str::FromStr;

use chrono::{NaiveDate, NaiveDateTime, NaiveTime};
use kernel::models::Security;
use rust_decimal::Decimal;
use serde_json::{Map, Value};
use sqlx::{Connection, PgConnection};

/// One row of a statement section: its attributes by underscored name.
pub type Row = Map<String, Value>;

/// IBKR quotes a bond as a percentage of its face value, and a bond's position or trade quantity
/// is that face value; this multiplier relates the two. Every bond is counted in units of 100 face,
/// the unit its price is quoted per, so the price reads as IBKR quotes it and quantity x price is
/// its value.
///
/// The unit is fixed rather than decided from the report: a sync imports only its own window and
/// never rescales a trade stored by an earlier one. What depends on the row is the price (see
/// [`price_scale`]).
pub const BOND_MULTIPLIER: Decimal = Decimal::from_parts(1, 0, 0, false, 2);

/// How far a bond's price may sit from the quoted one, as a share of it, before the row is
/// reported. The reported value is rounded to cents, so a small lot can deviate from rounding alone.
pub const BOND_PRICE_TOLERANCE: Decimal = Decimal::from_parts(1, 0, 0, false, 3);

/// A bond is tracked as `BOND:<symbol>:<conid>`. Trades carry no ISIN and two bonds can share a
/// symbol, so the conid keeps them apart. The prefix keeps a bond off a listed security with the
/// same symbol, and off that security's prices.
pub const BOND_TICKER_PREFIX: &str = "BOND:";

/// No price provider quotes a bond per 100 face, so a bond is offline and valued at IBKR's mark and
/// trade prices. The reason says which flow set it.
pub const BOND_OFFLINE_REASON: &str = "ibkr_bond";

/// A bond whose quoted price was moved off the one IBKR reports, for the debug log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BondUnitDisagreement {
    pub ticker: String,
    /// The unit every bond is counted in (`BOND_MULTIPLIER`), as a string.
    pub unit_factor: String,
    pub differing_rows: usize,
    /// The distinct price factors the moved rows were multiplied by, rounded to six places.
    pub row_price_factors: Vec<String>,
}

/// Ruby's `presence`: the value when it is not blank (empty or only whitespace), otherwise `None`.
pub fn present(value: Option<&str>) -> Option<&str> {
    value.filter(|v| !v.trim().is_empty())
}

/// The attribute of a row, when it has one.
pub fn field<'a>(row: &'a Row, key: &str) -> Option<&'a str> {
    row.get(key).and_then(Value::as_str)
}

/// Formats a decimal as ActiveSupport does for `BigDecimal#to_s("F")`: plain notation, with at
/// least one fractional digit (`1000.5`, `100.0`, `0.0`). This is how decimals are stored in the
/// JSON payloads Sure reads.
pub fn big_decimal_string(value: Decimal) -> String {
    let normalized = value.normalize();
    if normalized.scale() == 0 {
        format!("{normalized}.0")
    } else {
        normalized.to_string()
    }
}

/// Ruby's `BigDecimal(string)` on a stripped, comma-free string, for the forms a statement holds:
/// an optional sign, digits with single underscores between them, an optional fraction that needs
/// digits after the point, and an optional exponent. Returns the string without underscores.
fn bigdecimal_literal(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut pos = 0;
    let mut out = String::new();

    if matches!(bytes.first(), Some(b'+' | b'-')) {
        if bytes[0] == b'-' {
            out.push('-');
        }
        pos += 1;
    }

    let int_digits = digit_group(bytes, &mut pos, &mut out);
    let mut frac_digits = false;
    if bytes.get(pos) == Some(&b'.') {
        out.push('.');
        pos += 1;
        frac_digits = digit_group(bytes, &mut pos, &mut out);
        if !frac_digits {
            return None;
        }
    }
    if !int_digits && !frac_digits {
        return None;
    }

    if matches!(bytes.get(pos), Some(b'e' | b'E' | b'd' | b'D')) {
        out.push('e');
        pos += 1;
        if matches!(bytes.get(pos), Some(b'+' | b'-')) {
            out.push(bytes[pos] as char);
            pos += 1;
        }
        if !digit_group(bytes, &mut pos, &mut out) {
            return None;
        }
    }

    (pos == bytes.len()).then_some(out)
}

/// Reads digits with single underscores between them, appending the digits to `out`. Returns
/// whether any digit was read.
fn digit_group(bytes: &[u8], pos: &mut usize, out: &mut String) -> bool {
    let start = *pos;
    while let Some(&b) = bytes.get(*pos) {
        if b.is_ascii_digit() {
            out.push(b as char);
            *pos += 1;
        } else if b == b'_' && *pos > start && bytes.get(*pos + 1).is_some_and(u8::is_ascii_digit) {
            *pos += 1;
        } else {
            break;
        }
    }
    *pos > start
}

/// Parses a decimal the way the statement's strings are read (`DataHelpers#parse_decimal`):
/// thousands commas are dropped, `(1,234.56)` is negative, and a blank, `-` or anything that is
/// not a number is `None`.
///
/// A value beyond `rust_decimal`'s range, or the non-finite `Infinity` and `NaN` that Ruby's
/// BigDecimal accepts, is also `None`.
pub fn parse_decimal(value: Option<&str>) -> Option<Decimal> {
    let stripped: String = value?.chars().filter(|c| *c != ',').collect();
    let trimmed = stripped.trim();
    if trimmed.is_empty() || trimmed == "-" {
        return None;
    }

    let normalized = match trimmed
        .strip_prefix('(')
        .and_then(|rest| rest.strip_suffix(')'))
    {
        Some(inner) => format!("-{inner}"),
        None => trimmed.to_string(),
    };

    let literal = bigdecimal_literal(&normalized)?;
    Decimal::from_str(&literal)
        .or_else(|_| Decimal::from_scientific(&literal))
        .ok()
}

/// Parses a date from the forms IBKR writes: `YYYYMMDD`, `YYYY-MM-DD`, `YYYY/MM/DD`, and
/// `D/M/YYYY`, `D-M-YYYY` or `D.M.YYYY` (the day first, as Ruby's `Date.parse` reads them). A time
/// after the date, separated by a space, `;` or `T`, is ignored. Anything else is `None`.
pub fn parse_date(value: Option<&str>) -> Option<NaiveDate> {
    let normalized = present(value)?.replace(';', " ");
    let date_part = normalized.trim().split([' ', 'T']).next()?;
    parse_date_part(date_part)
}

fn parse_date_part(text: &str) -> Option<NaiveDate> {
    if text.len() == 8 && text.bytes().all(|b| b.is_ascii_digit()) {
        return NaiveDate::from_ymd_opt(
            text[0..4].parse().ok()?,
            text[4..6].parse().ok()?,
            text[6..8].parse().ok()?,
        );
    }

    let parts: Vec<&str> = text.split(['-', '/', '.']).collect();
    if parts.len() != 3
        || parts
            .iter()
            .any(|p| p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    if parts[0].len() == 4 {
        NaiveDate::from_ymd_opt(
            parts[0].parse().ok()?,
            parts[1].parse().ok()?,
            parts[2].parse().ok()?,
        )
    } else if parts[2].len() == 4 {
        NaiveDate::from_ymd_opt(
            parts[2].parse().ok()?,
            parts[1].parse().ok()?,
            parts[0].parse().ok()?,
        )
    } else {
        None
    }
}

/// Parses a date and time (`DataHelpers#parse_datetime`), read as UTC wall time as Sure's default
/// time zone is. A date without a time is midnight; a time that does not parse is midnight too.
pub fn parse_datetime(value: Option<&str>) -> Option<NaiveDateTime> {
    let normalized = present(value)?.replace(';', " ");
    let mut parts = normalized.trim().split([' ', 'T']);
    let date = parse_date_part(parts.next()?)?;
    let time = parts
        .find(|part| !part.is_empty())
        .and_then(parse_time_part)
        .unwrap_or(NaiveTime::MIN);
    Some(date.and_time(time))
}

fn parse_time_part(text: &str) -> Option<NaiveTime> {
    let text = text.trim_end_matches(['Z', 'z']);
    let digits: String = text.chars().filter(|c| *c != ':').collect();
    if digits.len() == 6 && digits.bytes().all(|b| b.is_ascii_digit()) {
        return NaiveTime::from_hms_opt(
            digits[0..2].parse().ok()?,
            digits[2..4].parse().ok()?,
            digits[4..6].parse().ok()?,
        );
    }
    if digits.len() == 4 && digits.bytes().all(|b| b.is_ascii_digit()) {
        return NaiveTime::from_hms_opt(digits[0..2].parse().ok()?, digits[2..4].parse().ok()?, 0);
    }
    None
}

/// The row's trade date, or `today` when it is missing or invalid (logged, as Sure does).
pub fn trade_date_for(row: &Row, today: NaiveDate) -> NaiveDate {
    match parse_date(field(row, "trade_date")) {
        Some(date) => date,
        None => {
            tracing::warn!(
                trade_id = ?field(row, "trade_id"),
                "IbkrAccount::DataHelpers - Missing or invalid trade_date, falling back to today"
            );
            today
        }
    }
}

/// The row's currency upper-cased, or `fallback` when the row has none.
pub fn extract_currency(row: &Row, fallback: Option<&str>) -> Option<String> {
    match present(field(row, "currency")) {
        Some(value) => Some(value.to_uppercase()),
        None => fallback.map(str::to_string),
    }
}

/// The row's asset category, stripped and upper-cased.
pub fn asset_category(row: &Row) -> String {
    field(row, "asset_category")
        .unwrap_or("")
        .trim()
        .to_uppercase()
}

/// Whether the row is a bond.
pub fn is_bond(row: &Row) -> bool {
    asset_category(row) == "BOND"
}

/// What one unit of the row's quantity counts as in Sure: a bond's face value counts per 100 face,
/// anything else as IBKR reports it.
pub fn quantity_multiplier(row: &Row) -> Decimal {
    if is_bond(row) {
        BOND_MULTIPLIER
    } else {
        Decimal::ONE
    }
}

/// The factor a bond row's quoted price is multiplied by so that quantity x price x 0.01 is the
/// value the row reports (position value for a position, proceeds or trade money for a trade):
/// 1 for a price quoted per 100 face, 100 for one quoted per unit, the index ratio or pool factor
/// for a principal-adjusted bond. Accrued interest is a separate cash row, so the trade and
/// position values are taken as clean. 1 for a row with no usable value, and for anything but a
/// bond.
pub fn price_scale(row: &Row) -> Decimal {
    if !is_bond(row) {
        return Decimal::ONE;
    }

    let quantity = parse_decimal(field(row, "position").or_else(|| field(row, "quantity")));
    let price = parse_decimal(field(row, "mark_price").or_else(|| field(row, "trade_price")));
    let value = ["position_value", "proceeds", "trade_money"]
        .iter()
        .find_map(|key| parse_decimal(field(row, key)).filter(|v| !v.is_zero()));

    let (Some(quantity), Some(price), Some(value)) = (quantity, price, value) else {
        return Decimal::ONE;
    };
    if quantity.is_zero() || price.is_zero() {
        return Decimal::ONE;
    }

    let denominator = quantity
        .abs()
        .checked_mul(BOND_MULTIPLIER)
        .and_then(|q| q.checked_mul(price.abs()));
    match denominator.and_then(|d| value.abs().checked_div(d)) {
        Some(scale) if scale.is_sign_positive() && !scale.is_zero() => scale,
        _ => Decimal::ONE,
    }
}

/// The ticker a bond is tracked under, or `None` when the row lacks the symbol or conid that names
/// it.
pub fn bond_ticker(row: &Row) -> Option<String> {
    let symbol = field(row, "symbol").unwrap_or("").trim().to_uppercase();
    let conid = field(row, "conid").unwrap_or("").trim();
    if symbol.is_empty() || conid.is_empty() {
        return None;
    }
    Some(format!("{BOND_TICKER_PREFIX}{symbol}:{conid}"))
}

/// The rows that are bonds with a ticker.
pub fn bond_rows(rows: &[Row]) -> Vec<&Row> {
    rows.iter()
        .filter(|row| is_bond(row) && bond_ticker(row).is_some())
        .collect()
}

/// For each bond whose price was moved off the quoted one, the factors it was moved by. Callers
/// pass the rows to check: the open positions counted as long, or the trades.
pub fn bond_unit_disagreements(rows: &[Row]) -> Vec<BondUnitDisagreement> {
    let mut by_ticker: Vec<(String, Vec<Decimal>)> = Vec::new();
    for row in bond_rows(rows) {
        let Some(ticker) = bond_ticker(row) else {
            continue;
        };
        let scale = price_scale(row);
        match by_ticker.iter_mut().find(|(t, _)| *t == ticker) {
            Some((_, scales)) => scales.push(scale),
            None => by_ticker.push((ticker, vec![scale])),
        }
    }

    by_ticker
        .into_iter()
        .filter_map(|(ticker, scales)| {
            let mut moved: Vec<Decimal> = Vec::new();
            let mut differing_rows = 0;
            for scale in scales {
                if (scale - Decimal::ONE).abs() <= BOND_PRICE_TOLERANCE {
                    continue;
                }
                differing_rows += 1;
                if !moved.contains(&scale) {
                    moved.push(scale);
                }
            }
            (differing_rows > 0).then(|| BondUnitDisagreement {
                ticker,
                unit_factor: big_decimal_string(BOND_MULTIPLIER),
                differing_rows,
                row_price_factors: moved
                    .into_iter()
                    .map(|f| big_decimal_string(kernel::money::round(f, 6)))
                    .collect(),
            })
        })
        .collect()
}

/// `IbkrAccount::DataHelpers#resolve_security`: the security for a row, found by ticker or created.
/// A bond is resolved by its `BOND:` ticker. Returns `None` when the row names no security.
///
/// # Errors
///
/// Returns the database error when the lookup or the insert fails.
pub async fn resolve_security(
    conn: &mut PgConnection,
    row: &Row,
    now: NaiveDateTime,
) -> sqlx::Result<Option<Security>> {
    if is_bond(row) {
        return resolve_bond_security(conn, row, now).await;
    }

    let ticker = field(row, "symbol").unwrap_or("").trim().to_uppercase();
    if ticker.is_empty() {
        return Ok(None);
    }
    if let Some(security) = find_by_ticker(conn, &ticker).await? {
        return Ok(Some(security));
    }
    match insert_security(conn, &ticker, &ticker, None, now).await {
        Ok(security) => Ok(Some(security)),
        Err(error) if is_unique_violation(&error) => find_by_ticker(conn, &ticker).await,
        Err(error) => Err(error),
    }
}

/// `resolve_bond_security`: the bond's security, created offline on first sight. Securities are
/// global, so an existing row is reused as it stands.
///
/// # Errors
///
/// Returns the database error when the lookup or the insert fails.
pub async fn resolve_bond_security(
    conn: &mut PgConnection,
    row: &Row,
    now: NaiveDateTime,
) -> sqlx::Result<Option<Security>> {
    let Some(ticker) = bond_ticker(row) else {
        return Ok(None);
    };
    if let Some(security) = find_by_ticker(conn, &ticker).await? {
        return Ok(Some(security));
    }

    let symbol = field(row, "symbol").unwrap_or("").trim().to_uppercase();
    let name = present(field(row, "description").map(str::trim))
        .unwrap_or(&symbol)
        .to_string();
    match insert_security(conn, &ticker, &name, Some(BOND_OFFLINE_REASON), now).await {
        Ok(security) => Ok(Some(security)),
        Err(error) if is_unique_violation(&error) => find_by_ticker(conn, &ticker).await,
        Err(error) => Err(error),
    }
}

async fn find_by_ticker(conn: &mut PgConnection, ticker: &str) -> sqlx::Result<Option<Security>> {
    sqlx::query_as("SELECT * FROM securities WHERE ticker = $1 LIMIT 1")
        .bind(ticker)
        .fetch_optional(&mut *conn)
        .await
}

/// Inserts a security inside a savepoint, so a unique-index collision leaves the caller's
/// transaction usable for the lookup that follows.
async fn insert_security(
    conn: &mut PgConnection,
    ticker: &str,
    name: &str,
    offline_reason: Option<&str>,
    now: NaiveDateTime,
) -> sqlx::Result<Security> {
    let offline = offline_reason.is_some();
    let mut savepoint = conn.begin().await?;
    let result = sqlx::query_as(
        "INSERT INTO securities (ticker, name, kind, offline, offline_reason, created_at, updated_at) \
         VALUES ($1, $2, 'standard', $3, $4, $5, $5) RETURNING *",
    )
    .bind(ticker)
    .bind(name)
    .bind(offline)
    .bind(offline_reason)
    .bind(now)
    .fetch_one(&mut *savepoint)
    .await;
    match result {
        Ok(security) => {
            savepoint.commit().await?;
            Ok(security)
        }
        Err(error) => {
            savepoint.rollback().await?;
            Err(error)
        }
    }
}

fn is_unique_violation(error: &sqlx::Error) -> bool {
    matches!(error, sqlx::Error::Database(db) if db.code().as_deref() == Some("23505"))
}
