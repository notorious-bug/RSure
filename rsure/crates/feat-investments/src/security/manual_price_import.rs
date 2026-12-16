//! `Security::ManualPriceImport` (Sure's app/models/security/manual_price_import.rb): user-supplied
//! daily closes for a security no provider tracks. Rows land in the shared `security_prices`
//! table, so they value every family holding the security.
//!
//! Every row is checked before any is written, and the write runs in one transaction under the
//! security's row lock: a request stores every close or none.

use std::str::FromStr;

use chrono::NaiveDate;
use kernel::db::Db;
use kernel::money::Currency;
use rust_decimal::Decimal;
use uuid::Uuid;

/// `Security::ManualPriceImport::MAX_ROWS`.
pub const MAX_ROWS: usize = 1000;

/// One row as the caller sent it. `Other` is anything that is not an object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportRow {
    Object {
        date: String,
        price: String,
        currency: String,
    },
    Other,
}

/// One refused row (or request-level problem, with no index).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowError {
    pub index: Option<usize>,
    pub message: String,
}

#[derive(Debug, thiserror::Error)]
pub enum ImportError {
    #[error("{}", .0.iter().map(|e| e.message.as_str()).collect::<Vec<_>>().join("; "))]
    Invalid(Vec<RowError>),
    #[error(transparent)]
    Db(#[from] sqlx::Error),
}

impl ImportError {
    pub fn errors(&self) -> &[RowError] {
        match self {
            ImportError::Invalid(errors) => errors,
            ImportError::Db(_) => &[],
        }
    }
}

/// `Security::ManualPriceImport::Result`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportResult {
    pub currency: String,
    pub created: usize,
    pub updated: usize,
    pub start_date: NaiveDate,
    pub end_date: NaiveDate,
}

#[derive(Debug, Clone)]
struct ParsedRow {
    index: usize,
    date: NaiveDate,
    price: Decimal,
    currency: String,
}

fn error(index: Option<usize>, message: impl Into<String>) -> RowError {
    RowError {
        index,
        message: message.into(),
    }
}

/// `import!`: validates every row under the security's lock and writes them in one transaction.
/// `accounts` are the caller's accounts trading the security or holding it. `today` is the date a
/// close may not be after.
pub async fn import(
    db: &Db,
    security_id: Uuid,
    rows: &[ImportRow],
    accounts: &[Uuid],
    today: NaiveDate,
) -> Result<ImportResult, ImportError> {
    if rows.is_empty() {
        return Err(ImportError::Invalid(vec![error(
            None,
            "prices must contain at least one row",
        )]));
    }
    if rows.len() > MAX_ROWS {
        return Err(ImportError::Invalid(vec![error(
            None,
            format!("a request can carry at most {MAX_ROWS} prices"),
        )]));
    }

    let (parsed, mut errors) = parse_rows(rows, today);

    let mut tx = db.begin().await?;
    let security: (String, Option<String>, Option<String>, bool) = sqlx::query_as(
        "SELECT kind, offline_reason, price_provider, offline FROM securities WHERE id = $1 FOR UPDATE",
    )
    .bind(security_id)
    .fetch_one(&mut *tx)
    .await?;
    let (kind, offline_reason, price_provider, offline) = security;

    if kind == "cash" {
        return Err(ImportError::Invalid(vec![error(
            None,
            "prices cannot be imported for a cash position",
        )]));
    }
    // Offline with no reason and no provider means no provider ever matched the ticker. Any other
    // offline security is a listed one that is down for now.
    let untracked = offline
        && offline_reason.as_deref().unwrap_or("").trim().is_empty()
        && price_provider.as_deref().unwrap_or("").trim().is_empty();
    if !untracked {
        return Err(ImportError::Invalid(vec![error(
            None,
            "prices can only be imported for a security no provider tracks",
        )]));
    }

    errors.extend(currency_errors(&mut tx, security_id, &parsed, accounts).await?);
    if !errors.is_empty() {
        errors.sort_by_key(|e| e.index.map_or(-1, |i| i as i64));
        return Err(ImportError::Invalid(errors));
    }

    let currency = parsed[0].currency.clone();
    let mut created = 0;
    for row in &parsed {
        let inserted: bool = sqlx::query_scalar(
            "INSERT INTO security_prices (security_id, date, price, currency, provisional, carried_forward, \
               created_at, updated_at) \
             VALUES ($1, $2, $3, $4, false, false, now(), now()) \
             ON CONFLICT (security_id, date, currency) DO UPDATE SET \
               price = EXCLUDED.price, provisional = false, carried_forward = false, updated_at = now() \
             RETURNING (xmax = 0)",
        )
        .bind(security_id)
        .bind(row.date)
        .bind(row.price)
        .bind(&currency)
        .fetch_one(&mut *tx)
        .await?;
        if inserted {
            created += 1;
        }
    }
    tx.commit().await?;

    let dates = parsed.iter().map(|r| r.date);
    Ok(ImportResult {
        currency,
        created,
        updated: parsed.len() - created,
        start_date: dates.clone().min().expect("at least one row"),
        end_date: dates.max().expect("at least one row"),
    })
}

