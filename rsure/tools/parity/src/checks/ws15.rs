//! WS-15: the income statement per month and category against Sure's numbers.
//!
//! Sure's side is `tools/parity/ruby/ws15_export.rb`, run with `bin/rails runner` against a copy of
//! Sure's database; it prints the JSON that `read_export` loads. RSure's side is `compute`, which
//! runs the same `IncomeStatement` reads on the copy. `compare` reports every amount that differs
//! by more than a cent in the family currency.

#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::Path;

use analytics::income_statement::{CategoryKey, IncomeStatement};
use analytics::scope::FamilyScope;
use anyhow::Context;
use chrono::{Months, NaiveDate};
use kernel::db::Db;
use kernel::period::{Period, custom_month_end_for, custom_month_start_for};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Sure's totals are compared within a cent in the family currency.
pub const TOLERANCE: Decimal = Decimal::from_parts(1, 0, 0, false, 2);

/// The number of family-local months compared, ending with the month that contains today.
pub const MONTHS: u32 = 24;

/// One family's income statement for each of the last `MONTHS` months, as Sure or RSure computes it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Export {
    pub family_id: Uuid,
    pub currency: String,
    pub today: NaiveDate,
    pub months: Vec<MonthFlow>,
}

/// One month: `totals_for` for income and expense, and `expense_totals` / `income_totals` per
/// category. Decimals are strings in the JSON, as the Ruby script writes them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MonthFlow {
    /// `YYYY-MM` of the month's first day.
    pub month: String,
    pub start_date: NaiveDate,
    pub end_date: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    pub income: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub expense: Decimal,
    /// Keyed by category id, or `uncategorized` / `other_investments` for the synthetic ones.
    pub categories: BTreeMap<String, CategoryFlow>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CategoryFlow {
    #[serde(with = "rust_decimal::serde::str")]
    pub expense: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub income: Decimal,
}

/// One difference between Sure's export and RSure's.
#[derive(Debug, Clone, PartialEq)]
pub enum Mismatch {
    /// The two exports do not describe the same family, currency, day or month windows.
    Shape { detail: String },
    /// An amount differs by more than `TOLERANCE`. `field` is `income`, `expense`, or
    /// `categories.<key>.expense` / `categories.<key>.income`.
    Amount {
        month: String,
        field: String,
        sure: Decimal,
        rs: Decimal,
    },
}

impl fmt::Display for Mismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Shape { detail } => write!(f, "shape: {detail}"),
            Self::Amount {
                month,
                field,
                sure,
                rs,
            } => write!(f, "{month} {field}: sure {sure} vs rsure {rs}"),
        }
    }
}

/// Loads Sure's export written by `ws15_export.rb`.
pub fn read_export(path: &Path) -> anyhow::Result<Export> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))
}

/// The export as pretty JSON, in the shape `read_export` loads.
pub fn to_json(export: &Export) -> anyhow::Result<String> {
    Ok(serde_json::to_string_pretty(export)?)
}

/// RSure's numbers for the family, the last `MONTHS` months ending with the month of `today`.
///
/// Each month window is the family's custom month (`month_start_day`) containing `today` shifted
/// back by whole months, the same windows Sure's script builds.
pub async fn compute(db: &Db, family_id: Uuid, today: NaiveDate) -> anyhow::Result<Export> {
    let family = FamilyScope::load(db, family_id, today).await?;
    let month_start_day: i32 =
        sqlx::query_scalar("SELECT month_start_day FROM families WHERE id = $1")
            .bind(family_id)
            .fetch_one(db)
            .await?;
    let month_start_day = u32::try_from(month_start_day).context("month_start_day")?;
    let currency = family.currency.clone();
    let statement = IncomeStatement::new(db.clone(), family, None);

    let mut months = Vec::with_capacity(MONTHS as usize);
    for offset in 0..MONTHS {
        let anchor = today
            .checked_sub_months(Months::new(offset))
            .context("month out of range")?;
        let start_date = custom_month_start_for(month_start_day, anchor);
        let end_date = custom_month_end_for(month_start_day, anchor);
        let period = Period::custom(start_date, end_date)?;
        months.push(month_flow(&statement, &period, start_date, end_date).await?);
    }
    Ok(Export {
        family_id,
        currency,
        today,
        months,
    })
}

async fn month_flow(
    statement: &IncomeStatement,
    period: &Period,
    start_date: NaiveDate,
    end_date: NaiveDate,
) -> anyhow::Result<MonthFlow> {
    let totals = statement.totals_for(period, None, None).await?;
    let mut categories: BTreeMap<String, CategoryFlow> = BTreeMap::new();
    for ct in &statement
        .expense_totals(period, None)
        .await?
        .category_totals
    {
        categories
            .entry(category_key(&ct.category))
            .or_default()
            .expense = ct.total;
    }
    for ct in &statement.income_totals(period, None).await?.category_totals {
        categories
            .entry(category_key(&ct.category))
            .or_default()
            .income = ct.total;
    }
    Ok(MonthFlow {
        month: start_date.format("%Y-%m").to_string(),
        start_date,
        end_date,
        income: totals.income_money.amount(),
        expense: totals.expense_money.amount(),
        categories,
    })
}

