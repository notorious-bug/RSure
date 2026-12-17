//! Sure's `Budget`: a family's household budget for one month, loaded with its lines and the
//! month's spending so the arithmetic below is plain and synchronous.
//!
//! Single user: the personal-budget owner (`budgets.user_id`), budget shares and the viewer's
//! account scope are not ported. Every budget is the household budget (`user_id` NULL) and counts
//! every account of the family.

use std::collections::HashMap;
use std::ops::Deref;

use analytics::income_statement::family_stats::Interval;
use analytics::income_statement::{CategoryKey, IncomeStatement};
use analytics::scope::FamilyScope;
use chrono::{Datelike, Months, NaiveDate};
use feat_recurring::engine::occurrence::{self, OpenBillDue};
use kernel::db::Db;
use kernel::models::Budget as BudgetRow;
use kernel::money::Money;
use kernel::period::Period;
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use uuid::Uuid;

use crate::budget_category::{Bc, BudgetCategory, Reservation};
use crate::family::FamilyInfo;

pub const PARAM_DATE_FORMAT: &str = "%b-%Y";

/// `Budget.date_to_param`: `dec-2026`.
pub fn date_to_param(date: NaiveDate) -> String {
    date.format(PARAM_DATE_FORMAT).to_string().to_lowercase()
}

/// `Budget.param_to_date`: the first day of the month a `mon-yyyy` param names, or of the
/// family's custom month starting that month. `None` for a param `Date.strptime` would refuse.
pub fn param_to_date(param: &str, family: &FamilyInfo) -> Option<NaiveDate> {
    let (month, year) = param.split_once('-')?;
    const MONTHS: [&str; 12] = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ];
    let month = MONTHS
        .iter()
        .position(|name| name.eq_ignore_ascii_case(month))?;
    let year: i32 = year.parse().ok()?;
    if family.uses_custom_month_start() {
        NaiveDate::from_ymd_opt(year, month as u32 + 1, family.month_start_day)
    } else {
        NaiveDate::from_ymd_opt(year, month as u32 + 1, 1)
    }
}

pub fn beginning_of_month(date: NaiveDate) -> NaiveDate {
    date.with_day(1).expect("day 1 exists")
}

pub fn end_of_month(date: NaiveDate) -> NaiveDate {
    beginning_of_month(date) + Months::new(1) - chrono::Days::new(1)
}

/// `Budget.period_for`: the first and last day of the budget month `date` falls in.
pub fn period_for(date: NaiveDate, family: &FamilyInfo) -> (NaiveDate, NaiveDate) {
    if family.uses_custom_month_start() {
        (
            family.custom_month_start_for(date),
            family.custom_month_end_for(date),
        )
    } else {
        (beginning_of_month(date), end_of_month(date))
    }
}

/// `Budget.budget_date_valid?`: from two years back (or the oldest entry, if older) to two years
/// ahead.
pub fn budget_date_valid(date: NaiveDate, family: &FamilyInfo) -> bool {
    let (budget_start, _) = period_for(date, family);
    let two_years_ago = beginning_of_month(family.today - Months::new(24));
    let oldest = two_years_ago.min(beginning_of_month(family.oldest_entry_date));
    let latest = if family.uses_custom_month_start() {
        family.current_custom_month_period().start_date() + Months::new(24)
    } else {
        beginning_of_month(family.today) + Months::new(24)
    };
    budget_start >= oldest && budget_start <= latest
}

/// One slice of a donut (`to_donut_segments_json`).
#[derive(Debug, Clone, PartialEq)]
pub struct DonutSegment {
    pub color: String,
    pub amount: Decimal,
    pub id: String,
}

/// What was spent and earned in the budget's period, by category.
#[derive(Debug, Clone, Default)]
pub(crate) struct Actuals {
    pub expense_by_key: HashMap<String, Decimal>,
    pub income_by_key: HashMap<String, Decimal>,
    pub bills_by_key: HashMap<String, Decimal>,
    pub total_net_expense: Decimal,
    pub actual_income: Decimal,
}

