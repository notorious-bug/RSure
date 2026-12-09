//! Port of Sure's `IncomeStatement::SpendingComparison`: net spending per category for a period,
//! compared with what is normal for that category: its net spending over the year before the
//! period, scaled to the period's length. An unfinished period counts spending so far and compares
//! it with the same number of days from each of the 12 month starts before it.
//!
//! Net means expense minus refunds in the same category, the way the cash-flow Sankey nets them.

use chrono::{Days, Months, NaiveDate};
use kernel::period::{Period, PeriodRangeError};
use rust_decimal::Decimal;
use serde::Serialize;
use uuid::Uuid;

use super::net_by_category::{NetByCategory, NetEntry};
use super::sankey::{PeriodDates, plain_decimal};
use super::{CategoryKey, IncomeStatement};
use crate::category::Category;
use crate::scope::{BUDGET_EXCLUDED_KINDS, FamilyScope, not_pending_sql};
use crate::sql::{text_list, uuid_list};

/// Below this much history before the period there is nothing meaningful to compare against, so
/// `normal` is absent.
const MIN_BASELINE_DAYS: i64 = 28;

/// Changes smaller than this are left out of the change list.
const MIN_CHANGE: Decimal = Decimal::ONE;

/// `IncomeStatement::SpendingComparison::Row`. `normal` is `Some(0)` for a comparable row with no
/// baseline spending, which Sure's JSON writes as `"0.0"` rather than `null`.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub category: Category,
    pub total: Decimal,
    pub normal: Option<Decimal>,
    pub subcategories: Vec<Row>,
    /// The parent's own spending, booked on the parent rather than a subcategory.
    pub direct: bool,
}

impl Row {
    pub fn change(&self) -> Option<Decimal> {
        self.normal.map(|normal| self.total - normal)
    }

