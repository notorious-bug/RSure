//! The linked-account side of Sure's `Account::CurrentBalanceManager`: the `current_anchor`
//! valuation a provider's statement writes, the stale-anchor rotation, and the ledger check that
//! decides whether an old anchor may move forward. Also `Account::LedgerFlows#net_since` and the
//! opening-anchor move of `Account::Anchorable#ensure_opening_anchor_precedes_entries`.
//!
//! Everything runs in the caller's transaction and row-locks the account first. The manual-account
//! strategies are in `balances`.

use anyhow::anyhow;
use chrono::{Duration, NaiveDate, NaiveDateTime};
use engine_balances::sql::{excluding_pending, excluding_split_parents};
use kernel::models::AccountableType;
use kernel::money::Currency;
use rust_decimal::Decimal;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::balances::{
    self, Account as BalanceAccount, Outcome as BalanceOutcome, is_cash, lock_account,
    oldest_entry_date, opening_anchor, reconciliation_name,
};

/// The environment variable that lets a stale anchor the imported ledger explains move forward in
/// place (Sure's `config/initializers/balance_anchor.rb`). Off unless it is `1`, `true` or `yes`.
const REUSE_EXPLAINED_ANCHOR: &str = "BALANCE_REUSE_EXPLAINED_ANCHOR";

/// Whether a stale anchor may move forward when the imported ledger explains the change. `Preserve`
/// is Sure's `reuse_explained_anchor: false`, used when the import was partial.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExplainedAnchor {
    Reuse,
    Preserve,
}

/// What a linked balance write did (Sure's `Account::CurrentBalanceManager::Result`).
#[derive(Debug)]
pub struct LinkedOutcome {
    pub success: bool,
    pub changes_made: bool,
    pub error: Option<String>,
    /// The statement is older than the current anchor, so it was recorded on its own date and the
    /// account's cached balance was left alone.
    pub historical: bool,
}

impl LinkedOutcome {
    fn failed(error: anyhow::Error) -> Self {
        Self {
            success: false,
            changes_made: false,
            error: Some(error.to_string()),
            historical: false,
        }
    }
}

/// The current anchor valuation of an account, as the write reads it.
struct CurrentAnchor {
    valuation_id: Uuid,
    entry_id: Uuid,
    amount: Decimal,
    date: NaiveDate,
    currency: Option<String>,
    updated_at: NaiveDateTime,
}

/// Records a provider's balance for a linked account as its `current_anchor`, dated `date` (the day
/// the balance describes), and sets the account's cached balance when the reading is not older than
/// the anchor (Sure's `set_current_balance_for_linked_account`).
///
/// A stale anchor is kept as a reconciliation waypoint unless `explained` is `Reuse` and the ledger
/// explains the move (see `BALANCE_REUSE_EXPLAINED_ANCHOR`). The ledger check reads entries through
/// `now`'s watermark: flows written after the anchor's `updated_at` are the ones it counts.
///
/// Failures inside the write are reported through the returned outcome, as Sure's manager reports
/// them, rather than as `Err`. A database error leaves the transaction aborted, so the caller must
/// roll back whenever `success` is false.
///
/// # Errors
///
/// Returns an error only if the outcome itself cannot be built. Every failure of the write is in
/// the outcome.
pub async fn set_linked_current_balance(
    conn: &mut PgConnection,
    account: &BalanceAccount,
    balance: Decimal,
    date: NaiveDate,
    explained: ExplainedAnchor,
    now: NaiveDateTime,
) -> anyhow::Result<LinkedOutcome> {
    match write(conn, account, balance, date, explained, now).await {
        Ok(outcome) => Ok(outcome),
        Err(error) => Ok(LinkedOutcome::failed(error)),
    }
}

async fn write(
    conn: &mut PgConnection,
    account: &BalanceAccount,
    balance: Decimal,
    date: NaiveDate,
    explained: ExplainedAnchor,
    now: NaiveDateTime,
) -> anyhow::Result<LinkedOutcome> {
    lock_account(conn, account.id).await?;
    let anchor = current_anchor(conn, account.id).await?;

    // A statement older than the anchor is a correction to a day gone by: it is recorded on its own
    // date, and neither the anchor nor the cached balance moves.
    if anchor.as_ref().is_some_and(|anchor| anchor.date > date) {
        let recorded = balances::reconcile_on(conn, account, balance, date, now).await?;
        return Ok(LinkedOutcome {
            success: true,
            changes_made: recorded.changes_made,
            error: None,
            historical: true,
        });
    }

    let current = match anchor {
        Some(stale) if stale.date < date => {
            let explained_by_ledger = explained == ExplainedAnchor::Reuse
                && ledger_explains(conn, account, &stale, balance, date).await?;
            if explained_by_ledger {
                Some(stale)
            } else {
                preserve_as_reconciliation(conn, account, &stale, now).await?;
                None
            }
        }
        other => other,
    };

    let changes_made = match current {
        Some(anchor) => update_current_anchor(conn, &anchor, balance, date, now).await?,
        None => {
            balances::insert_valuation(
                conn,
                account,
                "current_anchor",
                current_anchor_name(account.kind),
                balance,
                date,
                now,
            )
            .await?;
            true
        }
    };

    write_cached_balance(conn, account.id, balance, now).await?;
    Ok(LinkedOutcome {
        success: true,
        changes_made,
        error: None,
        historical: false,
    })
}

