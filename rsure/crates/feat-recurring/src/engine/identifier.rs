//! WS-23a: identifier (see plan/workstreams/WS-23-recurring-bills.md for the Sure file it ports).
//!
//! Sure's `RecurringTransaction::Identifier`: finds repeating charges in a family's recent entries,
//! claims the existing series they belong to (or creates a `suggested` one), refreshes the
//! variance and cadence of detected series, and refreshes manual series from their matches.
//!
//! "Today" and "now" come from the [`Clock`] the caller passes in; nothing reads the system clock.

use std::collections::HashMap;

use chrono::{Datelike, Duration, Months, NaiveDate};
use kernel::db::Db;
use kernel::models::{
    Account, AmountStrategy, BillType, EndMode, Frequency, RecurrenceRule as Row, RecurringStatus,
    RecurringTransaction, WeekendAdjust,
};
use rust_decimal::Decimal;
use thiserror::Error;
use uuid::Uuid;

use super::classifier::{ClusterEntry, classify};
use super::occurrence_generator::{
    Clock, GenerateError, OccurrenceGenerator, after_schedule_change,
};
use super::recurrence_rule::LAST;
use super::schedule::{DAY_MATCH_TOLERANCE, Schedule, ScheduleError};
use super::series::{matcher_name, reference_only, schedule_pinned, scopes};
use super::series_create::{
    self, SeriesError, amount_in_default_band, dedup_amount_key, next_expected_date_after,
};

/// Sure's `DEFAULT_TOLERANCE_PCT` (7.5 percent): amounts within it of a cluster's running mean are
/// one obligation.
const TOLERANCE_FRACTION: Decimal = Decimal::from_parts(75, 0, 0, false, 3);

/// `MINIMUM_CANDIDATE_AMOUNT`: sub-dollar patterns are never offered.
const MINIMUM_CANDIDATE_AMOUNT: Decimal = Decimal::ONE;

/// `NON_BILLABLE_ACCOUNTABLE_TYPES`.
const NON_BILLABLE_ACCOUNTABLE_TYPES: [&str; 2] = ["Investment", "Crypto"];

/// `Transaction::TRANSFER_KINDS`.
const TRANSFER_KINDS: [&str; 4] = [
    "funds_movement",
    "cc_payment",
    "loan_payment",
    "investment_contribution",
];

/// Which side of the ledger a bill candidate is read from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sign {
    Outflow,
    Inflow,
}

#[derive(Debug, Error)]
pub enum IdentifierError {
    #[error(transparent)]
    Sql(#[from] sqlx::Error),
    #[error(transparent)]
    Series(#[from] SeriesError),
    #[error(transparent)]
    Schedule(#[from] ScheduleError),
    #[error(transparent)]
    Generate(#[from] GenerateError),
}

/// One transaction entry with the columns detection reads.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct Observed {
    pub id: Uuid,
    pub account_id: Uuid,
    pub currency: String,
    pub amount: Decimal,
    pub date: NaiveDate,
    pub name: String,
    pub merchant_id: Option<Uuid>,
    pub category_id: Option<Uuid>,
}

/// A detected pattern: one amount cluster of one merchant or name on one account.
#[derive(Debug, Clone)]
pub struct Pattern {
    pub name: Option<String>,
    pub merchant_id: Option<Uuid>,
    pub currency: String,
    pub account_id: Uuid,
    /// The most recent charge: the current price.
    pub amount: Decimal,
    pub expected_amount_min: Decimal,
    pub expected_amount_max: Decimal,
    pub expected_amount_avg: Decimal,
    pub expected_day_of_month: i32,
    pub last_occurrence_date: NaiveDate,
    pub occurrence_count: i32,
    pub entries: Vec<Observed>,
}

/// A payday source offered as an income series.
#[derive(Debug, Clone)]
pub struct IncomeCandidate {
    pub name: Option<String>,
    pub merchant_id: Option<Uuid>,
    pub currency: String,
    pub account_id: Uuid,
    pub amount: Decimal,
    pub expected_amount_avg: Decimal,
    pub last_occurrence_date: NaiveDate,
    pub occurrence_count: usize,
    pub entries: Vec<Observed>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Subject {
    Merchant(Uuid),
    Name(Option<String>),
}

/// `[identifier, currency, account_id, destination_account_id]`: the key claiming looks series up by.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Identity {
    subject: Subject,
    currency: String,
    account_id: Option<Uuid>,
    destination: Option<Uuid>,
}

/// The grouping key of entries: `[identifier, currency, account_id]`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct GroupKey {
    subject: Subject,
    currency: String,
    account_id: Uuid,
}

pub struct Identifier<'a> {
    db: &'a Db,
    family_id: Uuid,
    clock: Clock,
    claimed_series_ids: Vec<Uuid>,
    /// Rules batch-loaded for the series a run will refresh, as Sure preloads `recurrence_rules`.
    preloaded_rules: HashMap<Uuid, Vec<Row>>,
}

impl<'a> Identifier<'a> {
    pub fn new(db: &'a Db, family_id: Uuid, clock: Clock) -> Self {
        Self {
            db,
            family_id,
            clock,
            claimed_series_ids: Vec::new(),
            preloaded_rules: HashMap::new(),
        }
    }

