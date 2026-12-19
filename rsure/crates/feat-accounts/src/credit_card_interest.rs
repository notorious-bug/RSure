//! The interest a credit card's open statement cycle accrues (Sure's `CreditCard#cycle_interest`),
//! and the checks that say whether the balance records it reads can be trusted yet: an entry in
//! another currency, an entry newer than the records, or a sync that rebuilds them still to finish.

use std::collections::HashMap;
use std::str::FromStr;

use chrono::NaiveDate;
use engine_balances::sql::{excluding_pending, excluding_split_parents};
use kernel::money::round;
use rust_decimal::Decimal;

use crate::credit_card_cycle::STATEMENT_CLOSE_TOLERANCE_DAYS;
use crate::credit_card_statement::{Ledger, Reader};

/// Whether a cycle has grace on its purchases: it has (`Grace`), accrues however the last
/// statement is paid because the one before it was carried (`Residual`), or accrues because that
/// statement is not yet paid in full (`Accruing`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Grace {
    Grace,
    Residual,
    Accruing,
}

/// The interest of one cycle: through the date read, and through the cycle's close, with the
/// cycle's grace.
#[derive(Debug, Clone, PartialEq)]
pub struct Interest {
    pub to_as_of: Decimal,
    pub to_accrue_to: Decimal,
    pub grace: Option<Grace>,
}

/// Why a cycle's interest cannot be read from its records.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unreadable {
    /// An entry in another currency.
    Currency,
    /// A sync that rebuilds the records is still to complete.
    AwaitingSync,
    /// An entry the records do not include yet, with no such sync.
    Behind,
}

