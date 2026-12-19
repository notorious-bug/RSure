//! Port of `IbkrAccount::Processor`: holdings, then activities, then the anchored current balance
//! dated to the statement's report date, then the opening-anchor repair and move.
//!
//! The balance write runs in one transaction under the account's row lock. A failed write rolls
//! back everything it did, including the currency. The sync is requested only after it commits.

use anyhow::anyhow;
use chrono::{NaiveDate, NaiveDateTime};
use feat_accounts::{
    BalanceAccount, ExplainedAnchor, current_anchor_date, ensure_opening_anchor_precedes_entries,
    set_linked_current_balance, set_opening_balance,
};
use kernel::db::Db;
use kernel::models::{Account, AccountableType};
use provider_core::account_provider;
use provider_core::debug_log::{self, Level};
use rust_decimal::Decimal;
use serde_json::json;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::activities_processor;
use crate::holdings_processor::{self, provider_entry};
use crate::models::{IbkrAccount, PROVIDER_TYPE};

/// The processor's name in the debug log, as `self.class.name` gives it.
const SOURCE: &str = "IbkrAccount::Processor";

/// Processes one IBKR account onto its linked `account`.
///
/// Holdings and activities each run on their own; a failure in either is logged and the balance
/// anchor is skipped with a debug entry, as Sure does. The opening-anchor steps are captured rather
/// than raised, so a failure there does not stop the sync.
///
/// # Errors
///
/// Returns an error when a database write that Sure does not rescue fails: the balance transaction
/// itself, or the sync request.
pub async fn process(
    db: &Db,
    ibkr_account: &IbkrAccount,
    account: &Account,
    now: NaiveDateTime,
) -> anyhow::Result<()> {
    let mut conn = db.acquire().await?;
    let account_provider_id =
        account_provider::find_for_provider(&mut conn, PROVIDER_TYPE, ibkr_account.id)
            .await?
            .map(|link| link.id);
    let family_id = holdings_processor::item_family_id(&mut conn, ibkr_account).await?;
    let today = match family_id {
        Some(family_id) => holdings_processor::today_in_family(&mut conn, family_id, now).await?,
        None => now.date(),
    };
    drop(conn);

    let total_balance = ibkr_account
        .current_balance
        .or(ibkr_account.cash_balance)
        .unwrap_or(Decimal::ZERO);
    let cash_balance = ibkr_account.cash_balance.unwrap_or(Decimal::ZERO);
    let date = balance_date(ibkr_account, today);

    let holdings_ok = report(
        "holdings",
        holdings_processor::process(db, ibkr_account, account, now).await,
    );
    let activities_ok = report(
        "activities",
        activities_processor::process(db, ibkr_account, account, now).await,
    );

    if holdings_ok && activities_ok {
        match update_account_balance_and_anchor(
            db,
            ibkr_account,
            account,
            total_balance,
            cash_balance,
            date,
            now,
        )
        .await?
        {
            None => {
                kernel::sync::request(db, account.id, None).await?;
            }
            Some(error) => {
                let entry = provider_entry(
                    "provider_sync_error",
                    Level::Error,
                    &format!("Failed to set the current balance: {error}"),
                    SOURCE,
                    account_provider_id,
                    family_id,
                )
                .with_metadata(balance_metadata(ibkr_account, date));
                debug_log::capture(db, entry).await;
            }
        }
    } else {
        let entry = provider_entry(
            "provider_sync_error",
            Level::Error,
            &format!(
                "Skipped IBKR anchor: holdings_ok={holdings_ok}, activities_ok={activities_ok}"
            ),
            SOURCE,
            account_provider_id,
            family_id,
        )
        .with_metadata(balance_metadata(ibkr_account, date));
        debug_log::capture(db, entry).await;
    }

    repair_default_opening_anchor(
        db,
        ibkr_account,
        account,
        account_provider_id,
        family_id,
        today,
        now,
    )
    .await;
    move_opening_anchor_before_entries(db, account, account_provider_id, family_id, today, now)
        .await;
    Ok(())
}