    /// The series the last [`Identifier::identify_recurring_patterns`] attributed charges to.
    pub fn claimed_series_ids(&self) -> &[Uuid] {
        &self.claimed_series_ids
    }

    /// Sure's `candidate_patterns`: recurring-shaped patterns not already covered by a series, for
    /// the add-dialog picker. Two consistent occurrences are enough to offer one.
    pub async fn candidate_patterns(
        &self,
        sign: Sign,
        min_occurrences: usize,
    ) -> Result<Vec<Pattern>, IdentifierError> {
        let wanted_negative = sign == Sign::Inflow;
        let series = scopes::for_family(self.db, self.family_id).await?;
        let index = index_by_identity(&series);
        let patterns = self.collect_patterns(min_occurrences).await?;

        Ok(patterns
            .into_iter()
            .filter(|pattern| {
                let negative = pattern.amount < Decimal::ZERO;
                if negative != wanted_negative {
                    return false;
                }
                if pattern.expected_amount_avg.abs() < MINIMUM_CANDIDATE_AMOUNT {
                    return false;
                }
                let candidates = index
                    .get(&pattern_identity(pattern))
                    .map_or(&[][..], Vec::as_slice);
                nearest_within_tolerance(&series, candidates, pattern.expected_amount_avg).is_none()
            })
            .collect())
    }

    /// Sure's `income_source_candidates`: payday sources, grouped by source rather than amount, so a
    /// variable paycheck is found. Sources already declared as income are skipped.
    pub async fn income_source_candidates(
        &self,
        lookback_days: i64,
        min_occurrences: usize,
    ) -> Result<Vec<IncomeCandidate>, IdentifierError> {
        let series = scopes::for_family(self.db, self.family_id).await?;
        let declared_income: Vec<&RecurringTransaction> = series
            .iter()
            .filter(|row| row.bill_type == BillType::Income)
            .collect();

        let since = self.clock.today - Duration::days(lookback_days);
        let inflows: Vec<Observed> = self
            .billable_entries(since)
            .await?
            .into_iter()
            .filter(|entry| entry.amount < Decimal::ZERO)
            .collect();

        let mut candidates = Vec::new();
        for (key, group) in group_entries(inflows) {
            if group.len() < min_occurrences {
                continue;
            }
            let average = sum_abs(&group) / count(group.len());
            if average < MINIMUM_CANDIDATE_AMOUNT {
                continue;
            }
            if claimed_income_source(&declared_income, &key) {
                continue;
            }
            let last = last_occurrence(&group);
            candidates.push(IncomeCandidate {
                name: name_of(&key.subject),
                merchant_id: merchant_of(&key.subject),
                currency: key.currency,
                account_id: key.account_id,
                amount: last.amount,
                expected_amount_avg: -average,
                last_occurrence_date: last.date,
                occurrence_count: group.len(),
                entries: group,
            });
        }
        candidates.sort_by_key(|candidate| std::cmp::Reverse(sum_abs(&candidate.entries)));
        Ok(candidates)
    }

    /// Sure's `identify_recurring_patterns`: claims or creates a series for every pattern with three
    /// occurrences, then refreshes the manual series. Returns the pattern count.
    pub async fn identify_recurring_patterns(&mut self) -> Result<usize, IdentifierError> {
        self.claimed_series_ids.clear();
        let patterns = self.collect_patterns(3).await?;

        let mut series = scopes::for_family(self.db, self.family_id).await?;
        let mut index = index_by_identity(&series);
        self.preload_series_to_refresh(&patterns, &series, &index)
            .await?;

        for pattern in &patterns {
            let identity = pattern_identity(pattern);
            let candidates = index.get(&identity).cloned().unwrap_or_default();
            let claimed =
                nearest_within_tolerance(&series, &candidates, pattern.expected_amount_avg);

            if let Some(slot) = claimed {
                let row = series[slot].clone();
                // Manual rows are refreshed by the variance pass, ended rows are the user's
                // tombstones, and a reference-only series is tracked by its note alone.
                if row.manual || row.status == RecurringStatus::Ended || reference_only(&row) {
                    continue;
                }
                series[slot] = self.update_claimed_series(row, pattern).await?;
                continue;
            }

            let scoped = !candidates.is_empty();
            match self.create_suggested_series(pattern, scoped).await {
                Ok(created) => {
                    self.claimed_series_ids.push(created.id);
                    index.entry(identity).or_default().push(series.len());
                    series.push(created);
                }
                Err(IdentifierError::Series(SeriesError::RecordNotUnique)) => {
                    // Another process created the same identity between the load and the insert.
                    let Some(racer) = self.find_racer(pattern, scoped).await? else {
                        continue;
                    };
                    if racer.manual
                        || racer.status == RecurringStatus::Ended
                        || reference_only(&racer)
                    {
                        continue;
                    }
                    self.update_claimed_series(racer, pattern).await?;
                }
                Err(error) => return Err(error),
            }
        }

        self.update_manual_recurring_transactions().await?;
        Ok(patterns.len())
    }

