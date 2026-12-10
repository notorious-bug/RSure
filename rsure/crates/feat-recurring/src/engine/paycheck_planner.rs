//! WS-23a: Sure's `RecurringTransaction::PaycheckPlanner` (app/models/recurring_transaction/paycheck_planner.rb).
//!
//! Slices time by the family's declared income schedule and funds every open obligation from the
//! paycheck of the window it falls due in. Only manually declared income defines paydays; detected
//! inflows never do. Cash on hand, which the leading window is judged against, is read from the
//! family's visible, report-included depository accounts (the balance engine's read API is not
//! available yet, so the sum is computed here).

use std::collections::HashMap;
use std::sync::Arc;

use chrono::{Duration, NaiveDate};
use kernel::db::Db;
use kernel::models::{
    AmountStrategy, Family, RecurrenceRule as Row, RecurringOccurrence, RecurringTransaction,
};
use kernel::money::{ExchangeError, Money};
use rust_decimal::Decimal;
use uuid::Uuid;

use super::frequency_preset::{Cadence, is_one_off};
use super::occurrence_generator::HORIZON_DAYS;

/// Sure's `Depository::TAX_ADVANTAGED_SUBTYPES`: tax-advantaged cash nobody spends rent out of.
const TAX_ADVANTAGED_DEPOSITORY_SUBTYPES: &[&str] = &["hsa"];

