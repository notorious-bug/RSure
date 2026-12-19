//! Sure: app/models/loan/principal_payments.rb
//!
//! Replays a loan's ledger into the principal and interest each payment actually paid. Interest is
//! charged once per scheduled period on the principal the period opened with, under the loan's own
//! day-count convention, so a borrower who pays the schedule matches it row for row. A linked
//! transfer is a full payment unless the loan opts in to principal-only transfers. Only a manual
//! loan whose opening anchor is its origination is replayed: a provider's anchor is a current
//! balance dated into the past, and charging interest on it would invent a history.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::iter;

use chrono::NaiveDate;
use engine_balances::cache::{CachedEntry, EntryKind};
use kernel::db::Db;
use kernel::money::{Money, round};
use rust_decimal::Decimal;
use uuid::Uuid;

use crate::engine::amortization_math::{AccrualFactorArgs, DayCountConvention, accrual_factor};
use crate::engine::amortization_schedule::Payment;
use crate::engine::insurance::Insurance;
use crate::engine::rate_resolver::RateResolver;
use crate::loan::{DEFAULT_DAY_COUNT_CONVENTION, DatedAmount, Loan};

/// Sure's `PrincipalPayments::PAYMENT_GRACE_DAYS`. A payment a few days after the due date still
/// belongs to that period; without the window a weekend slip would charge the next period on a
/// principal the borrower had already repaid.
pub const PAYMENT_GRACE_DAYS: i64 = 5;

/// Sure's `PrincipalPayments::Change`: what one ledger date did to the loan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Change {
    pub principal_paid: Decimal,
    pub principal_added: Decimal,
    pub interest_paid: Decimal,
}

impl Change {
    /// Sure's `Change#net`: the principal the date added, less the principal it repaid.
    pub fn net(&self) -> Decimal {
        self.principal_added - self.principal_paid
    }

    fn zero() -> Self {
        Self {
            principal_paid: Decimal::ZERO,
            principal_added: Decimal::ZERO,
            interest_paid: Decimal::ZERO,
        }
    }
}

/// Sure's `EarlyInterest`: the part of the open period's charge one payment paid before its due
/// date.
#[derive(Debug, Clone, Copy)]
struct EarlyInterest {
    date: NaiveDate,
    amount: Decimal,
    principal_only: bool,
}

/// The per-date changes of a replayed loan, keyed by ledger date.
#[derive(Debug, Clone, PartialEq)]
pub struct PrincipalPayments {
    changes: BTreeMap<NaiveDate, Change>,
}

impl PrincipalPayments {
    /// Sure's `PrincipalPayments.for(loan, entries:)`. `None` unless the loan is amortizable, manual,
    /// has a positive opening anchor and initial balance, and its anchor is its origination. The
    /// linked-transfer lookup is the only database read.
    pub async fn for_loan(
        db: &Db,
        loan: &Loan,
        entries: &[CachedEntry],
    ) -> sqlx::Result<Option<Self>> {
        let Some(account) = loan.account.as_ref() else {
            return Ok(None);
        };
        if !loan.is_amortizable() || !account.manual {
            return Ok(None);
        }
        let Some(anchor) = account.opening_anchor else {
            return Ok(None);
        };
        if anchor.amount <= Decimal::ZERO {
            return Ok(None);
        }
        if loan
            .initial_balance
            .is_none_or(|initial| initial <= Decimal::ZERO)
        {
            return Ok(None);
        }
        if loan.origination_date() != Some(anchor.date) {
            return Ok(None);
        }
        let precision = currency_precision(&account.currency);
        let original = loan
            .original_balance()
            .expect("an amortizable loan has an account");
        if round(anchor.amount, precision) != round(original.amount(), precision) {
            return Ok(None);
        }

        let linked = linked_entry_ids(db, entries).await?;
        Ok(Some(Self {
            changes: build_changes(loan, anchor, entries, linked, precision),
        }))
    }

    /// Sure's `change_for(date)`: the change on a ledger date, `None` when the replay left it out.
    pub fn change_for(&self, date: NaiveDate) -> Option<&Change> {
        self.changes.get(&date)
    }

    /// Sure's `changes`: every replayed date, oldest first.
    pub fn changes(&self) -> &BTreeMap<NaiveDate, Change> {
        &self.changes
    }
}

