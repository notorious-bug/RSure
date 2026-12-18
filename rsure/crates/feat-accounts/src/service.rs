//! Writes for accounts: creating an account of a simple type with its opening anchor, as Sure's
//! `Account.create_and_sync` and `Account::OpeningBalanceManager` do.

use chrono::{Months, NaiveDate, Utc};
use kernel::AppState;
use kernel::hooks::{EntryChange, EntryChanged};
use kernel::models::{AccountableType, Family};
use kernel::sync;
use rust_decimal::Decimal;
use ui::i18n::{t, t_with};

use crate::balances;
use crate::decimal_input;
use crate::update::{
    CreditCardColumns, PropertyColumns, VehicleColumns, write_credit_card_columns,
    write_property_columns, write_vehicle_columns,
};
use uuid::Uuid;

/// What a new account of a simple type needs from the form.
#[derive(Debug, Clone, PartialEq)]
pub struct NewAccount {
    pub name: String,
    pub balance: Decimal,
    pub currency: String,
    /// The day of the opening anchor. `None` takes two years before today, as Sure's form does.
    pub opening_balance_date: Option<NaiveDate>,
    pub subtype: Option<String>,
    pub notes: Option<String>,
    pub institution_name: Option<String>,
    pub institution_domain: Option<String>,
    pub exclude_from_reports: bool,
    /// A property's own columns. Only properties set it.
    pub property: Option<PropertyColumns>,
    /// A vehicle's own columns. Only vehicles set it.
    pub vehicle: Option<VehicleColumns>,
    /// A credit card's own columns. Only credit cards set it.
    pub credit_card: Option<CreditCardColumns>,
    /// A vehicle's purchase price, which the opening anchor holds when given.
    pub purchase_price: Option<rust_decimal::Decimal>,
    /// A draft is a property still in its setup wizard: it has no opening anchor and is not
    /// synced until the address step activates it.
    pub draft: bool,
}

/// Why an account could not be created from the submitted fields. The payloads are the full
/// messages Rails' validations show, which the form lists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Invalid {
    NameBlank,
    BalanceMissing,
    /// A statement close or due day the card's numericality validation refuses.
    StatementDay(String),
    /// A purchase date the account refuses, with the reason.
    PurchaseDate(String),
    /// A reason the accountable's own write refused the edit.
    Accountable(String),
}

/// Rails' full message for a failed validation: the attribute's name, then the message
/// (`errors.format`).
pub fn full_message(attribute: &str, message: &str) -> String {
    t_with(
        "errors.format",
        &[("attribute", &attribute), ("message", &message)],
    )
}

/// The full message for a blank attribute, such as `Name can't be blank`.
pub fn blank_message(attribute: &str) -> String {
    full_message(attribute, &t("errors.messages.blank"))
}

/// The full message for a vehicle's purchase date, named as the vehicle form names it.
pub fn purchase_date_message(message: &str) -> String {
    full_message(&t("activerecord.attributes.vehicle.purchase_date"), message)
}

/// Creates an account of `kind` owned by `owner_id`, with its opening anchor and a sync requested.
/// Returns the account id.
pub async fn create_account(
    state: &AppState,
    owner_id: Uuid,
    family: &Family,
    kind: AccountableType,
    input: NewAccount,
) -> anyhow::Result<Uuid> {
    let now = Utc::now().naive_utc();
    let today = family.local_date(Utc::now());
    let anchor_date = input
        .opening_balance_date
        .unwrap_or_else(|| default_opening_date(today));

    let mut tx = state.db.begin().await?;

    let accountable_id = Uuid::new_v4();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "INSERT INTO {} (id, created_at, updated_at, subtype) VALUES ($1, $2, $2, $3)",
        kind.table()
    )))
    .bind(accountable_id)
    .bind(now)
    .bind(input.subtype.as_deref())
    .execute(&mut *tx)
    .await?;
    if let Some(columns) = &input.property {
        write_property_columns(&mut tx, accountable_id, columns, now).await?;
    }
    if let Some(columns) = &input.vehicle {
        write_vehicle_columns(&mut tx, accountable_id, columns, now).await?;
    }
    if let Some(columns) = &input.credit_card {
        write_credit_card_columns(&mut tx, accountable_id, columns, now).await?;
    }

    let account_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO accounts (id, family_id, owner_id, accountable_id, accountable_type, name, \
             currency, balance, cash_balance, notes, institution_name, institution_domain, \
             exclude_from_reports, status, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $8, $9, $10, $11, $12, $13, $14, $14)",
    )
    .bind(account_id)
    .bind(family.id)
    .bind(owner_id)
    .bind(accountable_id)
    .bind(kind.as_str())
    .bind(&input.name)
    .bind(&input.currency)
    .bind(input.balance)
    .bind(input.notes.as_deref())
    .bind(input.institution_name.as_deref())
    .bind(input.institution_domain.as_deref())
    .bind(input.exclude_from_reports)
    .bind(if input.draft { "draft" } else { "active" })
    .bind(now)
    .execute(&mut *tx)
    .await?;

    if input.draft {
        tx.commit().await?;
        return Ok(account_id);
    }

    let amount = input.purchase_price.unwrap_or(input.balance);
    let entry_id =
        write_opening_anchor(&mut tx, account_id, kind, &input, anchor_date, amount, now).await?;
    // A reading on the anchor's own day would be matched to it and overwrite it, so the entered
    // balance is recorded only when the anchor is on an earlier day, as Sure does.
    if amount != input.balance && anchor_date < today {
        // The balance differs from the purchase price, so it is today's reading, as Sure records it.
        let account = balances::Account {
            id: account_id,
            currency: input.currency.clone(),
            kind,
        };
        balances::set_manual_current_balance(&mut tx, &account, input.balance, today, now).await?;
    }

    sync::request_in(&mut tx, account_id, None, now).await?;
    tx.commit().await?;

    fire_entry_changed(
        state,
        EntryChanged {
            family_id: family.id,
            account_id,
            entry_id,
            change: EntryChange::Created,
            date: anchor_date,
        },
    )
    .await;

    Ok(account_id)
}

