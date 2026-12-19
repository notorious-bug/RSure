use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result, ensure};
use chrono::NaiveDate;
use engine_balances::{calc::Strategy, facts::AccountFacts, materializer::Materializer, parity};
use feat_investments::engine::materializer as holdings;
use kernel::db::Db;
use rust_decimal::Decimal;
use sqlx::PgConnection;
use sure_copy::{COPY_LOCK, TARGET_MARKER};
use uuid::Uuid;

use super::{Check, Mismatch, TOLERANCE};

pub(crate) struct Recompute<'a> {
    pub target: &'a str,
    pub today: NaiveDate,
}

impl Check for Recompute<'_> {
    fn name(&self) -> &'static str {
        "recomputed balances"
    }

    async fn run(&self, sure: &Db, rs: &Db) -> Result<Vec<Mismatch>> {
        // Hold the lock on a dedicated pool connection until all balance syncs and reads complete.
        let mut guard = rs.begin().await?;
        check_target(&mut guard, self.target).await?;
        crate::family(sure, rs).await?;
        let source = parity::account_ids(sure, None).await?;
        let target = parity::account_ids(rs, None).await?;
        ensure!(
            source.iter().copied().collect::<BTreeSet<_>>() == target.iter().copied().collect(),
            "Sure and RSure account IDs differ"
        );
        let mut accounts = Vec::new();
        for id in target {
            let facts = AccountFacts::load(rs, id, self.today).await?;
            let strategy = if facts.linked {
                Strategy::Reverse
            } else {
                Strategy::Forward
            };
            accounts.push((id, strategy, facts.accountable_type == "Investment"));
        }
        let stored = balances(sure)
            .await
            .context("reading stored Sure balances")?;
        sqlx::query("TRUNCATE public.balances").execute(rs).await?;
        let mut mismatches = Vec::new();
        for (id, strategy, investment) in accounts {
            if investment {
                let holding_strategy = match strategy {
                    Strategy::Forward => holdings::Strategy::Forward,
                    Strategy::Reverse => holdings::Strategy::Reverse,
                };
                holdings::materialize_holdings(rs, id, holding_strategy, self.today, None)
                    .await
                    .with_context(|| format!("recomputing holdings for {id}; restore the disposable copy before retrying"))?;
                mismatches.extend(compare_holdings(sure, rs, id, self.today).await?);
            }
            Materializer::new(id, strategy, self.today)
                .materialize_balances(rs)
                .await
                .with_context(|| {
                    format!("recomputing account {id}; restore the disposable copy before retrying")
                })?;
        }
        let recomputed = balances(rs)
            .await
            .context("reading recomputed RSure balances")?;
        mismatches.extend(compare(&stored, &recomputed));
        guard.commit().await?;
        Ok(mismatches)
    }
}

async fn compare_holdings(
    sure: &Db,
    rs: &Db,
    account: Uuid,
    today: NaiveDate,
) -> Result<Vec<Mismatch>> {
    type Key = (Uuid, NaiveDate, String);
    type Values = (Decimal, Decimal, Option<Decimal>);
    async fn read(db: &Db, account: Uuid, today: NaiveDate) -> Result<BTreeMap<Key, Values>> {
        let rows: Vec<(Uuid, NaiveDate, String, Decimal, Decimal, Option<Decimal>)> = sqlx::query_as(
            "SELECT security_id, date, currency, qty, amount,
                    CASE WHEN NOT cost_basis_locked AND (cost_basis_source IS NULL OR cost_basis_source = 'calculated')
                         THEN cost_basis END
             FROM holdings WHERE account_id = $1 AND account_provider_id IS NULL AND date <= $2",
        ).bind(account).bind(today).fetch_all(db).await?;
        Ok(rows
            .into_iter()
            .map(|(security, date, currency, qty, amount, basis)| {
                ((security, date, currency), (qty, amount, basis))
            })
            .collect())
    }
    let before = read(sure, account, today).await?;
    let after = read(rs, account, today).await?;
    let mut differences = Vec::new();
    for key in before.keys().chain(after.keys()).collect::<BTreeSet<_>>() {
        let (security, date, currency) = key;
        let label = format!("{account} {security} {currency}");
        let (Some(a), Some(b)) = (before.get(key), after.get(key)) else {
            let present = |rows: &BTreeMap<Key, Values>| {
                if rows.contains_key(key) {
                    "present"
                } else {
                    "missing"
                }
            };
            differences.push(
                Mismatch::values("holdings", label, present(&before), present(&after)).on(*date),
            );
            continue;
        };
        for (column, old, new, tolerance) in [
            ("quantity", Some(a.0), Some(b.0), super::ws24::QTY_TOLERANCE),
            ("amount", Some(a.1), Some(b.1), TOLERANCE),
            ("cost basis", a.2, b.2, TOLERANCE),
        ] {
            if let (Some(old), Some(new)) = (old, new)
                && old
                    .checked_sub(new)
                    .is_none_or(|delta| delta.abs() > tolerance)
            {
                differences.push(
                    Mismatch::values(
                        "holdings",
                        format!("{label} {column}"),
                        old.to_string(),
                        new.to_string(),
                    )
                    .on(*date),
                );
            }
        }
    }
    Ok(differences)
}