/// The replay's running state, as Sure's `State` struct.
#[derive(Debug)]
struct State {
    principal: Decimal,
    carried_interest: Decimal,
    /// `None` until the open period has been charged. A deferred period is not a zero-rate charge.
    period_interest: Option<Decimal>,
    period_start: NaiveDate,
    period_principal: Decimal,
    payment_index: usize,
    /// What payments before the due date paid of the open period's charge.
    early_interest: Vec<EarlyInterest>,
}

/// The entries that a linked transfer touches: `Transfer` rows whose inflow or outflow is the
/// entry's transaction. Only transaction entries can be linked.
async fn linked_entry_ids(db: &Db, entries: &[CachedEntry]) -> sqlx::Result<HashSet<Uuid>> {
    let transaction_ids: Vec<Uuid> = entries
        .iter()
        .filter(|entry| entry.is_transaction())
        .map(|entry| entry.id)
        .collect();
    if transaction_ids.is_empty() {
        return Ok(HashSet::new());
    }
    let rows: Vec<(Uuid,)> = sqlx::query_as(
        "SELECT DISTINCT e.id FROM entries e \
           JOIN transfers t ON t.inflow_transaction_id = e.entryable_id \
             OR t.outflow_transaction_id = e.entryable_id \
          WHERE e.id = ANY($1::uuid[])",
    )
    .bind(&transaction_ids)
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().map(|(id,)| id).collect())
}

fn build_changes(
    loan: &Loan,
    anchor: DatedAmount,
    entries: &[CachedEntry],
    linked: HashSet<Uuid>,
    precision: u32,
) -> BTreeMap<NaiveDate, Change> {
    let Some(schedule) = loan.amortization_schedule() else {
        return BTreeMap::new();
    };
    let payments = schedule.payments().to_vec();

    // The replay walks scheduled dates and entry dates in one ordered stream. Nothing after the last
    // entry can change a balance, so future instalments are not walked.
    let last_entry_date = entries.iter().map(|entry| entry.date).max();
    let timeline: BTreeSet<NaiveDate> = payments
        .iter()
        .map(|payment| payment.date)
        .filter(|date| last_entry_date.is_some_and(|last| *date <= last))
        .chain(entries.iter().map(|entry| entry.date))
        .collect();

    let mut by_date: HashMap<NaiveDate, Vec<&CachedEntry>> = HashMap::new();
    for entry in entries {
        by_date.entry(entry.date).or_default().push(entry);
    }

    let mut replay = Replay {
        payments,
        insurance: loan.insurance(),
        rate_resolver: RateResolver::for_loan(loan),
        day_count: day_count_convention(loan),
        principal_only: loan.principal_only_transfers,
        precision,
        anchor_date: anchor.date,
        scheduled_dates: schedule
            .payments()
            .iter()
            .map(|payment| payment.date)
            .chain(iter::once(anchor.date))
            .collect(),
        linked,
        by_date,
        premium_remaining: HashMap::new(),
    };

    let opening_balance = round(anchor.amount, precision);
    let mut state = State {
        principal: opening_balance,
        carried_interest: Decimal::ZERO,
        period_interest: None,
        period_start: anchor.date,
        period_principal: opening_balance,
        payment_index: 0,
        early_interest: Vec::new(),
    };

    let mut changes = BTreeMap::new();
    for date in timeline {
        if date < replay.anchor_date {
            continue;
        }

        replay.advance_closed_periods(&mut state, date);
        if replay.charge_period_for_date(&state, date) {
            replay.charge_period(&mut state);
        }

        let transactions = replay.transactions_on(date);
        if !transactions.is_empty() {
            let change = replay.process_transactions(&mut state, date, &transactions);
            changes.insert(date, change);
        }

        if let Some(valuation) = replay.valuation_on(date) {
            replay.apply_valuation(&mut state, date, valuation.amount, &mut changes);
            // A valuation-only day still needs an entry so callers can see the reset. A payment on
            // the same day keeps its own change: the valuation resets the balance, but the payment
            // still happened.
            changes.entry(date).or_insert_with(Change::zero);
        }

        if replay.due_date(&state, date) {
            replay.close_period(&mut state, date);
        }
    }

    changes
}

/// The replay's fixed inputs and its per-instalment premium ledger.
struct Replay<'a> {
    payments: Vec<Payment>,
    insurance: Option<Insurance>,
    rate_resolver: RateResolver,
    day_count: DayCountConvention,
    principal_only: bool,
    precision: u32,
    anchor_date: NaiveDate,
    scheduled_dates: HashSet<NaiveDate>,
    linked: HashSet<Uuid>,
    by_date: HashMap<NaiveDate, Vec<&'a CachedEntry>>,
    /// The premium still owed per instalment number, so a payment in two halves does not charge it
    /// twice and an underpayment cannot turn it into principal.
    premium_remaining: HashMap<usize, Decimal>,
}

