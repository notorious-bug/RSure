//! The statement ledger of a credit card (Sure's `CreditCard` statement methods): what was owed at
//! the last close, what has been charged or paid since, the payments that settled the bill, the
//! interest the open cycle accrues, and the summary the Overview tab reads. The close and due dates
//! are in `credit_card_cycle`; the interest and the sync checks behind it are in
//! `credit_card_interest`.
//!
//! The closed balance and the balance updates come from the `balances` rows the balances engine
//! materializes, the same rows the account header reads, unless an uploaded statement prints the
//! balance owed at the close. Charges and payments are summed from the entries in the cycle. A part
//! is `None` when it holds an entry we cannot add up in the card's currency, or when the balance
//! rows are not built yet.

use chrono::NaiveDate;
use engine_balances::facts::{AccountFacts, FactsError};
use engine_balances::sql::{excluding_pending, excluding_split_parents};
use kernel::db::Db;
use kernel::money::{Currency, round};
use rust_decimal::Decimal;
use uuid::Uuid;

use crate::credit_card_cycle::{StatementCycle, StoredStatement, cycle};
use crate::credit_card_interest::{Grace, Interest};

/// The interest bases a card may use, and the days in the year each divides the APR by to get the
/// daily periodic rate.
pub const DAY_COUNT_BASES: [(&str, i64); 2] = [("actual_365", 365), ("actual_360", 360)];

/// The basis of a card whose stored convention is not a known one: Sure's default.
const DEFAULT_BASIS: i64 = 365;

/// The card fields the statement reads, with the account it belongs to.
#[derive(Debug, Clone)]
pub struct Card {
    /// The id of the `credit_cards` row.
    pub id: Uuid,
    pub account_id: Uuid,
    pub family_id: Uuid,
    pub currency: String,
    /// The account's current balance: what is owed on the card.
    pub balance: Decimal,
    pub close_day: Option<u32>,
    pub due_day: Option<u32>,
    pub due_days_after_close: Option<u32>,
    pub apr: Option<Decimal>,
    pub after_intro_apr: Option<Decimal>,
    pub intro_apr_expires_on: Option<NaiveDate>,
    pub day_count_convention: String,
    pub credit_limit: Option<Decimal>,
    pub minimum_payment: Option<Decimal>,
    pub minimum_payment_percent: Option<Decimal>,
    pub minimum_payment_floor: Option<Decimal>,
}

/// A card's row: the account's currency and balance, then the card's own columns.
#[derive(sqlx::FromRow)]
struct CardRow {
    id: Uuid,
    currency: String,
    balance: Option<Decimal>,
    statement_close_day: Option<i32>,
    due_day: Option<i32>,
    due_days_after_close: Option<i32>,
    apr: Option<Decimal>,
    after_intro_apr: Option<Decimal>,
    intro_apr_expires_on: Option<NaiveDate>,
    day_count_convention: String,
    credit_limit: Option<Decimal>,
    minimum_payment: Option<Decimal>,
    minimum_payment_percent: Option<Decimal>,
    minimum_payment_floor: Option<Decimal>,
}

impl Card {
    /// The card of a credit-card account in `family_id`, or `None` for any other account.
    pub async fn load(
        db: &Db,
        account_id: Uuid,
        family_id: Uuid,
    ) -> Result<Option<Card>, sqlx::Error> {
        let row: Option<CardRow> = sqlx::query_as(
            "SELECT c.id, a.currency, a.balance, c.statement_close_day, c.due_day, \
                    c.due_days_after_close, c.apr, c.after_intro_apr, c.intro_apr_expires_on, \
                    c.day_count_convention, c.credit_limit, c.minimum_payment, \
                    c.minimum_payment_percent, c.minimum_payment_floor \
               FROM accounts a JOIN credit_cards c ON c.id = a.accountable_id \
              WHERE a.id = $1 AND a.family_id = $2 AND a.accountable_type = 'CreditCard'",
        )
        .bind(account_id)
        .bind(family_id)
        .fetch_optional(db)
        .await?;
        Ok(row.map(|row| Card {
            id: row.id,
            account_id,
            family_id,
            currency: row.currency,
            balance: row.balance.unwrap_or_default(),
            close_day: row
                .statement_close_day
                .and_then(|day| u32::try_from(day).ok()),
            due_day: row.due_day.and_then(|day| u32::try_from(day).ok()),
            due_days_after_close: row
                .due_days_after_close
                .and_then(|days| u32::try_from(days).ok()),
            apr: row.apr,
            after_intro_apr: row.after_intro_apr,
            intro_apr_expires_on: row.intro_apr_expires_on,
            day_count_convention: row.day_count_convention,
            credit_limit: row.credit_limit,
            minimum_payment: row.minimum_payment,
            minimum_payment_percent: row.minimum_payment_percent,
            minimum_payment_floor: row.minimum_payment_floor,
        }))
    }

