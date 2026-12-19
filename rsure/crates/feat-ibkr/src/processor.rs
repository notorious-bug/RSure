//! Port of `IbkrAccount::Processor`: holdings, then activities, then the anchored current balance
//! dated to the statement's report date.
//!
//! Not ported yet, and reported as errors where Sure runs them: the linked-account side of
//! `Account::CurrentBalanceManager#set_current_balance` (the `current_anchor` valuation, stale-anchor
//! rotation and the historical-statement branch), and the opening-anchor repair and move, which
//! call `Account::OpeningBalanceManager`. `feat_accounts::balances` is private and its writer is
//! not re-exported, so these steps cannot be called from this crate yet.

use anyhow::anyhow;
use chrono::{NaiveDate, NaiveDateTime};
use kernel::db::Db;
use kernel::models::Account;
use provider_core::account_provider;
use provider_core::debug_log::{self, Level};
use rust_decimal::Decimal;
use serde_json::json;

use crate::activities_processor;
use crate::holdings_processor::{self, provider_entry};
use crate::models::{IbkrAccount, PROVIDER_TYPE};

/// The processor's name in the debug log, as `self.class.name` gives it.
const SOURCE: &str = "IbkrAccount::Processor";

/// Processes one IBKR account onto its linked `account`.
///
/// Holdings and activities each run on their own; a failure in either is logged and the balance
/// anchor is skipped with a debug entry, as Sure does.
///
/// # Errors
///
/// Returns an error for the steps that are not ported yet (see the module documentation). The
/// holdings and activities results are not errors here: they are logged.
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
        set_current_balance(total_balance, cash_balance, date)?;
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
        .with_metadata(json!({
            "report_date": ibkr_account.report_date.map(|d| d.to_string()),
            "balance_date": date.to_string(),
        }));
        debug_log::capture(db, entry).await;
    }

    repair_default_opening_anchor()?;
    move_opening_anchor_before_entries()?;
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
/// cash split, under the account lock. Not ported: see the module documentation.
fn set_current_balance(
    _total_balance: Decimal,
    _cash_balance: Decimal,
    _date: NaiveDate,
) -> anyhow::Result<()> {
    Err(not_ported(
        "Account::CurrentBalanceManager#set_current_balance for linked accounts",
    ))
}

/// `repair_default_opening_anchor!`. Not ported: see the module documentation.
fn repair_default_opening_anchor() -> anyhow::Result<()> {
    Err(not_ported(
        "repair_default_opening_anchor (Account::OpeningBalanceManager)",
    ))
}

/// `move_opening_anchor_before_entries!`. Not ported: see the module documentation.
fn move_opening_anchor_before_entries() -> anyhow::Result<()> {
    Err(not_ported(
        "ensure_opening_anchor_precedes_entries (Account::OpeningBalanceManager)",
    ))
}

fn not_ported(step: &str) -> anyhow::Error {
    anyhow!("{step} is not ported in feat-ibkr yet")
}
