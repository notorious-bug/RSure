//! Edits to an existing account: its own fields, and a changed balance written as a current-balance
//! anchor, as Sure's `update` and `Account::CurrentBalanceManager` do. Both happen in one
//! transaction, and the account is queued for a sync.

use chrono::{NaiveDate, Utc};
use kernel::AppState;
use kernel::hooks::{EntryChange, EntryChanged};
use kernel::models::AccountableType;
use rust_decimal::Decimal;
use sqlx::AssertSqlSafe;
use uuid::Uuid;

use crate::service::fire_entry_changed;

/// The values an edit form submits. `balance` is `None` when the form leaves it out.
#[derive(Debug, Clone, PartialEq)]
pub struct AccountEdit {
    pub name: String,
    pub balance: Option<Decimal>,
    pub subtype: Option<String>,
    pub notes: Option<String>,
    pub institution_name: Option<String>,
    pub institution_domain: Option<String>,
    pub exclude_from_reports: bool,
    /// A property's own columns, written when set. Only properties set it.
    pub property: Option<PropertyColumns>,
}

/// The columns of a property's own row (Sure's `properties` table).
#[derive(Debug, Clone, PartialEq)]
pub struct PropertyColumns {
    pub year_built: Option<i32>,
    pub area_value: Option<i32>,
    pub area_unit: Option<String>,
}

/// Writes a property's own columns to the `properties` row `accountable_id`.
pub(crate) async fn write_property_columns(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    accountable_id: Uuid,
    columns: &PropertyColumns,
    now: chrono::NaiveDateTime,
) -> anyhow::Result<()> {
    sqlx::query(
        "UPDATE properties SET year_built = $2, area_value = $3, area_unit = $4, updated_at = $5 \
          WHERE id = $1",
    )
    .bind(accountable_id)
    .bind(columns.year_built)
    .bind(columns.area_value)
    .bind(columns.area_unit.as_deref())
    .bind(now)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Sure's `Valuation.build_current_anchor_name`.
pub const CURRENT_ANCHOR_NAME: &str = "Current balance";

/// Applies `edit` to the account `account_id` of `family_id`. `today` is the family's local date,
/// the day a changed balance is written on. Returns `false` when the family has no such account.
/// A changed balance fires an entry-changed event for its new anchor, once the edit has committed.
pub async fn update_account(
    state: &AppState,
    family_id: Uuid,
    account_id: Uuid,
    kind: AccountableType,
    today: NaiveDate,
    edit: AccountEdit,
) -> anyhow::Result<bool> {
    let now = Utc::now().naive_utc();
    let mut tx = state.db.begin().await?;

    let row: Option<(Uuid, String, Decimal)> = sqlx::query_as(
        "SELECT accountable_id, COALESCE(currency, ''), COALESCE(balance, 0) \
           FROM accounts WHERE family_id = $1 AND id = $2 FOR UPDATE",
    )
    .bind(family_id)
    .bind(account_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((accountable_id, currency, balance)) = row else {
        return Ok(false);
    };

    sqlx::query(
        "UPDATE accounts \
            SET name = $3, notes = $4, institution_name = $5, institution_domain = $6, \
                exclude_from_reports = $7, updated_at = $8 \
          WHERE family_id = $1 AND id = $2",
    )
    .bind(family_id)
    .bind(account_id)
    .bind(&edit.name)
    .bind(edit.notes.as_deref())
    .bind(edit.institution_name.as_deref())
    .bind(edit.institution_domain.as_deref())
    .bind(edit.exclude_from_reports)
    .bind(now)
    .execute(&mut *tx)
    .await?;

    sqlx::query(AssertSqlSafe(format!(
        "UPDATE {} SET subtype = $2, updated_at = $3 WHERE id = $1",
        kind.table()
    )))
    .bind(accountable_id)
    .bind(edit.subtype.as_deref())
    .bind(now)
    .execute(&mut *tx)
    .await?;

    if let Some(columns) = &edit.property {
        write_property_columns(&mut tx, accountable_id, columns, now).await?;
    }

    let mut new_anchor = None;
    if let Some(new_balance) = edit.balance.filter(|new| *new != balance) {
        new_anchor = Some(
            write_current_anchor(&mut tx, account_id, &currency, new_balance, today, now).await?,
        );
        sqlx::query(
            "UPDATE accounts SET balance = $2, cash_balance = $2, updated_at = $3 WHERE id = $1",
        )
        .bind(account_id)
        .bind(new_balance)
        .bind(now)
        .execute(&mut *tx)
        .await?;
    }

    kernel::sync::request_in(&mut tx, account_id, None, now).await?;
    tx.commit().await?;

    if let Some(entry_id) = new_anchor {
        fire_entry_changed(
            state,
            EntryChanged {
                family_id,
                account_id,
                entry_id,
                change: EntryChange::Created,
                date: today,
            },
        )
        .await;
    }
    Ok(true)
}

/// Writes the current-balance anchor and its entry, returning the entry's id.
async fn write_current_anchor(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    account_id: Uuid,
    currency: &str,
    balance: Decimal,
    date: NaiveDate,
    now: chrono::NaiveDateTime,
) -> anyhow::Result<Uuid> {
    let valuation_id = Uuid::new_v4();
    let entry_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO valuations (id, kind, created_at, updated_at) \
         VALUES ($1, 'current_anchor', $2, $2)",
    )
    .bind(valuation_id)
    .bind(now)
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "INSERT INTO entries (id, account_id, amount, currency, date, name, entryable_type, \
             entryable_id, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, 'Valuation', $7, $8, $8)",
    )
    .bind(entry_id)
    .bind(account_id)
    .bind(balance)
    .bind(currency)
    .bind(date)
    .bind(CURRENT_ANCHOR_NAME)
    .bind(valuation_id)
    .bind(now)
    .execute(&mut **tx)
    .await?;
    Ok(entry_id)
}
