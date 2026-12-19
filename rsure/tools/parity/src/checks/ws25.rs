//! WS-25: every loan's amortisation schedule against Sure's numbers.
//!
//! Sure's side is `tools/parity/ruby/ws25_export.rb`, run with `bin/rails runner` against a copy of
//! Sure's database; it prints the JSON that `read_export` loads. RSure's side is `compute`, which
//! builds the same schedules from the copy. `compare` reports the payoff date, the number of
//! payments, and every payment, principal, interest or ending balance that differs by more than a
//! cent, per loan and payment number.
//!
//! A loan Sure has no schedule for (not amortisable) must have none in RSure either.

#![allow(dead_code)]

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;

use anyhow::Context;
use chrono::NaiveDate;
use feat_loans::engine::amortization_schedule::Payment;
use feat_loans::store;
use kernel::db::Db;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Sure's amounts are compared within a cent in the loan's currency.
pub const TOLERANCE: Decimal = Decimal::from_parts(1, 0, 0, false, 2);

/// The schedules of one family's amortisable loans, as Sure or RSure computes them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Export {
    pub family_id: Uuid,
    pub today: NaiveDate,
    pub loans: Vec<LoanSchedule>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LoanSchedule {
    pub account_id: Uuid,
    pub payoff_date: Option<NaiveDate>,
    pub payments: Vec<PaymentRow>,
}

/// Decimals are strings in the JSON, as the Ruby script writes them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PaymentRow {
    pub number: usize,
    pub date: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    pub payment: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub principal: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub interest: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub ending_balance: Decimal,
}

impl From<&Payment> for PaymentRow {
    fn from(payment: &Payment) -> Self {
        Self {
            number: payment.number,
            date: payment.date,
            payment: payment.payment.amount(),
            principal: payment.principal.amount(),
            interest: payment.interest.amount(),
            ending_balance: payment.ending_balance.amount(),
        }
    }
}

/// One difference between Sure's export and RSure's.
#[derive(Debug, Clone, PartialEq)]
pub enum Mismatch {
    /// The two exports do not describe the same family or day.
    Shape { detail: String },
    /// Only one side has a schedule for the loan account.
    Presence { account_id: Uuid, in_sure: bool },
    /// The payoff date differs.
    PayoffDate {
        account_id: Uuid,
        sure: Option<NaiveDate>,
        rs: Option<NaiveDate>,
    },
    /// The schedules have different numbers of payments.
    PaymentCount {
        account_id: Uuid,
        sure: usize,
        rs: usize,
    },
    /// A payment falls on a different date.
    Date {
        account_id: Uuid,
        number: usize,
        sure: NaiveDate,
        rs: NaiveDate,
    },
    /// An amount differs by more than `TOLERANCE`. `field` is `payment`, `principal`, `interest`
    /// or `ending_balance`.
    Amount {
        account_id: Uuid,
        number: usize,
        date: NaiveDate,
        field: &'static str,
        sure: Decimal,
        rs: Decimal,
    },
}

impl fmt::Display for Mismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Shape { detail } => write!(f, "export shape: {detail}"),
            Self::Presence {
                account_id,
                in_sure,
            } => {
                let (has, lacks) = if *in_sure {
                    ("Sure", "RSure")
                } else {
                    ("RSure", "Sure")
                };
                write!(
                    f,
                    "loan {account_id}: {has} has a schedule, {lacks} does not"
                )
            }
            Self::PayoffDate {
                account_id,
                sure,
                rs,
            } => write!(
                f,
                "loan {account_id}: payoff date Sure={sure:?} RSure={rs:?}"
            ),
            Self::PaymentCount {
                account_id,
                sure,
                rs,
            } => write!(
                f,
                "loan {account_id}: {sure} payments in Sure, {rs} in RSure"
            ),
            Self::Date {
                account_id,
                number,
                sure,
                rs,
            } => write!(
                f,
                "loan {account_id} payment {number}: date Sure={sure} RSure={rs}"
            ),
            Self::Amount {
                account_id,
                number,
                date,
                field,
                sure,
                rs,
            } => write!(
                f,
                "loan {account_id} payment {number} ({date}) {field}: Sure={sure} RSure={rs}"
            ),
        }
    }
}

/// Loads Sure's export written by `ws25_export.rb`.
pub fn read_export(path: &Path) -> anyhow::Result<Export> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))
}

/// The export as pretty JSON, in the shape `read_export` loads.
pub fn to_json(export: &Export) -> anyhow::Result<String> {
    Ok(serde_json::to_string_pretty(export)?)
}

/// RSure's schedules for every amortisable loan of the family.
pub async fn compute(db: &Db, family_id: Uuid, today: NaiveDate) -> anyhow::Result<Export> {
    let accounts: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM accounts \
         WHERE family_id = $1 AND accountable_type = 'Loan' \
         ORDER BY created_at, id",
    )
    .bind(family_id)
    .fetch_all(db)
    .await?;

    let mut loans = Vec::new();
    for account_id in accounts {
        let Some(loan) = store::load_for_account(db, family_id, account_id, today).await? else {
            continue;
        };
        let Some(schedule) = loan.amortization_schedule() else {
            continue;
        };
        loans.push(LoanSchedule {
            account_id,
            payoff_date: schedule.payoff_date(),
            payments: schedule.payments().iter().map(PaymentRow::from).collect(),
        });
    }
    Ok(Export {
        family_id,
        today,
        loans,
    })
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

