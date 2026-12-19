//! Sure: app/models/loan/paid_breakdown.rb
//!
//! What a loan has repaid so far, split into principal and interest. The figures come from the same
//! ledger replay that reduces the balance, so a linked payment, an extra payment and a separate
//! interest line are all reflected. A loan without a replay (no schedule, no usable opening anchor)
//! falls back to its recorded balance for principal and the contracted schedule for interest.

use chrono::NaiveDate;
use engine_balances::cache::{SyncCache, SyncCacheOptions};
use engine_balances::facts::{AccountFacts, FactsError};
use kernel::db::Db;
use kernel::money::Money;
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;

use crate::engine::principal_payments::PrincipalPayments;
use crate::loan::Loan;

#[derive(Debug, thiserror::Error)]
pub enum PaidBreakdownError {
    #[error(transparent)]
    Facts(#[from] FactsError),
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

/// Sure's `PaidBreakdown#ratios`: each part as a share of the total, as floats.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ratios {
    pub principal: f64,
    pub interest: f64,
}

/// Sure's `Loan::PaidBreakdown`, computed eagerly: the replay runs once when the breakdown loads.
#[derive(Debug, Clone, PartialEq)]
pub struct PaidBreakdown {
    principal: Money,
    interest: Money,
    total: Money,
    ratios: Ratios,
    estimated_interest: bool,
    incomplete: bool,
}

impl PaidBreakdown {
    /// Sure's `PaidBreakdown.new(loan, as_of:)` with its lazy readers evaluated. `today` is the date
    /// the ledger replay reads entries up to (Sure's `Date.current`); `as_of` bounds the totals.
    pub async fn load(
        db: &Db,
        loan: &Loan,
        as_of: NaiveDate,
        today: NaiveDate,
    ) -> Result<Self, PaidBreakdownError> {
        let account = loan
            .account
            .as_ref()
            .expect("a paid breakdown is only loaded for a loan with an account");
        let currency = account.currency.as_str();

        // This replay runs while the page renders. Missing-rate diagnostics are suppressed here; the
        // next sync inspects the same data.
        let facts = AccountFacts::load(db, account.id, today).await?;
        let cache = SyncCache::load(
            db,
            &facts,
            today,
            SyncCacheOptions {
                report_missing_rates: false,
                ..SyncCacheOptions::default()
            },
        )
        .await?;
        // A valuation can change the split of a payment before it, so the replay gets no entries
        // after `as_of`.
        let entries: Vec<_> = cache
            .entries()
            .iter()
            .filter(|entry| entry.date <= as_of)
            .cloned()
            .collect();
        let payments = PrincipalPayments::for_loan(db, loan, &entries).await?;

        let (principal, interest, estimated_interest, incomplete) = match &payments {
            Some(payments) => {
                let mut principal = Decimal::ZERO;
                let mut interest = Decimal::ZERO;
                for change in payments.changes().values() {
                    principal += change.principal_paid;
                    interest += change.interest_paid;
                }
                // Entries dropped for want of a rate understate what was paid; the balance drops the
                // same entries, so the two figures stay consistent.
                (
                    principal,
                    interest,
                    false,
                    cache.unconvertible_entry_count > 0,
                )
            }
            None => (
                balance_principal_paid(db, loan, &facts, as_of).await?,
                scheduled_interest(loan, as_of),
                true,
                false,
            ),
        };

        let total = principal + interest;
        Ok(Self {
            principal: Money::new(principal, currency),
            interest: Money::new(interest, currency),
            total: Money::new(total, currency),
            ratios: ratios(principal, interest, total),
            estimated_interest,
            incomplete,
        })
    }

    pub fn principal(&self) -> Money {
        self.principal
    }

    pub fn interest(&self) -> Money {
        self.interest
    }

    pub fn total(&self) -> Money {
        self.total
    }

    pub fn ratios(&self) -> Ratios {
        self.ratios
    }

    /// True when the ledger replay does not apply, so interest comes from the contracted schedule.
    /// That figure is the amount due, not the amount paid.
    pub fn estimated_interest(&self) -> bool {
        self.estimated_interest
    }

    /// True when the replay dropped entries it could not convert into the account's currency, so the
    /// totals understate what was paid.
    pub fn incomplete(&self) -> bool {
        self.incomplete
    }
}

/// The latest recorded balance on or before `as_of`. Today may not be materialised yet, so a
/// current anchor on or before the date wins when it is newer than the persisted row.
async fn balance_principal_paid(
    db: &Db,
    loan: &Loan,
    facts: &AccountFacts,
    as_of: NaiveDate,
) -> sqlx::Result<Decimal> {
    let account = loan
        .account
        .as_ref()
        .expect("a paid breakdown is only loaded for a loan with an account");
    let borrowed = loan
        .original_balance()
        .expect("a loan with an account has a balance")
        .amount();
    if borrowed <= Decimal::ZERO {
        return Ok(Decimal::ZERO);
    }

    let latest: Option<(NaiveDate, Decimal)> = sqlx::query_as(
        "SELECT date, balance FROM balances \
          WHERE account_id = $1 AND currency = $2 AND date <= $3 \
          ORDER BY date DESC LIMIT 1",
    )
    .bind(account.id)
    .bind(&account.currency)
    .bind(as_of)
    .fetch_optional(db)
    .await?;
    let (snapshot_date, mut balance) = match latest {
        Some((date, balance)) => (Some(date), Some(balance)),
        None => (None, None),
    };

    if let Some(anchor) = facts.current_anchor {
        let newer_than_snapshot = match snapshot_date {
            None => true,
            Some(snapshot) => anchor.date > snapshot,
        };
        if anchor.date <= as_of && newer_than_snapshot {
            balance = Some(anchor.amount);
        }
    }

    let Some(balance) = balance else {
        return Ok(Decimal::ZERO);
    };
    Ok((borrowed - balance.abs()).clamp(Decimal::ZERO, borrowed))
}

/// The contracted interest of every scheduled payment due on or before `as_of`.
fn scheduled_interest(loan: &Loan, as_of: NaiveDate) -> Decimal {
    let schedule = loan
        .amortization_schedule()
        .expect("a paid breakdown is only loaded for an amortised loan");
    schedule
        .payments()
        .iter()
        .filter(|payment| payment.date <= as_of)
        .map(|payment| payment.interest.amount())
        .sum()
}

fn ratios(principal: Decimal, interest: Decimal, total: Decimal) -> Ratios {
    if total <= Decimal::ZERO {
        return Ratios {
            principal: 0.0,
            interest: 0.0,
        };
    }
    let whole = to_f64(total);
    Ratios {
        principal: to_f64(principal) / whole,
        interest: to_f64(interest) / whole,
    }
}

fn to_f64(value: Decimal) -> f64 {
    value.to_f64().expect("a decimal converts to a float")
}