impl<'a> Replay<'a> {
    fn payment(&self, index: usize) -> Option<Payment> {
        self.payments.get(index).cloned()
    }

    fn due_date(&self, state: &State, date: NaiveDate) -> bool {
        self.payments
            .get(state.payment_index)
            .is_some_and(|payment| payment.date == date)
    }

    /// Closes every scheduled period that ended before `date`. A period with no payment still accrues
    /// its charge; it is carried, not lost. A period already charged by an early payment is not
    /// charged again.
    fn advance_closed_periods(&self, state: &mut State, date: NaiveDate) {
        while let Some(payment) = self
            .payment(state.payment_index)
            .filter(|payment| payment.date < date)
        {
            if state.period_interest.is_none() {
                self.charge_period(state);
            }
            self.close_period(state, payment.date);
        }
    }

    fn charge_period_for_date(&self, state: &State, date: NaiveDate) -> bool {
        if state.period_interest.is_some() {
            return false;
        }
        if self.due_date(state, date) {
            return true;
        }
        // A payment between due dates pays interest already carried before it pays the next
        // period's charge.
        if state.carried_interest > Decimal::ZERO {
            return false;
        }
        // A payment inside the grace window can still lower the principal the new period charges.
        // Wait for the window to close.
        if self.grace_window(state, date) {
            return false;
        }
        !self.transactions_on(date).is_empty()
    }

    fn charge_period(&self, state: &mut State) {
        let Some(payment) = self.payment(state.payment_index) else {
            return;
        };
        if payment.date <= state.period_start {
            return;
        }
        if state.period_principal <= Decimal::ZERO {
            state.period_interest = Some(Decimal::ZERO);
            return;
        }

        let annual_percentage = self
            .rate_resolver
            .accrual_rate_for(state.period_start)
            .expect("an amortizable loan has a rate");
        let factor = accrual_factor(AccrualFactorArgs {
            annual_percentage,
            period_start: state.period_start,
            period_end: payment.date,
            day_count_convention: self.day_count,
            full_period: self.scheduled_period_start(state.period_start),
        })
        .expect("a period ends after it starts");
        state.period_interest = Some(round(state.period_principal * factor, self.precision));
    }

    fn close_period(&self, state: &mut State, date: NaiveDate) {
        let Some(payment) = self.payment(state.payment_index) else {
            return;
        };
        if payment.date != date {
            return;
        }
        state.carried_interest += state.period_interest.unwrap_or(Decimal::ZERO);
        state.period_interest = None;
        state.early_interest.clear();
        state.period_start = date;
        state.period_principal = state.principal;
        state.payment_index += 1;
    }

    fn process_transactions(
        &mut self,
        state: &mut State,
        date: NaiveDate,
        transactions: &[&CachedEntry],
    ) -> Change {
        let (linked, unlinked): (Vec<&CachedEntry>, Vec<&CachedEntry>) = transactions
            .iter()
            .copied()
            .partition(|entry| self.is_linked(entry));

        let added = round(
            transactions
                .iter()
                .filter(|entry| entry.amount > Decimal::ZERO)
                .map(|entry| entry.amount)
                .sum::<Decimal>(),
            self.precision,
        );
        state.principal += added;

        let payment = self.instalment_for(state, date);
        let mut principal_paid = Decimal::ZERO;
        let mut interest_paid = Decimal::ZERO;

        let linked_negative: Vec<&CachedEntry> = linked
            .into_iter()
            .filter(|entry| entry.amount < Decimal::ZERO)
            .collect();
        let unlinked_negative: Vec<&CachedEntry> = unlinked
            .into_iter()
            .filter(|entry| entry.amount < Decimal::ZERO)
            .collect();

        let (principal_only, full_linked) = if self.principal_only {
            (linked_negative, Vec::new())
        } else {
            (Vec::new(), linked_negative)
        };

        for entry in principal_only {
            // No cap: an overpayment beyond the remaining principal leaves a credit instead of being
            // dropped.
            let applied = round(-entry.amount, self.precision);
            state.principal -= applied;
            principal_paid += applied;
            self.apply_grace_principal(state, date, applied);

            // The borrower records the instalment's interest separately. Count it once; it never
            // reduces principal again.
            interest_paid += self.track_early_interest(state, date, true, principal_only_interest);
        }

        let full_amount = round(
            full_linked
                .iter()
                .chain(unlinked_negative.iter())
                .map(|entry| -entry.amount)
                .sum::<Decimal>(),
            self.precision,
        );

        if full_amount > Decimal::ZERO {
            let paid_interest = self.track_early_interest(state, date, false, |state| {
                self.apply_interest(state, full_amount)
            });

            let remaining = full_amount - paid_interest;
            let remaining = self.apply_premium(remaining, payment.as_ref());
            // No cap: an overpayment beyond the remaining principal leaves a credit.
            let applied = remaining;
            state.principal -= applied;
            principal_paid += applied;
            self.apply_grace_principal(state, date, applied);
            interest_paid += paid_interest;
        }

        Change {
            principal_paid: round(principal_paid, self.precision),
            principal_added: added,
            interest_paid: round(interest_paid, self.precision),
        }
    }

