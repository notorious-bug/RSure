//! Port of `app/models/trade/create_form.rb`: the entry the trades form creates. A buy or sell (and the
//! sweeps and reinvestments), a dividend, an interest or fee payment, or a deposit or withdrawal.
//! A deposit or withdrawal that names a transfer account books a transfer, an unlinked one a
//! transaction.
//!
//! A security is resolved as `Trade::CreateForm#security` does: `Security::Resolver` on the
//! exchange and price provider the combobox names, which may search the providers.

use chrono::NaiveDate;
use feat_transfers::creator::{Creator, CreatorError};
use kernel::db::Db;
use kernel::i18n::t;
use kernel::models::Security as SecurityRow;
use market_data::provider::Providers;
use market_data::resolver::Resolver;
use rust_decimal::Decimal;
use uuid::Uuid;

use crate::security;
use crate::trade::build_name;
use crate::trade::entry_writes::{self, NewTradeEntry, NewTransactionEntry, WriteError};

/// What the form submitted. `ticker` is the combobox's `SYMBOL|MIC|provider` value and
/// `manual_ticker` the typed fallback.
#[derive(Debug, Clone)]
pub struct CreateInput {
    pub account_id: Uuid,
    pub kind: String,
    pub date: NaiveDate,
    pub amount: Option<Decimal>,
    pub currency: String,
    pub qty: Option<Decimal>,
    pub price: Option<Decimal>,
    pub fee: Option<Decimal>,
    pub ticker: Option<String>,
    pub manual_ticker: Option<String>,
    pub transfer_account_id: Option<Uuid>,
}

/// `Trade::CreateForm::SECURITY_TRADE_LABELS`.
pub fn security_trade_label(kind: &str) -> Option<&'static str> {
    match kind {
        "buy" => Some("Buy"),
        "sell" => Some("Sell"),
        "sweep_in" => Some("Sweep In"),
        "sweep_out" => Some("Sweep Out"),
        "reinvestment" => Some("Reinvestment"),
        _ => None,
    }
}

/// The outcome of a create. `Invalid` carries the model's base errors, shown on the form.
#[derive(Debug)]
pub enum Outcome {
    Created(Uuid),
    Invalid(Vec<String>),
}