#[derive(Debug, thiserror::Error)]
pub enum PlannerError {
    #[error(transparent)]
    Sql(#[from] sqlx::Error),
    #[error(transparent)]
    Exchange(#[from] ExchangeError),
}

/// An open occurrence with what the planner reads from it: its series, its confirmed payments and
/// its resolved amount inputs.
#[derive(Debug, Clone)]
pub struct PlanOccurrence {
    pub occurrence: RecurringOccurrence,
    pub series: RecurringTransaction,
    pub merchant_name: Option<String>,
    /// The series is a single payment on a date (Sure's `one_off?`).
    pub one_off: bool,
    /// Sum of the occurrence's confirmed allocations.
    pub confirmed_allocated: Decimal,
    /// What the last settled cycle cost, for the `last` amount strategy.
    pub last_paid_total: Option<Decimal>,
}

impl PlanOccurrence {
    /// The later of the due date and the snooze date.
    pub fn effective_due_on(&self) -> NaiveDate {
        match self.occurrence.snoozed_until {
            Some(snoozed) => snoozed.max(self.occurrence.due_on),
            None => self.occurrence.due_on,
        }
    }

    /// The series' name, else its merchant's.
    pub fn display_name(&self) -> Option<String> {
        self.series
            .name
            .as_deref()
            .filter(|name| !name.trim().is_empty())
            .map(str::to_string)
            .or_else(|| self.merchant_name.clone())
    }

    /// Sure's `resolved_expected_amount`.
    pub fn resolved_expected_amount(&self) -> Decimal {
        if let Some(expected) = self.occurrence.expected_amount {
            return expected;
        }
        let fallback = self.series.amount;
        let amount = match self.series.amount_strategy {
            AmountStrategy::Average => self.series.expected_amount_avg.unwrap_or(fallback),
            AmountStrategy::Last => self.last_paid_total.unwrap_or(fallback),
            AmountStrategy::Fixed => fallback,
        };
        amount.abs()
    }

    /// Sure's `remaining_amount`: what the occurrence still needs, never negative.
    pub fn remaining_amount(&self) -> Decimal {
        (self.resolved_expected_amount() - self.confirmed_allocated).max(Decimal::ZERO)
    }
}

/// One obligation's slice in a period. `remaining_total` is the whole obligation the slice belongs
/// to, converted to the family currency.
#[derive(Debug, Clone)]
pub struct Item {
    pub occurrence: Arc<PlanOccurrence>,
    pub share: Decimal,
    pub remaining_total: Decimal,
    pub due_in_period: bool,
}

/// A window between two paydays (or today and the first one).
#[derive(Debug, Clone)]
pub struct Period {
    pub starts_on: NaiveDate,
    pub ends_on: NaiveDate,
    pub income: Decimal,
    pub income_sources: Vec<String>,
    pub items: Vec<Item>,
    pub due_total: Decimal,
    pub reserved_total: Decimal,
    pub obligation_total: Decimal,
    pub remaining: Decimal,
    pub leading: bool,
    pub is_final: bool,
    pub cash_on_hand: Option<Decimal>,
}

impl Period {
    /// The window before the first payday: nothing arrives in it, so what it needs must come from
    /// cash already in hand.
    pub fn bridge(&self) -> bool {
        self.leading && self.income <= Decimal::ZERO
    }

    /// A bridge window is short only when the cash cannot cover it; an unknown balance is not
    /// evidence of a shortfall.
    pub fn short(&self) -> bool {
        match (self.bridge(), self.cash_on_hand) {
            (true, Some(cash)) => self.obligation_total > cash,
            (true, None) => false,
            (false, _) => self.remaining < Decimal::ZERO,
        }
    }

    pub fn shortfall(&self) -> Decimal {
        if !self.short() {
            return Decimal::ZERO;
        }
        match (self.bridge(), self.cash_on_hand) {
            (true, Some(cash)) => self.obligation_total - cash,
            _ => -self.remaining,
        }
    }

    /// What the cash still covers once the window's bills are met; `None` when the balance is
    /// unknown or the window is not a bridge.
    pub fn cash_after_obligations(&self) -> Option<Decimal> {
        if !self.bridge() {
            return None;
        }
        self.cash_on_hand.map(|cash| cash - self.obligation_total)
    }

    /// Items due in this window, in date order.
    pub fn items_due(&self) -> Vec<&Item> {
        let mut items: Vec<&Item> = self
            .items
            .iter()
            .filter(|item| item.due_in_period)
            .collect();
        items.sort_by_key(|item| item.occurrence.effective_due_on());
        items
    }

    /// Items reserved here for later bills, in date order.
    pub fn items_reserved(&self) -> Vec<&Item> {
        let mut items: Vec<&Item> = self
            .items
            .iter()
            .filter(|item| !item.due_in_period)
            .collect();
        items.sort_by_key(|item| item.occurrence.effective_due_on());
        items
    }

    /// The item whose whole obligation is largest; the first one on a tie, as Ruby's `max_by`.
    pub fn largest_obligation(&self) -> Option<&Item> {
        let mut largest: Option<&Item> = None;
        for item in &self.items {
            match largest {
                Some(current) if item.remaining_total <= current.remaining_total => {}
                _ => largest = Some(item),
            }
        }
        largest
    }
}

/// The working state of a period while bills are apportioned.
struct Work {
    starts_on: NaiveDate,
    ends_on: NaiveDate,
    income: Decimal,
    income_sources: Vec<String>,
    items: Vec<Item>,
    leading: bool,
    is_final: bool,
}

pub struct PaycheckPlanner<'a> {
    db: &'a Db,
    family_id: Uuid,
    family_currency: String,
    today: NaiveDate,
    unconvertible_count: u32,
    upcoming: Option<Arc<Vec<PlanOccurrence>>>,
    cash_on_hand: Option<Option<Decimal>>,
}

impl<'a> PaycheckPlanner<'a> {
    pub fn new(db: &'a Db, family: &Family, today: NaiveDate) -> Self {
        Self {
            db,
            family_id: family.id,
            family_currency: family.currency.clone().unwrap_or_else(|| "USD".to_string()),
            today,
            unconvertible_count: 0,
            upcoming: None,
            cash_on_hand: None,
        }
    }

    /// Obligations or balances that could not be converted to the family currency. They are
    /// counted here and reported, never folded in as zero.
    pub fn unconvertible_count(&self) -> u32 {
        self.unconvertible_count
    }

