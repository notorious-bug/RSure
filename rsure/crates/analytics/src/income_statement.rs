//! Port of Sure's `IncomeStatement`: how much came in and went out of a family's accounts.
//!
//! One `IncomeStatement` is a request-scoped reporting snapshot, like Sure's. Sure's Rails
//! cache keys are not ported (report caching is out of scope); results are computed from the
//! tables on each call. Period totals are memoized per statement, as Sure memoizes them.

pub mod account_sankey;
pub mod cash_flow;
pub mod cash_flow_graph;
pub mod category_netting;
pub mod category_stats;
pub mod daily_expense_totals;
pub mod expense_category_filter;
pub mod family_stats;
pub mod net_by_category;
pub mod sankey;
pub mod spending_comparison;
pub mod stats;
pub mod totals;

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use chrono::NaiveDate;
use kernel::db::Db;
use kernel::money::Money;
use kernel::period::Period;
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use uuid::Uuid;

use self::totals::{Totals, TotalsRow};
use crate::category::Category;
use crate::scope::{FamilyScope, ScopedQuery, TransactionScope};
use crate::sql::uuid_list;

type PeriodKey = (NaiveDate, NaiveDate, Vec<Uuid>);

#[derive(Clone)]
pub struct IncomeStatement {
    pub(crate) db: Db,
    pub(crate) family: FamilyScope,
    /// `accounts:` in Sure: overrides the account scope entirely (a personal budget's "owned
    /// accounts only" view). `None` counts every family account. RSure has one user, so there
    /// is no `user.finance_accounts` to infer it from.
    pub(crate) accounts: Option<Vec<Uuid>>,
    /// `@totals_for_period`: the grouped rows of each period and tag selection, shared by the
    /// income and expense totals of one statement.
    totals_memo: Arc<Mutex<HashMap<PeriodKey, Arc<Vec<TotalsRow>>>>>,
}

/// `IncomeStatement::ScopeTotals`.
#[derive(Debug, Clone, PartialEq)]
pub struct ScopeTotals {
    pub transactions_count: i64,
    pub income_money: Money,
    pub expense_money: Money,
    pub invested_money: Money,
}

/// `IncomeStatement::CategoryTotal`. `weight` is a percentage of the classification's total, as
/// Sure computes it with Float arithmetic, so it is an `f64` here too.
#[derive(Debug, Clone, PartialEq)]
pub struct CategoryTotal {
    pub category: Category,
    pub total: Decimal,
    pub currency: String,
    pub weight: f64,
}

/// `IncomeStatement::PeriodTotal`.
#[derive(Debug, Clone, PartialEq)]
pub struct PeriodTotal {
    pub classification: String,
    pub total: Decimal,
    pub currency: String,
    pub category_totals: Vec<CategoryTotal>,
}

/// `IncomeStatement::NetCategoryTotals`.
#[derive(Debug, Clone, PartialEq)]
pub struct NetCategoryTotals {
    pub net_expense_categories: Vec<CategoryTotal>,
    pub net_income_categories: Vec<CategoryTotal>,
    pub total_net_expense: Decimal,
    pub total_net_income: Decimal,
    pub currency: String,
}

/// One month of `monthly_income_expense_totals`.
#[derive(Debug, Clone, PartialEq)]
pub struct MonthlyTotals {
    pub income: Decimal,
    pub expense: Decimal,
    pub income_converted: bool,
    pub expense_converted: bool,
}

/// The key a category has in the net-category maps: the id for a persisted category, a fixed
/// token for each synthetic one (`cat_key` in Sure's `net_category_totals`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CategoryKey {
    Uncategorized,
    OtherInvestments,
    Persisted(Uuid),
}

impl CategoryKey {
    pub fn of(category: &Category) -> Self {
        if category.is_uncategorized() {
            Self::Uncategorized
        } else if category.is_other_investments() {
            Self::OtherInvestments
        } else {
            Self::Persisted(category.id.unwrap_or_default())
        }
    }

    /// The string Sure sorts keys by (`CategoryNetting` sorts the string form).
    pub fn sort_label(&self) -> String {
        match self {
            Self::Uncategorized => "uncategorized".to_string(),
            Self::OtherInvestments => "other_investments".to_string(),
            Self::Persisted(id) => id.to_string(),
        }
    }
}

/// `weight`: the part's share of the whole as a percentage, 0 when either is zero.
fn weight(part: Decimal, whole: Decimal) -> f64 {
    if part.is_zero() || whole.is_zero() {
        return 0.0;
    }
    match (part.to_f64(), whole.to_f64()) {
        (Some(part), Some(whole)) => part / whole * 100.0,
        _ => 0.0,
    }
}

