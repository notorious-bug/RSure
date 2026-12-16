//! `TransactionsController#create_trade_from_transaction` once the security is resolved: the trade a
//! transaction converts into, and the exclusion of the transaction it replaces. Both happen in one
//! database transaction, under a lock on the source entry, so a second conversion of the same
//! transaction finds it excluded and makes no trade.

use std::fmt::Display;

use chrono::Utc;
use kernel::AppState;
use kernel::hooks::EntryChange;
use kernel::i18n::t_with;
use kernel::models::Security as SecurityRow;
use kernel::money::round;
use kernel::sync;
use rust_decimal::Decimal;
use uuid::Uuid;

use crate::trade::build_name;
use crate::trade::entry_writes::{self, NewTradeEntry, WriteError};

/// What the convert form submitted, once the security is resolved. `qty` is already made positive,
/// as Sure's `params[:qty].to_d.abs` makes it.
#[derive(Debug, Clone, Default)]
pub struct ConvertInput {
    pub qty: Option<Decimal>,
    pub price: Option<Decimal>,
    /// `params[:investment_activity_label].presence`.
    pub activity_label: Option<String>,
    /// `params[:trade_name]`, used as given when present.
    pub trade_name: Option<String>,
}

/// What a conversion did. The refusals are the flash keys Sure shows, under `transactions.convert_to_trade.errors`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConvertOutcome {
    /// The trade is booked on `account_id` and the source transaction is excluded.
    Converted { account_id: Uuid },
    /// The source was excluded before the lock (`already_converted`).
    AlreadyConverted,
    /// Neither quantity nor price was given (`enter_qty_or_price`).
    EnterQtyOrPrice,
    /// A quantity or price that is not positive (`invalid_qty_or_price`).
    InvalidQtyOrPrice,
}

/// Converts the family's transaction entry `entry_id` into a trade in its account.
pub async fn convert(
    state: &AppState,
    family_id: Uuid,
    entry_id: Uuid,
    security: &SecurityRow,
    input: &ConvertInput,
) -> Result<ConvertOutcome, WriteError> {
    let now = Utc::now().naive_utc();
    let mut tx = state.db.begin().await?;

    // Lock the source before reading it: the amount the inference uses is the locked one.
    let source: Option<(Uuid, chrono::NaiveDate, String, Decimal, bool, String)> = sqlx::query_as(
        "SELECT e.account_id, e.date, e.currency, e.amount, e.excluded, e.name FROM entries e \
           JOIN accounts a ON a.id = e.account_id \
         WHERE e.id = $1 AND a.family_id = $2 AND e.entryable_type = 'Transaction' \
         FOR UPDATE OF e",
    )
    .bind(entry_id)
    .bind(family_id)
    .fetch_optional(&mut *tx)
    .await?;
    let (account_id, date, currency, amount, excluded, source_name) =
        source.ok_or(WriteError::NotFound)?;
    if excluded {
        return Ok(ConvertOutcome::AlreadyConverted);
    }

    let (qty, price) = match qty_and_price(amount.abs(), input) {
        Ok(pair) => pair,
        Err(outcome) => return Ok(outcome),
    };

    // A negative amount is money coming in, which infers a sell when no activity is given.
    let is_sell = input.activity_label.as_deref() == Some("Sell")
        || (input.activity_label.is_none() && amount < Decimal::ZERO);
    let label = input
        .activity_label
        .clone()
        .unwrap_or_else(|| if is_sell { "Sell" } else { "Buy" }.to_string());
    let signed_qty = if is_sell { -qty } else { qty };
    let trade_amount = qty * price;
    let signed_amount = if is_sell { -trade_amount } else { trade_amount };
    let name = input
        .trade_name
        .clone()
        .unwrap_or_else(|| build_name(if is_sell { "sell" } else { "buy" }, qty, &security.ticker));
    let original_date = date.format("%B %d, %Y").to_string();
    let notes = t_with(
        "transactions.convert_to_trade.conversion_note",
        &[
            ("original_name", &source_name as &dyn Display),
            ("original_date", &original_date as &dyn Display),
        ],
    );

    let trade_entry = entry_writes::insert(
        &mut tx,
        &NewTradeEntry {
            account_id,
            name,
            date,
            amount: signed_amount,
            currency: currency.clone(),
            security_id: security.id,
            qty: signed_qty,
            price,
            fee: Decimal::ZERO,
            label,
            notes: Some(notes),
        },
        now,
    )
    .await?;

    sqlx::query("UPDATE entries SET excluded = TRUE, updated_at = $2 WHERE id = $1")
        .bind(entry_id)
        .bind(now)
        .execute(&mut *tx)
        .await?;
    sync::request_in(&mut tx, account_id, Some(date), now).await?;
    tx.commit().await?;

    entry_writes::publish(
        state,
        family_id,
        account_id,
        trade_entry,
        EntryChange::Created,
        date,
    )
    .await;
    entry_writes::publish(
        state,
        family_id,
        account_id,
        entry_id,
        EntryChange::Updated,
        date,
    )
    .await;
    Ok(ConvertOutcome::Converted { account_id })
}

/// The quantity and price the trade books. One of them is inferred from the source amount, at six
/// and four decimal places (Sure's `round(6)` and `round(4)`). Both must end up positive.
fn qty_and_price(
    amount: Decimal,
    input: &ConvertInput,
) -> Result<(Decimal, Decimal), ConvertOutcome> {
    let mut qty = input.qty;
    let mut price = input.price;
    if qty.is_none() && price.is_none() {
        return Err(ConvertOutcome::EnterQtyOrPrice);
    }
    if qty.is_none() && price.is_some_and(|price| price > Decimal::ZERO) {
        qty = price.map(|price| round(amount / price, 6));
    } else if price.is_none() && qty.is_some_and(|qty| qty > Decimal::ZERO) {
        price = qty.map(|qty| round(amount / qty, 4));
    }
    match (qty, price) {
        (Some(qty), Some(price)) if qty > Decimal::ZERO && price > Decimal::ZERO => {
            Ok((qty, price))
        }
        _ => Err(ConvertOutcome::InvalidQtyOrPrice),
    }
}