    /// Fractional change against normal (0.5 = 50% more); `None` without a positive normal.
    pub fn ratio(&self) -> Option<Decimal> {
        self.normal
            .filter(|normal| *normal > Decimal::ZERO)
            .map(|normal| (self.total - normal) / normal)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SpendingComparisonError {
    #[error(transparent)]
    Period(#[from] PeriodRangeError),
    #[error(transparent)]
    Db(#[from] sqlx::Error),
}

/// `IncomeStatement::SpendingComparison`, computed once by `load`.
#[derive(Debug, Clone, PartialEq)]
pub struct SpendingComparison {
    pub currency: String,
    /// The period compared, cut at `as_of` when it is still in progress.
    pub period: Period,
    pub baseline_period: Option<Period>,
    in_progress: bool,
    comparable: bool,
    /// Parent rows, largest total first.
    pub rows: Vec<Row>,
}

/// The `as_json` representation shared with the public API.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SpendingComparisonJson {
    pub currency: String,
    pub period: PeriodDates,
    pub in_progress: bool,
    pub baseline_period: Option<PeriodDates>,
    pub comparable: bool,
    #[serde(with = "plain_decimal")]
    pub total: Decimal,
    #[serde(with = "plain_decimal::option")]
    pub normal_total: Option<Decimal>,
    pub categories: Vec<CategoryJson>,
}

/// A parent row, with its subcategories (its own spending among them, `direct`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CategoryJson {
    #[serde(flatten)]
    pub row: RowJson,
    pub subcategories: Vec<SubcategoryJson>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SubcategoryJson {
    #[serde(flatten)]
    pub row: RowJson,
    pub direct: bool,
}

/// One row in the shared representation: amounts are decimal strings, and `ratio` is rounded to
/// four places.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RowJson {
    pub id: Option<Uuid>,
    pub name: String,
    pub color: String,
    pub filter_value: String,
    #[serde(with = "plain_decimal")]
    pub total: Decimal,
    #[serde(with = "plain_decimal::option")]
    pub normal: Option<Decimal>,
    #[serde(with = "plain_decimal::option")]
    pub change: Option<Decimal>,
    #[serde(with = "ratio::option")]
    pub ratio: Option<Decimal>,
}

/// Serde adapter for a ratio: rounded half away from zero to four places, then written as Sure
/// writes decimals.
pub mod ratio {
    pub mod option {
        use rust_decimal::Decimal;
        use serde::Serializer;

        pub fn serialize<S: Serializer>(
            value: &Option<Decimal>,
            serializer: S,
        ) -> Result<S::Ok, S::Error> {
            match value {
                Some(value) => serializer.serialize_str(&crate::income_statement::sankey::plain(
                    &kernel::money::round(*value, 4),
                )),
                None => serializer.serialize_none(),
            }
        }
    }
}

/// `IncomeStatement::SpendingComparison.history_start`: the first date of a transaction these
/// comparisons could count, in an eligible account, not excluded or pending, and not a kind the
/// analytics skip (transfers, card payments, and investment contributions when investing isn't
/// counted as spending). An early excluded entry or valuation would dilute `normal` with empty
/// months.
pub async fn history_start(statement: &IncomeStatement) -> sqlx::Result<Option<NaiveDate>> {
    let accounts = statement.eligible_accounts().await?;
    let kinds = analytics_excluded_kinds(statement.family());
    let sql = format!(
        "SELECT MIN(entries.date) FROM entries \
         JOIN transactions ON transactions.id = entries.entryable_id \
         WHERE entries.account_id IN ({}) AND entries.entryable_type = 'Transaction' \
           AND entries.excluded = false AND {} AND transactions.kind NOT IN ({})",
        uuid_list(&accounts),
        not_pending_sql("transactions"),
        text_list(&kinds)
    );
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .fetch_one(statement.db())
        .await
}

/// `Family#analytics_excluded_kinds`.
fn analytics_excluded_kinds(family: &FamilyScope) -> Vec<&'static str> {
    let mut kinds = BUDGET_EXCLUDED_KINDS.to_vec();
    if !family.investment_contributions_as_spending {
        kinds.push("investment_contribution");
    }
    kinds
}

/// `NetByCategory` entries, in the order the category totals produced them.
type Nets = [(CategoryKey, NetEntry)];

impl SpendingComparison {
    /// `SpendingComparison.new(...)` and its rows. `period` is the period to compare; `as_of` is
    /// the date an unfinished period is cut at; `history_start` is the earliest date with
    /// history to compare against (`None` leaves the baseline to the period's own start).
    pub async fn load(
        statement: &IncomeStatement,
        period: &Period,
        history_start: Option<NaiveDate>,
        as_of: NaiveDate,
        tag_ids: Option<&[Uuid]>,
    ) -> Result<Self, SpendingComparisonError> {
        let in_progress = period.start_date() <= as_of && as_of < period.end_date();
        // An unfinished period counts spending so far.
        let period = if in_progress {
            Period::custom(period.start_date(), as_of)?
        } else {
            period.clone()
        };
        let baseline_period = baseline_period_for(&period, history_start);
        let period_days = inclusive_days(period.start_date(), period.end_date());
        let windows = match (&baseline_period, in_progress) {
            (Some(baseline), true) => baseline_windows(&period, baseline, period_days),
            _ => Vec::new(),
        };
        let comparable = baseline_period.is_some() && (!in_progress || !windows.is_empty());
        let scale = Scale {
            comparable,
            in_progress,
            period_days,
            baseline_days: baseline_period.as_ref().map_or(0, |baseline| {
                inclusive_days(baseline.start_date(), baseline.end_date())
            }),
        };

        let current = NetByCategory::new(statement, &period, tag_ids)
            .call()
            .await?;
        let baseline = match (&baseline_period, comparable) {
            (Some(_), true) if in_progress => {
                averaged_baseline(statement, &windows, tag_ids).await?
            }
            (Some(baseline), true) => {
                NetByCategory::new(statement, baseline, tag_ids)
                    .call()
                    .await?
            }
            _ => Vec::new(),
        };

        let rows = build_rows(&current, &baseline, &scale);
        Ok(Self {
            currency: statement.family().currency.clone(),
            period,
            baseline_period,
            in_progress,
            comparable,
            rows,
        })
    }

    pub fn in_progress(&self) -> bool {
        self.in_progress
    }

    pub fn comparable(&self) -> bool {
        self.comparable
    }

    pub fn total(&self) -> Decimal {
        self.rows.iter().map(|row| row.total).sum()
    }

    pub fn normal_total(&self) -> Option<Decimal> {
        self.comparable.then(|| {
            self.rows
                .iter()
                .map(|row| row.normal.unwrap_or_default())
                .sum()
        })
    }

