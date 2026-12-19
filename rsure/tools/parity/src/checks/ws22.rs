//! WS-22: compare budget category budgeted, actual and available amounts with Sure's export.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::PathBuf,
};

use anyhow::Context;
use chrono::NaiveDate;
use feat_budgets::rollover::{RolloverCache, RolloverCalculator};
use feat_budgets::{budget::Budget, family::FamilyInfo};
use kernel::db::Db;
use rust_decimal::Decimal;
use serde::Deserialize;
use uuid::Uuid;

use super::{Check, Mismatch, TOLERANCE};

/// The stored carry can be stale until Sure renders a budget after a ledger change.
pub(crate) struct Rollover(pub NaiveDate);

impl Check for Rollover {
    fn name(&self) -> &'static str {
        "WS-22 budget rollover"
    }

    async fn run(&self, sure: &Db, rs: &Db) -> anyhow::Result<Vec<Mismatch>> {
        let Some(family_id) = crate::family(sure, rs).await? else {
            return Ok(Vec::new());
        };
        let family = FamilyInfo::load(rs, family_id, self.0).await?;
        let earliest: Option<NaiveDate> = sqlx::query_scalar(
            "SELECT MIN(start_date) FROM budgets \
             WHERE family_id = $1 AND user_id IS NULL AND budgeted_spending IS NOT NULL",
        )
        .bind(family_id)
        .fetch_one(rs)
        .await?;
        let Some(from) = earliest else {
            return Ok(Vec::new());
        };

        let cache = RolloverCache::default();
        let updates = RolloverCalculator::new(&family, &cache)
            .compute_updates(rs, from)
            .await?;
        let mut lines: HashMap<Uuid, (NaiveDate, String)> =
            sqlx::query_as::<_, (Uuid, NaiveDate, String)>(
                "SELECT bc.id, b.start_date, COALESCE(c.name, 'Uncategorized') \
             FROM budget_categories bc \
             JOIN budgets b ON b.id = bc.budget_id \
             LEFT JOIN categories c ON c.id = bc.category_id \
             WHERE b.family_id = $1",
            )
            .bind(family_id)
            .fetch_all(rs)
            .await?
            .into_iter()
            .map(|(id, date, name)| (id, (date, name)))
            .collect();

        let mut mismatches = Vec::new();
        for update in updates {
            let stored: Decimal = sqlx::query_scalar(
                "SELECT rolled_over_amount FROM budget_categories WHERE id = $1",
            )
            .bind(update.budget_category_id)
            .fetch_one(rs)
            .await?;
            if (stored - update.rolled_over_amount).abs() <= TOLERANCE {
                continue;
            }
            let (month, name) = lines
                .remove(&update.budget_category_id)
                .unwrap_or_else(|| (from, update.budget_category_id.to_string()));
            mismatches.push(
                Mismatch::values(
                    "budget_categories",
                    format!("{name} rolled_over_amount"),
                    stored,
                    update.rolled_over_amount,
                )
                .on(month),
            );
        }
        Ok(mismatches)
    }
}

#[derive(Debug, Deserialize)]
struct Export {
    family_id: Uuid,
    start_date: NaiveDate,
    end_date: NaiveDate,
    categories: Vec<Line>,
}

#[derive(Debug, Deserialize)]
struct Line {
    key: String,
    name: String,
    budgeted: Decimal,
    actual: Decimal,
    available: Decimal,
}

pub(crate) struct Amounts(pub NaiveDate, pub PathBuf);

