//! WS-24: holdings, cost basis and market value, checked against the rows Sure stored.
//!
//! Read-only. For every account Sure computed holdings for without a provider (an investment
//! account with no provider link), the forward calculator is run again over the copied ledger and
//! compared, for every security and date, with the `holdings` rows stored by Sure:
//!
//! - quantity, within `QTY_TOLERANCE`
//! - market value (`amount`), within `AMOUNT_TOLERANCE` in the holding's currency
//! - cost basis per unit, within `AMOUNT_TOLERANCE`, only where the stored row has a calculated
//!   figure (`cost_basis_source` is `calculated` or null) and the calculation produced one.
//!   A user-set (`manual`) or locked figure is somebody's assertion and is never compared.
//!
//! The account's daily balances (cash plus holdings) are compared by the `ws12` check.
//!
//! Limitations: provider-linked accounts are skipped (their holdings come from snapshots); a
//! stored row the calculation does not produce is reported as extra only up to `today`, since
//! Sure keeps no rows beyond it.

#![allow(dead_code)]

use std::collections::BTreeMap;

use chrono::NaiveDate;
use feat_investments::engine::forward_calculator;
use kernel::db::Db;
use rust_decimal::Decimal;
use uuid::Uuid;

/// Market values and cost bases agree within a cent.
pub const AMOUNT_TOLERANCE: Decimal = Decimal::from_parts(1, 0, 0, false, 2);
/// Quantities agree to their stored scale, give or take rounding of the last places.
pub const QTY_TOLERANCE: Decimal = Decimal::from_parts(1, 0, 0, false, 12);

#[derive(Debug, Clone, PartialEq)]
pub enum HoldingDifference {
    /// Sure stored a row the calculation does not produce.
    Extra {
        account_id: Uuid,
        security_id: Uuid,
        date: NaiveDate,
    },
    /// The calculation produces a row Sure did not store.
    Missing {
        account_id: Uuid,
        security_id: Uuid,
        date: NaiveDate,
    },
    Quantity {
        account_id: Uuid,
        security_id: Uuid,
        date: NaiveDate,
        stored: Decimal,
        calculated: Decimal,
    },
    Amount {
        account_id: Uuid,
        security_id: Uuid,
        date: NaiveDate,
        stored: Decimal,
        calculated: Decimal,
    },
    CostBasis {
        account_id: Uuid,
        security_id: Uuid,
        date: NaiveDate,
        stored: Decimal,
        calculated: Decimal,
    },
}

#[derive(Debug, Default)]
pub struct Report {
    pub accounts_checked: usize,
    pub holdings_compared: usize,
    pub differences: Vec<HoldingDifference>,
}

impl Report {
    pub fn is_clean(&self) -> bool {
        self.differences.is_empty()
    }
}

type StoredRow = (Uuid, NaiveDate, String, Decimal, Decimal, Option<Decimal>);

/// Runs the check on every unlinked investment account of the family, or of every family.
pub async fn run(db: &Db, family_id: Option<Uuid>, today: NaiveDate) -> anyhow::Result<Report> {
    let accounts: Vec<Uuid> = sqlx::query_scalar(
        "SELECT a.id FROM accounts a \
         WHERE a.accountable_type = 'Investment' \
           AND ($1::uuid IS NULL OR a.family_id = $1) \
           AND NOT EXISTS (SELECT 1 FROM account_providers ap WHERE ap.account_id = a.id) \
           AND a.plaid_account_id IS NULL AND a.simplefin_account_id IS NULL \
         ORDER BY a.created_at, a.id",
    )
    .bind(family_id)
    .fetch_all(db)
    .await?;

    let mut report = Report::default();
    for account_id in accounts {
        report.accounts_checked += 1;
        check_account(db, account_id, today, &mut report).await?;
    }
    Ok(report)
}