    /// Sure's `plan`: `None` when no income schedule is declared.
    pub async fn plan(
        &mut self,
        periods_limit: usize,
    ) -> Result<Option<Vec<Period>>, PlannerError> {
        let incomes = self.upcoming_income().await?;
        if incomes.is_empty() {
            return Ok(None);
        }

        let boundaries = period_boundaries(&incomes, periods_limit, self.today);
        let mut work = self.build_periods(&boundaries, &incomes).await?;
        // A single boundary (every upcoming paycheck lands today) yields no window to spread into.
        if work.is_empty() {
            return Ok(Some(Vec::new()));
        }

        let through = work.last().map_or(self.today, |period| period.ends_on);
        let open = self.open_payable(through).await?;
        self.apportion_bills(&mut work, open).await?;

        let mut periods = Vec::with_capacity(work.len());
        for period in work {
            let due_total = sum_shares(&period.items, true);
            let reserved_total = sum_shares(&period.items, false);
            let obligation_total = due_total + reserved_total;
            let mut items = period.items;
            items.sort_by_key(|item| std::cmp::Reverse(item.share));
            let cash_on_hand = if period.leading {
                self.cash_on_hand().await?
            } else {
                None
            };
            periods.push(Period {
                starts_on: period.starts_on,
                ends_on: period.ends_on,
                income: period.income,
                income_sources: period.income_sources,
                items,
                due_total,
                reserved_total,
                obligation_total,
                remaining: period.income - obligation_total,
                leading: period.leading,
                is_final: period.is_final,
                cash_on_hand,
            });
        }
        Ok(Some(periods))
    }

    /// Every declared income series' next arrival, keyed by series id. Read from occurrences, never
    /// from `next_expected_date`.
    pub async fn next_income_by_series(
        &mut self,
    ) -> Result<HashMap<Uuid, RecurringOccurrence>, PlannerError> {
        let incomes = self.upcoming_income().await?;
        let mut next = HashMap::new();
        for income in incomes.iter() {
            next.entry(income.series.id)
                .or_insert_with(|| income.occurrence.clone());
        }
        Ok(next)
    }

    /// Declared income only: active, manual, income-typed series with an open occurrence today or
    /// later, in date order.
    async fn upcoming_income(&mut self) -> Result<Arc<Vec<PlanOccurrence>>, PlannerError> {
        if let Some(upcoming) = &self.upcoming {
            return Ok(Arc::clone(upcoming));
        }
        let rows: Vec<RecurringOccurrence> = sqlx::query_as(
            "SELECT o.* FROM recurring_occurrences o \
             JOIN recurring_transactions t ON t.id = o.recurring_transaction_id \
             WHERE o.family_id = $1 AND o.status = 'scheduled' AND t.status = 'active' \
               AND t.bill_type = 'income' AND t.manual = TRUE AND o.due_on >= $2 \
             ORDER BY o.due_on, o.id",
        )
        .bind(self.family_id)
        .bind(self.today)
        .fetch_all(self.db)
        .await?;
        let upcoming = Arc::new(load_plan_occurrences(self.db, self.family_id, rows).await?);
        self.upcoming = Some(Arc::clone(&upcoming));
        Ok(upcoming)
    }

    /// Open, outflow obligations snoozed or due through `through`, that the plan funds: not transfers
    /// into an own depository, but transfers into a debt account are bills.
    async fn open_payable(&self, through: NaiveDate) -> Result<Vec<PlanOccurrence>, PlannerError> {
        let rows: Vec<RecurringOccurrence> = sqlx::query_as(
            "SELECT o.* FROM recurring_occurrences o \
             JOIN recurring_transactions t ON t.id = o.recurring_transaction_id \
             WHERE o.family_id = $1 AND o.status = 'scheduled' AND t.status = 'active' \
               AND t.amount > 0 \
               AND (t.destination_account_id IS NULL OR t.destination_account_id IN (\
                     SELECT a.id FROM accounts a \
                     WHERE a.family_id = $1 AND a.accountable_type IN ('CreditCard', 'Loan'))) \
               AND GREATEST(o.due_on, o.snoozed_until) <= $2",
        )
        .bind(self.family_id)
        .bind(through)
        .fetch_all(self.db)
        .await?;
        let mut open = load_plan_occurrences(self.db, self.family_id, rows).await?;
        open.sort_by_key(|occurrence| (occurrence.effective_due_on(), occurrence.occurrence.id));
        Ok(open)
    }

