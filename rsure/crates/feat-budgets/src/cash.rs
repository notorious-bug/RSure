//! Cash on hand, shown beside the plan and deliberately outside the allocation arithmetic
//! (`Budget#available_cash`, `#earmarked_for_goals`, `#free_cash`).
//!
//! Goals are not ported (see the backlog), so nothing is earmarked: the free cash is the
//! available cash.

use kernel::db::Db;
use rust_decimal::Decimal;

use crate::budget::Budget;

/// The figures of the cash panel, in the budget's currency.
#[derive(Debug, Clone, PartialEq)]
pub struct CashPanel {
    pub available_cash: Decimal,
    pub earmarked_for_goals: Decimal,
    pub free_cash: Decimal,
    /// `missing_cash_currencies`: balances left out for want of a rate into the budget currency.
    pub missing_cash_currencies: Vec<String>,
}

impl Budget {
    /// `available_cash` and what hangs off it. Liquidity only: the family's visible, reportable
    /// depository accounts. Cash held inside investment accounts is not money available to this
    /// month's budget. A foreign balance without a rate is unavailable, never newly "free" cash at
    /// a 1:1 rate.
    pub async fn cash_panel(&self, db: &Db) -> sqlx::Result<CashPanel> {
        let accounts: Vec<(Decimal, String)> = sqlx::query_as(
            "SELECT balance, currency FROM accounts \
             WHERE family_id = $1 AND status IN ('draft', 'active') AND exclude_from_reports = false \
               AND accountable_type = 'Depository' ORDER BY created_at, id",
        )
        .bind(self.family.id)
        .fetch_all(db)
        .await?;
        let mut available = Decimal::ZERO;
        let mut missing: Vec<String> = Vec::new();
        for (balance, currency) in accounts {
            if currency == self.row.currency || balance.is_zero() {
                available += balance;
                continue;
            }
            match kernel::fx::rate(db, &currency, &self.row.currency, self.family.today).await? {
                Some(rate) if kernel::fx::valid_rate(rate) => available += balance * rate,
                _ => {
                    if !missing.contains(&currency) {
                        missing.push(currency);
                    }
                }
            }
        }
        let earmarked = Decimal::ZERO;
        Ok(CashPanel {
            available_cash: available,
            earmarked_for_goals: earmarked,
            free_cash: (available - earmarked).max(Decimal::ZERO),
            missing_cash_currencies: missing,
        })
    }
}