impl Check for Amounts {
    fn name(&self) -> &'static str {
        "WS-22 budget category amounts"
    }

    async fn run(&self, sure: &Db, rs: &Db) -> anyhow::Result<Vec<Mismatch>> {
        let family_id = crate::family(sure, rs)
            .await?
            .context("no family for budget export")?;
        let export: Export = serde_json::from_slice(
            &std::fs::read(&self.1).with_context(|| format!("reading {}", self.1.display()))?,
        )
        .with_context(|| format!("parsing {}", self.1.display()))?;
        let mut out = Vec::new();
        if export.family_id != family_id {
            out.push(Mismatch::values(
                "budgets",
                "family_id",
                export.family_id,
                family_id,
            ));
            return Ok(out);
        }
        let family = FamilyInfo::load(rs, family_id, self.0).await?;
        let row: Option<(Uuid, NaiveDate, NaiveDate)> = sqlx::query_as(
            "SELECT id, start_date, end_date FROM budgets WHERE family_id = $1 AND user_id IS NULL AND start_date <= $2 AND end_date >= $2 ORDER BY start_date LIMIT 1",
        ).bind(family_id).bind(self.0).fetch_optional(rs).await?;
        let Some((id, start, end)) = row else {
            out.push(Mismatch::values("budgets", "budget", "present", "missing").on(self.0));
            return Ok(out);
        };
        if export.start_date != start || export.end_date != end {
            out.push(
                Mismatch::values(
                    "budgets",
                    "period",
                    format!("{}..{}", export.start_date, export.end_date),
                    format!("{start}..{end}"),
                )
                .on(start),
            );
        }
        let budget = Budget::load(rs, &family, id).await?;
        let mut actual = Vec::new();
        for view in budget.category_views() {
            actual.push(Line {
                key: view
                    .bc
                    .category_id
                    .map(|x| x.to_string())
                    .unwrap_or_else(|| "uncategorized".into()),
                name: view.bc.category.name.clone(),
                budgeted: view.bc.budgeted_spending,
                actual: view.actual_spending(),
                available: view.available_to_spend(),
            });
        }
        actual.push(Line {
            key: "uncategorized".into(),
            name: "Uncategorized".into(),
            budgeted: budget.uncategorized.budgeted_spending,
            actual: budget.uncategorized_view().actual_spending(),
            available: budget.uncategorized_view().available_to_spend(),
        });
        let count = export.categories.len();
        let sure_lines: BTreeMap<_, _> = export
            .categories
            .into_iter()
            .map(|l| (l.key.clone(), l))
            .collect();
        anyhow::ensure!(
            sure_lines.len() == count,
            "duplicate category in WS-22 export"
        );
        let rs_lines: BTreeMap<_, _> = actual.into_iter().map(|l| (l.key.clone(), l)).collect();
        out.extend(compare_lines(&sure_lines, &rs_lines, start));
        Ok(out)
    }
}

fn differs(sure: Decimal, rs: Decimal) -> bool {
    (sure - rs).abs() > TOLERANCE
}

fn compare_lines(
    sure_lines: &BTreeMap<String, Line>,
    rs_lines: &BTreeMap<String, Line>,
    date: NaiveDate,
) -> Vec<Mismatch> {
    let mut out = Vec::new();
    for key in BTreeSet::from_iter(sure_lines.keys().chain(rs_lines.keys())) {
        let (Some(s), Some(r)) = (sure_lines.get(key), rs_lines.get(key)) else {
            out.push(
                Mismatch::values(
                    "budget_categories",
                    key,
                    if sure_lines.contains_key(key) {
                        "present"
                    } else {
                        "missing"
                    },
                    if rs_lines.contains_key(key) {
                        "present"
                    } else {
                        "missing"
                    },
                )
                .on(date),
            );
            continue;
        };
        for (field, sv, rv) in [
            ("budgeted", s.budgeted, r.budgeted),
            ("actual", s.actual, r.actual),
            ("available", s.available, r.available),
        ] {
            if differs(sv, rv) {
                out.push(
                    Mismatch::values("budget_categories", format!("{} {field}", r.name), sv, rv)
                        .on(date),
                );
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::str::FromStr;

    fn decimal(value: &str) -> Decimal {
        Decimal::from_str(value).unwrap()
    }

    #[test]
    fn decimal_differences_respect_cent_tolerance() {
        assert!(!differs(decimal("10.00"), decimal("10.01")));
        assert!(differs(decimal("10.00"), decimal("10.02")));
    }

    #[test]
    fn parses_ruby_decimal_strings() {
        let export: Export = serde_json::from_str(r#"{"family_id":"00000000-0000-0000-0000-000000000001","start_date":"2026-03-01","end_date":"2026-03-31","categories":[{"key":"food","name":"Food","budgeted":"120.00","actual":"40.25","available":"79.75"}]}"#).unwrap();
        assert_eq!(export.categories[0].budgeted, decimal("120.00"));
        assert_eq!(export.categories[0].actual, decimal("40.25"));
        assert_eq!(export.categories[0].available, decimal("79.75"));
    }

    #[test]
    fn compares_missing_and_extra_categories_and_decimal_amounts() {
        let line = |key: &str, budgeted: &str| Line {
            key: key.into(),
            name: key.into(),
            budgeted: decimal(budgeted),
            actual: Decimal::ZERO,
            available: decimal(budgeted),
        };
        let sure = BTreeMap::from([
            ("missing-on-rs".into(), line("missing-on-rs", "10.00")),
            ("food".into(), line("food", "10.00")),
        ]);
        let rs = BTreeMap::from([
            ("extra-on-rs".into(), line("extra-on-rs", "10.00")),
            ("food".into(), line("food", "10.03")),
        ]);
        let mismatches = compare_lines(&sure, &rs, NaiveDate::from_ymd_opt(2026, 3, 1).unwrap());
        assert_eq!(mismatches.len(), 4);
    }
}
