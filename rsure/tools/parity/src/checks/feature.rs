use std::collections::BTreeSet;
use std::path::Path;

use anyhow::{Context, Result};
use chrono::NaiveDate;
use engine_balances::parity::Difference;
use kernel::db::Db;

use super::{Check, Mismatch, ws12, ws15, ws23, ws24, ws25};

pub(crate) struct BalanceOracle(pub NaiveDate);

impl Check for BalanceOracle {
    fn name(&self) -> &'static str {
        "WS-12 balance oracle"
    }

    async fn run(&self, sure: &Db, rs: &Db) -> Result<Vec<Mismatch>> {
        let family = crate::family(sure, rs).await?;
        let mut mismatches = Vec::new();
        for account in ws12::run(rs, family, self.0).await? {
            let mut first = BTreeSet::new();
            let mut differences = account.differences;
            differences.sort_by_key(|difference| match difference {
                Difference::Missing { date }
                | Difference::Extra { date }
                | Difference::Column { date, .. } => *date,
            });
            for difference in differences {
                let (column, date, sure, rs) = match difference {
                    Difference::Missing { date } => (
                        "missing stored row",
                        date,
                        "missing".into(),
                        "present".into(),
                    ),
                    Difference::Extra { date } => {
                        ("extra stored row", date, "present".into(), "missing".into())
                    }
                    Difference::Column {
                        date,
                        column,
                        calculated,
                        stored,
                    } => (column, date, stored.to_string(), calculated.to_string()),
                };
                if first.insert(column) {
                    mismatches.push(
                        Mismatch::values(
                            "balances",
                            format!("{} {column}", account.account_id),
                            sure,
                            rs,
                        )
                        .on(date),
                    );
                }
            }
        }
        Ok(mismatches)
    }
}

pub(crate) struct IncomeStatement<'a> {
    pub today: NaiveDate,
    pub export: &'a Path,
}

impl Check for IncomeStatement<'_> {
    fn name(&self) -> &'static str {
        "WS-15 income statement"
    }

    async fn run(&self, sure: &Db, rs: &Db) -> Result<Vec<Mismatch>> {
        let family = crate::family(sure, rs)
            .await?
            .context("WS-15 needs a Sure family")?;
        Ok(ws15::run(rs, family, self.today, self.export)
            .await?
            .into_iter()
            .map(|difference| match difference {
                ws15::Mismatch::Shape { detail } => {
                    Mismatch::values("income_statement", "export shape", "export", detail)
                }
                ws15::Mismatch::Amount {
                    month,
                    field,
                    sure,
                    rs,
                } => Mismatch::values("income_statement", format!("{month} {field}"), sure, rs),
            })
            .collect())
    }
}

pub(crate) struct Recurring(pub NaiveDate);

impl Check for Recurring {
    fn name(&self) -> &'static str {
        "WS-23 recurring"
    }

    async fn run(&self, sure: &Db, rs: &Db) -> Result<Vec<Mismatch>> {
        use ws23::{AllocationDifference, OccurrenceDifference};

        let Some(family) = crate::family(sure, rs).await? else {
            return Ok(Vec::new());
        };
        let report = ws23::run(rs, family, self.0).await?;
        if report.is_clean() {
            return Ok(Vec::new());
        }
        let mut mismatches = Vec::new();
        for occurrence in report.occurrences {
            let (series, date, sure, rs) = match occurrence {
                OccurrenceDifference::Missing {
                    series_id,
                    original_due_on,
                    due_on,
                } => (
                    series_id,
                    original_due_on,
                    "missing".into(),
                    due_on.to_string(),
                ),
                OccurrenceDifference::Extra {
                    series_id,
                    original_due_on,
                    stored_due_on,
                } => (
                    series_id,
                    original_due_on,
                    stored_due_on.to_string(),
                    "missing".into(),
                ),
                OccurrenceDifference::DateShifted {
                    series_id,
                    original_due_on,
                    stored_due_on,
                    expected_due_on,
                } => (
                    series_id,
                    original_due_on,
                    stored_due_on.to_string(),
                    expected_due_on.to_string(),
                ),
            };
            mismatches.push(Mismatch::values("recurring_occurrences", series, sure, rs).on(date));
        }
        for allocation in report.allocations {
            match allocation {
                AllocationDifference::NoLongerExplains {
                    allocation_id,
                    entry_id,
                    ..
                } => mismatches.push(Mismatch::values(
                    "recurring_allocations",
                    allocation_id,
                    entry_id,
                    "missing",
                )),
                AllocationDifference::ConfidenceChanged {
                    allocation_id,
                    stored,
                    derived,
                    ..
                } => mismatches.push(Mismatch::values(
                    "recurring_allocations",
                    allocation_id,
                    format!("{stored:?}"),
                    derived,
                )),
            }
        }
        for detection in report.detection {
            mismatches.push(Mismatch::values(
                "recurring_transactions",
                format!("{} {}", detection.account_id, detection.key),
                "missing",
                detection.expected_amount_avg,
            ));
        }
        Ok(mismatches)
    }
}

pub(crate) struct LoanSchedule<'a> {
    pub today: NaiveDate,
    pub export: &'a Path,
}

impl Check for LoanSchedule<'_> {
    fn name(&self) -> &'static str {
        "WS-25 loan schedule"
    }

    async fn run(&self, sure: &Db, rs: &Db) -> Result<Vec<Mismatch>> {
        let family = crate::family(sure, rs)
            .await?
            .context("WS-25 needs a Sure family")?;
        Ok(ws25::run(rs, family, self.today, self.export)
            .await?
            .into_iter()
            .map(|difference| Mismatch::values("loan_schedule", "loan", "Sure", difference))
            .collect())
    }
}

/// WS-24: the holdings, quantities, market values and cost bases Sure stored for investment
/// accounts without a provider, against the forward calculator.
pub(crate) struct Holdings(pub NaiveDate);

impl Check for Holdings {
    fn name(&self) -> &'static str {
        "WS-24 holdings"
    }

    async fn run(&self, sure: &Db, rs: &Db) -> Result<Vec<Mismatch>> {
        use ws24::HoldingDifference as Difference;

        let family = crate::family(sure, rs).await?;
        let report = ws24::run(rs, family, self.0).await?;
        let mismatches = report
            .differences
            .into_iter()
            .map(|difference| match difference {
                Difference::Extra {
                    account_id,
                    security_id,
                    date,
                } => Mismatch::values(
                    "holdings",
                    format!("{account_id} {security_id}"),
                    "present",
                    "missing",
                )
                .on(date),
                Difference::Missing {
                    account_id,
                    security_id,
                    date,
                } => Mismatch::values(
                    "holdings",
                    format!("{account_id} {security_id}"),
                    "missing",
                    "present",
                )
                .on(date),
                Difference::Quantity {
                    account_id,
                    security_id,
                    date,
                    stored,
                    calculated,
                } => Mismatch::values(
                    "holdings",
                    format!("{account_id} {security_id} qty"),
                    stored,
                    calculated,
                )
                .on(date),
                Difference::Amount {
                    account_id,
                    security_id,
                    date,
                    stored,
                    calculated,
                } => Mismatch::values(
                    "holdings",
                    format!("{account_id} {security_id} amount"),
                    stored,
                    calculated,
                )
                .on(date),
                Difference::CostBasis {
                    account_id,
                    security_id,
                    date,
                    stored,
                    calculated,
                } => Mismatch::values(
                    "holdings",
                    format!("{account_id} {security_id} cost_basis"),
                    stored,
                    calculated,
                )
                .on(date),
            })
            .collect();
        Ok(mismatches)
    }
}