    /// The statement cycle without any uploaded statement, or `None` without a close day.
    pub fn cycle(&self) -> Option<StatementCycle> {
        cycle(self.close_day, self.due_day)
            .map(|cycle| cycle.with_due_days_after_close(self.due_days_after_close))
    }

    /// The statement cycle with the card's uploaded statements, which date the real closes, or
    /// `None` without a close day.
    pub async fn statement_cycle(&self, db: &Db) -> Result<Option<StatementCycle>, sqlx::Error> {
        let Some(cycle) = self.cycle() else {
            return Ok(None);
        };
        Ok(Some(
            cycle.with_statements(stored_statements(db, self).await?),
        ))
    }

    /// The days in the year the card's interest basis divides the APR by.
    pub fn day_count_basis(&self) -> i64 {
        DAY_COUNT_BASES
            .iter()
            .find(|(name, _)| *name == self.day_count_convention)
            .map_or(DEFAULT_BASIS, |(_, days)| *days)
    }

    /// Whether the intro rate has ended on `on`: from its expiry date itself.
    pub fn intro_apr_expired(&self, on: NaiveDate) -> bool {
        self.intro_apr_expires_on
            .is_some_and(|expires| on >= expires)
    }

    /// The APR in force on a day: the intro rate before its expiry, the step-up rate from the
    /// expiry date itself.
    pub fn effective_apr(&self, on: NaiveDate) -> Option<Decimal> {
        if self.intro_apr_expired(on) {
            self.after_intro_apr
        } else {
            self.apr
        }
    }

    /// The daily periodic rate, in percent: the APR in force on `on` over the basis days.
    pub fn daily_rate(&self, on: NaiveDate) -> Option<Decimal> {
        self.effective_apr(on)
            .map(|rate| rate / Decimal::from(self.day_count_basis()))
    }

    /// The share of the credit limit the balance uses, in percent to one decimal place. A balance
    /// over the limit shows its true share; an overpaid card uses none of it. `None` without a
    /// positive limit.
    pub fn utilization_percent(&self) -> Option<Decimal> {
        let limit = self.credit_limit.filter(|limit| *limit > Decimal::ZERO)?;
        let owed = self.balance.max(Decimal::ZERO);
        Some(round(owed / limit * Decimal::from(100), 1))
    }

    /// A percentage rule that can ask for a payment; a 0% rule with no floor never does.
    pub fn percentage_minimum(&self) -> bool {
        self.minimum_payment_percent.is_some_and(|percent| {
            percent > Decimal::ZERO
                || self
                    .minimum_payment_floor
                    .is_some_and(|floor| floor > Decimal::ZERO)
        })
    }

    /// The minimum due on a statement of `balance`. With a percentage set it is that share of the
    /// balance, truncated to the cent as banks print it, raised to the floor but never above the
    /// balance; a 0% minimum with no floor is no minimum. When the bank reported the stored
    /// minimum for the statement (`bank_reported`), the bank's figure takes the percentage's
    /// place, under the same cap; it stands on its own when the balance is unknown. Without a
    /// percentage it is the stored minimum. Otherwise `None` when the balance is unknown or
    /// nothing is owed.
    pub fn minimum_payment_for(
        &self,
        balance: Option<Decimal>,
        bank_reported: bool,
    ) -> Option<Decimal> {
        let bank_minimum = self.minimum_payment_percent.is_some() && bank_reported;
        let stored = self.minimum_payment.unwrap_or_default();
        let Some(balance) = balance else {
            return (bank_minimum && stored > Decimal::ZERO).then_some(stored);
        };
        if balance <= Decimal::ZERO {
            return None;
        }
        let percent = match self.minimum_payment_percent {
            None => return self.minimum_payment,
            Some(percent) => percent,
        };
        let minimum = if bank_minimum {
            stored
        } else {
            let precision = Currency::find(&self.currency).map_or(2, |c| c.default_precision);
            let share = (balance * percent / Decimal::from(100)).trunc_with_scale(precision);
            share.max(self.minimum_payment_floor.unwrap_or_default())
        };
        (minimum > Decimal::ZERO).then(|| minimum.min(balance))
    }

