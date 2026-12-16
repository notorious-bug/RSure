//! `Holding::PortfolioSnapshot`: the most recent holding quantity of each security in an account,
//! and the day each was observed on. The reverse calculator starts from it.

use std::collections::HashMap;

use chrono::NaiveDate;
use kernel::db::Db;
use rust_decimal::Decimal;
use sqlx::PgConnection;
use uuid::Uuid;

const ZERO: Decimal = Decimal::ZERO;

/// Quantities by security, in the order the securities were first seen, plus the day each
/// quantity was observed on where the snapshot knows it.
#[derive(Debug, Clone, Default)]
pub struct PortfolioSnapshot {
    quantities: Vec<(Uuid, Decimal)>,
    effective_dates: HashMap<Uuid, NaiveDate>,
}

impl PortfolioSnapshot {
    /// A snapshot built from its parts, without a database. Sure's specs stub `to_h` this way.
    pub fn from_parts(
        quantities: Vec<(Uuid, Decimal)>,
        effective_dates: HashMap<Uuid, NaiveDate>,
    ) -> Self {
        PortfolioSnapshot {
            quantities,
            effective_dates,
        }
    }

    /// `to_h`: every security the account has traded, at zero or at its latest holding.
    pub fn to_h(&self) -> &[(Uuid, Decimal)] {
        &self.quantities
    }

    /// The quantity of one security, when the snapshot has it.
    pub fn quantity(&self, security_id: Uuid) -> Option<Decimal> {
        self.quantities
            .iter()
            .find(|(id, _)| *id == security_id)
            .map(|(_, qty)| *qty)
    }

    /// `effective_dates`: the day each quantity in [`Self::to_h`] was observed on. Securities
    /// present only through trades have no date.
    pub fn effective_dates(&self) -> &HashMap<Uuid, NaiveDate> {
        &self.effective_dates
    }

    /// Reads the snapshot of `account_id` from its trades and holdings.
    ///
    /// The latest provider import is used when the account has one, else the latest holding of
    /// each security.
    pub async fn load(db: &Db, account_id: Uuid) -> sqlx::Result<PortfolioSnapshot> {
        Self::load_in(&mut *db.acquire().await?, account_id).await
    }

    /// [`PortfolioSnapshot::load`] on the caller's connection, inside its transaction.
    pub async fn load_in(
        conn: &mut PgConnection,
        account_id: Uuid,
    ) -> sqlx::Result<PortfolioSnapshot> {
        let trade_securities: Vec<Uuid> = sqlx::query_scalar(
            "SELECT DISTINCT trades.security_id FROM trades \
             JOIN entries ON entries.entryable_id = trades.id AND entries.entryable_type = 'Trade' \
             WHERE entries.account_id = $1 ORDER BY 1",
        )
        .bind(account_id)
        .fetch_all(&mut *conn)
        .await?;

        let mut snapshot = PortfolioSnapshot::default();
        for security_id in trade_securities {
            set_quantity(&mut snapshot.quantities, security_id, ZERO);
        }

        let provider_date: Option<NaiveDate> = sqlx::query_scalar(
            "SELECT MAX(date) FROM holdings WHERE account_id = $1 AND account_provider_id IS NOT NULL",
        )
        .bind(account_id)
        .fetch_one(&mut *conn)
        .await?;

        let rows: Vec<(Uuid, Decimal, NaiveDate)> = match provider_date {
            Some(date) => {
                sqlx::query_as(
                    "SELECT security_id, qty, date FROM holdings \
                     WHERE account_id = $1 AND account_provider_id IS NOT NULL AND date = $2",
                )
                .bind(account_id)
                .bind(date)
                .fetch_all(&mut *conn)
                .await?
            }
            None => {
                sqlx::query_as(
                    "SELECT DISTINCT ON (security_id) security_id, qty, date FROM holdings \
                     WHERE account_id = $1 ORDER BY security_id, date DESC",
                )
                .bind(account_id)
                .fetch_all(&mut *conn)
                .await?
            }
        };

        for (security_id, qty, date) in rows {
            set_quantity(&mut snapshot.quantities, security_id, qty);
            snapshot.effective_dates.insert(security_id, date);
        }
        Ok(snapshot)
    }
}

fn set_quantity(quantities: &mut Vec<(Uuid, Decimal)>, security_id: Uuid, qty: Decimal) {
    match quantities.iter_mut().find(|(id, _)| *id == security_id) {
        Some(entry) => entry.1 = qty,
        None => quantities.push((security_id, qty)),
    }
}