/// A budget with its categories and the period's spending. Dereferences to the `budgets` row.
pub struct Budget {
    pub row: BudgetRow,
    pub family: FamilyInfo,
    /// `budget_categories`, in creation order.
    pub categories: Vec<BudgetCategory>,
    /// `uncategorized_budget_category`: the synthetic line holding what is left to allocate.
    pub uncategorized: BudgetCategory,
    pub(crate) actuals: Actuals,
    pub(crate) statement: IncomeStatement,
    /// Open bill occurrences due in the period, by category id (`open_bill_occurrences_by_category_id`).
    pub(crate) open_bills: Option<HashMap<Option<Uuid>, Vec<OpenBillDue>>>,
    pub(crate) reservations: HashMap<Uuid, Reservation>,
}

impl Deref for Budget {
    type Target = BudgetRow;
    fn deref(&self) -> &BudgetRow {
        &self.row
    }
}

fn map_total(totals: &analytics::income_statement::PeriodTotal) -> HashMap<String, Decimal> {
    totals
        .category_totals
        .iter()
        .map(|ct| (CategoryKey::of(&ct.category).sort_label(), ct.total))
        .collect()
}

impl Budget {
    /// Loads budget `id` of the family with its lines and the period's spending.
    pub async fn load(db: &Db, family: &FamilyInfo, id: Uuid) -> sqlx::Result<Budget> {
        let row: BudgetRow =
            sqlx::query_as("SELECT * FROM budgets WHERE id = $1 AND family_id = $2")
                .bind(id)
                .bind(family.id)
                .fetch_one(db)
                .await?;
        let categories = BudgetCategory::for_budget(db, row.id).await?;
        let statement = IncomeStatement::new(
            db.clone(),
            FamilyScope::load(db, family.id, family.today).await?,
            None,
        );
        let period = Period::custom(row.start_date, row.end_date)
            .map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
        let net = statement.net_category_totals(&period).await?;
        let expense = statement.expense_totals(&period, None).await?;
        let income = statement.income_totals(&period, None).await?;
        let bills = statement.bill_expense_totals(&period).await?;
        let actuals = Actuals {
            expense_by_key: map_total(&expense),
            income_by_key: map_total(&income),
            bills_by_key: map_total(&bills),
            total_net_expense: net.total_net_expense,
            actual_income: income.total,
        };
        let mut budget = Budget {
            uncategorized: BudgetCategory::uncategorized(row.id, &family.currency),
            row,
            family: family.clone(),
            categories,
            actuals,
            statement,
            open_bills: None,
            reservations: HashMap::new(),
        };
        budget.uncategorized.budgeted_spending = budget.available_to_allocate().max(Decimal::ZERO);
        Ok(budget)
    }

    /// Reloads this budget from the database.
    pub async fn reload(&self, db: &Db) -> sqlx::Result<Budget> {
        Budget::load(db, &self.family, self.row.id).await
    }

    pub fn money(&self, amount: Decimal) -> Money {
        Money::new(amount, &self.row.currency)
    }

    pub fn period(&self) -> Period {
        Period::custom(self.row.start_date, self.row.end_date).expect("a stored budget period")
    }

    /// `to_param`.
    pub fn to_param(&self) -> String {
        date_to_param(self.row.start_date)
    }

    /// `name`: the month and year, or the custom range.
    pub fn name(&self) -> String {
        if self.family.uses_custom_month_start() {
            kernel::i18n::t_with(
                "budgets.name.custom_range",
                &[
                    ("start", &kernel::i18n::l_date(self.row.start_date, "short")),
                    ("end_date", &kernel::i18n::l_date(self.row.end_date, "long")),
                ],
            )
        } else {
            kernel::i18n::t_with(
                "budgets.name.month_year",
                &[(
                    "month",
                    &kernel::i18n::l_date(self.row.start_date, "month_year"),
                )],
            )
        }
    }

    /// `initialized?`.
    pub fn initialized(&self) -> bool {
        self.row.budgeted_spending.is_some()
    }