    /// The currency's precision: decimal places in a rounded amount.
    pub(crate) fn precision(&self) -> u32 {
        Currency::find(&self.currency).map_or(2, |currency| currency.default_precision)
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
    /// The part of an uploaded statement's printed balance the account's records do not hold, or
    /// negative when the records hold more than the printed bill.
    pub statement_gap: Option<Decimal>,
    pub due_date: Option<NaiveDate>,
    pub last_due_date: Option<NaiveDate>,
    pub next_close: Option<NaiveDate>,
    pub status: Option<Status>,
    pub scheduled_payment: Option<ScheduledPayment>,
    /// The interest the open cycle has accrued through the date, as of the close it will make.
    pub estimated_interest: Option<Decimal>,
    /// The open cycle accrues interest however the closed bill is paid: an earlier statement was
    /// carried.
    pub residual_interest: bool,
    pub daily_rate: Option<Decimal>,
    pub minimum: Option<Decimal>,
    /// The minimum is the bank's figure, reported through Plaid.
    pub minimum_from_bank: bool,
    pub next_due_date: Option<NaiveDate>,
    /// What the building statement will come to if nothing more is paid or charged.
    pub forecast: Option<Decimal>,
    /// An earlier statement than the last still sets the deadline.
    pub earlier_bill: bool,
    pub earlier_bill_remaining: Option<Decimal>,
    /// The interest is unknown first of all because a sync that rebuilds the balances is pending.
    pub interest_awaiting_sync: bool,
}

impl Summary {
    /// A payment since the close has cleared part, not all, of the statement.
    pub fn partly_paid(&self) -> bool {
        match (self.balance, self.remaining) {
            (Some(balance), Some(remaining)) => remaining > Decimal::ZERO && remaining < balance,
            _ => false,
        }
    }

    /// An earlier statement sets the deadline, but what is left of it is unknown.
    pub fn earlier_bill_unknown(&self) -> bool {
        self.earlier_bill && self.earlier_bill_remaining.is_none()
    }

    /// A due date up to the last statement's own is a closed bill's: that one, or an earlier one
    /// still unpaid when the due offset is longer than a cycle. A later one is the next
    /// statement's.
    pub fn due_for_closed_bill(&self) -> bool {
        matches!((self.due_date, self.last_due_date), (Some(due), Some(last)) if due <= last)
    }
}

/// The figures of one statement cycle, before they are read against each other.
pub(crate) struct Ledger {
    pub(crate) closed: Option<Decimal>,
    pub(crate) charges: Option<Decimal>,
    pub(crate) credits: Option<Decimal>,
    pub(crate) adjustments: Option<Decimal>,
    pub(crate) statement_gap: Option<Decimal>,
}

/// An earlier statement than the last that is still unpaid: its due date, what it came to and what
/// is left of it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct EarlierBill {
    pub(crate) due: NaiveDate,
    pub(crate) balance: Option<Decimal>,
    pub(crate) remaining: Option<Decimal>,
}

/// The payments (credits) in a stretch of days: their total in the card's currency, and whether
/// every entry in the stretch is in that currency.
pub(crate) struct Credits {
    pub(crate) total: Decimal,
    pub(crate) all_in_currency: bool,
}

/// A card read through one date: its cycle with the uploaded statements, and what the account says
/// about its provider link.
pub(crate) struct Reader<'a> {
    pub(crate) db: &'a Db,
    pub(crate) card: &'a Card,
    pub(crate) cal: StatementCycle,
    /// Has a provider behind it: its balances are calculated back from the provider's.
    pub(crate) linked: bool,
    /// The date of the account's current balance anchor, or the day read when there is none.
    pub(crate) current_anchor_date: NaiveDate,
}