    /// Parent rows changed by at least one against normal, most increased first.
    pub fn changes(&self) -> Vec<&Row> {
        let mut changed: Vec<&Row> = self
            .rows
            .iter()
            .filter(|row| {
                row.change()
                    .is_some_and(|change| change.abs() >= MIN_CHANGE)
            })
            .collect();
        changed.sort_by_key(|row| std::cmp::Reverse(row.change()));
        changed
    }

    /// Rows the treemap draws: positive totals only, at both levels.
    pub fn drawable_rows(&self) -> Vec<Row> {
        self.rows
            .iter()
            .filter(|row| row.total > Decimal::ZERO)
            .map(|row| Row {
                subcategories: row
                    .subcategories
                    .iter()
                    .filter(|sub| sub.total > Decimal::ZERO)
                    .cloned()
                    .collect(),
                ..row.clone()
            })
            .collect()
    }

    pub fn as_json(&self) -> SpendingComparisonJson {
        SpendingComparisonJson {
            currency: self.currency.clone(),
            period: PeriodDates::of(&self.period),
            in_progress: self.in_progress,
            baseline_period: self.baseline_period.as_ref().map(PeriodDates::of),
            comparable: self.comparable,
            total: self.total(),
            normal_total: self.normal_total(),
            categories: self.rows.iter().map(category_json).collect(),
        }
    }
}

fn category_json(row: &Row) -> CategoryJson {
    CategoryJson {
        row: row_json(row),
        subcategories: row
            .subcategories
            .iter()
            .map(|sub| SubcategoryJson {
                row: row_json(sub),
                direct: sub.direct,
            })
            .collect(),
    }
}

fn row_json(row: &Row) -> RowJson {
    RowJson {
        id: row.category.id,
        name: row.category.name.clone(),
        color: row.category.color.clone(),
        filter_value: row.category.filter_value(),
        total: row.total,
        normal: row.normal,
        change: row.change(),
        ratio: row.ratio(),
    }
}

/// `build_baseline_period`: the year before the period, cut at the history start, when it spans
/// at least `MIN_BASELINE_DAYS`.
fn baseline_period_for(period: &Period, history_start: Option<NaiveDate>) -> Option<Period> {
    let end = period.start_date().checked_sub_days(Days::new(1))?;
    let year_before = period.start_date().checked_sub_months(Months::new(12))?;
    let start = year_before.max(history_start.unwrap_or(period.start_date()));
    if inclusive_days(start, end) < MIN_BASELINE_DAYS {
        return None;
    }
    Period::custom(start, end).ok()
}

/// `baseline_windows`: the same number of days from each of the 12 month starts before the
/// period, keeping only the windows that lie within the baseline.
fn baseline_windows(period: &Period, baseline: &Period, period_days: i64) -> Vec<Period> {
    (1..=12u32)
        .filter_map(|months| {
            let start = period
                .start_date()
                .checked_sub_months(Months::new(months))?;
            let finish = start.checked_add_days(Days::new((period_days - 1) as u64))?;
            if start < baseline.start_date() || finish > baseline.end_date() {
                return None;
            }
            Period::custom(start, finish).ok()
        })
        .collect()
}

/// The unfinished-period baseline: the average net of each window, so every window weighs the
/// same.
async fn averaged_baseline(
    statement: &IncomeStatement,
    windows: &[Period],
    tag_ids: Option<&[Uuid]>,
) -> sqlx::Result<Vec<(CategoryKey, NetEntry)>> {
    let count = Decimal::from(windows.len());
    let mut average: Vec<(CategoryKey, NetEntry)> = Vec::new();
    for window in windows {
        for (key, entry) in NetByCategory::new(statement, window, tag_ids)
            .call()
            .await?
        {
            let share = entry.net / count;
            match average.iter_mut().find(|(existing, _)| *existing == key) {
                Some((_, total)) => total.net += share,
                None => average.push((
                    key,
                    NetEntry {
                        category: entry.category,
                        net: share,
                    },
                )),
            }
        }
    }
    Ok(average)
}

/// How a baseline net becomes a normal for a period.
struct Scale {
    comparable: bool,
    in_progress: bool,
    period_days: i64,
    baseline_days: i64,
}

impl Scale {
    /// `scaled_normal`: the normal for a category's baseline net. `None` without a comparable
    /// baseline; otherwise the baseline scaled to the period's length, or, for an unfinished
    /// period, already an average of same-length windows.
    fn normal(&self, baseline_net: Option<Decimal>) -> Option<Decimal> {
        if !self.comparable {
            return None;
        }
        let positive = positive(baseline_net.unwrap_or_default());
        if self.in_progress {
            Some(positive)
        } else {
            Some(positive * Decimal::from(self.period_days) / Decimal::from(self.baseline_days))
        }
    }
}

/// `build_rows`: parent categories with net spending in the period or a normal above zero,
/// largest first. Each row's subcategories include one for spending booked on the parent itself,
/// so the subcategory totals add up to the row total.
fn build_rows(current: &Nets, baseline: &Nets, scale: &Scale) -> Vec<Row> {
    let mut parents: Vec<Category> = Vec::new();
    for (_, entry) in current.iter().chain(baseline.iter()) {
        if entry.category.is_subcategory() {
            continue;
        }
        let key = CategoryKey::of(&entry.category);
        if !parents.iter().any(|parent| CategoryKey::of(parent) == key) {
            parents.push(entry.category.clone());
        }
    }
    let mut rows: Vec<Row> = parents
        .iter()
        .filter_map(|parent| build_row(parent, current, baseline, scale))
        .collect();
    rows.sort_by_key(|row| std::cmp::Reverse(row.total));
    rows
}

fn build_row(parent: &Category, current: &Nets, baseline: &Nets, scale: &Scale) -> Option<Row> {
    let key = CategoryKey::of(parent);
    let total = positive(net_of(current, key).unwrap_or_default());
    let normal = scale.normal(net_of(baseline, key));
    if total.is_zero() && !is_positive(normal) {
        return None;
    }

    let mut subcategories: Vec<Row> = children_of(parent, current, baseline)
        .into_iter()
        .filter_map(|child| {
            let child_key = CategoryKey::of(&child);
            let child_total = positive(net_of(current, child_key).unwrap_or_default());
            let child_normal = scale.normal(net_of(baseline, child_key));
            if child_total.is_zero() && !is_positive(child_normal) {
                return None;
            }
            Some(Row {
                category: child,
                total: child_total,
                normal: child_normal,
                subcategories: Vec::new(),
                direct: false,
            })
        })
        .collect();

    // Refunds can push a subcategory's net below zero, which lowers the parent total but is clamped
    // out of the subcategories. When the rest then add up to more than the parent, show the parent
    // as one box so the treemap never overstates it.
    if sum_totals(&subcategories) > total {
        subcategories.clear();
    }

    let direct_total = (total - sum_totals(&subcategories)).max(Decimal::ZERO);
    let direct_normal =
        normal.map(|normal| (normal - sum_normals(&subcategories)).max(Decimal::ZERO));
    if direct_total > Decimal::ZERO || is_positive(direct_normal) {
        subcategories.push(Row {
            category: parent.clone(),
            total: direct_total,
            normal: direct_normal,
            subcategories: Vec::new(),
            direct: true,
        });
    }
    subcategories.sort_by_key(|row| std::cmp::Reverse(row.total));

    Some(Row {
        category: parent.clone(),
        total,
        normal,
        subcategories,
        direct: false,
    })
}

/// The subcategories with activity in either period, once each, for one parent.
fn children_of(parent: &Category, current: &Nets, baseline: &Nets) -> Vec<Category> {
    let mut children: Vec<Category> = Vec::new();
    for (_, entry) in current.iter().chain(baseline.iter()) {
        let category = &entry.category;
        if !category.is_subcategory() || category.parent_id != parent.id {
            continue;
        }
        if !children.iter().any(|child| child.id == category.id) {
            children.push(category.clone());
        }
    }
    children
}

fn net_of(entries: &Nets, key: CategoryKey) -> Option<Decimal> {
    entries
        .iter()
        .find(|(existing, _)| *existing == key)
        .map(|(_, entry)| entry.net)
}

fn sum_totals(rows: &[Row]) -> Decimal {
    rows.iter().map(|row| row.total).sum()
}

fn sum_normals(rows: &[Row]) -> Decimal {
    rows.iter().map(|row| row.normal.unwrap_or_default()).sum()
}

fn is_positive(value: Option<Decimal>) -> bool {
    value.is_some_and(|value| value > Decimal::ZERO)
}

/// `positive`: `[value || 0, 0].max`.
fn positive(value: Decimal) -> Decimal {
    value.max(Decimal::ZERO)
}

/// Days in a closed date range, both ends counted.
fn inclusive_days(start: NaiveDate, end: NaiveDate) -> i64 {
    (end - start).num_days() + 1
}