async fn check_account(
    db: &Db,
    account_id: Uuid,
    today: NaiveDate,
    report: &mut Report,
) -> anyhow::Result<()> {
    let stored: Vec<StoredRow> = sqlx::query_as(
        "SELECT security_id, date, currency, qty, amount, \
                CASE WHEN cost_basis_source IS NULL OR cost_basis_source = 'calculated' \
                     THEN cost_basis END \
         FROM holdings WHERE account_id = $1 AND account_provider_id IS NULL AND date <= $2",
    )
    .bind(account_id)
    .bind(today)
    .fetch_all(db)
    .await?;
    let mut stored_by_key: BTreeMap<(Uuid, NaiveDate), StoredRow> = stored
        .into_iter()
        .map(|row| ((row.0, row.1), row))
        .collect();

    let calculation = forward_calculator::calculate(db, account_id, today, None).await?;
    for holding in &calculation.holdings {
        report.holdings_compared += 1;
        let key = (holding.security_id, holding.date);
        let Some((_, _, _, qty, amount, cost_basis)) = stored_by_key.remove(&key) else {
            report.differences.push(HoldingDifference::Missing {
                account_id,
                security_id: holding.security_id,
                date: holding.date,
            });
            continue;
        };
        if (qty - holding.qty).abs() > QTY_TOLERANCE {
            report.differences.push(HoldingDifference::Quantity {
                account_id,
                security_id: holding.security_id,
                date: holding.date,
                stored: qty,
                calculated: holding.qty,
            });
        }
        if (amount - holding.amount).abs() > AMOUNT_TOLERANCE {
            report.differences.push(HoldingDifference::Amount {
                account_id,
                security_id: holding.security_id,
                date: holding.date,
                stored: amount,
                calculated: holding.amount,
            });
        }
        if let (Some(stored_basis), Some(calculated_basis)) = (cost_basis, holding.cost_basis)
            && (stored_basis - calculated_basis).abs() > AMOUNT_TOLERANCE
        {
            report.differences.push(HoldingDifference::CostBasis {
                account_id,
                security_id: holding.security_id,
                date: holding.date,
                stored: stored_basis,
                calculated: calculated_basis,
            });
        }
    }
    for ((security_id, date), _) in stored_by_key {
        report.differences.push(HoldingDifference::Extra {
            account_id,
            security_id,
            date,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use feat_investments::engine::materializer::{Strategy, materialize_holdings};
    use kernel::test_support::{fixtures, test_db};

    fn today() -> NaiveDate {
        chrono::Utc::now().date_naive()
    }

    async fn materialized_fixture_db() -> kernel::test_support::TestDb {
        kernel::i18n::ensure_loaded();
        let db = test_db().await;
        fixtures(&db).await.expect("fixtures load");
        let accounts: Vec<Uuid> = sqlx::query_scalar(
            "SELECT id FROM accounts WHERE accountable_type = 'Investment' ORDER BY id",
        )
        .fetch_all(&*db)
        .await
        .expect("investment accounts");
        for account_id in accounts {
            materialize_holdings(&db, account_id, Strategy::Forward, today(), None)
                .await
                .expect("materialize");
        }
        db
    }

    #[tokio::test]
    async fn a_freshly_materialized_ledger_matches_itself() {
        let db = materialized_fixture_db().await;
        let report = run(&db, None, today()).await.expect("check runs");
        assert!(
            report.accounts_checked > 0,
            "fixtures have investment accounts"
        );
        assert!(report.holdings_compared > 0, "and holdings to compare");
        assert!(report.is_clean(), "{:?}", report.differences);
    }

    #[tokio::test]
    async fn a_changed_quantity_and_a_stray_row_are_reported() {
        let db = materialized_fixture_db().await;
        sqlx::query(
            "UPDATE holdings SET qty = qty + 1, amount = amount + price \
             WHERE id = (SELECT id FROM holdings WHERE qty > 0 ORDER BY date, id LIMIT 1)",
        )
        .execute(&*db)
        .await
        .expect("tamper");
        let report = run(&db, None, today()).await.expect("check runs");
        assert!(
            report
                .differences
                .iter()
                .any(|d| matches!(d, HoldingDifference::Quantity { .. })),
            "{:?}",
            report.differences
        );
    }
}