    /// Sure's `update_manual_recurring_transactions`: refreshes the variance, the dates and the
    /// category of each active manual series from its matching entries over six months. Transfer
    /// rows (with a destination account) are skipped.
    pub async fn update_manual_recurring_transactions(&self) -> Result<(), IdentifierError> {
        let manual: Vec<RecurringTransaction> = sqlx::query_as(
            "SELECT * FROM recurring_transactions \
             WHERE family_id = $1 AND manual AND status = 'active' AND destination_account_id IS NULL \
             ORDER BY created_at, id",
        )
        .bind(self.family_id)
        .fetch_all(self.db)
        .await?;
        if manual.is_empty() {
            return Ok(());
        }

        let rules = self.rules_by_series(&manual).await?;
        let matches = self
            .matching_entries_by_manual_series(&manual, &rules)
            .await?;

        for mut row in manual {
            let entries = matches.get(&row.id).map_or(&[][..], Vec::as_slice);
            if entries.is_empty() {
                continue;
            }
            let amounts: Vec<Decimal> = entries.iter().map(|entry| entry.amount).collect();
            let last = last_occurrence(entries);
            let minimum = amounts.iter().copied().min().unwrap_or(Decimal::ZERO);
            let maximum = amounts.iter().copied().max().unwrap_or(Decimal::ZERO);
            let average: Decimal = amounts.iter().copied().sum::<Decimal>() / count(amounts.len());
            let schedule = Schedule::from_row(&row, rule_slice(&rules, row.id))?;
            let next = schedule
                .next_occurrence_after(last.date)?
                .unwrap_or(row.next_expected_date);
            let last_date = last.date;
            let category = modal_category(entries);

            row.expected_amount_min = Some(minimum);
            row.expected_amount_max = Some(maximum);
            row.expected_amount_avg = Some(average);
            row.occurrence_count = i32_of(amounts.len());
            row.last_occurrence_date = last_date;
            row.next_expected_date = next;
            row.updated_at = self.clock.now;
            sqlx::query(
                "UPDATE recurring_transactions SET expected_amount_min = $2, expected_amount_max = $3, \
                   expected_amount_avg = $4, occurrence_count = $5, last_occurrence_date = $6, \
                   next_expected_date = $7, updated_at = $8 WHERE id = $1",
            )
            .bind(row.id)
            .bind(minimum)
            .bind(maximum)
            .bind(average)
            .bind(row.occurrence_count)
            .bind(row.last_occurrence_date)
            .bind(row.next_expected_date)
            .bind(row.updated_at)
            .execute(self.db)
            .await?;

            self.fill_blank_category(&mut row, category).await?;
        }
        Ok(())
    }

    /// Sure's `collect_patterns`: three months of billable entries, grouped by merchant or name,
    /// account and currency, clustered by amount. A cluster is a pattern when it has enough
    /// occurrences, its last one is within 45 days and its days of the month agree.
    async fn collect_patterns(
        &self,
        min_occurrences: usize,
    ) -> Result<Vec<Pattern>, IdentifierError> {
        let since = self.months_ago(3);
        let stale_before = self.clock.today - Duration::days(45);
        let mut patterns = Vec::new();

        for (key, entries) in group_entries(self.billable_entries(since).await?) {
            for cluster in cluster_by_amount(entries) {
                if cluster.len() < min_occurrences {
                    continue;
                }
                let last = last_occurrence(&cluster);
                if last.date < stale_before {
                    continue;
                }
                let mut days: Vec<i64> = cluster.iter().map(|e| i64::from(e.date.day())).collect();
                days.sort_unstable();
                if !days_cluster_together(&days) {
                    continue;
                }

                let amounts: Vec<Decimal> = cluster.iter().map(|e| e.amount).collect();
                let total: Decimal = amounts.iter().copied().sum();
                patterns.push(Pattern {
                    name: name_of(&key.subject),
                    merchant_id: merchant_of(&key.subject),
                    currency: key.currency.clone(),
                    account_id: key.account_id,
                    amount: last.amount,
                    expected_amount_min: amounts.iter().copied().min().unwrap_or(Decimal::ZERO),
                    expected_amount_max: amounts.iter().copied().max().unwrap_or(Decimal::ZERO),
                    expected_amount_avg: total / count(amounts.len()),
                    expected_day_of_month: i32::try_from(calculate_expected_day(&days))
                        .unwrap_or(1),
                    last_occurrence_date: last.date,
                    occurrence_count: i32_of(cluster.len()),
                    entries: cluster,
                });
            }
        }
        Ok(patterns)
    }