fn facts_error(error: FactsError) -> sqlx::Error {
    match error {
        FactsError::Database(error) => error,
        other => sqlx::Error::Protocol(other.to_string()),
    }
}

impl<'a> Reader<'a> {
    /// The reader of `card` as of `as_of`, or `None` without a statement cycle.
    pub(crate) async fn open(
        db: &'a Db,
        card: &'a Card,
        as_of: NaiveDate,
    ) -> Result<Option<Reader<'a>>, sqlx::Error> {
        let Some(cal) = card.statement_cycle(db).await? else {
            return Ok(None);
        };
        let facts = AccountFacts::load(db, card.account_id, as_of)
            .await
            .map_err(facts_error)?;
        Ok(Some(Reader {
            db,
            card,
            cal,
            linked: facts.linked,
            current_anchor_date: facts.current_anchor_date(as_of),
        }))
    }

    /// How many entries of the cycle's account are dated up to `through`, and how many of them are
    /// in the card's currency.
    pub(crate) async fn counts_upto(&self, through: NaiveDate) -> Result<(i64, i64), sqlx::Error> {
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT COUNT(*), COUNT(*) FILTER (WHERE e.currency = $3) FROM entries e \
              WHERE e.account_id = $1 AND e.date <= $2 AND {} AND {}",
            excluding_pending("e"),
            excluding_split_parents("e"),
        )))
        .bind(self.card.account_id)
        .bind(through)
        .bind(&self.card.currency)
        .fetch_one(self.db)
        .await
    }

    /// Every entry up to `close` is in the account's currency. The records carry every earlier
    /// entry forward, so one they cannot convert leaves every later close's balance short, not
    /// just its own cycle's.
    pub(crate) async fn closed_in_currency(&self, close: NaiveDate) -> Result<bool, sqlx::Error> {
        let (total, in_currency) = self.counts_upto(close).await?;
        Ok(total == in_currency)
    }

    /// The balance the account had on `date`, or on the nearest earlier date that has one. On a
    /// manual account nothing dated up to it means nothing was owed, so zero: its balances are
    /// built forward from zero. A linked account's are calculated back from the provider's
    /// balance, so before its first entry only a balance record says what was owed. `None` when
    /// no balance record covers the date yet.
    pub(crate) async fn balance_record_on_or_before(
        &self,
        date: NaiveDate,
    ) -> Result<Option<Decimal>, sqlx::Error> {
        if !self.linked && self.counts_upto(date).await?.0 == 0 {
            return Ok(Some(Decimal::ZERO));
        }
        sqlx::query_scalar(
            "SELECT end_balance FROM balances \
              WHERE account_id = $1 AND currency = $2 AND date <= $3 \
              ORDER BY date DESC LIMIT 1",
        )
        .bind(self.card.account_id)
        .bind(&self.card.currency)
        .bind(date)
        .fetch_optional(self.db)
        .await
        .map(Option::flatten)
    }

    /// What was owed at a close: the uploaded statement's printed balance when it has one, else
    /// the account's balance records. The records leave out an entry they cannot convert, so they
    /// give no balance when an entry up to the close is in another currency. `None` then, and
    /// when no balance record covers the close yet.
    pub(crate) async fn closed_balance(
        &self,
        close: NaiveDate,
    ) -> Result<Option<Decimal>, sqlx::Error> {
        if let Some(printed) = self.cal.printed_closing_balance(close) {
            return Ok(Some(printed));
        }
        if self.closed_in_currency(close).await? {
            self.balance_record_on_or_before(close).await
        } else {
            Ok(None)
        }
    }

    /// The payments (credits on transactions) dated after `close` through `through`.
    pub(crate) async fn credits_between(
        &self,
        close: NaiveDate,
        through: NaiveDate,
    ) -> Result<Credits, sqlx::Error> {
        let (total, count, in_currency): (Decimal, i64, i64) =
            sqlx::query_as(sqlx::AssertSqlSafe(format!(
                "SELECT COALESCE(SUM(e.amount) FILTER (WHERE e.currency = $4), 0), COUNT(*), \
                        COUNT(*) FILTER (WHERE e.currency = $4) \
                   FROM entries e \
                  WHERE e.account_id = $1 AND e.entryable_type = 'Transaction' AND e.amount < 0 \
                    AND e.date > $2 AND e.date <= $3 AND {} AND {}",
                excluding_pending("e"),
                excluding_split_parents("e"),
            )))
            .bind(self.card.account_id)
            .bind(close)
            .bind(through)
            .bind(&self.card.currency)
            .fetch_one(self.db)
            .await?;
        Ok(Credits {
            total: total.abs(),
            all_in_currency: count == in_currency,
        })
    }

    /// The statement's figures, from the entries in the cycle and the balance rows. An uploaded
    /// statement's printed balance replaces the records' figure for what was owed at the close.
    /// The open cycle is still measured from the records, and the difference between the two is
    /// the statement gap.
    pub(crate) async fn ledger(
        &self,
        as_of: NaiveDate,
        last_close: NaiveDate,
    ) -> Result<Ledger, sqlx::Error> {
        let (window_n, window_in_currency, charges, credits): (i64, i64, Decimal, Decimal) =
            sqlx::query_as(sqlx::AssertSqlSafe(format!(
                "SELECT COUNT(*), COUNT(*) FILTER (WHERE e.currency = $4), \
                   COALESCE(SUM(e.amount) FILTER (WHERE e.entryable_type = 'Transaction' \
                     AND e.amount > 0), 0), \
                   COALESCE(SUM(e.amount) FILTER (WHERE e.entryable_type = 'Transaction' \
                     AND e.amount < 0), 0) \
                 FROM entries e \
                 WHERE e.account_id = $1 AND e.date > $3 AND e.date <= $2 AND {} AND {}",
                excluding_pending("e"),
                excluding_split_parents("e"),
            )))
            .bind(self.card.account_id)
            .bind(as_of)
            .bind(last_close)
            .bind(&self.card.currency)
            .fetch_one(self.db)
            .await?;
        let window_known = window_in_currency == window_n;

        let recorded_close = if self.closed_in_currency(last_close).await? {
            self.balance_record_on_or_before(last_close).await?
        } else {
            None
        };
        let closed = self
            .cal
            .printed_closing_balance(last_close)
            .or(recorded_close);

        let (charges, credits) = if window_known {
            (Some(charges), Some(credits))
        } else {
            (None, None)
        };

        // Without a known closed bill there is nothing to measure an update against, so the
        // fallback keeps the net of the open cycle and leaves updates out.
        let adjustments = match (charges, credits) {
            (Some(charges), Some(credits)) => match closed {
                None => Some(Decimal::ZERO),
                Some(_) => {
                    let current = self.balance_record_on_or_before(as_of).await?;
                    current
                        .zip(recorded_close)
                        .map(|(current, recorded)| current - recorded - charges - credits)
                }
            },
            _ => None,
        };

        Ok(Ledger {
            closed,
            charges,
            credits,
            adjustments,
            statement_gap: closed
                .zip(recorded_close)
                .map(|(closed, recorded)| closed - recorded),
        })
    }

    /// Whether the last statement is settled: zero or a credit, or covered by payments since the
    /// close. Unknown when the balance or the payments cannot be totalled.
    async fn settled(&self, as_of: NaiveDate) -> Result<bool, sqlx::Error> {
        let last_close = self.cal.last_close(as_of);
        Ok(is_settled(&self.ledger(as_of, last_close).await?))
    }

    /// Sure's `statement_due_date`: an unpaid bill keeps its due date even once it has passed; a
    /// settled one gives way to the following statement. When what was owed at the close is
    /// unknown, the date stays only until it passes: nothing says there was a bill to leave
    /// unpaid.
    fn statement_due_date(
        &self,
        last_due_date: Option<NaiveDate>,
        balance: Option<Decimal>,
        remaining: Option<Decimal>,
        as_of: NaiveDate,
    ) -> Option<NaiveDate> {
        let last_due = last_due_date?;
        if last_due >= as_of {
            return Some(last_due);
        }
        balance?;
        match remaining {
            None => Some(last_due),
            Some(remaining) if remaining > Decimal::ZERO => Some(last_due),
            Some(_) => self.cal.payment_due_date_for(self.cal.next_close(as_of)),
        }
    }

    /// A due offset as long as the cycle or longer leaves statements before the last one due on or
    /// after the last close. While payments since its close have not covered the oldest of them,
    /// its deadline, passed or not, is the one the cardholder has to meet first. Returns that
    /// deadline, that statement's balance and what is still owed on it. What is owed is `None`
    /// when the payments that can be added up do not cover it and some cannot be. The balance and
    /// what is owed are both `None` when an entry up to the close cannot be added up: a bill was
    /// run up, but its amount is unknown. Like the last statement's, its deadline then stands
    /// only until it passes.
    pub(crate) async fn earlier_unpaid_bill(
        &self,
        last_close: NaiveDate,
        as_of: NaiveDate,
    ) -> Result<Option<EarlierBill>, sqlx::Error> {
        for (earlier_close, due) in self.open_earlier_closes(last_close, as_of).await? {
            let Some(balance) = self.closed_balance(earlier_close).await? else {
                if due >= as_of && !self.closed_in_currency(earlier_close).await? {
                    return Ok(Some(EarlierBill {
                        due,
                        balance: None,
                        remaining: None,
                    }));
                }
                continue;
            };
            if balance <= Decimal::ZERO {
                continue;
            }
            let credits = self.credits_between(earlier_close, as_of).await?;
            if credits.total >= balance {
                continue;
            }
            return Ok(Some(EarlierBill {
                due,
                balance: Some(balance),
                remaining: credits.all_in_currency.then(|| balance - credits.total),
            }));
        }
        Ok(None)
    }

    /// The closes before `last_close` whose due date falls on or after it, oldest first, with
    /// those due dates. A 60-day offset can leave two open. The statement just before the oldest
    /// of them, when it too fell due after the close following it, stays open while payments
    /// since its close have not covered it, so an unpaid bill keeps its passed deadline through
    /// the next close. Only that one: a balance that keeps rolling over is held against its latest
    /// passed deadline, not ever older ones. A due date before the following close never stays
    /// open. A fixed due day falls before the cycle's next fixed close, so only a due offset
    /// leaves a statement open, even when an uploaded statement closes early.
    pub(crate) async fn open_earlier_closes(
        &self,
        last_close: NaiveDate,
        as_of: NaiveDate,
    ) -> Result<Vec<(NaiveDate, NaiveDate)>, sqlx::Error> {
        if self.card.due_days_after_close.is_none() {
            return Ok(Vec::new());
        }
        let mut open = std::collections::VecDeque::new();
        let mut following = last_close;
        loop {
            let close = self.cal.previous_close(following);
            let Some(due) = self.cal.payment_due_date_for(close) else {
                break;
            };
            if due < following {
                break;
            }
            if due < last_close {
                if self.statement_unpaid(close, as_of).await? != Some(false) {
                    open.push_front((close, due));
                }
                break;
            }
            open.push_front((close, due));
            following = close;
        }
        Ok(open.into())
    }

    /// Payments since `close` up to `as_of` have not covered what was owed at it. `Some(false)`
    /// when that balance is unknown or nothing; `None` when the payments that can be added up do
    /// not cover it and some cannot be.
    async fn statement_unpaid(
        &self,
        close: NaiveDate,
        as_of: NaiveDate,
    ) -> Result<Option<bool>, sqlx::Error> {
        let Some(balance) = self.closed_balance(close).await? else {
            return Ok(Some(false));
        };
        if balance <= Decimal::ZERO {
            return Ok(Some(false));
        }
        let credits = self.credits_between(close, as_of).await?;
        if credits.total >= balance {
            return Ok(Some(false));
        }
        Ok(credits.all_in_currency.then_some(true))
    }

    /// The next payment date of the card, giving way to the following statement only once the
    /// bill is settled. An earlier statement still unpaid sets the date first.
    async fn next_payment_due_date(
        &self,
        as_of: NaiveDate,
    ) -> Result<Option<NaiveDate>, sqlx::Error> {
        let last_close = self.cal.last_close(as_of);
        let Some(due) = self.cal.payment_due_date_for(last_close) else {
            return Ok(None);
        };
        if let Some(earlier) = self.earlier_unpaid_bill(last_close, as_of).await? {
            return Ok(Some(earlier.due));
        }
        if due < as_of && self.settled(as_of).await? {
            return Ok(self.cal.payment_due_date_for(self.cal.next_close(as_of)));
        }
        Ok(Some(due))
    }
}

