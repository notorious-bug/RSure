//! The statement ledger of a credit card (Sure's `CreditCard` statement methods): what was owed at
//! the last close, what has been charged or paid since, the payments that settled the bill, the
//! summary the Overview tab reads, and the interest estimate. The close and due dates are in
//! `credit_card_cycle`; this module supplies the settled flag and the figures they need.
//!
//! The closed balance and the balance updates come from the `balances` rows the balances engine
//! materializes, the same rows the account header reads. Charges and payments are summed from the
//! entries in the cycle. A part is `None` when it holds an entry we cannot add up in the card's
//! currency, or when the balance rows are not built yet.

use chrono::NaiveDate;
use engine_balances::sql::{excluding_pending, excluding_split_parents};
use kernel::db::Db;
use kernel::money::{Currency, round};
use rust_decimal::Decimal;
use uuid::Uuid;

use crate::credit_card_cycle::{StatementCycle, cycle};

/// The card fields the statement reads, with the account it belongs to.
#[derive(Debug, Clone)]
pub struct Card {
    pub account_id: Uuid,
    pub family_id: Uuid,
    pub currency: String,
    pub close_day: Option<u32>,
    pub due_day: Option<u32>,
    pub apr: Option<Decimal>,
    pub minimum_payment: Option<Decimal>,
}

impl Card {
    /// The card of a credit-card account in `family_id`, or `None` for any other account.
    pub async fn load(
        db: &Db,
        account_id: Uuid,
        family_id: Uuid,
    ) -> Result<Option<Card>, sqlx::Error> {
        let row: Option<CardRow> = sqlx::query_as(
            "SELECT a.currency, c.statement_close_day, c.due_day, c.apr, c.minimum_payment \
                 FROM accounts a JOIN credit_cards c ON c.id = a.accountable_id \
                 WHERE a.id = $1 AND a.family_id = $2 AND a.accountable_type = 'CreditCard'",
        )
        .bind(account_id)
        .bind(family_id)
        .fetch_optional(db)
        .await?;
        Ok(row.map(
            |(currency, close_day, due_day, apr, minimum_payment)| Card {
                account_id,
                family_id,
                currency,
                close_day: close_day.and_then(|day| u32::try_from(day).ok()),
                due_day: due_day.and_then(|day| u32::try_from(day).ok()),
                apr,
                minimum_payment,
            },
        ))
    }

    /// The statement cycle, or `None` without a close day.
    pub fn cycle(&self) -> Option<StatementCycle> {
        cycle(self.close_day, self.due_day)
    }
}

/// Where a statement stands, as Sure's `statement_status`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    NoBalance,
    Paid,
    Partial,
    Overdue,
    Unpaid,
}

/// The payment already scheduled into the card: its series, what it pays and when it falls due.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduledPayment {
    pub series_id: Uuid,
    pub amount: Decimal,
    pub currency: String,
    pub due_date: NaiveDate,
}

/// Sure's `CreditCard::StatementSummary`. Every amount is `None` when it cannot be totalled.
#[derive(Debug, Clone, PartialEq)]
pub struct Summary {
    pub balance: Option<Decimal>,
    pub remaining: Option<Decimal>,
    pub charges: Option<Decimal>,
    pub credits: Option<Decimal>,
    pub payments_applied: Option<Decimal>,
    pub accrued: Option<Decimal>,
    pub adjustments: Option<Decimal>,
    pub due_date: Option<NaiveDate>,
    pub last_due_date: Option<NaiveDate>,
    pub next_close: Option<NaiveDate>,
    pub status: Option<Status>,
    pub scheduled_payment: Option<ScheduledPayment>,
    pub estimated_interest: Option<Decimal>,
    pub monthly_rate: Option<Decimal>,
}

/// A card's row: its currency, its close and due days, its APR and its minimum payment.
type CardRow = (
    String,
    Option<i32>,
    Option<i32>,
    Option<Decimal>,
    Option<Decimal>,
);