    /// Billable entries since `since`: transaction entries of accounts other than investment and
    /// crypto, excluding transfer kinds. Sure's `family.entries` joined to `transactions`.
    async fn billable_entries(&self, since: NaiveDate) -> Result<Vec<Observed>, IdentifierError> {
        let rows = sqlx::query_as(
            "SELECT e.id, e.account_id, e.currency, e.amount, e.date, e.name, \
                    t.merchant_id, t.category_id \
             FROM entries e \
               JOIN accounts a ON a.id = e.account_id \
               JOIN transactions t ON t.id = e.entryable_id \
             WHERE a.family_id = $1 \
               AND e.entryable_type = 'Transaction' \
               AND (a.accountable_type IS NULL OR a.accountable_type NOT IN ($2, $3)) \
               AND e.date >= $4 \
               AND t.kind::text NOT IN ($5, $6, $7, $8) \
             ORDER BY e.date, e.id",
        )
        .bind(self.family_id)
        .bind(NON_BILLABLE_ACCOUNTABLE_TYPES[0])
        .bind(NON_BILLABLE_ACCOUNTABLE_TYPES[1])
        .bind(since)
        .bind(TRANSFER_KINDS[0])
        .bind(TRANSFER_KINDS[1])
        .bind(TRANSFER_KINDS[2])
        .bind(TRANSFER_KINDS[3])
        .fetch_all(self.db)
        .await?;
        Ok(rows)
    }

    /// Entries that match each manual series, over six months. Each list is newest first, as Sure
    /// orders it.
    async fn matching_entries_by_manual_series(
        &self,
        manual: &[RecurringTransaction],
        rules: &HashMap<Uuid, Vec<Row>>,
    ) -> Result<HashMap<Uuid, Vec<Observed>>, IdentifierError> {
        let lookback = self.months_ago(6);
        let mut currencies: Vec<String> = manual.iter().map(|row| row.currency.clone()).collect();
        currencies.sort();
        currencies.dedup();
        let mut account_ids: Vec<Uuid> = manual.iter().filter_map(|row| row.account_id).collect();
        account_ids.sort();
        account_ids.dedup();
        // Legacy rows without an account can match any account of the family, so the account
        // filter applies only when every row names one.
        let filter_accounts =
            !account_ids.is_empty() && manual.iter().all(|row| row.account_id.is_some());

        let entries: Vec<Observed> = sqlx::query_as(
            "SELECT e.id, e.account_id, e.currency, e.amount, e.date, e.name, \
                    t.merchant_id, t.category_id \
             FROM entries e \
               JOIN accounts a ON a.id = e.account_id \
               JOIN transactions t ON t.id = e.entryable_id \
             WHERE a.family_id = $1 \
               AND e.entryable_type = 'Transaction' \
               AND e.currency = ANY($2) \
               AND e.date >= $3 \
               AND (NOT $4 OR e.account_id = ANY($5)) \
             ORDER BY e.date DESC, e.id",
        )
        .bind(self.family_id)
        .bind(&currencies)
        .bind(lookback)
        .bind(filter_accounts)
        .bind(&account_ids)
        .fetch_all(self.db)
        .await?;

        let mut matches = HashMap::new();
        for row in manual {
            let mut found = Vec::new();
            if !reference_only(row) {
                let schedule = Schedule::from_row(row, rule_slice(rules, row.id))?;
                for entry in &entries {
                    if manual_matches_entry(row, &schedule, entry)? {
                        found.push(entry.clone());
                    }
                }
            }
            matches.insert(row.id, found);
        }
        Ok(matches)
    }

    /// Sure's `update_claimed_series`: refreshes the cadence and variance of a detected series. The
    /// amount and status are left to the price-change pass, and a pinned schedule keeps its due day.
    async fn update_claimed_series(
        &mut self,
        mut row: RecurringTransaction,
        pattern: &Pattern,
    ) -> Result<RecurringTransaction, IdentifierError> {
        self.claimed_series_ids.push(row.id);
        let previous = row.clone();
        row.last_occurrence_date = pattern.last_occurrence_date;

        let mut rules = self.rules_of(row.id).await?;
        // The write below changes the rules, so a later claim of this series reads them afresh.
        self.preloaded_rules.remove(&row.id);
        let mut rule_changed = false;
        if !schedule_pinned(&row) {
            row.expected_day_of_month = pattern.expected_day_of_month;
            rule_changed = self
                .sync_monthly_rule_day(&mut rules, pattern.expected_day_of_month)
                .await?;
        }
        let day_changed = row.expected_day_of_month != previous.expected_day_of_month;

        let schedule = Schedule::from_row(&row, &rules)?;
        row.next_expected_date = schedule
            .next_occurrence_after(pattern.last_occurrence_date)?
            .unwrap_or(row.next_expected_date);
        row.occurrence_count = pattern.occurrence_count;
        row.expected_amount_min = Some(pattern.expected_amount_min);
        row.expected_amount_max = Some(pattern.expected_amount_max);
        row.expected_amount_avg = Some(pattern.expected_amount_avg);
        row.updated_at = self.clock.now;

        sqlx::query(
            "UPDATE recurring_transactions SET last_occurrence_date = $2, \
               expected_day_of_month = $3, next_expected_date = $4, occurrence_count = $5, \
               expected_amount_min = $6, expected_amount_max = $7, expected_amount_avg = $8, \
               updated_at = $9 WHERE id = $1",
        )
        .bind(row.id)
        .bind(row.last_occurrence_date)
        .bind(row.expected_day_of_month)
        .bind(row.next_expected_date)
        .bind(row.occurrence_count)
        .bind(pattern.expected_amount_min)
        .bind(pattern.expected_amount_max)
        .bind(pattern.expected_amount_avg)
        .bind(row.updated_at)
        .execute(self.db)
        .await?;

        // A changed due day reshapes the occurrences: Sure regenerates them after commit. A rule
        // moved on its own is regenerated explicitly.
        if day_changed || rule_changed {
            let mut conn = self.db.acquire().await?;
            if day_changed {
                after_schedule_change(&mut conn, &previous, &row, &rules, self.clock).await?;
            } else {
                OccurrenceGenerator::new(&row, &rules)?
                    .regenerate_future(&mut conn, self.clock, None, None)
                    .await?;
            }
        }

        if row.category_id.is_none() && row.bill_type != BillType::Income {
            let classification = classify(
                &pattern_name(pattern),
                &cluster_entries(&pattern.entries),
                None,
            );
            self.fill_blank_category(&mut row, classification.category_id)
                .await?;
        }
        Ok(row)
    }