/// Fires an entry-changed event after its write has committed. A failing handler is logged, not
/// returned: the write it reports has already happened.
pub(crate) async fn fire_entry_changed(state: &AppState, event: EntryChanged) {
    for error in state.hooks.fire_entry_changed(state, event).await {
        tracing::error!(%error, "an entry-changed hook failed");
    }
}

/// Two years before `today`: the default opening day when the form gives none.
pub fn default_opening_date(today: NaiveDate) -> NaiveDate {
    today
        .checked_sub_months(Months::new(24))
        .expect("two years before today is a valid date")
}

/// Sure's `Valuation.build_opening_anchor_name`: the persisted name of an opening anchor.
pub fn opening_anchor_name(kind: AccountableType) -> &'static str {
    match kind {
        AccountableType::Property | AccountableType::Vehicle => "Original purchase price",
        AccountableType::Loan => "Original principal",
        AccountableType::Investment | AccountableType::OtherAsset => "Opening account value",
        _ => "Opening balance",
    }
}

async fn write_opening_anchor(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    account_id: Uuid,
    kind: AccountableType,
    input: &NewAccount,
    date: NaiveDate,
    amount: rust_decimal::Decimal,
    now: chrono::NaiveDateTime,
) -> anyhow::Result<Uuid> {
    let valuation_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO valuations (id, kind, created_at, updated_at) \
         VALUES ($1, 'opening_anchor', $2, $2)",
    )
    .bind(valuation_id)
    .bind(now)
    .execute(&mut **tx)
    .await?;

    let entry_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO entries (id, account_id, amount, currency, date, name, entryable_type, \
             entryable_id, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, 'Valuation', $7, $8, $8)",
    )
    .bind(entry_id)
    .bind(account_id)
    .bind(amount)
    .bind(&input.currency)
    .bind(date)
    .bind(opening_anchor_name(kind))
    .bind(valuation_id)
    .bind(now)
    .execute(&mut **tx)
    .await?;
    Ok(entry_id)
}

/// The form's name and balance, validated as Sure's `Account` does: both must be present. A present
/// balance reads as `String#to_d` reads it, so text that starts with no number is 0.
pub fn validate(name: Option<&str>, balance: Option<&str>) -> Result<(String, Decimal), Invalid> {
    let name = validate_name(name)?;
    let balance = balance
        .filter(|b| decimal_input::is_present(b))
        .map(decimal_input::to_d)
        .ok_or(Invalid::BalanceMissing)?;
    Ok((name, balance))
}

/// The form's name, which must not be blank.
pub fn validate_name(name: Option<&str>) -> Result<String, Invalid> {
    name.map(str::trim)
        .filter(|n| !n.is_empty())
        .map(str::to_string)
        .ok_or(Invalid::NameBlank)
}

/// Flips `exclude_from_reports` on an account of the family. `false` when there is no such account.
pub async fn toggle_exclude_from_reports(
    db: &kernel::db::Db,
    family_id: Uuid,
    account_id: Uuid,
) -> sqlx::Result<bool> {
    let result = sqlx::query(
        "UPDATE accounts SET exclude_from_reports = NOT exclude_from_reports, updated_at = $3 \
          WHERE family_id = $1 AND id = $2",
    )
    .bind(family_id)
    .bind(account_id)
    .bind(Utc::now().naive_utc())
    .execute(db)
    .await?;
    Ok(result.rows_affected() == 1)
}

/// Sure's `toggle_active`: an active account is disabled and stamped with `disabled_at`; a disabled
/// one is enabled and the stamp cleared. Drafts are left alone. `false` when nothing changed.
pub async fn toggle_active(
    db: &kernel::db::Db,
    family_id: Uuid,
    account_id: Uuid,
) -> sqlx::Result<bool> {
    let now = Utc::now().naive_utc();
    let result = sqlx::query(
        "UPDATE accounts \
            SET status = CASE WHEN status = 'active' THEN 'disabled' ELSE 'active' END, \
                disabled_at = CASE WHEN status = 'active' THEN $3 ELSE NULL END, \
                updated_at = $3 \
          WHERE family_id = $1 AND id = $2 AND status IN ('active', 'disabled')",
    )
    .bind(family_id)
    .bind(account_id)
    .bind(now)
    .execute(db)
    .await?;
    Ok(result.rows_affected() == 1)
}
