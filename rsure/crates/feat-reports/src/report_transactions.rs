//! Report-specific transaction and trade breakdowns.
use analytics::category::Category;
use analytics::income_statement::IncomeStatement;
use analytics::sql::uuid_list;
use chrono::NaiveDate;
use kernel::period::Period;
use rust_decimal::Decimal;
use sqlx::FromRow;
use uuid::Uuid;

#[derive(Debug, Clone, Default)]
pub struct TransactionFilters {
    pub category_id: Option<Uuid>,
    pub account_id: Option<Uuid>,
    pub amount_min: Option<Decimal>,
    pub amount_max: Option<Decimal>,
    pub date_start: Option<NaiveDate>,
    pub date_end: Option<NaiveDate>,
    pub tag_ids: Vec<Uuid>,
}

#[derive(Debug, Clone, Copy, Default)]
pub enum BreakdownSort {
    #[default]
    Amount,
    Count,
}

#[derive(Debug, Clone, Copy, Default)]
pub enum SortDirection {
    Asc,
    #[default]
    Desc,
}

#[derive(Debug, Clone, FromRow)]
pub struct ReportRow {
    pub id: Uuid,
    pub name: String,
    pub date: NaiveDate,
    pub account_id: Uuid,
    pub category_id: Option<Uuid>,
    pub amount: Decimal,
    pub converted: Option<Decimal>,
    pub family_currency: bool,
    pub kind: String,
    pub trade: bool,
    /// A provider's pending flag on the transaction.
    pub pending: bool,
}

#[derive(Debug, Clone)]
pub struct BreakdownGroup {
    pub category: Category,
    pub expense: bool,
    pub total: Decimal,
    pub count: usize,
    pub has_transactions: bool,
    pub children: Vec<BreakdownChild>,
}

#[derive(Debug, Clone)]
pub struct BreakdownChild {
    pub category: Category,
    pub total: Decimal,
    pub count: usize,
    pub has_transactions: bool,
}

#[derive(Debug, Clone)]
pub struct ExpenseRow {
    pub id: Uuid,
    pub account_id: Uuid,
    pub account_name: String,
    pub category_id: Option<Uuid>,
    pub one_time: bool,
    pub name: String,
    pub date: NaiveDate,
    pub amount: Decimal,
}

#[derive(Debug, Clone)]
pub struct ReportTransactions {
    pub breakdown: Vec<BreakdownGroup>,
    pub biggest_expenses: Vec<ExpenseRow>,
}

fn excluded_kind(kind: &str, count_contributions: bool) -> bool {
    matches!(kind, "funds_movement" | "one_time" | "cc_payment")
        || (!count_contributions && kind == "investment_contribution")
}

/// The transactions used by the monthly CSV export. Trades are excluded.
pub async fn export_rows(
    statement: &IncomeStatement,
    period: &Period,
    filters: &TransactionFilters,
) -> sqlx::Result<Vec<ReportRow>> {
    let mut rows = load_rows(statement, period, filters, false).await?;
    rows.retain(|row| {
        !row.amount.is_zero()
            && !excluded_kind(
                &row.kind,
                statement.family().investment_contributions_as_spending,
            )
    });
    Ok(rows)
}