    /// Sure's `sync_monthly_rule_day`: a detected due day moves a single monthly rule with it.
    /// Returns whether the rule changed.
    async fn sync_monthly_rule_day(
        &self,
        rules: &mut [Row],
        day: i32,
    ) -> Result<bool, IdentifierError> {
        let [rule] = rules else {
            return Ok(false);
        };
        if rule.frequency != Frequency::Monthly || rule.interval != 1 {
            return Ok(false);
        }
        let Some(current) = rule.day_of_month else {
            return Ok(false);
        };
        if current == LAST || current == day {
            return Ok(false);
        }
        sqlx::query("UPDATE recurrence_rules SET day_of_month = $2, updated_at = $3 WHERE id = $1")
            .bind(rule.id)
            .bind(day)
            .bind(self.clock.now)
            .execute(self.db)
            .await?;
        rule.day_of_month = Some(day);
        rule.updated_at = self.clock.now;
        Ok(true)
    }

    /// Sure's `create_suggested_series`: a new `suggested` series for an unclaimed pattern.
    async fn create_suggested_series(
        &self,
        pattern: &Pattern,
        scoped: bool,
    ) -> Result<RecurringTransaction, IdentifierError> {
        let account = self.account(pattern.account_id).await?;
        let classification = classify(
            &pattern_name(pattern),
            &cluster_entries(&pattern.entries),
            account.as_ref(),
        );
        let income = pattern.amount < Decimal::ZERO;
        let identity = identity_conditions(pattern, scoped);
        let next_expected_date =
            next_expected_date_after(pattern.last_occurrence_date, pattern.expected_day_of_month)?
                .unwrap_or(pattern.last_occurrence_date);

        let mut row = RecurringTransaction {
            id: Uuid::new_v4(),
            account_id: identity.account_id,
            amount: pattern.amount,
            amount_strategy: AmountStrategy::Fixed,
            amount_tolerance_pct: Decimal::new(75, 1),
            anchor_date: None,
            autopay: !income && classification.autopay,
            bill_type: if income {
                BillType::Income
            } else {
                classification.bill_type
            },
            cancelled_on: None,
            category_id: if income {
                None
            } else {
                classification.category_id
            },
            created_at: self.clock.now,
            currency: identity.currency,
            declared_on: None,
            dedup_scope: identity.dedup_scope,
            destination_account_id: None,
            end_after_count: None,
            end_mode: EndMode::Never,
            end_on: None,
            expected_amount_avg: Some(pattern.expected_amount_avg),
            expected_amount_max: Some(pattern.expected_amount_max),
            expected_amount_min: Some(pattern.expected_amount_min),
            expected_day_of_month: pattern.expected_day_of_month,
            family_id: self.family_id,
            holiday_calendar: None,
            last_occurrence_date: pattern.last_occurrence_date,
            manual: false,
            match_days_early: 2,
            match_days_late: 7,
            matcher_hints: match &identity.name {
                Some(detected) => serde_json::json!({ "detected_name": detected }),
                None => serde_json::json!({}),
            },
            merchant_id: identity.merchant_id,
            name: identity.name,
            next_expected_date,
            notes: None,
            notify_days_before: None,
            occurrence_count: pattern.occurrence_count,
            overdue_grace_days: None,
            payment_url: None,
            renews_on: None,
            replaced_by_id: None,
            status: RecurringStatus::Suggested,
            trial_ends_on: None,
            upcoming_window_days: None,
            updated_at: self.clock.now,
            weekend_adjust: WeekendAdjust::None,
        };
        series_create::create(self.db, self.clock, &mut row, &[]).await?;
        Ok(row)
    }