impl Reader<'_> {
    /// The interest the cycle that opened after `last_close` has accrued through `as_of`, what it
    /// will have accrued by `accrue_to` (each capped at the cycle's own close), and the cycle's
    /// grace (`None` for a cycle with no days yet). Each day charges its balance at the daily
    /// rate of the card's basis: a charge counts from the day it posts, a payment or other
    /// credit from the day after, and a day in credit charges nothing. Each day is charged at the
    /// APR in force on it, so an intro rate's expiry splits the cycle. The days are summed and
    /// rounded once.
    ///
    /// Nothing accrues when the statement that closed on `last_close`, the one before it, and any
    /// older one whose due date falls after `last_close`, were each paid in full by their due
    /// dates: after a carried statement, issuers charge residual interest for one more cycle. An
    /// earlier statement that cannot be read counts as not carried. Until the statement is paid,
    /// the figures show what the cycle is accruing, which is what it costs if the payment misses
    /// that date.
    ///
    /// An uploaded statement's printed balance is what was owed at the close, so each day of the
    /// cycle is charged on its recorded balance plus the statement gap, up to the first balance
    /// update in the cycle: that states the whole balance, so from its date the records already
    /// hold the printed bill. A linked account's records already hold it on every day of the
    /// cycle once its provider reports a balance after the close.
    ///
    /// Both read only the entries and balance records up to `as_of`: a payment dated later has
    /// not been made, so it neither waives the interest nor lowers the balance, and the days after
    /// `as_of` keep that day's balance.
    ///
    /// `None` without an APR, when an entry is in another currency, when the balance records have
    /// not been built yet, end before an entry up to the cycle's last day, or are missing behind
    /// a printed balance, or while a sync that rebuilds them from a day up to the cycle's last day
    /// is still to finish.
    pub(crate) async fn cycle_interest(
        &self,
        last_close: NaiveDate,
        as_of: NaiveDate,
        accrue_to: NaiveDate,
    ) -> Result<Option<Interest>, sqlx::Error> {
        if self.card.apr.is_none() {
            return Ok(None);
        }
        let first_day = last_close + chrono::Duration::days(1);
        let cycle_close = self.cal.cycle_close_by(last_close, as_of);
        let last_day = as_of.min(cycle_close);
        let accrue_last_day = accrue_to.min(cycle_close);
        if accrue_last_day < first_day {
            return Ok(Some(Interest {
                to_as_of: Decimal::ZERO,
                to_accrue_to: Decimal::ZERO,
                grace: None,
            }));
        }
        if self.cycle_records_unreadable(last_day).await?.is_some() {
            return Ok(None);
        }
        let Some(grace) = self.cycle_grace(last_close, last_day).await? else {
            return Ok(None);
        };
        if grace == Grace::Grace {
            return Ok(Some(Interest {
                to_as_of: Decimal::ZERO,
                to_accrue_to: Decimal::ZERO,
                grace: Some(grace),
            }));
        }

        let offset = self.statement_gap_amount(last_close).await?;
        let offset_until = self
            .statement_gap_replaced_on(last_close, first_day, last_day)
            .await?;
        let Some((through_last_day, through_accrue_to)) = self
            .cycle_rated_balance_days(first_day, last_day, accrue_last_day, offset, offset_until)
            .await?
        else {
            return Ok(None);
        };
        let basis = Decimal::from(self.card.day_count_basis());
        let precision = self.card.precision();
        let interest = |days: Decimal| round(days / Decimal::from(100) / basis, precision);
        Ok(Some(Interest {
            to_as_of: interest(through_last_day),
            to_accrue_to: interest(through_accrue_to),
            grace: Some(grace),
        }))
    }

    /// Whether the cycle after `last_close` has grace, accrues however that statement is paid
    /// because the one before it was carried, or accrues because that statement is not yet paid
    /// in full. `None` when the statement that closed on `last_close` cannot be read.
    async fn cycle_grace(
        &self,
        last_close: NaiveDate,
        as_of: NaiveDate,
    ) -> Result<Option<Grace>, sqlx::Error> {
        let Some(paid) = self.paid_by_due_date(last_close, as_of, None).await? else {
            return Ok(None);
        };
        let earlier_close = self.cal.previous_close(last_close);
        let earlier = self
            .paid_by_due_date(earlier_close, as_of, Some(last_close))
            .await?;
        // An earlier bill still inside its own grace period is not carried yet.
        let earlier_due = self.cal.payment_due_date_for(earlier_close);
        if earlier == Some(false) && earlier_due.is_none_or(|due| due < as_of) {
            return Ok(Some(Grace::Residual));
        }
        // An older statement still open after the last close counts the same way.
        for (close, due) in self.open_earlier_closes(last_close, as_of).await? {
            if due < as_of && self.paid_by_due_date(close, as_of, None).await? == Some(false) {
                return Ok(Some(Grace::Residual));
            }
        }
        Ok(Some(if paid { Grace::Grace } else { Grace::Accruing }))
    }

    /// Whether the statement that closed on `close` was paid in full by its due date, which is
    /// what grace on the next cycle's purchases turns on. Unlike a settled bill, a payment after
    /// the due date does not count. Without a due date, the payments up to `as_of` decide, or up
    /// to `cycle_end` when the cycle after the statement has closed: a later payment goes to the
    /// statement that closed on `cycle_end`. `None` when the closed balance is unknown.
    async fn paid_by_due_date(
        &self,
        close: NaiveDate,
        as_of: NaiveDate,
        cycle_end: Option<NaiveDate>,
    ) -> Result<Option<bool>, sqlx::Error> {
        let Some(balance) = self.closed_balance(close).await? else {
            return Ok(None);
        };
        if balance <= Decimal::ZERO {
            return Ok(Some(true));
        }
        let cutoff = match self.cal.payment_due_date_for(close) {
            Some(due) => due.min(as_of),
            None => cycle_end.map_or(as_of, |end| end.min(as_of)),
        };
        let credits = self.credits_between(close, cutoff).await?;
        Ok(credits.all_in_currency.then_some(credits.total >= balance))
    }

    /// The sum over the cycle's days of each day's balance before that day's credits, times the
    /// APR in force that day, a day in credit counting as zero. A balance record's end balance
    /// already includes the credits posted that day; on a card they are its inflows, so adding
    /// them back gives the balance a payment does not reduce until the next day. A day without a
    /// record keeps the last one's end balance, and so does every day after `last_day` up to
    /// `accrue_to`. Each day before `offset_until` (every day without one) has its balance moved
    /// by `offset` before it is clamped. Returns the sums through `last_day` and through
    /// `accrue_to`. `None` when there are entries, or a printed balance at the close, but no
    /// balance records yet.
    async fn cycle_rated_balance_days(
        &self,
        first_day: NaiveDate,
        last_day: NaiveDate,
        accrue_to: NaiveDate,
        offset: Decimal,
        offset_until: Option<NaiveDate>,
    ) -> Result<Option<(Decimal, Decimal)>, sqlx::Error> {
        let rows: Vec<(NaiveDate, Decimal, Decimal)> = sqlx::query_as(
            "SELECT date, end_balance, COALESCE(cash_inflows, 0) FROM balances \
              WHERE account_id = $1 AND currency = $2 AND date BETWEEN $3 AND $4",
        )
        .bind(self.card.account_id)
        .bind(&self.card.currency)
        .bind(first_day)
        .bind(last_day)
        .fetch_all(self.db)
        .await?;
        let records: HashMap<NaiveDate, (Decimal, Decimal)> = rows
            .into_iter()
            .map(|(date, end, inflows)| (date, (end, inflows)))
            .collect();
        let mut carried: Option<Decimal> = sqlx::query_scalar(
            "SELECT end_balance FROM balances \
              WHERE account_id = $1 AND currency = $2 AND date < $3 \
              ORDER BY date DESC LIMIT 1",
        )
        .bind(self.card.account_id)
        .bind(&self.card.currency)
        .bind(first_day)
        .fetch_optional(self.db)
        .await?
        .flatten();

        let printed_at_open = self
            .cal
            .printed_closing_balance(first_day - chrono::Duration::days(1))
            .is_some_and(|printed| printed > Decimal::ZERO);
        if records.is_empty() && carried.is_none() {
            // A printed balance is owed, but nothing says how it moved day by day.
            if printed_at_open {
                return Ok(None);
            }
            return Ok(if self.counts_upto(last_day).await?.0 == 0 {
                Some((Decimal::ZERO, Decimal::ZERO))
            } else {
                None
            });
        }
        // The same gap when the records start part-way through the cycle.
        if carried.is_none() && !records.contains_key(&first_day) && printed_at_open {
            return Ok(None);
        }

        let mut through_last_day = Decimal::ZERO;
        let mut through_accrue_to = Decimal::ZERO;
        let mut date = first_day;
        while date <= accrue_to {
            let moved_by = match offset_until {
                Some(until) if date >= until => Decimal::ZERO,
                _ => offset,
            };
            let balance = match records.get(&date) {
                Some((end_balance, inflows)) => {
                    carried = Some(*end_balance);
                    (*end_balance + *inflows + moved_by).max(Decimal::ZERO)
                }
                None => (carried.unwrap_or_default() + moved_by).max(Decimal::ZERO),
            };
            let rated = balance * self.card.effective_apr(date).unwrap_or_default();
            if date <= last_day {
                through_last_day += rated;
            }
            through_accrue_to += rated;
            let Some(next) = date.succ_opt() else { break };
            date = next;
        }
        Ok(Some((through_last_day, through_accrue_to)))
    }

    /// The first day of the cycle whose balance record already holds what a later balance states,
    /// so the statement gap is not added to it. A linked account's records are calculated back
    /// from the provider's balance, so when that was reported after the close every day of the
    /// cycle holds it. A manual account's records run forward from the close, so they hold a
    /// balance only from the first balance update in the cycle. `None` when no day does.
    pub(crate) async fn statement_gap_replaced_on(
        &self,
        last_close: NaiveDate,
        first_day: NaiveDate,
        last_day: NaiveDate,
    ) -> Result<Option<NaiveDate>, sqlx::Error> {
        if self.linked && self.current_anchor_date > last_close {
            return Ok(Some(first_day));
        }
        self.first_reconciliation_on(first_day, last_day).await
    }

    async fn first_reconciliation_on(
        &self,
        from: NaiveDate,
        to: NaiveDate,
    ) -> Result<Option<NaiveDate>, sqlx::Error> {
        sqlx::query_scalar(
            "SELECT MIN(e.date) FROM entries e \
               JOIN valuations v ON v.id = e.entryable_id AND e.entryable_type = 'Valuation' \
              WHERE e.account_id = $1 AND v.kind = 'reconciliation' AND e.date BETWEEN $2 AND $3",
        )
        .bind(self.card.account_id)
        .bind(from)
        .bind(to)
        .fetch_one(self.db)
        .await
    }

    /// The printed balance at `last_close` less the records' balance there, or zero without a
    /// printed balance or a record to measure it against.
    async fn statement_gap_amount(&self, last_close: NaiveDate) -> Result<Decimal, sqlx::Error> {
        let Some(printed) = self.cal.printed_closing_balance(last_close) else {
            return Ok(Decimal::ZERO);
        };
        let recorded = self.balance_record_on_or_before(last_close).await?;
        Ok(recorded.map_or(Decimal::ZERO, |recorded| printed - recorded))
    }

    /// Why the cycle's interest cannot be read from its records up to `last_day`, or `None`: an
    /// entry in another currency, a sync that rebuilds the records still to complete, or an entry
    /// the records do not include yet with no such sync.
    pub(crate) async fn cycle_records_unreadable(
        &self,
        last_day: NaiveDate,
    ) -> Result<Option<Unreadable>, sqlx::Error> {
        if !self.closed_in_currency(last_day).await? {
            return Ok(Some(Unreadable::Currency));
        }
        if self.balance_records_awaiting_sync(last_day).await? {
            return Ok(Some(Unreadable::AwaitingSync));
        }
        if self.balance_records_behind(last_day).await? {
            return Ok(Some(Unreadable::Behind));
        }
        Ok(None)
    }

    /// An entry up to `last_day` is dated after the newest balance record, so the records do not
    /// yet include it.
    async fn balance_records_behind(&self, last_day: NaiveDate) -> Result<bool, sqlx::Error> {
        let latest: Option<NaiveDate> = sqlx::query_scalar(
            "SELECT MAX(date) FROM balances WHERE account_id = $1 AND currency = $2",
        )
        .bind(self.card.account_id)
        .bind(&self.card.currency)
        .fetch_one(self.db)
        .await?;
        let Some(latest) = latest else {
            return Ok(false);
        };
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT EXISTS (SELECT 1 FROM entries e \
              WHERE e.account_id = $1 AND e.date <= $2 AND e.date > $3 AND {} AND {})",
            excluding_pending("e"),
            excluding_split_parents("e"),
        )))
        .bind(self.card.account_id)
        .bind(last_day)
        .bind(latest)
        .fetch_one(self.db)
        .await
    }

    /// Saving an entry that changes balances queues a sync from its date, and until a sync that
    /// covers that date completes, the records can be current to the latest date yet miss a
    /// backdated entry. Every sync that did not complete counts: one still pending or running,
    /// and one that failed, was cancelled or was marked stale, since none of them rebuilt the
    /// records. So does a completed one asked for a full resync because an entry was saved while
    /// it ran, until that resync is queued. Each stops counting once a sync queued after it has
    /// completed and rebuilt its days.
    ///
    /// A manual account's balances are rebuilt forward from the window's start, so only a sync
    /// starting on or before `last_day`, or with no window (a full rebuild), changes the records
    /// the cycle reads, and a newer sync rebuilt an older one's days only when its window has no
    /// start or starts on or before the older one's. A sync asked for a full resync is covered
    /// only by a full rebuild. A linked account's are calculated back from the provider's balance
    /// on every sync, whatever the window, so any such sync changes them, any newer completed sync
    /// rebuilt them, and the figure is unknown for the length of each of its syncs.
    pub(crate) async fn balance_records_awaiting_sync(
        &self,
        last_day: NaiveDate,
    ) -> Result<bool, sqlx::Error> {
        let covers = if self.linked {
            "TRUE"
        } else {
            "(done.window_start_date IS NULL \
               OR (syncs.window_start_date IS NOT NULL AND NOT syncs.full_resync_requested \
                   AND done.window_start_date <= syncs.window_start_date))"
        };
        let in_window = if self.linked {
            ""
        } else {
            "AND (syncs.full_resync_requested OR syncs.window_start_date IS NULL \
                  OR syncs.window_start_date <= $2)"
        };
        let sql = format!(
            "SELECT EXISTS (SELECT 1 FROM syncs \
              WHERE syncs.syncable_type = 'Account' AND syncs.syncable_id = $1 \
                AND (syncs.status <> 'completed' OR syncs.full_resync_requested) \
                AND NOT EXISTS (SELECT 1 FROM syncs AS done \
                  WHERE done.syncable_type = syncs.syncable_type \
                    AND done.syncable_id = syncs.syncable_id \
                    AND done.status = 'completed' AND done.created_at > syncs.created_at \
                    AND {covers}) \
                {in_window})"
        );
        let query = sqlx::query_scalar(sqlx::AssertSqlSafe(sql)).bind(self.card.account_id);
        if self.linked {
            query.fetch_one(self.db).await
        } else {
            query.bind(last_day).fetch_one(self.db).await
        }
    }

    /// The balance records up to `last_day` may not hold every entry yet.
    async fn balance_records_stale(&self, last_day: NaiveDate) -> Result<bool, sqlx::Error> {
        Ok(self.balance_records_behind(last_day).await?
            || self.balance_records_awaiting_sync(last_day).await?)
    }

    /// Whether the cycle's interest is unknown first of all because a sync that rebuilds its
    /// balance records is still to complete.
    pub(crate) async fn interest_awaiting_sync(
        &self,
        last_close: NaiveDate,
        as_of: NaiveDate,
    ) -> Result<bool, sqlx::Error> {
        if self.card.apr.is_none() {
            return Ok(false);
        }
        let last_day = self.cal.cycle_last_day(last_close, as_of);
        Ok(self.cycle_records_unreadable(last_day).await? == Some(Unreadable::AwaitingSync))
    }

    /// What the statement building now will come to if nothing more is charged: what is still owed
    /// on the closed bill, what has been charged since, and the `interest` the open cycle adds by
    /// its close (none without an APR), less any statement `gap` the balance updates since the
    /// close already count. `None` when any part is unknown. Without an APR there is no interest
    /// to wait for, so the balance records the accrued figure reads are checked here:
    /// `cycle_interest` checks them when there is one.
    pub(crate) async fn next_statement_forecast(
        &self,
        remaining: Option<Decimal>,
        accrued: Option<Decimal>,
        interest: Option<Decimal>,
        gap: Option<Decimal>,
        as_of: NaiveDate,
    ) -> Result<Option<Decimal>, sqlx::Error> {
        let (Some(remaining), Some(accrued)) = (remaining, accrued) else {
            return Ok(None);
        };
        let interest = if self.card.apr.is_none() {
            if self.balance_records_stale(as_of).await? {
                return Ok(None);
            }
            Decimal::ZERO
        } else {
            let Some(interest) = interest else {
                return Ok(None);
            };
            interest
        };
        let forecast = remaining + accrued + interest;
        Ok(Some(gap.map_or(forecast, |gap| forecast - gap)))
    }

    /// Once the records hold a balance stated since the close (a balance update in the open cycle,
    /// or a linked account's provider balance), the accrued figure already holds the gap between
    /// the printed bill and the records. `None` when they do not.
    pub(crate) async fn open_cycle_gap(
        &self,
        ledger: &Ledger,
        last_close: NaiveDate,
        as_of: NaiveDate,
    ) -> Result<Option<Decimal>, sqlx::Error> {
        let replaced = self
            .statement_gap_replaced_on(last_close, last_close + chrono::Duration::days(1), as_of)
            .await?;
        Ok(replaced.and(ledger.statement_gap))
    }

    /// Whether the stored minimum is the bank's for the statement closed by `as_of`: the figure
    /// Plaid last wrote, on a card still linked to Plaid, for a statement Plaid dates from the
    /// later of that cycle's fixed close and its actual close up to the next fixed close, each
    /// less the close tolerance. A negative minimum, one typed by hand, or one from an earlier or
    /// a later statement, is not. The sync records Plaid's `last_statement_issue_date` with the
    /// minimum it wrote; a later sync with no minimum leaves that date alone.
    pub(crate) async fn provider_reported_minimum(
        &self,
        as_of: NaiveDate,
    ) -> Result<bool, sqlx::Error> {
        let Some(minimum) = self.card.minimum_payment else {
            return Ok(false);
        };
        if minimum.is_sign_negative() && !minimum.is_zero() {
            return Ok(false);
        }
        let row: Option<(Option<String>, Option<String>)> = sqlx::query_as(
            "SELECT value::text, metadata ->> 'last_statement_issue_date' FROM data_enrichments \
              WHERE enrichable_id = $1 AND enrichable_type = 'CreditCard' \
                AND attribute_name = 'minimum_payment' AND source = 'plaid'",
        )
        .bind(self.card.id)
        .fetch_optional(self.db)
        .await?;
        let Some((Some(reported), issued_on)) = row else {
            return Ok(false);
        };
        let reported = Decimal::from_str(reported.trim().trim_matches('"')).ok();
        if reported != Some(minimum) {
            return Ok(false);
        }
        let plaid_linked: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM accounts a JOIN plaid_accounts p \
                              ON p.id = a.plaid_account_id WHERE a.id = $1) \
                 OR EXISTS (SELECT 1 FROM account_providers ap \
                             WHERE ap.account_id = $1 AND ap.provider_type = 'PlaidAccount')",
        )
        .bind(self.card.account_id)
        .fetch_one(self.db)
        .await?;
        if !plaid_linked {
            return Ok(false);
        }
        let Some(issued) = issued_on
            .as_deref()
            .and_then(|text| text.get(..10))
            .and_then(|text| NaiveDate::parse_from_str(text, "%Y-%m-%d").ok())
        else {
            return Ok(false);
        };
        let last_close = self.cal.last_close(as_of);
        let tolerance = chrono::Duration::days(STATEMENT_CLOSE_TOLERANCE_DAYS);
        let from = self.cal.cycle_fixed_close(last_close).max(last_close) - tolerance;
        Ok(issued >= from && issued < self.cal.close_after(last_close) - tolerance)
    }
}