/// Creates the entry the form describes, as `Trade::CreateForm#create` does.
pub async fn create(
    state: &kernel::AppState,
    family_id: Uuid,
    input: CreateInput,
) -> Result<Outcome, WriteError> {
    let account = sqlx::query_as::<_, (String, String)>(
        "SELECT name, currency FROM accounts WHERE id = $1 AND family_id = $2",
    )
    .bind(input.account_id)
    .bind(family_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or(WriteError::NotFound)?;
    let (account_name, account_currency) = account;

    match input.kind.as_str() {
        "buy" | "sell" | "sweep_in" | "sweep_out" | "reinvestment" => {
            create_trade(state, family_id, &input).await
        }
        "dividend" => create_dividend(state, family_id, &input).await,
        "interest" => {
            let sec = income_security(state, &input, &account_currency).await?;
            let label = "Interest";
            let name = income_name(label, &sec);
            create_income(state, family_id, &input, sec, label, name, -1).await
        }
        "fee" => {
            let sec = income_security(state, &input, &account_currency).await?;
            let label = "Fee";
            let name = income_name(label, &sec);
            create_income(state, family_id, &input, sec, label, name, 1).await
        }
        "deposit" | "withdrawal" => {
            let amount = input.amount.unwrap_or_default();
            if let Some(other) = input.transfer_account_id {
                return create_transfer(state, family_id, &input, other, amount).await;
            }
            let signed = if input.kind == "deposit" {
                -amount
            } else {
                amount
            };
            let name = if signed < Decimal::ZERO {
                format!("Deposit to {account_name}")
            } else {
                format!("Withdrawal from {account_name}")
            };
            let entry_id = entry_writes::create_transaction(
                state,
                family_id,
                NewTransactionEntry {
                    account_id: input.account_id,
                    name,
                    date: input.date,
                    amount: signed,
                    currency: input.currency.clone(),
                },
            )
            .await?;
            Ok(Outcome::Created(entry_id))
        }
        _ => Ok(Outcome::Invalid(Vec::new())),
    }
}

/// `Trade::CreateForm#create_transfer` with a transfer account: a withdrawal moves the money out of
/// the trade's account, a deposit into it. The transfer is booked by feat-transfers' creator.
async fn create_transfer(
    state: &kernel::AppState,
    family_id: Uuid,
    input: &CreateInput,
    other: Uuid,
    amount: Decimal,
) -> Result<Outcome, WriteError> {
    let (source, destination) = if input.kind == "withdrawal" {
        (input.account_id, other)
    } else {
        (other, input.account_id)
    };
    let creator = Creator::new(family_id, source, destination, input.date, amount);
    match creator.create(&state.db).await {
        Ok(view) => Ok(Outcome::Created(view.transfer.id)),
        Err(CreatorError::AccountNotFound) => Err(WriteError::NotFound),
        Err(CreatorError::Db(error)) => Err(WriteError::Db(error)),
        Err(error) => Err(WriteError::Other(error.to_string())),
    }
}

fn ticker_present(input: &CreateInput) -> bool {
    input
        .ticker
        .as_deref()
        .is_some_and(|t| !t.trim().is_empty())
        || input
            .manual_ticker
            .as_deref()
            .is_some_and(|t| !t.trim().is_empty())
}

/// `Trade::CreateForm#security`: the combobox's ticker, or the typed manual ticker.
async fn resolve_security(
    state: &kernel::AppState,
    input: &CreateInput,
) -> Result<Option<SecurityRow>, WriteError> {
    let (ticker, mic, price_provider) =
        match input.ticker.as_deref().filter(|t| !t.trim().is_empty()) {
            Some(combobox) => {
                let parsed = security::parse_combobox_id(combobox);
                (
                    parsed.ticker.unwrap_or_default(),
                    parsed.exchange_operating_mic,
                    parsed.price_provider,
                )
            }
            None => (input.manual_ticker.clone().unwrap_or_default(), None, None),
        };
    let ticker = ticker.trim().to_string();
    if ticker.is_empty() {
        return Ok(None);
    }
    resolve_with_providers(
        &state.db,
        &ticker,
        mic.as_deref(),
        None,
        price_provider.as_deref(),
    )
    .await
    .map(Some)
}

/// `Security::Resolver.new(ticker, exchange_operating_mic:, country_code:, price_provider:).resolve`
/// with the providers the settings give. The trade form passes no country, as Sure's
/// `Trade::CreateForm` does; the transaction conversion passes the family's.
pub async fn resolve_with_providers(
    db: &Db,
    ticker: &str,
    exchange_operating_mic: Option<&str>,
    country: Option<&str>,
    price_provider: Option<&str>,
) -> Result<SecurityRow, WriteError> {
    let providers = Providers::from_settings(db)
        .await
        .map_err(|error| WriteError::Other(error.to_string()))?;
    Resolver::new(ticker, exchange_operating_mic, country, price_provider)
        .map_err(|error| WriteError::Other(error.to_string()))?
        .resolve(db, &providers)
        .await
        .map_err(|error| WriteError::Other(error.to_string()))
}

/// The security an interest or fee is booked on: the ticker when one was given, else the account's
/// synthetic cash security in the entered currency.
async fn income_security(
    state: &kernel::AppState,
    input: &CreateInput,
    account_currency: &str,
) -> Result<SecurityRow, WriteError> {
    if ticker_present(input)
        && let Some(sec) = resolve_security(state, input).await?
    {
        return Ok(sec);
    }
    Ok(security::cash_for(
        &state.db,
        input.account_id,
        account_currency,
        Some(&input.currency),
    )
    .await?)
}

/// `name = sec.cash? ? label : "#{label}: #{sec.ticker}"`.
fn income_name(label: &str, sec: &SecurityRow) -> String {
    if sec.kind == "cash" {
        label.to_string()
    } else {
        format!("{label}: {}", sec.ticker)
    }
}

/// `BigDecimal#to_s("F")` of a quantity's absolute value, as the trade names print it.
fn ruby_decimal_text(value: Decimal) -> String {
    let text = value.abs().normalize().to_string();
    if text.contains('.') {
        text
    } else {
        format!("{text}.0")
    }
}

async fn create_trade(
    state: &kernel::AppState,
    family_id: Uuid,
    input: &CreateInput,
) -> Result<Outcome, WriteError> {
    let Some(sec) = resolve_security(state, input).await? else {
        return Ok(Outcome::Invalid(vec![t(
            "trades.form.trade_requires_security",
        )]));
    };
    let sell_side = matches!(input.kind.as_str(), "sell" | "sweep_out");
    let qty = input.qty.unwrap_or_default();
    let price = input.price.unwrap_or_default();
    let fee = input.fee.unwrap_or_default();
    let signed_qty = if sell_side { -qty.abs() } else { qty.abs() };
    let signed_amount = signed_qty * price + fee;
    let label = security_trade_label(&input.kind).expect("trade kinds have a label");
    let name = trade_name(&input.kind, label, signed_qty.abs(), &sec.ticker);

    let entry_id = entry_writes::create(
        state,
        family_id,
        NewTradeEntry {
            account_id: input.account_id,
            name,
            date: input.date,
            amount: signed_amount,
            currency: input.currency.clone(),
            security_id: sec.id,
            qty: signed_qty,
            price,
            fee,
            label: label.to_string(),
            notes: None,
        },
    )
    .await?;
    Ok(Outcome::Created(entry_id))
}

/// `trade_name`: buys and sells use `Trade.build_name`, other activities name their quantity.
fn trade_name(kind: &str, label: &str, quantity: Decimal, ticker: &str) -> String {
    if matches!(kind, "buy" | "sell") {
        return build_name(kind, quantity, ticker);
    }
    format!("{label} {} shares of {ticker}", ruby_decimal_text(quantity))
}

async fn create_dividend(
    state: &kernel::AppState,
    family_id: Uuid,
    input: &CreateInput,
) -> Result<Outcome, WriteError> {
    if !ticker_present(input) {
        return Ok(Outcome::Invalid(vec![t(
            "trades.form.dividend_requires_security",
        )]));
    }
    let Some(sec) = resolve_security(state, input).await? else {
        return Ok(Outcome::Invalid(vec![t(
            "trades.form.dividend_requires_security",
        )]));
    };
    let label = "Dividend";
    let name = format!("{label}: {}", sec.ticker);
    create_income(state, family_id, input, sec, label, name, -1).await
}

/// `create_income_trade`: a zero-quantity trade that carries a cash amount.
async fn create_income(
    state: &kernel::AppState,
    family_id: Uuid,
    input: &CreateInput,
    sec: SecurityRow,
    label: &str,
    name: String,
    amount_sign: i64,
) -> Result<Outcome, WriteError> {
    let amount = input.amount.unwrap_or_default().abs() * Decimal::from(amount_sign);
    let entry_id = entry_writes::create(
        state,
        family_id,
        NewTradeEntry {
            account_id: input.account_id,
            name,
            date: input.date,
            amount,
            currency: input.currency.clone(),
            security_id: sec.id,
            qty: Decimal::ZERO,
            price: Decimal::ZERO,
            fee: Decimal::ZERO,
            label: label.to_string(),
            notes: None,
        },
    )
    .await?;
    Ok(Outcome::Created(entry_id))
}