    /// The series another process created for the same identity, as Sure's `find_by` after a
    /// `RecordNotUnique`.
    async fn find_racer(
        &self,
        pattern: &Pattern,
        scoped: bool,
    ) -> Result<Option<RecurringTransaction>, IdentifierError> {
        let identity = identity_conditions(pattern, scoped);
        let row = sqlx::query_as(
            "SELECT * FROM recurring_transactions \
             WHERE family_id = $1 AND currency = $2 \
               AND account_id IS NOT DISTINCT FROM $3 \
               AND merchant_id IS NOT DISTINCT FROM $4 \
               AND name IS NOT DISTINCT FROM $5 \
               AND dedup_scope = $6 \
             ORDER BY created_at, id LIMIT 1",
        )
        .bind(self.family_id)
        .bind(identity.currency)
        .bind(identity.account_id)
        .bind(identity.merchant_id)
        .bind(identity.name)
        .bind(identity.dedup_scope)
        .fetch_optional(self.db)
        .await?;
        Ok(row)
    }

    /// Sure's `fill_blank_category`: a series with no category takes a category of its transactions,
    /// once. Income stays uncategorised, and the update runs only while the column is still blank.
    async fn fill_blank_category(
        &self,
        row: &mut RecurringTransaction,
        category_id: Option<Uuid>,
    ) -> Result<(), IdentifierError> {
        let Some(category_id) = category_id else {
            return Ok(());
        };
        if row.category_id.is_some() || row.bill_type == BillType::Income {
            return Ok(());
        }
        let owned: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM categories WHERE id = $1 AND family_id = $2)",
        )
        .bind(category_id)
        .bind(self.family_id)
        .fetch_one(self.db)
        .await?;
        if !owned {
            return Ok(());
        }
        let filled = sqlx::query(
            "UPDATE recurring_transactions SET category_id = $2, updated_at = $3 \
             WHERE id = $1 AND category_id IS NULL",
        )
        .bind(row.id)
        .bind(category_id)
        .bind(self.clock.now)
        .execute(self.db)
        .await?
        .rows_affected();
        if filled == 1 {
            row.category_id = Some(category_id);
        }
        Ok(())
    }

    async fn rules_of(&self, series_id: Uuid) -> Result<Vec<Row>, IdentifierError> {
        if let Some(rules) = self.preloaded_rules.get(&series_id) {
            return Ok(rules.clone());
        }
        let rows = sqlx::query_as(
            "SELECT * FROM recurrence_rules WHERE recurring_transaction_id = $1 ORDER BY position",
        )
        .bind(series_id)
        .fetch_all(self.db)
        .await?;
        Ok(rows)
    }

    /// Sure's `preload_series_to_refresh`: batch-loads the rules of only the series this run will
    /// refresh, not the manual or ended rows that stay in the index purely for claiming. A series
    /// missed here just loads lazily.
    async fn preload_series_to_refresh(
        &mut self,
        patterns: &[Pattern],
        series: &[RecurringTransaction],
        index: &HashMap<Identity, Vec<usize>>,
    ) -> Result<(), IdentifierError> {
        self.preloaded_rules.clear();
        let mut to_refresh: Vec<RecurringTransaction> = Vec::new();
        for pattern in patterns {
            let candidates = index
                .get(&pattern_identity(pattern))
                .map_or(&[][..], Vec::as_slice);
            let Some(slot) =
                nearest_within_tolerance(series, candidates, pattern.expected_amount_avg)
            else {
                continue;
            };
            let row = &series[slot];
            if row.manual
                || row.status == RecurringStatus::Ended
                || reference_only(row)
                || to_refresh.iter().any(|seen| seen.id == row.id)
            {
                continue;
            }
            to_refresh.push(row.clone());
        }
        if to_refresh.is_empty() {
            return Ok(());
        }
        let mut rules = self.rules_by_series(&to_refresh).await?;
        for row in &to_refresh {
            self.preloaded_rules
                .insert(row.id, rules.remove(&row.id).unwrap_or_default());
        }
        Ok(())
    }

    async fn rules_by_series(
        &self,
        series: &[RecurringTransaction],
    ) -> Result<HashMap<Uuid, Vec<Row>>, IdentifierError> {
        let ids: Vec<Uuid> = series.iter().map(|row| row.id).collect();
        let rows: Vec<Row> = sqlx::query_as(
            "SELECT * FROM recurrence_rules WHERE recurring_transaction_id = ANY($1) \
             ORDER BY recurring_transaction_id, position",
        )
        .bind(&ids)
        .fetch_all(self.db)
        .await?;
        let mut by_series: HashMap<Uuid, Vec<Row>> = HashMap::new();
        for rule in rows {
            by_series
                .entry(rule.recurring_transaction_id)
                .or_default()
                .push(rule);
        }
        Ok(by_series)
    }

    async fn account(&self, account_id: Uuid) -> Result<Option<Account>, IdentifierError> {
        let account = sqlx::query_as("SELECT * FROM accounts WHERE id = $1")
            .bind(account_id)
            .fetch_optional(self.db)
            .await?;
        Ok(account)
    }

    fn months_ago(&self, months: u32) -> NaiveDate {
        self.clock
            .today
            .checked_sub_months(Months::new(months))
            .unwrap_or(self.clock.today)
    }
}