    /// Splits the boundaries into windows and credits each paycheck to the window it opens.
    async fn build_periods(
        &mut self,
        boundaries: &[NaiveDate],
        incomes: &[PlanOccurrence],
    ) -> Result<Vec<Work>, PlannerError> {
        let mut periods = Vec::new();
        for (index, window) in boundaries.windows(2).enumerate() {
            let starts_on = window[0];
            let ends_on = window[1] - Duration::days(1);
            let arrivals: Vec<&PlanOccurrence> = incomes
                .iter()
                .filter(|income| income.occurrence.due_on == starts_on)
                .collect();

            let mut income = Decimal::ZERO;
            for arrival in &arrivals {
                let amount = arrival.resolved_expected_amount();
                income += self.convert(&arrival.occurrence.currency, amount).await?;
            }
            let mut income_sources: Vec<String> = Vec::new();
            for arrival in &arrivals {
                if let Some(name) = arrival.display_name()
                    && !income_sources.contains(&name)
                {
                    income_sources.push(name);
                }
            }

            periods.push(Work {
                starts_on,
                ends_on,
                income,
                income_sources,
                items: Vec::new(),
                leading: index == 0,
                is_final: false,
            });
        }
        if let Some(last) = periods.last_mut() {
            last.is_final = true;
        }
        Ok(periods)
    }

    /// Each obligation is funded by the paycheck of the window it falls due in. Only what that
    /// paycheck cannot cover cascades backward into earlier windows as reserves, nearest paycheck
    /// first. Overflow no earlier paycheck can absorb lands on the earliest one, so the shortfall
    /// shows now rather than the week the bill arrives.
    async fn apportion_bills(
        &mut self,
        periods: &mut [Work],
        open: Vec<PlanOccurrence>,
    ) -> Result<(), PlannerError> {
        let mut available: Vec<Decimal> = periods.iter().map(|period| period.income).collect();
        let first_start = periods
            .first()
            .map_or(self.today, |period| period.starts_on);

        for occurrence in open {
            let remaining = self
                .convert(
                    &occurrence.occurrence.currency,
                    occurrence.remaining_amount(),
                )
                .await?;
            if remaining <= Decimal::ZERO {
                continue;
            }

            // A snoozed bill falls due on the date it was snoozed to. A past-due one lands whole in
            // the leading window, since every share of it is already owed.
            let effective_due = occurrence.effective_due_on().max(first_start);
            let Some(home) = periods.iter().position(|period| {
                effective_due >= period.starts_on && effective_due <= period.ends_on
            }) else {
                continue;
            };

            let occurrence = Arc::new(occurrence);
            let mut funded = remaining.min(available[home].max(Decimal::ZERO));
            let mut uncovered = remaining - funded;

            // Earlier paychecks, nearest first. The earliest takes whatever the others could not.
            let sources: Vec<usize> = (0..home)
                .filter(|&index| periods[index].income > Decimal::ZERO)
                .rev()
                .collect();
            let earliest = sources.last().copied();
            for index in sources {
                if uncovered <= Decimal::ZERO {
                    break;
                }
                let take = if Some(index) == earliest {
                    uncovered
                } else {
                    uncovered.min(available[index].max(Decimal::ZERO))
                };
                if take <= Decimal::ZERO {
                    continue;
                }
                available[index] -= take;
                uncovered -= take;
                periods[index].items.push(Item {
                    occurrence: Arc::clone(&occurrence),
                    share: take,
                    remaining_total: remaining,
                    due_in_period: false,
                });
            }

            // With no earlier paycheck to lean on, the bill's own window carries all of it.
            if uncovered > Decimal::ZERO {
                funded += uncovered;
            }
            available[home] -= funded;
            periods[home].items.push(Item {
                occurrence,
                share: funded,
                remaining_total: remaining,
                due_in_period: true,
            });
        }
        Ok(())
    }