/// The day the balance describes: the statement's report date, or today when there is none or it
/// is ahead of today (`balance_date`).
fn balance_date(ibkr_account: &IbkrAccount, today: NaiveDate) -> NaiveDate {
    match ibkr_account.report_date {
        Some(date) if date <= today => date,
        _ => today,
    }
}

fn balance_metadata(ibkr_account: &IbkrAccount, date: NaiveDate) -> serde_json::Value {
    json!({
        "report_date": ibkr_account.report_date.map(|d| d.to_string()),
        "balance_date": date.to_string(),
    })
}

/// Logs a failed step and reports whether it succeeded (Sure reports to Sentry and carries on).
fn report(step: &str, result: anyhow::Result<()>) -> bool {
    match result {
        Ok(()) => true,
        Err(error) => {
            tracing::error!(step, %error, "IbkrAccount::Processor - {step} failed");
            false
        }
    }
}

/// `update_account_balance_and_anchor!`: the currency, the anchor dated to the statement and the
/// cash split, in one transaction under the account lock.
///
/// Returns the failure message when the anchor was not written. The transaction is then rolled
/// back, so nothing of the statement stays: not the currency, not an anchor already rotated into a
/// reconciliation.
async fn update_account_balance_and_anchor(
    db: &Db,
    ibkr_account: &IbkrAccount,
    account: &Account,
    total_balance: Decimal,
    cash_balance: Decimal,
    date: NaiveDate,
    now: NaiveDateTime,
) -> anyhow::Result<Option<String>> {
    let mut tx = db.begin().await?;
    lock_account(&mut tx, account.id).await?;
    let mut balance_account = balance_account(account)?;

    // The currency is written ahead of the anchor so the anchor is made in it, but only when this
    // statement is the one the anchor will follow: an older one leaves the cached figures in the
    // denomination they were written in.
    if let Some(currency) = ibkr_account.currency.as_deref()
        && currency != balance_account.currency
        && !statement_behind_anchor(&mut tx, account.id, date).await?
    {
        sqlx::query("UPDATE accounts SET currency = $2, updated_at = $3 WHERE id = $1")
            .bind(account.id)
            .bind(currency)
            .bind(now)
            .execute(&mut *tx)
            .await?;
        balance_account.currency = currency.to_string();
    }

    // Dated to the statement, not to today: the NAV is as of IBKR's report date, and the holdings
    // imported beside it carry that same date.
    let outcome = set_linked_current_balance(
        &mut tx,
        &balance_account,
        total_balance,
        date,
        ExplainedAnchor::Reuse,
        now,
    )
    .await?;
    if !outcome.success {
        tx.rollback().await?;
        return Ok(Some(outcome.error.unwrap_or_default()));
    }

    // A statement older than the anchor describes a day gone by, so the account's cash split is not
    // moved either.
    if !outcome.historical {
        sqlx::query("UPDATE accounts SET cash_balance = $2, updated_at = $3 WHERE id = $1")
            .bind(account.id)
            .bind(cash_balance)
            .bind(now)
            .execute(&mut *tx)
            .await?;
    }

    tx.commit().await?;
    Ok(None)
}

async fn lock_account(conn: &mut PgConnection, account_id: Uuid) -> sqlx::Result<()> {
    sqlx::query("SELECT id FROM accounts WHERE id = $1 FOR UPDATE")
        .bind(account_id)
        .fetch_one(conn)
        .await?;
    Ok(())
}

async fn statement_behind_anchor(
    conn: &mut PgConnection,
    account_id: Uuid,
    date: NaiveDate,
) -> anyhow::Result<bool> {
    Ok(current_anchor_date(conn, account_id)
        .await?
        .is_some_and(|anchor| anchor > date))
}

/// The account as the balance writers take it: its id, currency and accountable type.
fn balance_account(account: &Account) -> anyhow::Result<BalanceAccount> {
    let kind = account
        .accountable_type
        .as_deref()
        .and_then(AccountableType::parse)
        .ok_or_else(|| anyhow!("account {} has no supported accountable type", account.id))?;
    let currency = account
        .currency
        .clone()
        .ok_or_else(|| anyhow!("account {} has no currency", account.id))?;
    Ok(BalanceAccount {
        id: account.id,
        currency,
        kind,
    })
}