fn category_key(category: &analytics::category::Category) -> String {
    CategoryKey::of(category).sort_label()
}

/// Computes RSure's export and compares it with Sure's file.
pub async fn run(
    db: &Db,
    family_id: Uuid,
    today: NaiveDate,
    sure_export: &Path,
) -> anyhow::Result<Vec<Mismatch>> {
    let sure = read_export(sure_export)?;
    let rs = compute(db, family_id, today).await?;
    Ok(compare(&sure, &rs))
}

/// Every difference between the two exports. Categories missing on one side count as zero there.
pub fn compare(sure: &Export, rs: &Export) -> Vec<Mismatch> {
    let mut out = Vec::new();
    if sure.family_id != rs.family_id {
        shape(
            &mut out,
            format!("family {} vs {}", sure.family_id, rs.family_id),
        );
    }
    if sure.currency != rs.currency {
        shape(
            &mut out,
            format!("currency {} vs {}", sure.currency, rs.currency),
        );
    }
    if sure.today != rs.today {
        shape(&mut out, format!("today {} vs {}", sure.today, rs.today));
    }
    if sure.months.len() != rs.months.len() {
        shape(
            &mut out,
            format!("{} months vs {}", sure.months.len(), rs.months.len()),
        );
        return out;
    }
    for (s, r) in sure.months.iter().zip(&rs.months) {
        if s.month != r.month || s.start_date != r.start_date || s.end_date != r.end_date {
            shape(
                &mut out,
                format!(
                    "window {} {}..{} vs {} {}..{}",
                    s.month, s.start_date, s.end_date, r.month, r.start_date, r.end_date
                ),
            );
            continue;
        }
        compare_month(&mut out, s, r);
    }
    out
}

fn compare_month(out: &mut Vec<Mismatch>, sure: &MonthFlow, rs: &MonthFlow) {
    amount(out, &sure.month, "income", sure.income, rs.income);
    amount(out, &sure.month, "expense", sure.expense, rs.expense);
    let keys: BTreeSet<&String> = sure.categories.keys().chain(rs.categories.keys()).collect();
    for key in keys {
        let s = sure.categories.get(key).cloned().unwrap_or_default();
        let r = rs.categories.get(key).cloned().unwrap_or_default();
        amount(
            out,
            &sure.month,
            &format!("categories.{key}.expense"),
            s.expense,
            r.expense,
        );
        amount(
            out,
            &sure.month,
            &format!("categories.{key}.income"),
            s.income,
            r.income,
        );
    }
}

fn amount(out: &mut Vec<Mismatch>, month: &str, field: &str, sure: Decimal, rs: Decimal) {
    if (sure - rs).abs() > TOLERANCE {
        out.push(Mismatch::Amount {
            month: month.to_string(),
            field: field.to_string(),
            sure,
            rs,
        });
    }
}

fn shape(out: &mut Vec<Mismatch>, detail: String) {
    out.push(Mismatch::Shape { detail });
}

#[cfg(test)]
mod tests {
    use std::str::FromStr;

    use super::*;

    fn dec(value: &str) -> Decimal {
        Decimal::from_str(value).unwrap()
    }

    fn month(start: NaiveDate, income: &str, expense: &str) -> MonthFlow {
        MonthFlow {
            month: start.format("%Y-%m").to_string(),
            start_date: start,
            end_date: custom_month_end_for(1, start),
            income: dec(income),
            expense: dec(expense),
            categories: BTreeMap::new(),
        }
    }

    fn export(months: Vec<MonthFlow>) -> Export {
        Export {
            family_id: Uuid::nil(),
            currency: "USD".to_string(),
            today: NaiveDate::from_ymd_opt(2026, 3, 10).unwrap(),
            months,
        }
    }