impl IncomeStatement {
    pub fn new(db: Db, family: FamilyScope, accounts: Option<Vec<Uuid>>) -> Self {
        Self {
            db,
            family,
            accounts,
            totals_memo: Arc::default(),
        }
    }

    pub fn family(&self) -> &FamilyScope {
        &self.family
    }

    pub fn db(&self) -> &Db {
        &self.db
    }

    /// `IncomeStatement#included_account_ids`: the accounts these reports count; `None` means
    /// every family account.
    pub fn included_account_ids(&self) -> Option<&[Uuid]> {
        self.accounts.as_deref()
    }

    /// The SQL fragments of `ScopedTransactionsQuery`, bound to this statement's family and
    /// accounts.
    pub fn scoped_query(&self) -> ScopedQuery<'_> {
        ScopedQuery {
            family: &self.family,
            account_ids: self.accounts.as_deref(),
        }
    }

    /// `family.transactions.visible.excluding_pending.merge(Entry.excluding_scheduled)`, narrowed
    /// to the period.
    fn period_transactions(&self, period: &Period) -> TransactionScope {
        TransactionScope::reportable(self.family.id, self.family.today)
            .in_period(period.start_date(), period.end_date())
    }

    /// The rows of one scope, under this statement's accounts.
    async fn fetch_totals(&self, scope: &TransactionScope) -> sqlx::Result<Vec<TotalsRow>> {
        Totals::new(self.scoped_query(), scope.clone())
            .call(&self.db)
            .await
    }

    /// `totals_for_period`: memoized per period and tag selection.
    async fn totals_for_period(
        &self,
        period: &Period,
        tag_ids: Option<&[Uuid]>,
    ) -> sqlx::Result<Arc<Vec<TotalsRow>>> {
        let mut tags = tag_ids.unwrap_or_default().to_vec();
        tags.sort();
        let key = (period.start_date(), period.end_date(), tags);
        if let Some(rows) = self.memo().get(&key) {
            return Ok(Arc::clone(rows));
        }
        let mut scope = self.period_transactions(period);
        if let Some(ids) = tag_ids.filter(|ids| !ids.is_empty()) {
            scope = scope.with_any_tag(ids);
        }
        let rows = Arc::new(self.fetch_totals(&scope).await?);
        self.memo().insert(key, Arc::clone(&rows));
        Ok(rows)
    }

    fn memo(&self) -> std::sync::MutexGuard<'_, HashMap<PeriodKey, Arc<Vec<TotalsRow>>>> {
        self.totals_memo
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// `IncomeStatement#totals`: the counts and sums of a scope, defaulting to the reportable
    /// transactions. The date range only validates the call in Sure, since the period is part of
    /// the scope, so it is not used here.
    pub async fn totals(
        &self,
        transactions_scope: Option<TransactionScope>,
        _date_range: &Period,
    ) -> sqlx::Result<ScopeTotals> {
        let scope = transactions_scope
            .unwrap_or_else(|| TransactionScope::reportable(self.family.id, self.family.today));
        let rows = self.fetch_totals(&scope).await?;
        Ok(self.scope_totals(&rows))
    }

    fn scope_totals(&self, rows: &[TotalsRow]) -> ScopeTotals {
        let sum = |classification: &str| -> Decimal {
            rows.iter()
                .filter(|row| row.classification == classification)
                .map(|row| row.total)
                .sum()
        };
        ScopeTotals {
            transactions_count: rows.iter().map(|row| row.transactions_count).sum(),
            income_money: Money::new(sum("income"), &self.family.currency),
            expense_money: Money::new(sum("expense"), &self.family.currency),
            invested_money: Money::new(sum("investment"), &self.family.currency),
        }
    }

    /// `IncomeStatement#totals_for`: the totals of a period, optionally narrowed to some accounts
    /// and to transactions carrying any of some tags.
    pub async fn totals_for(
        &self,
        period: &Period,
        account_ids: Option<&[Uuid]>,
        tag_ids: Option<&[Uuid]>,
    ) -> sqlx::Result<ScopeTotals> {
        let mut scope = self.period_transactions(period);
        if let Some(ids) = account_ids.filter(|ids| !ids.is_empty()) {
            scope = scope.in_accounts(ids);
        }
        if let Some(ids) = tag_ids.filter(|ids| !ids.is_empty()) {
            scope = scope.with_any_tag(ids);
        }
        self.totals(Some(scope), period).await
    }

    /// `IncomeStatement#monthly_income_expense_totals`: income and expense per calendar month of
    /// the period, keyed by the first day of the month, in one query.
    pub async fn monthly_income_expense_totals(
        &self,
        period: &Period,
    ) -> sqlx::Result<BTreeMap<NaiveDate, MonthlyTotals>> {
        let rows = Totals::new(self.scoped_query(), self.period_transactions(period))
            .group_by_month()
            .call(&self.db)
            .await?;
        let mut months: BTreeMap<NaiveDate, MonthlyTotals> = BTreeMap::new();
        for row in &rows {
            let Some(month) = row.month else { continue };
            let entry = months.entry(month).or_insert(MonthlyTotals {
                income: Decimal::ZERO,
                expense: Decimal::ZERO,
                income_converted: false,
                expense_converted: false,
            });
            match row.classification.as_str() {
                "income" => {
                    entry.income += row.total;
                    entry.income_converted |= row.any_converted;
                }
                "expense" => {
                    entry.expense += row.total;
                    entry.expense_converted |= row.any_converted;
                }
                _ => {}
            }
        }
        Ok(months)
    }

    pub async fn expense_totals(
        &self,
        period: &Period,
        tag_ids: Option<&[Uuid]>,
    ) -> sqlx::Result<PeriodTotal> {
        let rows = self.totals_for_period(period, tag_ids).await?;
        self.build_period_total("expense", &rows).await
    }

    pub async fn income_totals(
        &self,
        period: &Period,
        tag_ids: Option<&[Uuid]>,
    ) -> sqlx::Result<PeriodTotal> {
        let rows = self.totals_for_period(period, tag_ids).await?;
        self.build_period_total("income", &rows).await
    }

    /// The part of `expense_totals` that paid the family's bills: the same filters, conversion and
    /// roll-up into parent categories, so the two subtract cleanly. A payment counts once at its
    /// entry's amount, however many occurrences it settles. A split payment counts through its
    /// children, so only the parts that are spending, each in its own category.
    pub async fn bill_expense_totals(&self, period: &Period) -> sqlx::Result<PeriodTotal> {
        let bill_entries = format!(
            "SELECT ra.entry_id FROM recurring_allocations ra \
             JOIN recurring_occurrences ro ON ro.id = ra.recurring_occurrence_id \
             JOIN recurring_transactions rt ON rt.id = ro.recurring_transaction_id \
             WHERE ra.state = 'confirmed' AND rt.family_id = '{}' AND rt.status <> 'ended' \
               AND rt.destination_account_id IS NULL AND rt.amount > 0",
            self.family.id
        );
        // `Entry.with_split_children(bill entries).select(:entryable_id)`: the bill entries and the
        // children of any that was split.
        let paying_bills = format!(
            "SELECT e.entryable_id FROM entries e WHERE e.entryable_type = 'Transaction' \
             AND (e.id IN ({bill_entries}) OR e.parent_entry_id IN ({bill_entries}))"
        );
        let scope = self
            .period_transactions(period)
            .and_sql(format!("transactions.id IN ({paying_bills})"));
        let rows = self.fetch_totals(&scope).await?;
        self.build_period_total("expense", &rows).await
    }

    /// `IncomeStatement#invested_total`: money moved into investment accounts in the period, for a
    /// family that does not count it as spending.
    pub async fn invested_total(&self, period: &Period) -> sqlx::Result<Money> {
        let rows = self.totals_for_period(period, None).await?;
        let total: Decimal = rows
            .iter()
            .filter(|row| row.classification == "investment")
            .map(|row| row.total)
            .sum();
        Ok(Money::new(total, &self.family.currency))
    }

    /// `IncomeStatement#net_category_totals`: expense minus income per category, each category
    /// on the side it nets to.
    pub async fn net_category_totals(&self, period: &Period) -> sqlx::Result<NetCategoryTotals> {
        let expense = self.expense_totals(period, None).await?;
        let income = self.income_totals(period, None).await?;
        let expense_by_cat = root_totals(&expense);
        let income_by_cat = root_totals(&income);

        let mut keys: Vec<CategoryKey> = expense_by_cat.iter().map(|(key, _)| *key).collect();
        for (key, _) in &income_by_cat {
            if !keys.contains(key) {
                keys.push(*key);
            }
        }

        let mut raw_expense: Vec<(Category, Decimal)> = Vec::new();
        let mut raw_income: Vec<(Category, Decimal)> = Vec::new();
        for key in keys {
            let exp = find_total(&expense_by_cat, key);
            let inc = find_total(&income_by_cat, key);
            let exp_total = exp.map(|ct| ct.total).unwrap_or_default();
            let inc_total = inc.map(|ct| ct.total).unwrap_or_default();
            let net = exp_total - inc_total;
            let Some(category) = exp.or(inc).map(|ct| ct.category.clone()) else {
                continue;
            };
            if net > Decimal::ZERO {
                raw_expense.push((category, net));
            } else if net < Decimal::ZERO {
                raw_income.push((category, -net));
            }
        }

        let total_net_expense: Decimal = raw_expense.iter().map(|(_, total)| *total).sum();
        let total_net_income: Decimal = raw_income.iter().map(|(_, total)| *total).sum();
        let currency = self.family.currency.clone();
        let categories = |raw: Vec<(Category, Decimal)>, whole: Decimal| -> Vec<CategoryTotal> {
            raw.into_iter()
                .map(|(category, total)| CategoryTotal {
                    category,
                    total,
                    currency: currency.clone(),
                    weight: weight(total, whole),
                })
                .collect()
        };
        Ok(NetCategoryTotals {
            net_expense_categories: categories(raw_expense, total_net_expense),
            net_income_categories: categories(raw_income, total_net_income),
            total_net_expense,
            total_net_income,
            currency: self.family.currency.clone(),
        })
    }

    /// `IncomeStatement#eligible_accounts`: the accounts these totals reflect: visible, not
    /// excluded from reports, and not tax-advantaged.
    pub async fn eligible_accounts(&self) -> sqlx::Result<Vec<Uuid>> {
        let tax_advantaged = &self.family.tax_advantaged_account_ids;
        let tax_clause = if tax_advantaged.is_empty() {
            String::new()
        } else {
            format!("AND id NOT IN ({})", uuid_list(tax_advantaged))
        };
        let sql = format!(
            "SELECT id FROM accounts WHERE family_id = $1 \
               AND status IN ('draft', 'active') AND exclude_from_reports = false {tax_clause}"
        );
        sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(self.family.id)
            .fetch_all(&self.db)
            .await
    }

    /// `IncomeStatement#reportable_transactions`: the ids of the period's reportable transactions
    /// that are not investment activity.
    pub async fn reportable_transactions(&self, period: &Period) -> sqlx::Result<Vec<Uuid>> {
        Totals::new(self.scoped_query(), self.period_transactions(period))
            .reportable_transaction_ids(&self.db)
            .await
    }

    /// `IncomeStatement#build_period_total`: the category totals of one classification, with each
    /// parent carrying its own entries plus its subcategories', and the synthetic Uncategorized
    /// and Other Investments categories holding what has no category.
    async fn build_period_total(
        &self,
        classification: &str,
        rows: &[TotalsRow],
    ) -> sqlx::Result<PeriodTotal> {
        let rows: Vec<&TotalsRow> = rows
            .iter()
            .filter(|row| row.classification == classification)
            .collect();
        let classification_total: Decimal = rows.iter().map(|row| row.total).sum();

        let categories = Category::for_family(&self.db, self.family.id).await?;
        let synthetic = [Category::uncategorized(), Category::other_investments()];
        let mut category_totals = Vec::new();
        for category in categories.iter().chain(synthetic.iter()) {
            let own: Decimal = if category.is_uncategorized() {
                rows.iter()
                    .filter(|r| r.category_id.is_none() && !r.is_uncategorized_investment)
                    .map(|r| r.total)
                    .sum()
            } else if category.is_other_investments() {
                rows.iter()
                    .filter(|r| r.category_id.is_none() && r.is_uncategorized_investment)
                    .map(|r| r.total)
                    .sum()
            } else {
                rows.iter()
                    .filter(|r| r.category_id == category.id)
                    .map(|r| r.total)
                    .sum()
            };
            let children: Decimal = if category.is_synthetic() {
                Decimal::ZERO
            } else {
                rows.iter()
                    .filter(|r| r.parent_category_id == category.id)
                    .map(|r| r.total)
                    .sum()
            };
            let total = own + children;
            category_totals.push(CategoryTotal {
                category: category.clone(),
                total,
                currency: self.family.currency.clone(),
                weight: weight(total, classification_total),
            });
        }

        let total = category_totals
            .iter()
            .filter(|ct| !ct.category.is_subcategory())
            .map(|ct| ct.total)
            .sum();
        Ok(PeriodTotal {
            classification: classification.to_string(),
            total,
            currency: self.family.currency.clone(),
            category_totals,
        })
    }
}

/// The category totals of a period, keyed, without subcategories (their totals are in their
/// parents).
fn root_totals(period_total: &PeriodTotal) -> Vec<(CategoryKey, &CategoryTotal)> {
    period_total
        .category_totals
        .iter()
        .filter(|ct| !ct.category.is_subcategory())
        .map(|ct| (CategoryKey::of(&ct.category), ct))
        .collect()
}

fn find_total<'a>(
    totals: &[(CategoryKey, &'a CategoryTotal)],
    key: CategoryKey,
) -> Option<&'a CategoryTotal> {
    totals
        .iter()
        .find(|(candidate, _)| *candidate == key)
        .map(|(_, ct)| *ct)
}