    /// A payment a few days after the due date still reduces the principal the new period charges
    /// interest on. Beyond the window, the period keeps the principal it opened with.
    fn apply_grace_principal(&self, state: &mut State, date: NaiveDate, applied: Decimal) {
        if applied <= Decimal::ZERO {
            return;
        }
        if !self.grace_window(state, date) {
            return;
        }
        state.period_principal -= applied;
    }

    /// A payment made a few days after the period opens still belongs to that period.
    fn grace_window(&self, state: &State, date: NaiveDate) -> bool {
        if !self.scheduled_period_start(state.period_start) {
            return false;
        }
        let days = (date - state.period_start).num_days();
        days > 0 && days <= PAYMENT_GRACE_DAYS
    }

    /// Applies a payment to carried interest first, then to the open period's charge. A deferred
    /// period stays `None`: deferred is not the same as a genuine zero-rate charge.
    fn apply_interest(&self, state: &mut State, amount: Decimal) -> Decimal {
        let from_carried = amount.min(state.carried_interest);
        state.carried_interest -= from_carried;

        let mut from_period = Decimal::ZERO;
        if let Some(period_interest) = state.period_interest {
            from_period = (amount - from_carried).min(period_interest);
            state.period_interest = Some(period_interest - from_period);
        }

        from_carried + from_period
    }

    /// The premium is charged alongside the instalment and is senior to principal.
    fn apply_premium(&mut self, remaining: Decimal, payment: Option<&Payment>) -> Decimal {
        let Some(payment) = payment else {
            return remaining;
        };
        let due = self.premium_remaining(payment);
        if due <= Decimal::ZERO {
            return remaining;
        }

        let paid = remaining.min(due);
        self.premium_remaining.insert(payment.number, due - paid);
        remaining - paid
    }

    fn premium_remaining(&mut self, payment: &Payment) -> Decimal {
        if let Some(due) = self.premium_remaining.get(&payment.number) {
            return *due;
        }
        let due = self.premium_for(payment);
        self.premium_remaining.insert(payment.number, due);
        due
    }

    fn premium_for(&self, payment: &Payment) -> Decimal {
        self.insurance
            .as_ref()
            .and_then(|insurance| insurance.premium_for(payment.number))
            .map_or(Decimal::ZERO, |premium| premium.amount.amount())
    }

    /// A late principal-only transfer belongs to the period it missed; an early one belongs to the
    /// period it is paying into.
    fn instalment_for(&self, state: &State, date: NaiveDate) -> Option<Payment> {
        if self.due_date(state, date) {
            return self.payment(state.payment_index);
        }
        if state.carried_interest > Decimal::ZERO && state.payment_index > 0 {
            return self.payment(state.payment_index - 1);
        }
        self.payment(state.payment_index)
            .or_else(|| self.payments.last().cloned())
    }

    /// Notes how much of the open period's charge a payment between due dates paid, so a valuation
    /// later in that period can give back the days after it.
    fn track_early_interest(
        &self,
        state: &mut State,
        date: NaiveDate,
        principal_only: bool,
        pay: impl FnOnce(&mut State) -> Decimal,
    ) -> Decimal {
        let before = state.period_interest;
        let paid = pay(state);
        let Some(before) = before else {
            return paid;
        };
        if self.due_date(state, date) {
            return paid;
        }
        let amount = before - state.period_interest.unwrap_or(Decimal::ZERO);
        if amount > Decimal::ZERO {
            state.early_interest.push(EarlyInterest {
                date,
                amount,
                principal_only,
            });
        }
        paid
    }