/// A recurring series into the card: its id, amount, currency and next expected date, then the
/// due date and snooze of its earliest open occurrence.
type SeriesRow = (
    Uuid,
    Decimal,
    String,
    NaiveDate,
    Option<NaiveDate>,
    Option<NaiveDate>,
);

/// The figures of one statement cycle, before they are read against each other.
struct Ledger {
    closed: Option<Decimal>,
    charges: Option<Decimal>,
    credits: Option<Decimal>,
    adjustments: Option<Decimal>,
}

/// The statement cycle as of `as_of`, or `None` without a close day.
pub async fn summary(
    db: &Db,
    card: &Card,
    as_of: NaiveDate,
) -> Result<Option<Summary>, sqlx::Error> {
    let Some(cycle) = card.cycle() else {
        return Ok(None);
    };
    let last_close = cycle.last_close(as_of);
    let ledger = ledger(db, card, as_of, last_close).await?;

    let applied = payments_applied(&ledger);
    let remaining = remaining(ledger.closed, ledger.credits);
    let last_due_date = cycle.payment_due_date_for(last_close);
    let status = status(ledger.closed, remaining, last_due_date, as_of);

    Ok(Some(Summary {
        balance: ledger.closed,
        remaining,
        charges: ledger.charges,
        credits: ledger.credits,
        payments_applied: applied,
        accrued: accrued(&ledger, applied),
        adjustments: ledger.adjustments,
        due_date: statement_due_date(&cycle, last_due_date, remaining, as_of),
        last_due_date,
        next_close: Some(cycle.next_close(as_of)),
        status,
        scheduled_payment: next_scheduled_payment(db, card, as_of).await?,
        estimated_interest: estimated_interest(card.apr, remaining, &card.currency),
        monthly_rate: card.apr.map(|apr| apr / Decimal::from(12)),
    }))
}

/// What was owed at the last close, or `None` without a cycle or a known closed bill.
pub async fn last_statement_balance(
    db: &Db,
    card: &Card,
    as_of: NaiveDate,
) -> Result<Option<Decimal>, sqlx::Error> {
    let Some(cycle) = card.cycle() else {
        return Ok(None);
    };
    Ok(ledger(db, card, as_of, cycle.last_close(as_of))
        .await?
        .closed)
}

/// Whether the last statement's balance is above the card's minimum payment. False without a
/// minimum or a known balance.
pub async fn minimum_payment_shortfall(
    db: &Db,
    card: &Card,
    as_of: NaiveDate,
) -> Result<bool, sqlx::Error> {
    let balance = last_statement_balance(db, card, as_of).await?;
    Ok(matches!(
        (balance, card.minimum_payment),
        (Some(balance), Some(minimum)) if balance > minimum
    ))
}

/// The next payment date of the card (Sure's `next_payment_due_date`), giving way to the
/// following statement only once the bill is settled.
pub async fn next_payment_due_date(
    db: &Db,
    card: &Card,
    as_of: NaiveDate,
) -> Result<Option<NaiveDate>, sqlx::Error> {
    let Some(cycle) = card.cycle() else {
        return Ok(None);
    };
    let settled = settled(db, card, as_of, &cycle).await?;
    Ok(cycle.next_payment_due_date(as_of, settled))
}

/// Days from `as_of` to the next payment date, negative once the bill is overdue.
pub async fn days_until_due(
    db: &Db,
    card: &Card,
    as_of: NaiveDate,
) -> Result<Option<i64>, sqlx::Error> {
    let Some(cycle) = card.cycle() else {
        return Ok(None);
    };
    let settled = settled(db, card, as_of, &cycle).await?;
    Ok(cycle.days_until_due(as_of, settled))
}

async fn settled(
    db: &Db,
    card: &Card,
    as_of: NaiveDate,
    cycle: &StatementCycle,
) -> Result<bool, sqlx::Error> {
    let ledger = ledger(db, card, as_of, cycle.last_close(as_of)).await?;
    Ok(is_settled(&ledger))
}

