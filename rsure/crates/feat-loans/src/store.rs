//! Reads a [`Loan`] and the account facts the engine needs from the database.

use chrono::{NaiveDate, NaiveDateTime};
use kernel::db::Db;
use kernel::models::VISIBLE_FOR;
use rust_decimal::Decimal;
use sqlx::{PgConnection, Postgres, Transaction};
use uuid::Uuid;

use crate::loan::{DatedAmount, Loan, LoanAccount};

/// The loan of account `account_id` in the family, or `None` when there is no such loan account.
/// `today` is the family's date, which dates the opening anchor of an account with no entries.
pub async fn load_for_account(
    db: &Db,
    family_id: Uuid,
    account_id: Uuid,
    today: NaiveDate,
) -> sqlx::Result<Option<Loan>> {
    let preview_features_enabled =
        kernel::models::Family::preview_features_enabled(db, family_id).await?;
    let mut conn = db.acquire().await?;
    load_for_account_on(
        &mut conn,
        family_id,
        account_id,
        today,
        preview_features_enabled,
    )
    .await
}

/// [`load_for_account`] on one connection, so a read inside a transaction sees what it has written.
/// `preview_features_enabled` is the family's setting, which the caller already holds.
pub async fn load_for_account_on(
    conn: &mut PgConnection,
    family_id: Uuid,
    account_id: Uuid,
    today: NaiveDate,
    preview_features_enabled: bool,
) -> sqlx::Result<Option<Loan>> {
    let Some(row) = sqlx::query_as::<_, kernel::models::Loan>(
        "SELECT l.* FROM loans l \
           JOIN accounts a ON a.accountable_id = l.id AND a.accountable_type = 'Loan' \
          WHERE a.id = $1 AND a.family_id = $2",
    )
    .bind(account_id)
    .bind(family_id)
    .fetch_optional(&mut *conn)
    .await?
    else {
        return Ok(None);
    };

    let (currency, balance, manual): (Option<String>, Option<Decimal>, bool) = sqlx::query_as(
        "SELECT currency, balance, \
                (NOT EXISTS (SELECT 1 FROM account_providers ap WHERE ap.account_id = accounts.id) \
                 AND plaid_account_id IS NULL AND simplefin_account_id IS NULL) \
           FROM accounts WHERE id = $1",
    )
    .bind(account_id)
    .fetch_one(&mut *conn)
    .await?;

    let first_valuation: Option<(NaiveDate, Decimal)> = sqlx::query_as(
        "SELECT date, amount FROM entries \
          WHERE account_id = $1 AND entryable_type = 'Valuation' ORDER BY date LIMIT 1",
    )
    .bind(account_id)
    .fetch_optional(&mut *conn)
    .await?;

    let opening_anchor: Option<(NaiveDate, Decimal)> = sqlx::query_as(
        "SELECT e.date, e.amount FROM entries e \
           JOIN valuations v ON v.id = e.entryable_id AND e.entryable_type = 'Valuation' \
          WHERE e.account_id = $1 AND v.kind = 'opening_anchor' LIMIT 1",
    )
    .bind(account_id)
    .fetch_optional(&mut *conn)
    .await?;

    // `Account::OpeningBalanceManager#opening_date` without an anchor.
    let oldest_other: Option<NaiveDate> = sqlx::query_scalar(
        "SELECT MIN(date) FROM entries WHERE account_id = $1 AND entryable_type <> 'Valuation'",
    )
    .bind(account_id)
    .fetch_one(&mut *conn)
    .await?;
    let fallback_opening_date = [
        first_valuation.map(|(date, _)| date),
        oldest_other.and_then(|date| date.pred_opt()),
    ]
    .into_iter()
    .flatten()
    .min()
    .unwrap_or(today);

    let dated = |(date, amount): (NaiveDate, Decimal)| DatedAmount { date, amount };

    Ok(Some(Loan {
        id: row.id,
        subtype: row.subtype,
        rate_type: row.rate_type,
        interest_rate: row.interest_rate,
        term_months: row.term_months,
        initial_balance: row.initial_balance,
        start_date: row.start_date,
        down_payment: row.down_payment,
        insurance_rate: row.insurance_rate,
        insurance_rate_type: row.insurance_rate_type,
        day_count_convention: row.day_count_convention,
        principal_only_transfers: row.principal_only_transfers,
        variable_rate_schedule: row.variable_rate_schedule,
        account: Some(LoanAccount {
            id: account_id,
            family_id,
            currency: currency.unwrap_or_default(),
            balance,
            first_valuation: first_valuation.map(dated),
            opening_anchor: opening_anchor.map(dated),
            fallback_opening_date,
            manual,
            preview_features_enabled,
        }),
    }))
}