    fn march() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 3, 1).unwrap()
    }

    fn small() -> Export {
        let mut march = month(march(), "100.00", "40.00");
        march.categories.insert(
            "uncategorized".to_string(),
            CategoryFlow {
                expense: dec("40.00"),
                income: dec("0"),
            },
        );
        export(vec![
            march,
            month(NaiveDate::from_ymd_opt(2026, 2, 1).unwrap(), "0.0", "0.0"),
        ])
    }

    #[test]
    fn identical_exports_have_no_differences() {
        let sure = small();
        assert_eq!(compare(&sure, &sure.clone()), Vec::new());
    }

    #[test]
    fn amounts_within_a_cent_match() {
        let sure = small();
        let mut rs = small();
        rs.months[0].income = dec("100.004");
        rs.months[0]
            .categories
            .get_mut("uncategorized")
            .unwrap()
            .expense = dec("39.995");
        assert_eq!(compare(&sure, &rs), Vec::new());
    }

    #[test]
    fn amounts_beyond_a_cent_are_reported() {
        let sure = small();
        let mut rs = small();
        rs.months[0].income = dec("100.02");
        assert_eq!(
            compare(&sure, &rs),
            vec![Mismatch::Amount {
                month: "2026-03".to_string(),
                field: "income".to_string(),
                sure: dec("100.00"),
                rs: dec("100.02"),
            }]
        );
    }

    #[test]
    fn a_category_missing_on_one_side_counts_as_zero() {
        let sure = small();
        let mut rs = small();
        rs.months[0].categories.remove("uncategorized");
        assert_eq!(
            compare(&sure, &rs),
            vec![Mismatch::Amount {
                month: "2026-03".to_string(),
                field: "categories.uncategorized.expense".to_string(),
                sure: dec("40.00"),
                rs: dec("0"),
            }]
        );
        rs.months[0]
            .categories
            .insert("other_investments".to_string(), CategoryFlow::default());
        assert_eq!(compare(&sure, &rs).len(), 1);
    }

    #[test]
    fn different_month_windows_are_a_shape_difference() {
        let sure = small();
        let mut rs = small();
        rs.months[1].start_date = NaiveDate::from_ymd_opt(2026, 1, 15).unwrap();
        let mismatches = compare(&sure, &rs);
        assert!(matches!(mismatches.as_slice(), [Mismatch::Shape { .. }]));
    }

    #[test]
    fn a_different_number_of_months_is_a_shape_difference() {
        let sure = small();
        let mut rs = small();
        rs.months.pop();
        assert!(matches!(
            compare(&sure, &rs).as_slice(),
            [Mismatch::Shape { .. }]
        ));
    }

    #[test]
    fn reads_the_shape_the_ruby_script_writes() {
        let json = r#"{
            "family_id": "00000000-0000-0000-0000-000000000000",
            "currency": "USD",
            "today": "2026-03-10",
            "months": [{
                "month": "2026-03",
                "start_date": "2026-03-01",
                "end_date": "2026-03-31",
                "income": "100.0",
                "expense": "40.5",
                "categories": {
                    "uncategorized": { "expense": "40.5", "income": "0.0" },
                    "other_investments": { "expense": "0.0", "income": "0.0" }
                }
            }]
        }"#;
        let export: Export = serde_json::from_str(json).unwrap();
        assert_eq!(export.months[0].income, dec("100.0"));
        assert_eq!(
            export.months[0].categories["uncategorized"].expense,
            dec("40.5")
        );
        let round_trip: Export = serde_json::from_str(&to_json(&export).unwrap()).unwrap();
        assert_eq!(round_trip, export);
    }

    #[tokio::test]
    async fn dylan_family_export_matches_itself_and_reports_a_perturbed_copy() {
        use kernel::test_support::{fixtures_at, identify, test_db};

        let db = test_db().await;
        let today = NaiveDate::from_ymd_opt(2026, 3, 10).unwrap();
        fixtures_at(&db, today.and_hms_opt(12, 0, 0).unwrap())
            .await
            .unwrap();
        let family_id = identify("dylan_family");

        let sure = compute(&db, family_id, today).await.unwrap();
        assert_eq!(sure.months.len(), MONTHS as usize);
        assert_eq!(
            compare(&sure, &compute(&db, family_id, today).await.unwrap()),
            Vec::new()
        );

        let json = to_json(&sure).unwrap();
        let reread: Export = serde_json::from_str(&json).unwrap();
        assert_eq!(compare(&sure, &reread), Vec::new());

        let mut perturbed = sure.clone();
        perturbed.months[0].income += Decimal::ONE;
        perturbed.months[0]
            .categories
            .entry("uncategorized".to_string())
            .or_default()
            .expense += dec("0.5");
        let fields: Vec<String> = compare(&sure, &perturbed)
            .into_iter()
            .map(|m| match m {
                Mismatch::Amount { field, .. } => field,
                Mismatch::Shape { detail } => panic!("unexpected shape difference: {detail}"),
            })
            .collect();
        assert_eq!(fields, vec!["income", "categories.uncategorized.expense"]);
    }

    /// The ws15 parity check against Sure itself, run by hand after `ws15_export.rb` has written
    /// `sure_ws15.json` (in this crate's directory) from the same database (`oracle`, next to
    /// `DATABASE_URL`'s). The family and the date come from that file.
    #[tokio::test]
    #[ignore = "needs the Ruby export of Sure's numbers, see tools/parity/ruby/ws15_export.rb"]
    async fn rsure_matches_sures_income_statement_on_the_oracle_database() {
        let base = std::env::var("DATABASE_URL").expect("DATABASE_URL");
        let url = format!(
            "{}/oracle",
            base.rsplit_once('/').expect("a database URL").0
        );
        let db = sqlx::PgPool::connect(&url).await.unwrap();
        let path = Path::new("sure_ws15.json");
        let sure = read_export(path).unwrap();
        let mismatches = run(&db, sure.family_id, sure.today, path).await.unwrap();
        assert_eq!(mismatches, Vec::new(), "RSure differs from Sure");
    }
}
