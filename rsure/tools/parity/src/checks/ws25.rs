use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use anyhow::{Context, Result, ensure};
use chrono::NaiveDate;
use kernel::db::Db;
use rust_decimal::Decimal;
use serde::Deserialize;
use uuid::Uuid;

use super::{Check, Mismatch, TOLERANCE};

pub(crate) struct LoanSchedules<'a> {
    pub today: NaiveDate,
    pub export: &'a Path,
}

#[derive(Deserialize)]
struct Export {
    family_id: Uuid,
    today: NaiveDate,
    schedules: BTreeMap<Uuid, Option<Vec<Payment>>>,
}

#[derive(Deserialize)]
struct Payment {
    date: NaiveDate,
    amounts: [Decimal; 4],
}

impl Check for LoanSchedules<'_> {
    fn name(&self) -> &'static str {
        "WS-25 loan schedules"
    }

    async fn run(&self, sure: &Db, rs: &Db) -> Result<Vec<Mismatch>> {
        let family = crate::family(sure, rs)
            .await?
            .context("WS-25 needs a Sure family")?;
        let export: Export = serde_json::from_slice(&std::fs::read(self.export)?)?;
        ensure!(
            export.family_id == family && export.today == self.today,
            "WS-25 export family or date differs"
        );
        let accounts: BTreeSet<Uuid> = sqlx::query_scalar(
            "SELECT id FROM accounts WHERE family_id = $1 AND accountable_type = 'Loan'",
        )
        .bind(family)
        .fetch_all(rs)
        .await?
        .into_iter()
        .collect();
        let mut differences = Vec::new();
        for id in accounts
            .iter()
            .chain(export.schedules.keys())
            .copied()
            .collect::<BTreeSet<_>>()
        {
            if !accounts.contains(&id) || !export.schedules.contains_key(&id) {
                let present = |has| if has { "present" } else { "missing" };
                differences.push(Mismatch::values(
                    "loan schedules",
                    id.to_string(),
                    present(export.schedules.contains_key(&id)),
                    present(accounts.contains(&id)),
                ));
                continue;
            }
            let loan = feat_loans::store::load_for_account(rs, family, id, self.today)
                .await?
                .context("loan account has no loan row")?;
            let schedule = loan.amortization_schedule();
            let expected = export.schedules[&id].as_deref();
            let actual = schedule.as_ref().map(|schedule| schedule.payments());
            if expected.map(<[_]>::len) != actual.map(<[_]>::len) {
                let count = |count: Option<usize>| {
                    count.map_or_else(|| "no schedule".to_string(), |count| count.to_string())
                };
                differences.push(Mismatch::values(
                    "loan schedules",
                    id.to_string(),
                    count(expected.map(<[_]>::len)),
                    count(actual.map(<[_]>::len)),
                ));
            }
            for (index, (a, b)) in expected
                .unwrap_or_default()
                .iter()
                .zip(actual.unwrap_or_default())
                .enumerate()
            {
                let row = format!("{id} payment {}", index + 1);
                if a.date != b.date {
                    differences.push(Mismatch::values(
                        "loan schedules",
                        format!("{row} date"),
                        a.date.to_string(),
                        b.date.to_string(),
                    ));
                }
                for ((field, old), new) in ["payment", "principal", "interest", "ending balance"]
                    .into_iter()
                    .zip(a.amounts)
                    .zip([
                        b.payment.amount(),
                        b.principal.amount(),
                        b.interest.amount(),
                        b.ending_balance.amount(),
                    ])
                {
                    if old
                        .checked_sub(new)
                        .is_none_or(|delta| delta.abs() > TOLERANCE)
                    {
                        differences.push(
                            Mismatch::values(
                                "loan schedules",
                                format!("{row} {field}"),
                                old.to_string(),
                                new.to_string(),
                            )
                            .on(a.date),
                        );
                    }
                }
            }
        }
        Ok(differences)
    }
}