/// Opens a transaction holding the schedule lock of a loan: `SELECT ... FOR UPDATE` on the account
/// row, then on the loan row. Sure's `Loan#with_schedule_lock` takes the account first, so every
/// writer acquires the two rows in the same order. The locks are released when the returned
/// transaction commits or is dropped.
pub async fn begin_schedule_write(
    db: &Db,
    account_id: Uuid,
    loan_id: Uuid,
) -> sqlx::Result<Transaction<'_, Postgres>> {
    let mut tx = db.begin().await?;
    sqlx::query("SELECT id FROM accounts WHERE id = $1 FOR UPDATE")
        .bind(account_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("SELECT id FROM loans WHERE id = $1 FOR UPDATE")
        .bind(loan_id)
        .execute(&mut *tx)
        .await?;
    Ok(tx)
}

/// Writes the loan's own columns of the `loans` row `loan_id`: the terms the form submits and the rate
/// schedule, so one submission lands whole. `executor` is the database or the schedule-lock
/// transaction.
pub async fn write_loan<'c, E>(
    executor: E,
    loan_id: Uuid,
    loan: &Loan,
    now: NaiveDateTime,
) -> sqlx::Result<()>
where
    E: sqlx::Executor<'c, Database = Postgres>,
{
    sqlx::query(
        "UPDATE loans SET subtype = $1, rate_type = $2, interest_rate = $3, term_months = $4, \
             initial_balance = $5, start_date = $6, down_payment = $7, insurance_rate = $8, \
             insurance_rate_type = $9, day_count_convention = $10, \
             principal_only_transfers = $11, variable_rate_schedule = $12, updated_at = $13 \
          WHERE id = $14",
    )
    .bind(&loan.subtype)
    .bind(&loan.rate_type)
    .bind(loan.interest_rate)
    .bind(loan.term_months)
    .bind(loan.initial_balance)
    .bind(loan.start_date)
    .bind(loan.down_payment)
    .bind(loan.insurance_rate)
    .bind(&loan.insurance_rate_type)
    .bind(&loan.day_count_convention)
    .bind(loan.principal_only_transfers)
    .bind(&loan.variable_rate_schedule)
    .bind(now)
    .bind(loan_id)
    .execute(executor)
    .await?;
    Ok(())
}

/// Writes a loan's rate schedule (`variable_rate_schedule`), the column `Loan#save` writes for the
/// rate-change form.
pub async fn save_rate_schedule(
    db: &Db,
    loan_id: Uuid,
    schedule: &serde_json::Value,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE loans SET variable_rate_schedule = $1, updated_at = now() WHERE id = $2")
        .bind(schedule)
        .bind(loan_id)
        .execute(db)
        .await?;
    Ok(())
}

/// Writes the loan like [`write_loan`] and, when a balance input changed from `before`, requests the
/// account's balance sync in the same transaction (see [`request_balance_sync`]).
pub async fn write_loan_and_sync(
    conn: &mut PgConnection,
    account_id: Uuid,
    before: &Loan,
    after: &Loan,
    now: NaiveDateTime,
) -> sqlx::Result<()> {
    write_loan(&mut *conn, after.id, after, now).await?;
    if before.balance_inputs_changed(after) {
        request_balance_sync(conn, account_id, now).await?;
    }
    Ok(())
}

/// Sure's `Loan#sync_balance_after_change`: a running sync cannot widen its window, so a visible one
/// (started within [`VISIBLE_FOR`], not cancel-requested) is marked for a full follow-up and no sync
/// is added; with none running, a sync of the whole history is requested.
pub async fn request_balance_sync(
    conn: &mut PgConnection,
    account_id: Uuid,
    now: NaiveDateTime,
) -> sqlx::Result<()> {
    let running: Option<Uuid> = sqlx::query_scalar(
        "UPDATE syncs SET full_resync_requested = true, updated_at = $3 \
          WHERE id = (SELECT id FROM syncs \
                       WHERE syncable_type = 'Account' AND syncable_id = $1 \
                         AND status = 'syncing' AND created_at > $2 \
                         AND cancel_requested_at IS NULL \
                       ORDER BY created_at DESC, id DESC LIMIT 1 FOR UPDATE) \
      RETURNING id",
    )
    .bind(account_id)
    .bind(now - VISIBLE_FOR)
    .bind(now)
    .fetch_optional(&mut *conn)
    .await?;
    if running.is_none() {
        kernel::sync::request_in(conn, account_id, None, now).await?;
    }
    Ok(())
}