/// The uploaded statements of the card's account that date a close: stored ones, in the card's
/// currency or with none.
async fn stored_statements(db: &Db, card: &Card) -> Result<Vec<StoredStatement>, sqlx::Error> {
    let rows: Vec<(NaiveDate, Option<Decimal>, chrono::NaiveDateTime)> = sqlx::query_as(
        "SELECT period_end_on, closing_balance, created_at FROM account_statements \
          WHERE account_id = $1 AND upload_status = 'stored' \
            AND (currency = $2 OR currency IS NULL OR currency = '') \
            AND period_end_on IS NOT NULL",
    )
    .bind(card.account_id)
    .bind(&card.currency)
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(
            |(period_end_on, closing_balance, created_at)| StoredStatement {
                period_end_on,
                closing_balance,
                created_at,
            },
        )
        .collect())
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

/// The statement cycle as of `as_of`, or `None` without a close day.
pub async fn summary(
    db: &Db,
    card: &Card,
    as_of: NaiveDate,
) -> Result<Option<Summary>, sqlx::Error> {
    let Some(reader) = Reader::open(db, card, as_of).await? else {
        return Ok(None);
    };
    let cal = &reader.cal;
    let last_close = cal.last_close(as_of);
    let ledger = reader.ledger(as_of, last_close).await?;

    let balance = ledger.closed;
    let applied = payments_applied(&ledger);
    let remaining = remaining(balance, ledger.credits);
    let last_due_date = cal.payment_due_date_for(last_close);
    let accrued = accrued(&ledger, applied);
    let next_close = cal.next_close(as_of);
    let interest = reader.cycle_interest(last_close, as_of, next_close).await?;
    let residual = interest
        .as_ref()
        .is_some_and(|interest| interest.grace == Some(Grace::Residual));
    let earlier_bill = reader.earlier_unpaid_bill(last_close, as_of).await?;
    // The bill whose deadline the cardholder has to meet first decides the status.
    let (status_balance, status_remaining, status_due) = match earlier_bill {
        Some(earlier) => (earlier.balance, earlier.remaining, Some(earlier.due)),
        None => (balance, remaining, last_due_date),
    };
    let bank_reported = reader.provider_reported_minimum(as_of).await?;
    let gap = reader.open_cycle_gap(&ledger, last_close, as_of).await?;
    let forecast = reader
        .next_statement_forecast(
            remaining,
            accrued,
            interest.as_ref().map(|interest| interest.to_accrue_to),
            gap,
            as_of,
        )
        .await?;
    let interest_awaiting_sync =
        interest.is_none() && reader.interest_awaiting_sync(last_close, as_of).await?;

    Ok(Some(Summary {
        balance,
        remaining,
        charges: ledger.charges,
        credits: ledger.credits,
        payments_applied: applied,
        accrued,
        adjustments: ledger.adjustments,
        statement_gap: ledger.statement_gap,
        due_date: match earlier_bill {
            Some(earlier) => Some(earlier.due),
            None => reader.statement_due_date(last_due_date, balance, remaining, as_of),
        },
        last_due_date,
        next_close: Some(next_close),
        status: status(status_balance, status_remaining, status_due, as_of),
        scheduled_payment: next_scheduled_payment(db, card, as_of).await?,
        estimated_interest: interest.as_ref().map(|interest| interest.to_as_of),
        residual_interest: residual,
        daily_rate: card.daily_rate(as_of),
        minimum: card.minimum_payment_for(balance, bank_reported),
        minimum_from_bank: card.minimum_payment_percent.is_some() && bank_reported,
        next_due_date: cal.payment_due_date_for(next_close),
        forecast,
        earlier_bill: earlier_bill.is_some(),
        earlier_bill_remaining: earlier_bill.and_then(|earlier| earlier.remaining),
        interest_awaiting_sync,
    }))
}