/// The date of the account's current anchor, or `None` while it has none (Sure's
/// `has_current_anchor?` and `current_date`).
///
/// # Errors
///
/// Returns an error if the database read fails.
pub async fn current_anchor_date(
    conn: &mut PgConnection,
    account_id: Uuid,
) -> anyhow::Result<Option<NaiveDate>> {
    Ok(current_anchor(conn, account_id)
        .await?
        .map(|anchor| anchor.date))
}

/// The newest current anchor: by date, then creation time, then id, so a same-date duplicate
/// resolves the same way every time (Sure's `current_anchor_valuation`).
async fn current_anchor(
    conn: &mut PgConnection,
    account_id: Uuid,
) -> anyhow::Result<Option<CurrentAnchor>> {
    let row: Option<(
        Uuid,
        Uuid,
        Decimal,
        NaiveDate,
        Option<String>,
        NaiveDateTime,
    )> = sqlx::query_as(
        "SELECT v.id, e.id, e.amount, e.date, e.currency, e.updated_at \
               FROM valuations v \
               JOIN entries e ON e.entryable_id = v.id AND e.entryable_type = 'Valuation' \
              WHERE e.account_id = $1 AND v.kind = 'current_anchor' \
              ORDER BY e.date DESC, e.created_at DESC, e.id DESC \
              LIMIT 1",
    )
    .bind(account_id)
    .fetch_optional(&mut *conn)
    .await?;
    Ok(row.map(
        |(valuation_id, entry_id, amount, date, currency, updated_at)| CurrentAnchor {
            valuation_id,
            entry_id,
            amount,
            date,
            currency,
            updated_at,
        },
    ))
}

/// Turns a stale anchor into a reconciliation, so the balance it recorded stays as a waypoint
/// (Sure's `preserve_anchor_as_reconciliation_if_stale`, for an anchor older than the new reading).
async fn preserve_as_reconciliation(
    conn: &mut PgConnection,
    account: &BalanceAccount,
    anchor: &CurrentAnchor,
    now: NaiveDateTime,
) -> anyhow::Result<()> {
    sqlx::query("UPDATE valuations SET kind = 'reconciliation', updated_at = $2 WHERE id = $1")
        .bind(anchor.valuation_id)
        .bind(now)
        .execute(&mut *conn)
        .await?;
    sqlx::query("UPDATE entries SET name = $2, updated_at = $3 WHERE id = $1")
        .bind(anchor.entry_id)
        .bind(reconciliation_name(account.kind))
        .bind(now)
        .execute(&mut *conn)
        .await?;
    tracing::info!(
        account_id = %account.id,
        entry_id = %anchor.entry_id,
        date = %anchor.date,
        "converted current_anchor to reconciliation"
    );
    Ok(())
}

/// Moves an anchor to the new reading and date. Returns whether anything changed, so a repeated
/// reading reports no change.
async fn update_current_anchor(
    conn: &mut PgConnection,
    anchor: &CurrentAnchor,
    balance: Decimal,
    date: NaiveDate,
    now: NaiveDateTime,
) -> anyhow::Result<bool> {
    if anchor.amount == balance && anchor.date == date {
        return Ok(false);
    }
    sqlx::query("UPDATE entries SET amount = $2, date = $3, updated_at = $4 WHERE id = $1")
        .bind(anchor.entry_id)
        .bind(balance)
        .bind(date)
        .bind(now)
        .execute(&mut *conn)
        .await?;
    Ok(true)
}

