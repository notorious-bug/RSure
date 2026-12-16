//! A change to an account's holdings or lots and the restatement that follows it, in one
//! transaction under the account's row lock.
//!
//! Sure's remap, reset and lot-cost edits run inside `account.with_lock`: the account row is locked
//! first, as a sync locks it, the change is made, and the holdings and lots are restated from it,
//! all in one database transaction. A restatement that fails rolls the change back, and a sync and
//! an edit of the same account never interleave.
//!
//! [`Restating`] is that transaction. The change goes through [`Restating::conn`] and the
//! restatement through [`Restating::restate`], which reads and writes on the same connection: the
//! calculators see the change before it commits, and no second pool connection is taken. A second
//! connection would have to wait on the account row this transaction holds, and with it waiting the
//! transaction could never finish.

use chrono::{NaiveDate, Utc};
use kernel::db::Db;
use sqlx::{PgConnection, Postgres, Transaction};
use uuid::Uuid;

use crate::engine::holding_lots::lock_account;
use crate::engine::materializer::{materialize_holdings_in, strategy_in};

/// An open transaction that holds the lock of one account. Dropping it without calling
/// [`Restating::commit`] rolls the change back.
pub struct Restating {
    tx: Transaction<'static, Postgres>,
    account_id: Uuid,
    today: NaiveDate,
}

impl Restating {
    /// Begins the transaction and locks the account row (`account.with_lock`), before anything is
    /// read or written. `today` is the family's `Date.current`.
    pub async fn begin(db: &Db, account_id: Uuid, today: NaiveDate) -> sqlx::Result<Restating> {
        let mut tx = db.begin().await?;
        lock_account(&mut tx, account_id).await?;
        Ok(Restating {
            tx,
            account_id,
            today,
        })
    }

    /// The transaction's connection, for the change and for reads that must see it.
    pub fn conn(&mut self) -> &mut PgConnection {
        &mut self.tx
    }

    /// Restates the holdings and lots of `security_ids` from the account's rows as they stand in
    /// this transaction, by the strategy the account's link decides, and asks for the sync that
    /// brings the balances up to date. The sync request commits with the change or not at all.
    pub async fn restate(&mut self, security_ids: &[Uuid]) -> sqlx::Result<()> {
        let strategy = strategy_in(&mut self.tx, self.account_id).await?;
        materialize_holdings_in(
            &mut self.tx,
            self.account_id,
            strategy,
            self.today,
            Some(security_ids),
        )
        .await?;
        kernel::sync::request_in(&mut self.tx, self.account_id, None, Utc::now().naive_utc())
            .await?;
        Ok(())
    }

    /// Commits the change and its restatement.
    pub async fn commit(self) -> sqlx::Result<()> {
        self.tx.commit().await
    }
}