/// Sure's `identity_key` for a stored series.
fn series_identity(row: &RecurringTransaction) -> Identity {
    Identity {
        subject: match row.merchant_id {
            Some(merchant) => Subject::Merchant(merchant),
            None => Subject::Name(matcher_name(row).map(str::to_owned)),
        },
        currency: row.currency.clone(),
        account_id: row.account_id,
        destination: row.destination_account_id,
    }
}

/// Sure's `pattern_identity`: the key of the series a detected pattern would claim.
fn pattern_identity(pattern: &Pattern) -> Identity {
    Identity {
        subject: match pattern.merchant_id {
            Some(merchant) => Subject::Merchant(merchant),
            None => Subject::Name(pattern.name.clone()),
        },
        currency: pattern.currency.clone(),
        account_id: Some(pattern.account_id),
        destination: None,
    }
}

fn index_by_identity(series: &[RecurringTransaction]) -> HashMap<Identity, Vec<usize>> {
    let mut index: HashMap<Identity, Vec<usize>> = HashMap::new();
    for (slot, row) in series.iter().enumerate() {
        index.entry(series_identity(row)).or_default().push(slot);
    }
    index
}

/// Sure's `identity_conditions`: the columns of a pattern's series that the unique indexes see.
/// A second series for a taken identity is told apart by its mean amount in `dedup_scope`.
struct IdentityConditions {
    account_id: Option<Uuid>,
    merchant_id: Option<Uuid>,
    name: Option<String>,
    currency: String,
    dedup_scope: String,
}

fn identity_conditions(pattern: &Pattern, scoped: bool) -> IdentityConditions {
    IdentityConditions {
        account_id: Some(pattern.account_id),
        merchant_id: pattern.merchant_id,
        name: match pattern.merchant_id {
            Some(_) => None,
            None => pattern.name.clone(),
        },
        currency: pattern.currency.clone(),
        dedup_scope: if scoped {
            dedup_amount_key(kernel::money::round(pattern.expected_amount_avg, 2))
        } else {
            String::new()
        },
    }
}

/// Sure's `nearest_within_tolerance`: the in-tolerance series closest to the target. Of equally
/// close ones, the first.
fn nearest_within_tolerance(
    series: &[RecurringTransaction],
    candidates: &[usize],
    target: Decimal,
) -> Option<usize> {
    let mut best: Option<(usize, Decimal)> = None;
    for &slot in candidates {
        let amount = series[slot].amount;
        if !within_tolerance(target, amount) {
            continue;
        }
        let distance = (amount - target).abs();
        match best {
            Some((_, current)) if distance >= current => {}
            _ => best = Some((slot, distance)),
        }
    }
    best.map(|(slot, _)| slot)
}

/// Sure's `within_tolerance?(reference, amount)`: the amount is within the percentage of the
/// reference.
fn within_tolerance(reference: Decimal, amount: Decimal) -> bool {
    (amount - reference).abs() <= reference.abs() * TOLERANCE_FRACTION
}

/// Sure's `cluster_by_amount`: sorted by amount, an entry joins the current cluster while it is
/// within tolerance of the cluster's running mean.
fn cluster_by_amount(mut entries: Vec<Observed>) -> Vec<Vec<Observed>> {
    entries.sort_by_key(|entry| entry.amount);
    let mut clusters: Vec<Vec<Observed>> = Vec::new();
    for entry in entries {
        let joins = clusters
            .last()
            .is_some_and(|cluster| within_tolerance(cluster_mean(cluster), entry.amount));
        if joins {
            if let Some(cluster) = clusters.last_mut() {
                cluster.push(entry);
            }
        } else {
            clusters.push(vec![entry]);
        }
    }
    clusters
}

fn cluster_mean(cluster: &[Observed]) -> Decimal {
    let total: Decimal = cluster.iter().map(|e| e.amount).sum();
    total / count(cluster.len())
}

/// Groups entries by merchant (or name), currency and account, in first-seen order.
fn group_entries(entries: Vec<Observed>) -> Vec<(GroupKey, Vec<Observed>)> {
    let mut groups: Vec<(GroupKey, Vec<Observed>)> = Vec::new();
    let mut slots: HashMap<GroupKey, usize> = HashMap::new();
    for entry in entries {
        let key = GroupKey {
            subject: match entry.merchant_id {
                Some(merchant) => Subject::Merchant(merchant),
                None => Subject::Name(Some(entry.name.clone())),
            },
            currency: entry.currency.clone(),
            account_id: entry.account_id,
        };
        match slots.get(&key) {
            Some(&slot) => groups[slot].1.push(entry),
            None => {
                slots.insert(key.clone(), groups.len());
                groups.push((key, vec![entry]));
            }
        }
    }
    groups
}

/// Sure's `claimed_income_source?`: a declared income series with the same identity claims the
/// source, whatever its amount.
fn claimed_income_source(declared: &[&RecurringTransaction], key: &GroupKey) -> bool {
    declared.iter().any(|row| {
        if row.currency != key.currency {
            return false;
        }
        if row.account_id.is_some() && row.account_id != Some(key.account_id) {
            return false;
        }
        match &key.subject {
            Subject::Merchant(merchant) => row.merchant_id == Some(*merchant),
            Subject::Name(name) => {
                row.merchant_id.is_none() && matcher_name(row) == name.as_deref()
            }
        }
    })
}