fn parse_rows(rows: &[ImportRow], today: NaiveDate) -> (Vec<ParsedRow>, Vec<RowError>) {
    let mut errors = Vec::new();
    let mut parsed = Vec::new();
    let mut seen_dates: Vec<NaiveDate> = Vec::new();

    for (index, row) in rows.iter().enumerate() {
        let ImportRow::Object {
            date,
            price,
            currency,
        } = row
        else {
            errors.push(error(
                Some(index),
                "row must be an object with date, price and currency",
            ));
            continue;
        };

        let (parsed_date, date_error) = parse_date(date, today);
        let (parsed_price, price_error) = parse_price(price);
        let currency = currency.trim().to_uppercase();
        let currency_error = if Currency::find(&currency).is_none() {
            Some("currency must be an ISO 4217 code")
        } else {
            None
        };

        let message = date_error
            .or(price_error)
            .or(currency_error)
            .map(str::to_string);
        let message = match (&message, parsed_date) {
            (None, Some(date)) if seen_dates.contains(&date) => {
                Some("date appears more than once in this batch".to_string())
            }
            _ => message,
        };

        if let Some(message) = message {
            errors.push(error(Some(index), message));
            continue;
        }

        let (Some(date), Some(price)) = (parsed_date, parsed_price) else {
            continue;
        };
        seen_dates.push(date);
        parsed.push(ParsedRow {
            index,
            date,
            price,
            currency,
        });
    }

    (parsed, errors)
}

/// Calendar dates only: `Date.iso8601` also takes week, ordinal and basic forms.
fn parse_date(value: &str, today: NaiveDate) -> (Option<NaiveDate>, Option<&'static str>) {
    let shaped = value.len() == 10
        && value.chars().enumerate().all(|(i, c)| {
            if i == 4 || i == 7 {
                c == '-'
            } else {
                c.is_ascii_digit()
            }
        });
    if !shaped {
        return (None, Some("date must be an ISO 8601 date"));
    }
    match NaiveDate::parse_from_str(value, "%Y-%m-%d") {
        Ok(date) if date > today => (None, Some("date must not be in the future")),
        Ok(date) => (Some(date), None),
        Err(_) => (None, Some("date must be an ISO 8601 date")),
    }
}

fn parse_price(value: &str) -> (Option<Decimal>, Option<&'static str>) {
    let Ok(price) = Decimal::from_str(value) else {
        return (None, Some("price must be a number"));
    };
    if price <= Decimal::ZERO {
        return (None, Some("price must be greater than 0"));
    }
    if price.normalize().scale() > 4 {
        return (None, Some("price must have at most 4 decimal places"));
    }
    if price >= Decimal::from(1_000_000_000_000_000i64) {
        return (None, Some("price is too large"));
    }
    (Some(price), None)
}

/// `to_sentence(two_words_connector: " or ", last_word_connector: " or ")`.
fn or_sentence(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [first, second] => format!("{first} or {second}"),
        _ => {
            let (last, rest) = items.split_last().expect("non-empty");
            format!("{} or {last}", rest.join(", "))
        }
    }
}

async fn currency_errors(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    security_id: Uuid,
    parsed: &[ParsedRow],
    accounts: &[Uuid],
) -> sqlx::Result<Vec<RowError>> {
    if parsed.is_empty() {
        return Ok(Vec::new());
    }

    let allowed: Result<(Vec<String>, String), String> = {
        let existing: Vec<String> = sqlx::query_scalar(
            "SELECT DISTINCT currency FROM security_prices WHERE security_id = $1 ORDER BY currency",
        )
        .bind(security_id)
        .fetch_all(&mut **tx)
        .await?;
        if !existing.is_empty() {
            let noun = if existing.len() == 1 {
                "the currency"
            } else {
                "the currencies"
            };
            let message = format!(
                "currency must be {}, {noun} of this security's prices",
                or_sentence(&existing)
            );
            Ok((existing, message))
        } else {
            let from_trades: Vec<String> = sqlx::query_scalar(
                "SELECT DISTINCT t.currency FROM trades t \
                 JOIN entries e ON e.entryable_id = t.id AND e.entryable_type = 'Trade' \
                 WHERE t.security_id = $1 AND e.account_id = ANY($2) AND t.currency IS NOT NULL \
                 ORDER BY t.currency",
            )
            .bind(security_id)
            .bind(accounts)
            .fetch_all(&mut **tx)
            .await?;
            let (currencies, source) = if !from_trades.is_empty() {
                (from_trades, "trades")
            } else {
                let from_holdings: Vec<String> = sqlx::query_scalar(
                    "SELECT DISTINCT currency FROM holdings \
                     WHERE security_id = $1 AND account_id = ANY($2) AND currency IS NOT NULL \
                     ORDER BY currency",
                )
                .bind(security_id)
                .bind(accounts)
                .fetch_all(&mut **tx)
                .await?;
                (from_holdings, "holdings")
            };
            match currencies.len() {
                0 => Err(
                    "no trade or holding of this security records a currency, so none can be chosen for its prices"
                        .to_string(),
                ),
                1 => {
                    let message = format!(
                        "currency must be {}, the currency of your {source} in this security",
                        currencies[0]
                    );
                    Ok((currencies, message))
                }
                _ => Err(format!(
                    "this security's {source} are in more than one currency ({}); none can be chosen for its prices",
                    currencies.join(", ")
                )),
            }
        }
    };

    let (currencies, message) = match allowed {
        Ok(found) => found,
        Err(message) => return Ok(vec![error(None, message)]),
    };

    let batch_currency = &parsed[0].currency;
    Ok(parsed
        .iter()
        .filter_map(|row| {
            if !currencies.contains(&row.currency) {
                Some(error(Some(row.index), message.clone()))
            } else if &row.currency != batch_currency {
                Some(error(
                    Some(row.index),
                    "every row in one request must use the same currency",
                ))
            } else {
                None
            }
        })
        .collect())
}