/// A bill is settled once it is zero or a credit, or once payments since the close cover it.
/// Unknown when the balance or the payments cannot be totalled.
fn is_settled(ledger: &Ledger) -> bool {
    let Some(balance) = ledger.closed else {
        return false;
    };
    if balance <= Decimal::ZERO {
        return true;
    }
    ledger
        .credits
        .is_some_and(|credits| credits.abs() >= balance)
}

/// The statement's figures, from the entries in the cycle and the balance rows.
async fn ledger(
    db: &Db,
    card: &Card,
    as_of: NaiveDate,
    last_close: NaiveDate,
) -> Result<Ledger, sqlx::Error> {
    let currency = card.currency.as_str();
    let (closed_n, closed_in_currency, window_n, window_in_currency, asof_n, charges, credits): (
        i64,
        i64,
        i64,
        i64,
        i64,
        Decimal,
        Decimal,
    ) = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT COUNT(*) FILTER (WHERE e.date <= $3), \
           COUNT(*) FILTER (WHERE e.date <= $3 AND e.currency = $4), \
           COUNT(*) FILTER (WHERE e.date > $3), \
           COUNT(*) FILTER (WHERE e.date > $3 AND e.currency = $4), \
           COUNT(*), \
           COALESCE(SUM(e.amount) FILTER (WHERE e.date > $3 AND e.entryable_type = 'Transaction' \
             AND e.amount > 0), 0), \
           COALESCE(SUM(e.amount) FILTER (WHERE e.date > $3 AND e.entryable_type = 'Transaction' \
             AND e.amount < 0), 0) \
         FROM entries e \
         WHERE e.account_id = $1 AND e.date <= $2 AND {} AND {}",
        excluding_pending("e"),
        excluding_split_parents("e"),
    )))
    .bind(card.account_id)
    .bind(as_of)
    .bind(last_close)
    .bind(currency)
    .fetch_one(db)
    .await?;

    let closed_known = closed_in_currency == closed_n;
    let window_known = window_in_currency == window_n;

    // Nothing in the closed cycle means nothing was owed, so zero; an entry we cannot total leaves
    // it unknown.
    let closed = if !closed_known {
        None
    } else if closed_n == 0 {
        Some(Decimal::ZERO)
    } else {
        balance_on_or_before(db, card, last_close).await?
    };

    let (charges, credits) = if window_known {
        (Some(charges), Some(credits))
    } else {
        (None, None)
    };

    // Without a known closed bill there is nothing to measure an update against, so none is
    // counted.
    let adjustments = match (window_known, charges, credits) {
        (true, Some(charges), Some(credits)) => match closed {
            None => Some(Decimal::ZERO),
            Some(closed) => {
                let current = if asof_n == 0 {
                    Some(Decimal::ZERO)
                } else {
                    balance_on_or_before(db, card, as_of).await?
                };
                current.map(|current| current - closed - charges - credits)
            }
        },
        _ => None,
    };

    Ok(Ledger {
        closed,
        charges,
        credits,
        adjustments,
    })
}

/// The balance the account had on `date`, or on the nearest earlier date that has one.
async fn balance_on_or_before(
    db: &Db,
    card: &Card,
    date: NaiveDate,
) -> Result<Option<Decimal>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT end_balance FROM balances \
         WHERE account_id = $1 AND currency = $2 AND date <= $3 \
         ORDER BY date DESC LIMIT 1",
    )
    .bind(card.account_id)
    .bind(&card.currency)
    .bind(date)
    .fetch_optional(db)
    .await
    .map(Option::flatten)
}

/// Payments since the close that reduced the open cycle. They settle the closed bill first, up to
/// its amount, so only the surplus counts. `None` when the charges or payments cannot be totalled.
fn payments_applied(ledger: &Ledger) -> Option<Decimal> {
    let credits = ledger.credits?;
    ledger.charges?;
    let bill = ledger
        .closed
        .map_or(Decimal::ZERO, |closed| closed.max(Decimal::ZERO));
    Some((credits.abs() - bill).max(Decimal::ZERO))
}

/// The charges and adjustments of the open cycle, less the payments that reduced them.
fn accrued(ledger: &Ledger, applied: Option<Decimal>) -> Option<Decimal> {
    Some(ledger.charges? + ledger.adjustments? - applied?)
}