async fn check_target(guard: &mut PgConnection, expected: &str) -> Result<()> {
    let (database, marker): (String, Option<String>) = sqlx::query_as(
        "SELECT datname, shobj_description(oid, 'pg_database')
           FROM pg_database WHERE datname = current_database()",
    )
    .fetch_one(&mut *guard)
    .await?;
    ensure!(
        database == expected,
        "--recompute-target differs from the connected RSure database name"
    );
    ensure!(
        marker.as_deref() == Some(TARGET_MARKER),
        "recompute requires a disposable target made by sure-copy"
    );
    let locked: bool = sqlx::query_scalar("SELECT pg_try_advisory_xact_lock($1)")
        .bind(COPY_LOCK)
        .fetch_one(&mut *guard)
        .await?;
    ensure!(
        locked,
        "the target is the source database or another copy operation is in progress"
    );
    let other_clients: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM pg_stat_activity
           WHERE datname = current_database() AND backend_type = 'client backend'
             AND pid <> pg_backend_pid())",
    )
    .fetch_one(guard)
    .await?;
    ensure!(
        !other_clients,
        "disconnect other clients from the recompute target"
    );
    Ok(())
}

#[derive(Clone, Ord, PartialOrd, PartialEq, Eq)]
struct Series {
    account: Uuid,
    currency: String,
}

type Day = Vec<Option<Decimal>>;
type Balances = BTreeMap<Series, BTreeMap<NaiveDate, Day>>;

const COLUMNS: [&str; 16] = [
    "balance",
    "cash_balance",
    "start_balance",
    "start_cash_balance",
    "start_non_cash_balance",
    "cash_inflows",
    "cash_outflows",
    "non_cash_inflows",
    "non_cash_outflows",
    "cash_adjustments",
    "non_cash_adjustments",
    "net_market_flows",
    "flows_factor",
    "end_balance",
    "end_cash_balance",
    "end_non_cash_balance",
];

async fn balances(db: &Db) -> Result<Balances> {
    let rows: Vec<(Uuid, String, NaiveDate, Day)> = sqlx::query_as(
        "SELECT account_id, currency, date,
                ARRAY[balance, cash_balance, start_balance, start_cash_balance,
                      start_non_cash_balance, cash_inflows, cash_outflows, non_cash_inflows,
                      non_cash_outflows, cash_adjustments, non_cash_adjustments, net_market_flows,
                      flows_factor::numeric, end_balance, end_cash_balance, end_non_cash_balance]
           FROM public.balances",
    )
    .fetch_all(db)
    .await?;
    let mut balances = Balances::new();
    for (account, currency, date, day) in rows {
        balances
            .entry(Series { account, currency })
            .or_default()
            .insert(date, day);
    }
    Ok(balances)
}