/// The interest the cycle that opened after `last_close` has accrued through `as_of`, and through
/// `accrue_to` (the date read when `None`), with its grace; see [`Reader::cycle_interest`].
/// `None` when it cannot be read.
pub async fn cycle_interest(
    db: &Db,
    card: &Card,
    last_close: NaiveDate,
    as_of: NaiveDate,
    accrue_to: Option<NaiveDate>,
) -> Result<Option<Interest>, sqlx::Error> {
    match Reader::open(db, card, as_of).await? {
        Some(reader) => {
            reader
                .cycle_interest(last_close, as_of, accrue_to.unwrap_or(as_of))
                .await
        }
        None => Ok(None),
    }
}

/// Whether the minimum on the closed statement is the bank's reported figure (see
/// [`Reader::provider_reported_minimum`]).
pub async fn provider_reported_minimum(
    db: &Db,
    card: &Card,
    as_of: NaiveDate,
) -> Result<bool, sqlx::Error> {
    match Reader::open(db, card, as_of).await? {
        Some(reader) => reader.provider_reported_minimum(as_of).await,
        None => Ok(false),
    }
}

/// Whether paying the closed bill in full by its due date keeps the open cycle's purchases free of
/// interest, and so is worth telling the cardholder: there is an APR above zero on `as_of` or by
/// the next close (an intro rate can end mid-cycle), something is owed, that bill's due date is
/// still ahead, and the cycle does not accrue residual interest from an earlier carried statement
/// however this one is paid. Unknown interest leaves the residual case unknown too, so no promise.
pub fn grace_applies(card: &Card, summary: &Summary, as_of: NaiveDate) -> bool {
    if summary.estimated_interest.is_none() || summary.residual_interest {
        return false;
    }
    if !summary
        .remaining
        .is_some_and(|remaining| remaining > Decimal::ZERO)
    {
        return false;
    }
    let Some(due) = summary.due_date else {
        return false;
    };
    if Some(due) != summary.last_due_date || due < as_of {
        return false;
    }
    let positive = |on: NaiveDate| {
        card.effective_apr(on)
            .is_some_and(|apr| apr > Decimal::ZERO)
    };
    positive(as_of) || summary.next_close.is_some_and(positive)
}