async fn load_rows(
    statement: &IncomeStatement,
    period: &Period,
    filters: &TransactionFilters,
    trades: bool,
) -> sqlx::Result<Vec<ReportRow>> {
    let family = statement.family();
    let scoped = statement.scoped_query();
    let mut conditions = format!(
        "a.family_id = '{}' AND a.status IN ('draft','active') AND a.exclude_from_reports = false AND e.excluded = false AND e.date BETWEEN '{}' AND '{}' {} {}",
        family.id,
        period.start_date(),
        period.end_date(),
        scoped.exclude_tax_advantaged_sql(),
        scoped.include_finance_accounts_sql()
    );
    if let Some(id) = filters.account_id {
        conditions.push_str(&format!(" AND a.id = '{id}'"));
    }
    if let Some(amount) = filters.amount_min {
        conditions.push_str(&format!(" AND ABS(e.amount) >= {amount}"));
    }
    if let Some(amount) = filters.amount_max {
        conditions.push_str(&format!(" AND ABS(e.amount) <= {amount}"));
    }
    if let Some(date) = filters.date_start {
        conditions.push_str(&format!(" AND e.date >= '{date}'"));
    }
    if let Some(date) = filters.date_end {
        conditions.push_str(&format!(" AND e.date <= '{date}'"));
    }
    let mut tx_conditions = conditions.clone();
    if let Some(id) = filters.category_id {
        tx_conditions.push_str(&format!(" AND (t.category_id = '{id}' OR t.category_id IN (SELECT id FROM categories WHERE family_id = '{}' AND parent_id = '{id}'))", family.id));
    }
    if !filters.tag_ids.is_empty() {
        tx_conditions.push_str(&format!(" AND t.id IN (SELECT tg.taggable_id FROM taggings tg JOIN tags ON tags.id = tg.tag_id WHERE tg.taggable_type = 'Transaction' AND tags.family_id = '{}' AND tg.tag_id IN ({}))", family.id, uuid_list(&filters.tag_ids)));
    }
    let rate = kernel::fx::rate_sql(
        "e.currency",
        &format!("'{}'", family.currency.replace('\'', "''")),
        "e.date",
    );
    let mut sql = format!(
        "SELECT e.id, e.name, e.date, e.account_id, t.category_id, e.amount, e.amount * {rate} AS converted, e.currency = '{}' AS family_currency, t.kind, false AS trade, NOT ({pending}) AS pending FROM entries e JOIN accounts a ON a.id = e.account_id JOIN transactions t ON t.id = e.entryable_id AND e.entryable_type = 'Transaction' WHERE {tx_conditions}",
        family.currency.replace('\'', "''"),
        pending = scoped.pending_providers_sql("t").trim_start_matches("AND ")
    );
    if trades && filters.category_id.is_none() && filters.tag_ids.is_empty() {
        sql.push_str(&format!(" UNION ALL SELECT e.id, e.name, e.date, e.account_id, NULL::uuid AS category_id, e.amount, e.amount * {rate} AS converted, e.currency = '{}' AS family_currency, '' AS kind, true AS trade, false AS pending FROM entries e JOIN accounts a ON a.id = e.account_id JOIN trades t ON t.id = e.entryable_id AND e.entryable_type = 'Trade' WHERE {conditions} AND (t.investment_activity_label IN ('Dividend','Interest','Fee') OR (t.qty = 0 AND (t.investment_activity_label IS NULL OR t.investment_activity_label NOT IN ('Buy','Sell','Reinvestment','Sweep In','Sweep Out','Exchange','Contribution','Withdrawal','Transfer'))))", family.currency.replace('\'', "''")));
    }
    sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .fetch_all(statement.db())
        .await
}