/// Sets the cached balance. Its timestamp moves only when the value does, as Rails' `update!` does.
async fn write_cached_balance(
    conn: &mut PgConnection,
    account_id: Uuid,
    balance: Decimal,
    now: NaiveDateTime,
) -> anyhow::Result<()> {
    sqlx::query(
        "UPDATE accounts SET balance = $2, \
           updated_at = CASE WHEN balance IS DISTINCT FROM $2 THEN $3 ELSE updated_at END \
         WHERE id = $1",
    )
    .bind(account_id)
    .bind(balance)
    .bind(now)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Whether the imported transactions and trades account for the whole move from the stale anchor
/// to `balance` on `date`, to the minor unit of the account's currency. Only for a cash account
/// whose anchor is in the account's currency.
async fn ledger_explains(
    conn: &mut PgConnection,
    account: &BalanceAccount,
    anchor: &CurrentAnchor,
    balance: Decimal,
    date: NaiveDate,
) -> anyhow::Result<bool> {
    if !reuse_explained_anchor_enabled() {
        return Ok(false);
    }
    let Some(net) = net_since(conn, account, anchor, date).await? else {
        return Ok(false);
    };

    // Sure's `account.asset?`: a rise is money in for an asset, money out for a liability.
    let is_liability = matches!(
        account.kind,
        AccountableType::CreditCard | AccountableType::Loan | AccountableType::OtherLiability
    );
    let expected = if is_liability {
        anchor.amount + net
    } else {
        anchor.amount - net
    };
    let step = Currency::find(&account.currency)
        .ok_or_else(|| anyhow!("unknown currency {}", account.currency))?
        .step();

    Ok((expected - balance).abs() <= step)
}

/// The flows since the anchor's reading through `date`, summed in the account's currency. `None`
/// when that cannot be judged: the account is not a cash account, the anchor is in another
/// currency, or a flow is (Sure's `Account::LedgerFlows#net_since`).
///
/// A flow counts when it is dated after the reading's day, or was written after the reading. A split
/// child takes its parent's write time, so splitting a transaction the reading already included does
/// not count it again. Pending transactions are not part of the ledger yet.
async fn net_since(
    conn: &mut PgConnection,
    account: &BalanceAccount,
    anchor: &CurrentAnchor,
    date: NaiveDate,
) -> anyhow::Result<Option<Decimal>> {
    if !is_cash(account.kind) || anchor.currency.as_deref() != Some(account.currency.as_str()) {
        return Ok(None);
    }

    let sql = format!(
        "SELECT entries.currency, entries.amount FROM entries \
          WHERE entries.account_id = $1 \
            AND entries.date BETWEEN $2 AND $3 \
            AND entries.entryable_type != 'Valuation' \
            AND {pending} AND {split} \
            AND (entries.date > $2 OR \
                 COALESCE((SELECT pe.created_at FROM entries pe WHERE pe.id = entries.parent_entry_id), \
                          entries.created_at) > $4)",
        pending = excluding_pending("entries"),
        split = excluding_split_parents("entries"),
    );
    let flows: Vec<(Option<String>, Decimal)> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(account.id)
        .bind(anchor.date)
        .bind(date)
        .bind(anchor.updated_at)
        .fetch_all(&mut *conn)
        .await?;

    if flows
        .iter()
        .any(|(currency, _)| currency.as_deref() != Some(account.currency.as_str()))
    {
        return Ok(None);
    }
    Ok(Some(flows.iter().map(|(_, amount)| amount).sum()))
}

/// Sure's `ensure_opening_anchor_precedes_entries`: an opening anchor that is zero and no earlier
/// than the oldest other entry is moved to the day before that entry, keeping its balance. Returns
/// `None` when the anchor is left as it is.
///
/// Runs in the caller's transaction. No sync is requested, as Sure's version does not request one.
///
/// # Errors
///
/// Returns an error when the database fails or the opening balance write is refused (Sure raises
/// there). A refusal writes nothing.
pub async fn ensure_opening_anchor_precedes_entries(
    conn: &mut PgConnection,
    account: &BalanceAccount,
    today: NaiveDate,
    now: NaiveDateTime,
) -> anyhow::Result<Option<BalanceOutcome>> {
    lock_account(conn, account.id).await?;
    let Some(anchor) = opening_anchor(conn, account.id).await? else {
        return Ok(None);
    };
    if !anchor.amount.is_zero() {
        return Ok(None);
    }
    let Some(oldest) = oldest_entry_date(conn, account.id, Some(anchor.entry_id)).await? else {
        return Ok(None);
    };
    if anchor.date < oldest {
        return Ok(None);
    }

    let outcome = balances::set_opening_balance(
        conn,
        account,
        anchor.amount,
        Some(oldest - Duration::days(1)),
        today,
        now,
    )
    .await?;
    if let Some(error) = outcome.error.as_deref() {
        return Err(anyhow!(error.to_string()));
    }
    Ok(Some(outcome))
}

/// Sure's `Valuation::Name#current_anchor_name`.
fn current_anchor_name(kind: AccountableType) -> &'static str {
    match kind {
        AccountableType::Property | AccountableType::Vehicle => "Current market value",
        AccountableType::Loan => "Current loan balance",
        AccountableType::Investment | AccountableType::OtherAsset => "Current account value",
        _ => "Current balance",
    }
}

/// Reads `REUSE_EXPLAINED_ANCHOR` on each call, so a change in the environment applies at once.
fn reuse_explained_anchor_enabled() -> bool {
    std::env::var(REUSE_EXPLAINED_ANCHOR).is_ok_and(|value| {
        matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes"
        )
    })
}