    /// The family's own deposit accounts that are visible and included in reports, minus the
    /// tax-advantaged ones. `None` when there is nothing to read or a balance cannot be converted:
    /// zero would assert the user is broke.
    async fn cash_on_hand(&mut self) -> Result<Option<Decimal>, PlannerError> {
        if let Some(cached) = self.cash_on_hand {
            return Ok(cached);
        }

        let accounts: Vec<(Option<Decimal>, Option<String>)> = sqlx::query_as(
            "SELECT a.balance, a.currency FROM accounts a \
             WHERE a.family_id = $1 AND a.status IN ('draft', 'active') \
               AND a.exclude_from_reports = FALSE AND a.accountable_type = 'Depository' \
               AND NOT EXISTS (SELECT 1 FROM depositories d \
                 WHERE d.id = a.accountable_id AND d.subtype = ANY($2))",
        )
        .bind(self.family_id)
        .bind(
            TAX_ADVANTAGED_DEPOSITORY_SUBTYPES
                .iter()
                .map(|subtype| (*subtype).to_string())
                .collect::<Vec<String>>(),
        )
        .fetch_all(self.db)
        .await?;

        let total = if accounts.is_empty() {
            None
        } else {
            let mut sum = Decimal::ZERO;
            let mut known = true;
            for (balance, currency) in accounts {
                let converted = match (balance, currency) {
                    (Some(balance), Some(currency)) => self.convert_opt(&currency, balance).await?,
                    _ => None,
                };
                match converted {
                    Some(amount) => sum += amount,
                    None => known = false,
                }
            }
            known.then_some(sum)
        };

        self.cash_on_hand = Some(total);
        Ok(total)
    }

    /// Converts an amount into the family currency. An amount with no usable rate is counted and
    /// reads as zero, so the caller can tell it is unconvertible through `unconvertible_count`.
    async fn convert(&mut self, currency: &str, amount: Decimal) -> Result<Decimal, PlannerError> {
        Ok(self
            .convert_opt(currency, amount)
            .await?
            .unwrap_or(Decimal::ZERO))
    }