impl ReportTransactions {
    pub async fn load(
        statement: &IncomeStatement,
        period: &Period,
        filters: &TransactionFilters,
        sort: BreakdownSort,
        direction: SortDirection,
        limit: usize,
    ) -> sqlx::Result<Self> {
        let categories = Category::for_family(statement.db(), statement.family().id).await?;
        let rows = load_rows(statement, period, filters, true).await?;
        let mut breakdown: Vec<BreakdownGroup> = Vec::new();
        let mut biggest_expenses = Vec::new();
        for row in rows {
            let Some(converted) = row.converted else {
                continue;
            };
            let sign_agnostic = matches!(
                row.kind.as_str(),
                "loan_payment" | "investment_contribution"
            );
            // Pending and future-dated rows are left out, as the income statement leaves them out
            // of spending.
            if !row.trade
                && !row.pending
                && row.date <= statement.family().today
                && row.kind != "funds_movement"
                && row.kind != "cc_payment"
                && (statement.family().investment_contributions_as_spending
                    || row.kind != "investment_contribution")
                && (row.amount > Decimal::ZERO || (row.amount < Decimal::ZERO && sign_agnostic))
            {
                biggest_expenses.push((
                    row.family_currency,
                    ExpenseRow {
                        id: row.id,
                        account_id: row.account_id,
                        account_name: String::new(),
                        category_id: row.category_id,
                        one_time: row.kind == "one_time",
                        name: row.name.clone(),
                        date: row.date,
                        amount: converted.abs(),
                    },
                ));
            }
            if row.amount.is_zero()
                || (!row.trade
                    && excluded_kind(
                        &row.kind,
                        statement.family().investment_contributions_as_spending,
                    ))
            {
                continue;
            }
            let expense = row.amount > Decimal::ZERO;
            let category = row
                .category_id
                .and_then(|id| categories.iter().find(|c| c.id == Some(id)))
                .cloned()
                .unwrap_or_else(|| {
                    if row.trade {
                        Category::other_investments()
                    } else {
                        Category::uncategorized()
                    }
                });
            let parent = category
                .parent_id
                .and_then(|id| categories.iter().find(|c| c.id == Some(id)))
                .cloned();
            let root = parent.as_ref().unwrap_or(&category);
            let index = breakdown
                .iter()
                .position(|g| g.category == *root && g.expense == expense)
                .unwrap_or_else(|| {
                    breakdown.push(BreakdownGroup {
                        category: root.clone(),
                        expense,
                        total: Decimal::ZERO,
                        count: 0,
                        has_transactions: false,
                        children: Vec::new(),
                    });
                    breakdown.len() - 1
                });
            let group = &mut breakdown[index];
            group.total += converted.abs();
            group.count += 1;
            group.has_transactions |= !row.trade;
            if parent.is_some() {
                let child_index = group
                    .children
                    .iter()
                    .position(|c| c.category == category)
                    .unwrap_or_else(|| {
                        group.children.push(BreakdownChild {
                            category,
                            total: Decimal::ZERO,
                            count: 0,
                            has_transactions: false,
                        });
                        group.children.len() - 1
                    });
                let child = &mut group.children[child_index];
                child.total += converted.abs();
                child.count += 1;
                child.has_transactions |= !row.trade;
            }
        }
        let cmp = |a_amount: Decimal, a_count: usize, b_amount: Decimal, b_count: usize| {
            let order = match sort {
                BreakdownSort::Amount => a_amount.cmp(&b_amount),
                BreakdownSort::Count => a_count.cmp(&b_count),
            };
            match direction {
                SortDirection::Asc => order,
                SortDirection::Desc => order.reverse(),
            }
        };
        for group in &mut breakdown {
            group
                .children
                .sort_by(|a, b| cmp(a.total, a.count, b.total, b.count));
        }
        breakdown.sort_by(|a, b| cmp(a.total, a.count, b.total, b.count));
        // Rails loads family-currency candidates before foreign-currency rows.
        // Its final amount sort preserves that order for equal converted amounts.
        biggest_expenses.sort_by_key(|(family_currency, row)| {
            (std::cmp::Reverse(row.amount), !family_currency)
        });
        biggest_expenses.truncate(limit);
        let mut biggest_expenses: Vec<_> =
            biggest_expenses.into_iter().map(|(_, row)| row).collect();
        if !biggest_expenses.is_empty() {
            let ids: Vec<_> = biggest_expenses.iter().map(|row| row.account_id).collect();
            let accounts: Vec<(Uuid, String)> = sqlx::query_as(
                "SELECT id, name FROM accounts WHERE family_id = $1 AND id = ANY($2)",
            )
            .bind(statement.family().id)
            .bind(&ids)
            .fetch_all(statement.db())
            .await?;
            for row in &mut biggest_expenses {
                if let Some((_, name)) = accounts.iter().find(|(id, _)| *id == row.account_id) {
                    row.account_name.clone_from(name);
                }
            }
        }
        Ok(Self {
            breakdown,
            biggest_expenses,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::excluded_kind;

    #[test]
    fn report_breakdown_excludes_internal_and_one_time_activity() {
        for kind in ["funds_movement", "cc_payment", "one_time"] {
            assert!(excluded_kind(kind, true), "{kind}");
        }
        assert!(!excluded_kind("loan_payment", false));
        assert!(!excluded_kind("standard", false));
    }

    #[test]
    fn contributions_follow_the_family_preference() {
        assert!(excluded_kind("investment_contribution", false));
        assert!(!excluded_kind("investment_contribution", true));
    }
}