/// `repair_default_opening_anchor!`: an opening anchor the import created on the default date, with
/// the statement's balance, is zeroed once the imported entries are in. Failures are logged and
/// returned as a debug entry, never raised, so the sync still completes.
async fn repair_default_opening_anchor(
    db: &Db,
    ibkr_account: &IbkrAccount,
    account: &Account,
    account_provider_id: Option<Uuid>,
    family_id: Option<Uuid>,
    today: NaiveDate,
    now: NaiveDateTime,
) {
    match repair(db, ibkr_account, account, account_provider_id, today, now).await {
        Ok(None) => {}
        Ok(Some(error)) => {
            tracing::error!(account_id = %account.id, %error, "IbkrAccount::Processor - failed to repair opening anchor");
        }
        Err(error) => {
            let entry = provider_entry(
                "provider_sync_error",
                Level::Error,
                &format!("Failed to repair the default opening anchor: {error}"),
                SOURCE,
                account_provider_id,
                family_id,
            );
            debug_log::capture(db, entry).await;
        }
    }
}

/// Returns the refusal message when the opening balance write is refused, and `None` when the
/// anchor is left alone or repaired.
async fn repair(
    db: &Db,
    ibkr_account: &IbkrAccount,
    account: &Account,
    account_provider_id: Option<Uuid>,
    today: NaiveDate,
    now: NaiveDateTime,
) -> anyhow::Result<Option<String>> {
    if account_provider_id.is_none() {
        return Ok(None);
    }
    let balance_account = balance_account(account)?;
    let mut tx = db.begin().await?;

    let anchor: Option<(Decimal, NaiveDate, NaiveDateTime)> = sqlx::query_as(
        "SELECT e.amount, e.date, e.created_at FROM valuations v \
           JOIN entries e ON e.entryable_id = v.id AND e.entryable_type = 'Valuation' \
          WHERE e.account_id = $1 AND v.kind = 'opening_anchor' LIMIT 1",
    )
    .bind(account.id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((amount, anchor_date, anchor_created_at)) = anchor else {
        tx.rollback().await?;
        return Ok(None);
    };

    // Only the anchor the import made, on the day the account was made, holding the statement's own
    // balance, and with entries of its own to explain.
    let imported = ibkr_account
        .current_balance
        .or(ibkr_account.cash_balance)
        .unwrap_or(Decimal::ZERO);
    let has_entries: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM entries WHERE account_id = $1 AND entryable_type != 'Valuation')",
    )
    .bind(account.id)
    .fetch_one(&mut *tx)
    .await?;
    if anchor_created_at.date() != account.created_at.date() || !has_entries || amount != imported {
        tx.rollback().await?;
        return Ok(None);
    }

    let outcome = set_opening_balance(
        &mut tx,
        &balance_account,
        Decimal::ZERO,
        Some(anchor_date),
        today,
        now,
    )
    .await?;
    if let Some(error) = outcome.error {
        tx.rollback().await?;
        return Ok(Some(error));
    }
    tx.commit().await?;
    Ok(None)
}

/// `move_opening_anchor_before_entries!`: moves a zero opening anchor to the day before the oldest
/// entry. Failures are captured, so the sync still completes.
async fn move_opening_anchor_before_entries(
    db: &Db,
    account: &Account,
    account_provider_id: Option<Uuid>,
    family_id: Option<Uuid>,
    today: NaiveDate,
    now: NaiveDateTime,
) {
    let result: anyhow::Result<()> = async {
        let balance_account = balance_account(account)?;
        let mut tx = db.begin().await?;
        ensure_opening_anchor_precedes_entries(&mut tx, &balance_account, today, now).await?;
        tx.commit().await?;
        Ok(())
    }
    .await;
    if let Err(error) = result {
        let entry = provider_entry(
            "provider_sync_error",
            Level::Error,
            &format!("Failed to move the opening anchor before the oldest entry: {error}"),
            SOURCE,
            account_provider_id,
            family_id,
        );
        debug_log::capture(db, entry).await;
    }
}