fn compare(sure: &Balances, rs: &Balances) -> Vec<Mismatch> {
    let mut mismatches = Vec::new();
    let series_keys: BTreeSet<_> = sure.keys().chain(rs.keys()).collect();
    let empty = BTreeMap::new();
    for series in series_keys {
        let sure_series = sure.get(series).unwrap_or(&empty);
        let rs_series = rs.get(series).unwrap_or(&empty);
        let dates: BTreeSet<_> = sure_series.keys().chain(rs_series.keys()).collect();
        let mut reported = BTreeSet::new();
        let key = format!("{} {}", series.account, series.currency);
        for date in dates {
            match (sure_series.get(date), rs_series.get(date)) {
                (Some(sure_day), Some(rs_day)) => {
                    for ((column, sure), rs) in COLUMNS.iter().zip(sure_day).zip(rs_day) {
                        let differs = match (sure, rs) {
                            (Some(sure), Some(rs)) => sure
                                .checked_sub(*rs)
                                .is_none_or(|delta| delta.abs() > TOLERANCE),
                            _ => sure != rs,
                        };
                        if differs && reported.insert(*column) {
                            let format = |value: &Option<Decimal>| {
                                value.map_or_else(|| "NULL".to_string(), |v| v.to_string())
                            };
                            mismatches.push(
                                Mismatch::values(
                                    "balances",
                                    format!("{key} {column}"),
                                    format(sure),
                                    format(rs),
                                )
                                .on(*date),
                            );
                        }
                    }
                }
                (sure_day, rs_day) => {
                    if reported.insert("row") {
                        let presence =
                            |day: Option<&Day>| if day.is_some() { "present" } else { "missing" };
                        mismatches.push(
                            Mismatch::values(
                                "balances",
                                format!("{key} row"),
                                presence(sure_day),
                                presence(rs_day),
                            )
                            .on(*date),
                        );
                    }
                }
            }
        }
    }
    mismatches
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn holdings_comparison_accepts_identical_fixture_rows() {
        let db = kernel::test_support::test_db().await;
        kernel::test_support::fixtures(&db).await.unwrap();
        let account = kernel::test_support::identify("investment");
        let differences = compare_holdings(&db, &db, account, chrono::Utc::now().date_naive())
            .await
            .unwrap();
        assert!(differences.is_empty());
    }

    #[test]
    fn compares_first_difference_per_column_with_an_inclusive_cent_tolerance() {
        let start = NaiveDate::from_ymd_opt(2026, 12, 1).unwrap();
        let second = start.succ_opt().unwrap();
        let third = second.succ_opt().unwrap();
        let fourth = third.succ_opt().unwrap();
        let series = Series {
            account: Uuid::nil(),
            currency: "USD".into(),
        };
        let row = |cents| vec![Some(Decimal::new(cents, 2)); COLUMNS.len()];
        let sure = Balances::from([(
            series.clone(),
            BTreeMap::from([(start, row(100)), (second, row(100)), (third, row(100))]),
        )]);
        let rs = Balances::from([(
            series,
            BTreeMap::from([
                (start, row(99)),
                (second, row(98)),
                (third, row(97)),
                (fourth, row(96)),
            ]),
        )]);
        let differences = compare(&sure, &rs);
        assert_eq!(differences.len(), COLUMNS.len() + 1);
        assert_eq!(differences[0].date, Some(second));
        assert_eq!(differences[0].sure, "1.00");
        assert_eq!(differences[0].rs, "0.98");
        assert_eq!(differences.last().unwrap().date, Some(fourth));
        assert_eq!(differences.last().unwrap().sure, "missing");
        assert_eq!(differences.last().unwrap().rs, "present");
    }

    #[test]
    fn opposite_decimal_extremes_are_a_difference_without_overflow() {
        let start = NaiveDate::from_ymd_opt(2026, 12, 1).unwrap();
        let series = Series {
            account: Uuid::nil(),
            currency: "USD".into(),
        };
        let sure = Balances::from([(
            series.clone(),
            BTreeMap::from([(start, vec![Some(Decimal::MAX); COLUMNS.len()])]),
        )]);
        let rs = Balances::from([(
            series,
            BTreeMap::from([(start, vec![Some(Decimal::MIN); COLUMNS.len()])]),
        )]);

        let differences = compare(&sure, &rs);
        assert_eq!(differences.len(), COLUMNS.len());
        assert!(
            differences
                .iter()
                .all(|mismatch| mismatch.date == Some(start))
        );
    }
}
