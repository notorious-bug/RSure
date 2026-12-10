//! The statement cycle of a credit card: its close and due dates, and the debt read from the
//! available credit. These are Sure's `CreditCard` date rules, kept free of the ledger so they can
//! be checked on their own. Whether the bill is settled comes from the ledger, so the caller passes
//! it in.

use chrono::{Datelike, Months, NaiveDate};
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

/// A card's statement cycle: the day it closes each month, and the day its bill falls due.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatementCycle {
    close_day: u32,
    due_day: Option<u32>,
}

/// The cycle of a card, or `None` without a close day (a card with no close day has no cycle).
pub fn cycle(close_day: Option<u32>, due_day: Option<u32>) -> Option<StatementCycle> {
    close_day.map(|close_day| StatementCycle { close_day, due_day })
}

impl StatementCycle {
    /// The most recent close on or before `as_of`. A close day past the month's end closes on its
    /// last day.
    pub fn last_close(&self, as_of: NaiveDate) -> NaiveDate {
        let close = with_day(as_of, self.close_day);
        if close <= as_of {
            close
        } else {
            with_day(
                as_of.checked_sub_months(Months::new(1)).unwrap_or(as_of),
                self.close_day,
            )
        }
    }

    /// The close one cycle before the last close.
    pub fn previous_close(&self, as_of: NaiveDate) -> NaiveDate {
        let last = self.last_close(as_of);
        with_day(shift_month(last, -1), self.close_day)
    }

    /// The close one cycle after the last close.
    pub fn next_close(&self, as_of: NaiveDate) -> NaiveDate {
        let last = self.last_close(as_of);
        with_day(shift_month(last, 1), self.close_day)
    }

    /// The day the bill of the statement closed on `close` falls due. A due day before the close
    /// day belongs to the following month. A card with no due day never falls due.
    pub fn payment_due_date_for(&self, close: NaiveDate) -> Option<NaiveDate> {
        let due_day = self.due_day?;
        if due_day < self.close_day {
            Some(with_day(shift_month(close, 1), due_day))
        } else {
            Some(with_day(close, due_day))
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
    (next_month_start - chrono::Duration::days(1)).day()
}

fn shift_month(date: NaiveDate, months: i32) -> NaiveDate {
    if months >= 0 {
        date.checked_add_months(Months::new(months.unsigned_abs()))
    } else {
        date.checked_sub_months(Months::new(months.unsigned_abs()))
    }
    .unwrap_or(date)
}