fn name_of(subject: &Subject) -> Option<String> {
    match subject {
        Subject::Merchant(_) => None,
        Subject::Name(name) => name.clone(),
    }
}

fn merchant_of(subject: &Subject) -> Option<Uuid> {
    match subject {
        Subject::Merchant(merchant) => Some(*merchant),
        Subject::Name(_) => None,
    }
}

/// The name a pattern is classified under: its own, else the first entry's.
fn pattern_name(pattern: &Pattern) -> String {
    pattern
        .name
        .clone()
        .or_else(|| pattern.entries.first().map(|entry| entry.name.clone()))
        .unwrap_or_default()
}

/// Sure's `max_by(&:date)`: the first of the latest entries.
fn last_occurrence(entries: &[Observed]) -> &Observed {
    let mut best = &entries[0];
    for entry in &entries[1..] {
        if entry.date > best.date {
            best = entry;
        }
    }
    best
}

fn sum_abs(entries: &[Observed]) -> Decimal {
    entries.iter().map(|e| e.amount.abs()).sum()
}

/// `days_cluster_together?`: every day sits within the match tolerance of the expected day.
pub fn days_cluster_together(days: &[i64]) -> bool {
    if days.is_empty() {
        return false;
    }
    let expected = calculate_expected_day(days);
    days.iter()
        .all(|&day| Schedule::circular_day_distance(day, expected) <= DAY_MATCH_TOLERANCE)
}

/// Sure's `calculate_expected_day`: the median after rotating the calendar to the pivot that makes
/// the cluster contiguous, so a month-wrapping sequence centres on the wrap.
pub fn calculate_expected_day(days: &[i64]) -> i64 {
    if let [only] = days {
        return *only;
    }
    let zero_based: Vec<i64> = days.iter().map(|d| d - 1).collect();

    let mut best_pivot = 0;
    let mut min_span = i64::MAX;
    for pivot in 0..=30 {
        let rotated: Vec<i64> = zero_based
            .iter()
            .map(|d| (d - pivot).rem_euclid(31))
            .collect();
        let span =
            rotated.iter().max().copied().unwrap_or(0) - rotated.iter().min().copied().unwrap_or(0);
        if span < min_span {
            min_span = span;
            best_pivot = pivot;
        }
    }

    let mut rotated: Vec<i64> = zero_based
        .iter()
        .map(|d| (d - best_pivot).rem_euclid(31))
        .collect();
    rotated.sort_unstable();
    let mid = rotated.len() / 2;
    let rotated_median = if rotated.len() % 2 == 1 {
        rotated[mid]
    } else {
        ((rotated[mid - 1] + rotated[mid]) as f64 / 2.0).round() as i64
    };
    (rotated_median + best_pivot).rem_euclid(31) + 1
}

/// Sure's `manual_recurring_matches_entry?`.
fn manual_matches_entry(
    row: &RecurringTransaction,
    schedule: &Schedule,
    entry: &Observed,
) -> Result<bool, IdentifierError> {
    if entry.currency != row.currency {
        return Ok(false);
    }
    if row.account_id.is_some() && Some(entry.account_id) != row.account_id {
        return Ok(false);
    }
    if !amount_in_default_band(entry.amount, row.amount) {
        return Ok(false);
    }
    if !schedule.matches_day(entry.date)? {
        return Ok(false);
    }
    Ok(match row.merchant_id {
        Some(merchant) => entry.merchant_id == Some(merchant),
        None => matcher_name(row) == Some(entry.name.as_str()),
    })
}

/// Sure's `modal_category_id`: the most common category, the first seen on a tie.
fn modal_category(entries: &[Observed]) -> Option<Uuid> {
    let mut tally: Vec<(Uuid, usize)> = Vec::new();
    for category in entries.iter().filter_map(|entry| entry.category_id) {
        match tally.iter_mut().find(|(seen, _)| *seen == category) {
            Some(slot) => slot.1 += 1,
            None => tally.push((category, 1)),
        }
    }
    let mut best: Option<(Uuid, usize)> = None;
    for (category, uses) in tally {
        match best {
            Some((_, current)) if uses <= current => {}
            _ => best = Some((category, uses)),
        }
    }
    best.map(|(category, _)| category)
}

fn cluster_entries(entries: &[Observed]) -> Vec<ClusterEntry> {
    entries
        .iter()
        .map(|entry| ClusterEntry {
            amount: entry.amount,
            category_id: entry.category_id,
        })
        .collect()
}

fn rule_slice(rules: &HashMap<Uuid, Vec<Row>>, series_id: Uuid) -> &[Row] {
    rules.get(&series_id).map_or(&[][..], Vec::as_slice)
}

fn count(n: usize) -> Decimal {
    Decimal::from(u64::try_from(n).unwrap_or(u64::MAX))
}

fn i32_of(n: usize) -> i32 {
    i32::try_from(n).unwrap_or(i32::MAX)
}