    async fn convert_opt(
        &mut self,
        currency: &str,
        amount: Decimal,
    ) -> Result<Option<Decimal>, PlannerError> {
        let Ok(money) = Money::try_new(amount, currency) else {
            self.unconvertible_count += 1;
            return Ok(None);
        };
        match money
            .exchange_to(self.db, &self.family_currency, self.today, None)
            .await
        {
            Ok(converted) => Ok(Some(converted.amount())),
            Err(ExchangeError::Conversion(_)) => {
                self.unconvertible_count += 1;
                Ok(None)
            }
            Err(error) => Err(error.into()),
        }
    }
}

fn sum_shares(items: &[Item], due: bool) -> Decimal {
    items
        .iter()
        .filter(|item| item.due_in_period == due)
        .map(|item| item.share)
        .sum()
}

/// Today up to the first paycheck is its own window, then one per paycheck. A one-off payday gets
/// a window of its own that stops at the horizon obligations are materialized through.
fn period_boundaries(
    incomes: &[PlanOccurrence],
    periods_limit: usize,
    today: NaiveDate,
) -> Vec<NaiveDate> {
    let mut dates: Vec<NaiveDate> = Vec::new();
    for income in incomes {
        if !dates.contains(&income.occurrence.due_on) {
            dates.push(income.occurrence.due_on);
        }
    }
    dates.truncate(periods_limit + 1);

    let mut boundaries = vec![today];
    for date in &dates {
        if !boundaries.contains(date) {
            boundaries.push(*date);
        }
    }

    if let Some(&last) = dates.last()
        && dates.len() <= periods_limit
        && one_off_payday(incomes, last)
    {
        let materialized_through = today + Duration::days(HORIZON_DAYS);
        boundaries.push(materialized_through.max(last + Duration::days(1)));
    }

    boundaries.truncate(periods_limit + 2);
    boundaries
}

fn one_off_payday(incomes: &[PlanOccurrence], date: NaiveDate) -> bool {
    incomes
        .iter()
        .filter(|income| income.occurrence.due_on == date)
        .all(|income| income.one_off)
}

/// Joins occurrence rows with their series, merchants, rules, confirmed payments and the last
/// settled cycle's cost.
async fn load_plan_occurrences(
    db: &Db,
    family_id: Uuid,
    rows: Vec<RecurringOccurrence>,
) -> Result<Vec<PlanOccurrence>, PlannerError> {
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let series_ids: Vec<Uuid> = {
        let mut ids: Vec<Uuid> = rows
            .iter()
            .map(|row| row.recurring_transaction_id)
            .collect();
        ids.sort();
        ids.dedup();
        ids
    };
    let occurrence_ids: Vec<Uuid> = rows.iter().map(|row| row.id).collect();

    let series: Vec<RecurringTransaction> = sqlx::query_as(
        "SELECT * FROM recurring_transactions WHERE family_id = $1 AND id = ANY($2)",
    )
    .bind(family_id)
    .bind(&series_ids)
    .fetch_all(db)
    .await?;
    let rules: Vec<Row> = sqlx::query_as(
        "SELECT * FROM recurrence_rules WHERE recurring_transaction_id = ANY($1) \
         ORDER BY recurring_transaction_id, position",
    )
    .bind(&series_ids)
    .fetch_all(db)
    .await?;
    let merchant_ids: Vec<Uuid> = series.iter().filter_map(|row| row.merchant_id).collect();
    let merchants: Vec<(Uuid, String)> =
        sqlx::query_as("SELECT id, name FROM merchants WHERE id = ANY($1)")
            .bind(&merchant_ids)
            .fetch_all(db)
            .await?;
    let sums: Vec<(Uuid, Decimal)> = sqlx::query_as(
        "SELECT recurring_occurrence_id, SUM(allocated_amount) FROM recurring_allocations \
         WHERE state = 'confirmed' AND recurring_occurrence_id = ANY($1) \
         GROUP BY recurring_occurrence_id",
    )
    .bind(&occurrence_ids)
    .fetch_all(db)
    .await?;

    let series_by_id: HashMap<Uuid, RecurringTransaction> =
        series.into_iter().map(|row| (row.id, row)).collect();
    let merchant_by_id: HashMap<Uuid, String> = merchants.into_iter().collect();
    let sums_by_id: HashMap<Uuid, Decimal> = sums.into_iter().collect();

    let mut loaded = Vec::with_capacity(rows.len());
    for row in rows {
        let Some(series) = series_by_id.get(&row.recurring_transaction_id) else {
            continue;
        };
        let series_rules: Vec<Row> = rules
            .iter()
            .filter(|rule| rule.recurring_transaction_id == series.id)
            .cloned()
            .collect();
        let last_paid_total =
            if series.amount_strategy == AmountStrategy::Last && row.expected_amount.is_none() {
                last_paid_total(db, series.id, row.due_on).await?
            } else {
                None
            };
        loaded.push(PlanOccurrence {
            confirmed_allocated: sums_by_id.get(&row.id).copied().unwrap_or(Decimal::ZERO),
            one_off: is_one_off(&Cadence::from_row(series, &series_rules)),
            merchant_name: series
                .merchant_id
                .and_then(|id| merchant_by_id.get(&id).cloned()),
            series: series.clone(),
            occurrence: row,
            last_paid_total,
        });
    }
    Ok(loaded)
}

/// Sure's `last_paid_total`: the confirmed total of the latest paid cycle before `due_on`, when
/// positive.
async fn last_paid_total(
    db: &Db,
    series_id: Uuid,
    due_on: NaiveDate,
) -> Result<Option<Decimal>, sqlx::Error> {
    let total: Option<Decimal> = sqlx::query_scalar(
        "SELECT (SELECT COALESCE(SUM(a.allocated_amount), 0) FROM recurring_allocations a \
                 WHERE a.recurring_occurrence_id = p.id AND a.state = 'confirmed') \
         FROM recurring_occurrences p \
         WHERE p.recurring_transaction_id = $1 AND p.status = 'paid' AND p.due_on < $2 \
         ORDER BY p.due_on DESC LIMIT 1",
    )
    .bind(series_id)
    .bind(due_on)
    .fetch_optional(db)
    .await?
    .flatten();
    Ok(total.filter(|total| *total > Decimal::ZERO))
}