/// Every difference between the two exports.
pub fn compare(sure: &Export, rs: &Export) -> Vec<Mismatch> {
    let mut out = Vec::new();
    if sure.family_id != rs.family_id {
        out.push(Mismatch::Shape {
            detail: format!("family {} vs {}", sure.family_id, rs.family_id),
        });
    }
    if sure.today != rs.today {
        out.push(Mismatch::Shape {
            detail: format!("today {} vs {}", sure.today, rs.today),
        });
    }
    let sure_loans: BTreeMap<Uuid, &LoanSchedule> =
        sure.loans.iter().map(|l| (l.account_id, l)).collect();
    let rs_loans: BTreeMap<Uuid, &LoanSchedule> =
        rs.loans.iter().map(|l| (l.account_id, l)).collect();
    let ids: std::collections::BTreeSet<Uuid> =
        sure_loans.keys().chain(rs_loans.keys()).copied().collect();
    for id in ids {
        match (sure_loans.get(&id), rs_loans.get(&id)) {
            (Some(s), Some(r)) => compare_loan(&mut out, s, r),
            (Some(_), None) => out.push(Mismatch::Presence {
                account_id: id,
                in_sure: true,
            }),
            (None, Some(_)) => out.push(Mismatch::Presence {
                account_id: id,
                in_sure: false,
            }),
            (None, None) => {}
        }
    }
    out
}

fn compare_loan(out: &mut Vec<Mismatch>, sure: &LoanSchedule, rs: &LoanSchedule) {
    let account_id = sure.account_id;
    if sure.payoff_date != rs.payoff_date {
        out.push(Mismatch::PayoffDate {
            account_id,
            sure: sure.payoff_date,
            rs: rs.payoff_date,
        });
    }
    if sure.payments.len() != rs.payments.len() {
        out.push(Mismatch::PaymentCount {
            account_id,
            sure: sure.payments.len(),
            rs: rs.payments.len(),
        });
    }
    for (s, r) in sure.payments.iter().zip(&rs.payments) {
        if s.date != r.date {
            out.push(Mismatch::Date {
                account_id,
                number: s.number,
                sure: s.date,
                rs: r.date,
            });
        }
        let fields = [
            ("payment", s.payment, r.payment),
            ("principal", s.principal, r.principal),
            ("interest", s.interest, r.interest),
            ("ending_balance", s.ending_balance, r.ending_balance),
        ];
        for (field, sure_amount, rs_amount) in fields {
            if (sure_amount - rs_amount).abs() > TOLERANCE {
                out.push(Mismatch::Amount {
                    account_id,
                    number: s.number,
                    date: s.date,
                    field,
                    sure: sure_amount,
                    rs: rs_amount,
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::str::FromStr;

    use super::*;

    fn dec(value: &str) -> Decimal {
        Decimal::from_str(value).unwrap()
    }

    fn date(month: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, month, 1).unwrap()
    }

    fn row(number: usize, balance: &str) -> PaymentRow {
        PaymentRow {
            number,
            date: date(number as u32),
            payment: dec("100.00"),
            principal: dec("60.00"),
            interest: dec("40.00"),
            ending_balance: dec(balance),
        }
    }

    fn export() -> Export {
        Export {
            family_id: Uuid::nil(),
            today: date(3),
            loans: vec![LoanSchedule {
                account_id: Uuid::from_u128(1),
                payoff_date: Some(date(2)),
                payments: vec![row(1, "940.00"), row(2, "880.00")],
            }],
        }
    }

    #[test]
    fn identical_exports_have_no_differences() {
        assert_eq!(compare(&export(), &export()), Vec::new());
    }

    #[test]
    fn amounts_within_a_cent_match() {
        let mut rs = export();
        rs.loans[0].payments[1].ending_balance = dec("880.004");
        assert_eq!(compare(&export(), &rs), Vec::new());
    }

    #[test]
    fn a_drift_beyond_a_cent_is_reported_with_its_payment() {
        let mut rs = export();
        rs.loans[0].payments[1].interest = dec("40.02");
        assert_eq!(
            compare(&export(), &rs),
            vec![Mismatch::Amount {
                account_id: Uuid::from_u128(1),
                number: 2,
                date: date(2),
                field: "interest",
                sure: dec("40.00"),
                rs: dec("40.02"),
            }]
        );
    }

    #[test]
    fn a_different_payoff_date_and_length_are_reported() {
        let mut rs = export();
        rs.loans[0].payments.pop();
        rs.loans[0].payoff_date = Some(date(1));
        assert_eq!(
            compare(&export(), &rs),
            vec![
                Mismatch::PayoffDate {
                    account_id: Uuid::from_u128(1),
                    sure: Some(date(2)),
                    rs: Some(date(1)),
                },
                Mismatch::PaymentCount {
                    account_id: Uuid::from_u128(1),
                    sure: 2,
                    rs: 1,
                },
            ]
        );
    }

    #[test]
    fn a_shifted_payment_date_is_reported() {
        let mut rs = export();
        rs.loans[0].payments[0].date = date(5);
        assert_eq!(
            compare(&export(), &rs),
            vec![Mismatch::Date {
                account_id: Uuid::from_u128(1),
                number: 1,
                sure: date(1),
                rs: date(5),
            }]
        );
    }

    #[test]
    fn a_loan_on_one_side_only_is_reported() {
        let mut rs = export();
        rs.loans.clear();
        assert_eq!(
            compare(&export(), &rs),
            vec![Mismatch::Presence {
                account_id: Uuid::from_u128(1),
                in_sure: true,
            }]
        );
    }

    #[test]
    fn the_export_round_trips_through_json() {
        let json = to_json(&export()).unwrap();
        let back: Export = serde_json::from_str(&json).unwrap();
        assert_eq!(back, export());
    }
}