/// What was owed at the last close, or `None` without a cycle or a known closed bill.
pub async fn last_statement_balance(
    db: &Db,
    card: &Card,
    as_of: NaiveDate,
) -> Result<Option<Decimal>, sqlx::Error> {
    let Some(reader) = Reader::open(db, card, as_of).await? else {
        return Ok(None);
    };
    Ok(reader
        .ledger(as_of, reader.cal.last_close(as_of))
        .await?
        .closed)
}

/// Whether the last statement's balance is above the card's minimum payment. False without a
/// minimum or a known balance, and for a statement already paid in full.
pub async fn minimum_payment_shortfall(
    db: &Db,
    card: &Card,
    as_of: NaiveDate,
) -> Result<bool, sqlx::Error> {
    let Some(summary) = summary(db, card, as_of).await? else {
        return Ok(false);
    };
    Ok(shortfall(&summary))
}

/// Paying only the minimum would leave a balance: the minimum is below what was owed at the close.
/// A statement whose `remaining` is zero is paid, so it no longer applies.
pub fn shortfall(summary: &Summary) -> bool {
    if summary
        .remaining
        .is_some_and(|remaining| remaining.is_zero())
    {
        return false;
    }
    matches!(
        (summary.balance, summary.minimum),
        (Some(balance), Some(minimum)) if balance > minimum
    )
}

/// The next payment date of the card (Sure's `next_payment_due_date`), giving way to the
/// following statement only once the bill is settled.
pub async fn next_payment_due_date(
    db: &Db,
    card: &Card,
    as_of: NaiveDate,
) -> Result<Option<NaiveDate>, sqlx::Error> {
    match Reader::open(db, card, as_of).await? {
        Some(reader) => reader.next_payment_due_date(as_of).await,
        None => Ok(None),
    }
}

/// Days from `as_of` to the next payment date, negative once the bill is overdue.
pub async fn days_until_due(
    db: &Db,
    card: &Card,
    as_of: NaiveDate,
) -> Result<Option<i64>, sqlx::Error> {
    Ok(next_payment_due_date(db, card, as_of)
        .await?
        .map(|due| (due - as_of).num_days()))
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