/// What is still owed on the closed bill after payments since the close. A closed balance that is
/// a credit is kept as it is, so the card shows what the cardholder is owed.
fn remaining(balance: Option<Decimal>, credits: Option<Decimal>) -> Option<Decimal> {
    let balance = balance?;
    let credits = credits?;
    if balance <= Decimal::ZERO {
        return Some(balance);
    }
    Some((balance + credits).max(Decimal::ZERO))
}

/// An unpaid bill keeps its due date even once it has passed; a settled one gives way to the
/// following statement.
fn statement_due_date(
    cycle: &StatementCycle,
    last_due_date: Option<NaiveDate>,
    remaining: Option<Decimal>,
    as_of: NaiveDate,
) -> Option<NaiveDate> {
    let (Some(last_due), Some(remaining)) = (last_due_date, remaining) else {
        return last_due_date;
    };
    if remaining > Decimal::ZERO || last_due >= as_of {
        return Some(last_due);
    }
    cycle.payment_due_date_for(cycle.next_close(as_of))
}

fn status(
    balance: Option<Decimal>,
    remaining: Option<Decimal>,
    due_date: Option<NaiveDate>,
    as_of: NaiveDate,
) -> Option<Status> {
    let (balance, remaining) = (balance?, remaining?);
    if balance <= Decimal::ZERO {
        return Some(Status::NoBalance);
    }
    if remaining.is_zero() {
        return Some(Status::Paid);
    }
    if due_date.is_some_and(|due| due < as_of) {
        return Some(Status::Overdue);
    }
    if remaining < balance {
        return Some(Status::Partial);
    }
    Some(Status::Unpaid)
}

/// The earliest open occurrence of an active series into the card, even when it has passed. The
/// series' own next date is the fallback, and only while it has not passed.
async fn next_scheduled_payment(
    db: &Db,
    card: &Card,
    as_of: NaiveDate,
) -> Result<Option<ScheduledPayment>, sqlx::Error> {
    let rows: Vec<SeriesRow> = sqlx::query_as(
        "SELECT rt.id, rt.amount, rt.currency, rt.next_expected_date, \
           (SELECT ro.due_on FROM recurring_occurrences ro \
              WHERE ro.recurring_transaction_id = rt.id AND ro.status = 'scheduled' \
              ORDER BY ro.due_on LIMIT 1), \
           (SELECT ro.snoozed_until FROM recurring_occurrences ro \
              WHERE ro.recurring_transaction_id = rt.id AND ro.status = 'scheduled' \
              ORDER BY ro.due_on LIMIT 1) \
         FROM recurring_transactions rt \
         WHERE rt.destination_account_id = $1 AND rt.family_id = $2 AND rt.status = 'active'",
    )
    .bind(card.account_id)
    .bind(card.family_id)
    .fetch_all(db)
    .await?;

    Ok(rows
        .into_iter()
        .filter_map(
            |(series_id, amount, currency, next_expected, open_due, snoozed)| {
                let due_date = match open_due {
                    Some(due_on) => snoozed.map_or(due_on, |snoozed| snoozed.max(due_on)),
                    None if next_expected >= as_of => next_expected,
                    None => return None,
                };
                Some(ScheduledPayment {
                    series_id,
                    amount,
                    currency,
                    due_date,
                })
            },
        )
        .min_by_key(|payment| payment.due_date))
}

/// The interest the remaining balance would cost in a month at the card's APR, rounded to the
/// currency's precision. `None` without an APR or a remaining balance.
fn estimated_interest(
    apr: Option<Decimal>,
    remaining: Option<Decimal>,
    currency: &str,
) -> Option<Decimal> {
    let apr = apr?;
    let remaining = remaining?;
    if remaining <= Decimal::ZERO {
        return Some(Decimal::ZERO);
    }
    let precision = Currency::find(currency).map_or(2, |currency| currency.default_precision);
    Some(round(
        remaining * apr / Decimal::from(100) / Decimal::from(12),
        precision,
    ))
}
