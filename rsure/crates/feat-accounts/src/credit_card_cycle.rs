//! The statement cycle of a credit card: its close and due dates, and the debt read from the
//! available credit. These are Sure's `CreditCard` date rules, kept free of the ledger so they can
//! be checked on their own. Whether the bill is settled comes from the ledger, so the caller passes
//! it in.

use std::cmp::Reverse;

use chrono::{Datelike, Duration, Months, NaiveDate, NaiveDateTime};
use rust_decimal::Decimal;

/// The debt of a card whose provider reports the available credit instead of the balance owed.
/// `None` when there is no positive limit, since the debt is then unknown. An overpaid card reports
/// more than its limit: it stays a negative (credit) balance unless `clamp_overpayment` is set.
pub fn debt_from_available_credit(
    credit_limit: Option<Decimal>,
    available_credit: Decimal,
    clamp_overpayment: bool,
) -> Option<Decimal> {
    let limit = credit_limit.filter(|limit| *limit > Decimal::ZERO)?;
    let debt = limit - available_credit;
    Some(if clamp_overpayment {
        debt.max(Decimal::ZERO)
    } else {
        debt
    })
}

/// How far an uploaded statement's close may fall from the card's fixed close day and still be
/// that cycle's close. Banks that move the close with weekends and holidays land within a few days
/// of it.
pub const STATEMENT_CLOSE_TOLERANCE_DAYS: i64 = 4;

/// An uploaded statement of the card that dates a close: its period end, the balance it prints
/// (when it prints one) and when it was uploaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredStatement {
    pub period_end_on: NaiveDate,
    pub closing_balance: Option<Decimal>,
    pub created_at: NaiveDateTime,
}

/// A card's statement cycle: the day it closes each month, and when its bill falls due, as a day
/// of the month or as a number of days after the close. The uploaded statements move a cycle's
/// close off its fixed day.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatementCycle {
    close_day: u32,
    due_day: Option<u32>,
    due_days_after_close: Option<u32>,
    statements: Vec<StoredStatement>,
}

/// The cycle of a card, or `None` without a close day (a card with no close day has no cycle).
pub fn cycle(close_day: Option<u32>, due_day: Option<u32>) -> Option<StatementCycle> {
    close_day.map(|close_day| StatementCycle {
        close_day,
        due_day,
        due_days_after_close: None,
        statements: Vec::new(),
    })
}

impl StatementCycle {
    /// The cycle with a due offset: days from the close to the due date, which wins over a due
    /// day.
    #[must_use]
    pub fn with_due_days_after_close(mut self, days: Option<u32>) -> Self {
        self.due_days_after_close = days;
        self
    }

    /// The cycle with the card's uploaded statements, which date the real closes.
    #[must_use]
    pub fn with_statements(mut self, statements: Vec<StoredStatement>) -> Self {
        self.statements = statements;
        self
    }

    /// The close of the statement already issued, as of `as_of`. Each cycle closes on its fixed
    /// day unless an uploaded statement ends within the tolerance either side of it, on or before
    /// `as_of`; that statement gives the bank's real close. A statement that closes the next cycle
    /// early is that cycle's close from the day it ends.
    pub fn last_close(&self, as_of: NaiveDate) -> NaiveDate {
        let fixed = self.fixed_last_close(as_of);
        let next_fixed = with_day(shift_month(fixed, 1), self.close_day);
        if let Some(early) = self.stored_in_cycle(next_fixed, as_of) {
            return early.period_end_on;
        }
        self.stored_in_cycle(fixed, as_of)
            .map_or(fixed, |statement| statement.period_end_on)
    }

    /// The close before the last one: the last close as it stood the day before the last cycle's
    /// window opened.
    pub fn previous_close(&self, as_of: NaiveDate) -> NaiveDate {
        let last = self.last_close(as_of);
        self.last_close(
            self.cycle_fixed_close(last) - Duration::days(STATEMENT_CLOSE_TOLERANCE_DAYS + 1),
        )
    }

    /// The close one cycle after the last close.
    pub fn next_close(&self, as_of: NaiveDate) -> NaiveDate {
        self.close_after(self.last_close(as_of))
    }

    /// The day the bill of the statement closed on `close` falls due. A due offset counts days
    /// from the close and wins over a due day. A due day falls in the month of the cycle's fixed
    /// close, or the month after when it comes before the close day. Neither moves for weekends or
    /// holidays. A card with neither never falls due.
    pub fn payment_due_date_for(&self, close: NaiveDate) -> Option<NaiveDate> {
        if let Some(days) = self.due_days_after_close {
            return Some(close + Duration::days(i64::from(days)));
        }
        let due_day = self.due_day?;
        let cycle_close = self.cycle_fixed_close(close);
        if due_day < self.close_day {
            Some(with_day(shift_month(cycle_close, 1), due_day))
        } else {
            Some(with_day(cycle_close, due_day))
        }
    }