    /// `current?`.
    pub fn current(&self) -> bool {
        if self.family.uses_custom_month_start() {
            let current = self.family.current_custom_month_period();
            self.row.start_date == current.start_date() && self.row.end_date == current.end_date()
        } else {
            self.row.start_date == beginning_of_month(self.family.today)
                && self.row.end_date == end_of_month(self.family.today)
        }
    }

    /// `days_remaining`: whole days from today through the period's last day, 0 once it is over.
    pub fn days_remaining(&self) -> i64 {
        ((self.row.end_date - self.family.today).num_days() + 1).max(0)
    }

    pub fn previous_budget_param(&self) -> Option<String> {
        let previous = self.row.start_date - Months::new(1);
        budget_date_valid(previous, &self.family).then(|| date_to_param(previous))
    }

    pub fn next_budget_param(&self) -> Option<String> {
        let next = self.row.start_date + Months::new(1);
        budget_date_valid(next, &self.family).then(|| date_to_param(next))
    }

    /// `budget_categories` as views over this budget.
    pub fn category_views(&self) -> impl Iterator<Item = Bc<'_>> {
        self.categories.iter().map(|bc| Bc { budget: self, bc })
    }

    /// The view of the line with this id, the synthetic Uncategorized included.
    pub fn category_view(&self, id: Uuid) -> Option<Bc<'_>> {
        if self.uncategorized.id == id {
            return Some(self.uncategorized_view());
        }
        self.categories
            .iter()
            .find(|bc| bc.id == id)
            .map(|bc| Bc { budget: self, bc })
    }

    /// The line of the real category `category_id`.
    pub fn category_view_for(&self, category_id: Uuid) -> Option<Bc<'_>> {
        self.categories
            .iter()
            .find(|bc| bc.category_id == Some(category_id))
            .map(|bc| Bc { budget: self, bc })
    }

    pub fn uncategorized_view(&self) -> Bc<'_> {
        Bc {
            budget: self,
            bc: &self.uncategorized,
        }
    }

    // --- Actuals ---

    /// `actual_spending`: expenses net of income per category, summed.
    pub fn actual_spending(&self) -> Decimal {
        self.actuals.total_net_expense
    }

    pub(crate) fn actual_spending_for(&self, key: CategoryKey) -> Decimal {
        let expense = self
            .actuals
            .expense_by_key
            .get(&key.sort_label())
            .copied()
            .unwrap_or_default();
        let refund = self
            .actuals
            .income_by_key
            .get(&key.sort_label())
            .copied()
            .unwrap_or_default();
        (expense - refund).max(Decimal::ZERO)
    }

    pub(crate) fn bills_paid_for(&self, key: CategoryKey) -> Decimal {
        self.actuals
            .bills_by_key
            .get(&key.sort_label())
            .copied()
            .unwrap_or_default()
    }

    /// `budget_category_actual_spending`.
    pub fn budget_category_actual_spending(&self, bc: &BudgetCategory) -> Decimal {
        self.actual_spending_for(bc.key())
    }

    /// `budget_category_bills_paid`.
    pub fn budget_category_bills_paid(&self, bc: &BudgetCategory) -> Decimal {
        self.bills_paid_for(bc.key())
    }

    /// `available_to_spend`.
    pub fn available_to_spend(&self) -> Decimal {
        self.row.budgeted_spending.unwrap_or_default() - self.actual_spending()
    }

    /// `percent_of_budget_spent`.
    pub fn percent_of_budget_spent(&self) -> f64 {
        match self.row.budgeted_spending {
            Some(budgeted) if budgeted > Decimal::ZERO => {
                self.actual_spending().to_f64().unwrap_or(0.0) / budgeted.to_f64().unwrap_or(1.0)
                    * 100.0
            }
            _ => 0.0,
        }
    }

    /// `bills_paid`: the part of actual spending that paid bills, line by line.
    pub fn bills_paid(&self) -> Decimal {
        let mut keys: Vec<CategoryKey> = self
            .categories
            .iter()
            .filter(|bc| !bc.subcategory())
            .map(BudgetCategory::key)
            .collect();
        keys.push(CategoryKey::Uncategorized);
        let mut seen = Vec::new();
        keys.retain(|key| {
            if seen.contains(key) {
                false
            } else {
                seen.push(*key);
                true
            }
        });
        keys.into_iter()
            .map(|key| self.bills_paid_for(key).min(self.actual_spending_for(key)))
            .sum()
    }

    /// `near_limit?`: the rule each line follows, for the whole budget.
    pub fn near_limit(&self) -> bool {
        self.available_to_spend() >= Decimal::ZERO
            && self.percent_of_budget_spent()
                >= f64::from(crate::budget_category::NEAR_LIMIT_PERCENT)
            && BudgetCategory::near_limit_outside_bills(
                self.actual_spending(),
                self.bills_paid(),
                self.available_to_spend(),
            )
    }

    /// `overage_percent`.
    pub fn overage_percent(&self) -> f64 {
        let available = self.available_to_spend();
        if available >= Decimal::ZERO {
            return 0.0;
        }
        available.abs().to_f64().unwrap_or(0.0) / self.actual_spending().to_f64().unwrap_or(1.0)
            * 100.0
    }

    // --- Allocations ---

    /// `allocated_spending`: what the parent categories have been given, subcategories included
    /// in their parent's amount.
    pub fn allocated_spending(&self) -> Decimal {
        self.categories
            .iter()
            .filter(|bc| !bc.subcategory())
            .map(|bc| bc.budgeted_spending)
            .sum()
    }

    pub fn allocated_percent(&self) -> f64 {
        match self.row.budgeted_spending {
            Some(budgeted) if budgeted > Decimal::ZERO => {
                self.allocated_spending().to_f64().unwrap_or(0.0) / budgeted.to_f64().unwrap_or(1.0)
                    * 100.0
            }
            _ => 0.0,
        }
    }

    pub fn available_to_allocate(&self) -> Decimal {
        self.row.budgeted_spending.unwrap_or_default() - self.allocated_spending()
    }

    /// `total_rolled_over`: carried money, counting each amount once.
    pub fn total_rolled_over(&self) -> Decimal {
        self.category_views()
            .filter(|bc| !bc.inherits_parent_budget())
            .map(|bc| bc.rolled_over_amount())
            .sum()
    }

    pub fn allocations_valid(&self) -> bool {
        self.initialized()
            && self.available_to_allocate() >= Decimal::ZERO
            && self.allocated_spending() > Decimal::ZERO
    }

    // --- Income ---

    /// `actual_income`.
    pub fn actual_income(&self) -> Decimal {
        self.actuals.actual_income
    }

    pub fn actual_income_percent(&self) -> f64 {
        match self.row.expected_income {
            Some(expected) if expected > Decimal::ZERO => {
                self.actual_income().to_f64().unwrap_or(0.0) / expected.to_f64().unwrap_or(1.0)
                    * 100.0
            }
            _ => 0.0,
        }
    }

    pub fn remaining_expected_income(&self) -> Decimal {
        self.row.expected_income.unwrap_or_default() - self.actual_income()
    }

    /// `remaining_expected_income_money`.
    pub fn remaining_expected_income_money(&self) -> Money {
        self.money(self.remaining_expected_income())
    }

    pub fn surplus_percent(&self) -> f64 {
        let remaining = self.remaining_expected_income();
        if remaining >= Decimal::ZERO {
            return 0.0;
        }
        match self.row.expected_income {
            Some(expected) if expected > Decimal::ZERO => {
                remaining.abs().to_f64().unwrap_or(0.0) / expected.to_f64().unwrap_or(1.0) * 100.0
            }
            _ => 100.0,
        }
    }

    /// `expected_income_money`.
    pub fn expected_income_money(&self) -> Money {
        self.money(self.row.expected_income.unwrap_or_default())
    }

    // --- Medians and averages (one read each) ---

    /// `estimated_spending`: the family's median monthly expense.
    pub async fn estimated_spending(&self) -> sqlx::Result<Decimal> {
        self.statement.median_expense(Interval::Month, None).await
    }

    /// `estimated_income`: the family's median monthly income.
    pub async fn estimated_income(&self) -> sqlx::Result<Decimal> {
        self.statement.median_income(Interval::Month).await
    }

    /// `category_avg_monthly_expense`; `None` is the synthetic Uncategorized, which has no stats.
    pub async fn category_avg_monthly_expense(
        &self,
        category_id: Option<Uuid>,
    ) -> sqlx::Result<Decimal> {
        self.statement
            .avg_expense(Interval::Month, category_id)
            .await
    }

    /// `category_median_monthly_expense`.
    pub async fn category_median_monthly_expense(
        &self,
        category_id: Option<Uuid>,
    ) -> sqlx::Result<Decimal> {
        self.statement
            .median_expense(Interval::Month, category_id)
            .await
    }

    /// `reportable_transactions`: the ids of the period's reportable transactions.
    pub async fn reportable_transactions(&self) -> sqlx::Result<Vec<Uuid>> {
        self.statement.reportable_transactions(&self.period()).await
    }

    /// `reporting_account_ids`.
    pub fn reporting_account_ids(&self) -> Option<&[Uuid]> {
        self.statement.included_account_ids()
    }

    // --- Donut ---

    /// `donut_budget_categories`.
    pub fn donut_budget_categories(&self) -> Vec<Bc<'_>> {
        let mut categories: Vec<Bc<'_>> = self
            .category_views()
            .filter(|bc| !bc.subcategory())
            .collect();
        let uncategorized = self.uncategorized_view();
        if uncategorized.actual_spending() > Decimal::ZERO {
            categories.push(uncategorized);
        }
        categories
    }

    /// `to_donut_segments_json`.
    pub fn to_donut_segments(&self) -> Vec<DonutSegment> {
        let unused = || DonutSegment {
            color: "var(--budget-unallocated-fill)".to_string(),
            amount: Decimal::ONE,
            id: "unused".to_string(),
        };
        if !self.allocations_valid() {
            return vec![unused()];
        }
        let mut segments: Vec<DonutSegment> = self
            .donut_budget_categories()
            .into_iter()
            .map(|bc| DonutSegment {
                color: bc.category().color.clone(),
                amount: self.budget_category_actual_spending(bc.bc),
                id: bc.id.to_string(),
            })
            .collect();
        if self.available_to_spend() > Decimal::ZERO {
            segments.push(DonutSegment {
                amount: self.available_to_spend(),
                ..unused()
            });
        }
        segments
    }

    /// `top_spending_categories`: the biggest parent categories by spending, then allocation.
    pub fn top_spending_categories(&self, limit: usize) -> Vec<Bc<'_>> {
        let mut lines: Vec<Bc<'_>> = self
            .category_views()
            .filter(|bc| !bc.subcategory())
            .filter(|bc| !(bc.actual_spending().is_zero() && bc.budgeted_spending.is_zero()))
            .collect();
        lines.sort_by(|a, b| {
            (b.actual_spending(), b.budgeted_spending)
                .cmp(&(a.actual_spending(), a.budgeted_spending))
        });
        lines.truncate(limit);
        lines
    }
}

/// Opens bills due in the period, grouped by their series' category (loaded once).
pub(crate) async fn open_bills_by_category(
    db: &Db,
    family_id: Uuid,
    start: NaiveDate,
    end: NaiveDate,
) -> sqlx::Result<HashMap<Option<Uuid>, Vec<OpenBillDue>>> {
    let mut grouped: HashMap<Option<Uuid>, Vec<OpenBillDue>> = HashMap::new();
    for bill in occurrence::open_bills_due(db, family_id, start..=end).await? {
        grouped
            .entry(bill.series.category_id)
            .or_default()
            .push(bill);
    }
    Ok(grouped)
}