    fn apply_valuation(
        &self,
        state: &mut State,
        date: NaiveDate,
        amount: Decimal,
        changes: &mut BTreeMap<NaiveDate, Change>,
    ) {
        self.release_early_interest(state, date, changes);

        state.principal = round(amount, self.precision);
        state.carried_interest = Decimal::ZERO;
        state.period_interest = None;
        state.early_interest.clear();
        state.period_start = date;
        state.period_principal = state.principal;

        // Periods whose due date is on or before the valuation are behind the reset; the next
        // period starts from the valuation.
        while self
            .payments
            .get(state.payment_index)
            .is_some_and(|payment| payment.date <= date)
        {
            state.payment_index += 1;
        }
    }

    /// A payment between due dates paid the open period's charge up to its due date. A valuation
    /// inside that period opens a new charge from its own date, so those payments keep only the
    /// interest for the days before it. What they paid beyond that comes off their interest, latest
    /// first, and becomes principal unless the payment was a principal-only transfer. The valuation
    /// resets the balance, so balances from its date on do not change.
    fn release_early_interest(
        &self,
        state: &State,
        date: NaiveDate,
        changes: &mut BTreeMap<NaiveDate, Change>,
    ) {
        let Some(payment) = self.payment(state.payment_index) else {
            return;
        };
        if state.early_interest.is_empty() || payment.date <= date {
            return;
        }
        let annual_percentage = self
            .rate_resolver
            .accrual_rate_for(state.period_start)
            .expect("an amortizable loan has a rate");
        let factor = accrual_factor(AccrualFactorArgs {
            annual_percentage,
            period_start: state.period_start,
            period_end: date,
            day_count_convention: self.day_count,
            full_period: false,
        })
        .expect("a valuation falls after its period starts");
        let charged = round(state.period_principal * factor, self.precision);
        let mut excess = state
            .early_interest
            .iter()
            .map(|early| early.amount)
            .sum::<Decimal>()
            - charged;

        for early in state.early_interest.iter().rev() {
            if excess <= Decimal::ZERO {
                break;
            }
            let amount = excess.min(early.amount);
            excess -= amount;
            let Some(change) = changes.get_mut(&early.date) else {
                continue;
            };
            // A principal-only transfer paid its interest separately; only the interest it counted
            // changes.
            if !early.principal_only {
                change.principal_paid += amount;
            }
            change.interest_paid -= amount;
        }
    }

    fn transactions_on(&self, date: NaiveDate) -> Vec<&'a CachedEntry> {
        self.by_date
            .get(&date)
            .into_iter()
            .flatten()
            .copied()
            .filter(|entry| entry.is_transaction())
            .collect()
    }

    fn valuation_on(&self, date: NaiveDate) -> Option<&'a CachedEntry> {
        self.by_date
            .get(&date)?
            .iter()
            .copied()
            .find(|entry| matches!(entry.kind, EntryKind::Valuation(_)))
    }

    /// A period opened on a scheduled date is a full period for the day-count convention. A period
    /// opened by a mid-period valuation is a stub.
    fn scheduled_period_start(&self, date: NaiveDate) -> bool {
        self.scheduled_dates.contains(&date)
    }

    fn is_linked(&self, entry: &CachedEntry) -> bool {
        self.linked.contains(&entry.id)
    }
}

/// Charges the principal-only interest of the period: the carried interest and the open period's
/// charge, both cleared.
fn principal_only_interest(state: &mut State) -> Decimal {
    let mut paid = state.carried_interest;
    state.carried_interest = Decimal::ZERO;

    if let Some(period_interest) = state
        .period_interest
        .filter(|interest| *interest > Decimal::ZERO)
    {
        paid += period_interest;
        state.period_interest = Some(Decimal::ZERO);
    }

    paid
}

fn day_count_convention(loan: &Loan) -> DayCountConvention {
    let text = if loan.day_count_convention.is_empty() {
        DEFAULT_DAY_COUNT_CONVENTION
    } else {
        loan.day_count_convention.as_str()
    };
    DayCountConvention::parse(text)
        .expect("a stored day-count convention is one the engine implements")
}

/// Sure's `Money::Currency.new(currency).default_precision`.
fn currency_precision(currency: &str) -> u32 {
    Money::new(Decimal::ZERO, currency)
        .currency()
        .default_precision
}