    /// The next due date that has not passed. A bill that has passed gives way to the following
    /// statement only once it is `settled`; an unpaid bill stays overdue.
    pub fn next_payment_due_date(&self, as_of: NaiveDate, settled: bool) -> Option<NaiveDate> {
        let last = self.last_close(as_of);
        let due = self.payment_due_date_for(last)?;
        if due < as_of && settled {
            return self.payment_due_date_for(self.next_close(as_of));
        }
        Some(due)
    }

    /// Days from `as_of` to the next due date, negative when the bill is overdue.
    pub fn days_until_due(&self, as_of: NaiveDate, settled: bool) -> Option<i64> {
        self.next_payment_due_date(as_of, settled)
            .map(|due| (due - as_of).num_days())
    }

    /// The most recent fixed close on or before `as_of`. A close day past the month's end closes
    /// on its last day.
    pub fn fixed_last_close(&self, as_of: NaiveDate) -> NaiveDate {
        let close = with_day(as_of, self.close_day);
        if close <= as_of {
            close
        } else {
            with_day(shift_month(as_of, -1), self.close_day)
        }
    }

    /// The fixed close of the cycle a real close belongs to. A real close lands within the
    /// tolerance either side of it, so it may fall in another month.
    pub fn cycle_fixed_close(&self, close: NaiveDate) -> NaiveDate {
        self.fixed_last_close(close + Duration::days(STATEMENT_CLOSE_TOLERANCE_DAYS))
    }

    /// The fixed close of the cycle after the one that closed on `close`.
    pub fn close_after(&self, close: NaiveDate) -> NaiveDate {
        with_day(
            shift_month(self.cycle_fixed_close(close), 1),
            self.close_day,
        )
    }

    /// The close of the cycle that opened after `last_close`, as known on `as_of`: the uploaded
    /// statement that closed it by `as_of`, else the fixed day, which is also the forecast.
    pub fn cycle_close_by(&self, last_close: NaiveDate, as_of: NaiveDate) -> NaiveDate {
        let fixed = self.close_after(last_close);
        self.stored_in_cycle(fixed, as_of)
            .map_or(fixed, |statement| statement.period_end_on)
    }

    /// The last day of that cycle read through `as_of`: `as_of` itself while the cycle is open,
    /// else its close.
    pub fn cycle_last_day(&self, last_close: NaiveDate, as_of: NaiveDate) -> NaiveDate {
        as_of.min(self.cycle_close_by(last_close, as_of))
    }

    /// The uploaded statement that closes the cycle whose fixed close is `fixed`: one ending within
    /// the tolerance either side of it, and on or before `as_of`.
    pub fn stored_in_cycle(&self, fixed: NaiveDate, as_of: NaiveDate) -> Option<&StoredStatement> {
        let tolerance = Duration::days(STATEMENT_CLOSE_TOLERANCE_DAYS);
        self.stored_between(fixed - tolerance, (fixed + tolerance).min(as_of))
    }

    /// The uploaded statement whose period ends in the range. One with a printed balance wins over
    /// one without, wherever in the range each ends, since a cycle has one close; then the later
    /// close, then the later upload.
    pub fn stored_between(&self, from: NaiveDate, to: NaiveDate) -> Option<&StoredStatement> {
        self.statements
            .iter()
            .filter(|statement| (from..=to).contains(&statement.period_end_on))
            .min_by_key(|statement| {
                (
                    statement.closing_balance.is_none(),
                    Reverse(statement.period_end_on),
                    Reverse(statement.created_at),
                )
            })
    }

    /// The uploaded statement's printed balance at a close, or `None` without one.
    pub fn printed_closing_balance(&self, close: NaiveDate) -> Option<Decimal> {
        self.stored_between(close, close)
            .and_then(|statement| statement.closing_balance)
    }
}

/// The date in `base`'s month on `day`, or the month's last day when `day` is past its end.
fn with_day(base: NaiveDate, day: u32) -> NaiveDate {
    let last = last_day_of_month(base);
    NaiveDate::from_ymd_opt(base.year(), base.month(), day.min(last))
        .expect("a day clamped to the month's length is a valid date")
}

fn last_day_of_month(base: NaiveDate) -> u32 {
    let next_month_start = shift_month(
        NaiveDate::from_ymd_opt(base.year(), base.month(), 1)
            .expect("the first of a month is valid"),
        1,
    );
    (next_month_start - Duration::days(1)).day()
}

fn shift_month(date: NaiveDate, months: i32) -> NaiveDate {
    if months >= 0 {
        date.checked_add_months(Months::new(months.unsigned_abs()))
    } else {
        date.checked_sub_months(Months::new(months.unsigned_abs()))
    }
    .unwrap_or(date)
}
