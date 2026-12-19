//! Edits to an existing account: its own fields, and a changed balance written through the manual
//! current-balance manager, as Sure's `update` does. Both happen in one transaction, and the
//! account is queued for a sync.

use chrono::{NaiveDate, NaiveDateTime, Utc};
use kernel::AppState;
use kernel::hooks::{EntryChange, EntryChanged};
use kernel::models::AccountableType;
use rust_decimal::Decimal;
use sqlx::{AssertSqlSafe, PgConnection};
use uuid::Uuid;

use ui::i18n::t;

use crate::balances::{self, Written};
use crate::service::{fire_entry_changed, purchase_date_message};

/// The values an edit form submits. `balance` is `None` when the form leaves it out.
#[derive(Debug, Clone, PartialEq)]
pub struct AccountEdit {
    pub name: String,
    pub balance: Option<Decimal>,
    pub subtype: Option<String>,
    pub notes: Option<String>,
    /// The form did not submit `notes`, so the stored notes stay as they are (Sure's update assigns
    /// only the attributes it receives).
    pub keep_notes: bool,
    pub institution_name: Option<String>,
    pub institution_domain: Option<String>,
    pub exclude_from_reports: bool,
    /// The currency the form submits, written when present. A balance change keeps the currency
    /// the account had, as Sure's update does.
    pub currency: Option<String>,
    /// A property's own columns, written when set. Only properties set it.
    pub property: Option<PropertyColumns>,
    /// A vehicle's own columns and purchase fields. Only vehicles set it.
    pub vehicle: Option<VehicleEdit>,
    /// A credit card's own columns, written when set. Only credit cards set it.
    pub credit_card: Option<CreditCardColumns>,
}

/// What an edit did.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Saved,
    NotFound,
    /// The purchase date was refused and nothing was written; the message is the reason.
    PurchaseDate(String),
    /// The accountable's own write refused the edit and nothing was written; the message is the reason.
    AccountableRefused(String),
}

/// What an accountable's own write decided inside the account edit's transaction.
#[derive(Debug, Clone, PartialEq)]
pub enum AccountableOutcome {
    /// Written. `sync` asks for an account sync even when the edit changed no balance.
    Written { sync: bool },
    /// Refused: the whole edit rolls back, and the message is the reason.
    Refused(String),
}

/// An accountable's own columns, written in the same transaction as the account edit, after the
/// account row is locked. Sure's loans hold one lock across the account and loan writes.
pub trait AccountableWrite: Send {
    fn write(
        self,
        conn: &mut PgConnection,
        accountable_id: Uuid,
    ) -> impl std::future::Future<Output = anyhow::Result<AccountableOutcome>> + Send;
}

/// The accountables whose columns the shared edit writes itself: every edit requests a sync.
pub struct NoAccountableWrite;

impl AccountableWrite for NoAccountableWrite {
    async fn write(
        self,
        _conn: &mut PgConnection,
        _accountable_id: Uuid,
    ) -> anyhow::Result<AccountableOutcome> {
        Ok(AccountableOutcome::Written { sync: true })
    }
}

/// The columns of a property's own row (Sure's `properties` table).
#[derive(Debug, Clone, PartialEq)]
pub struct PropertyColumns {
    pub year_built: Option<i32>,
    pub area_value: Option<i32>,
    pub area_unit: Option<String>,
}

/// The columns of a vehicle's own row (Sure's `vehicles` table).
#[derive(Debug, Clone, PartialEq)]
pub struct VehicleColumns {
    pub make: Option<String>,
    pub model: Option<String>,
    pub year: Option<i32>,
    pub mileage_value: Option<i32>,
    pub mileage_unit: Option<String>,
}

/// A vehicle's details, with the purchase price and date that its opening anchor holds.
#[derive(Debug, Clone, PartialEq)]
pub struct VehicleEdit {
    pub columns: VehicleColumns,
    pub purchase: PurchaseEdit,
}

/// The purchase fields a vehicle form submits. `price_shown` is the price the form showed, which
/// tells an unedited price from an edited one.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PurchaseEdit {
    pub price: Option<Decimal>,
    pub price_shown: Option<Decimal>,
    pub date: Option<NaiveDate>,
}

/// The columns of a credit card's own row (Sure's `credit_cards` table).
#[derive(Debug, Clone, PartialEq)]
pub struct CreditCardColumns {
    pub available_credit: Option<Decimal>,
    pub credit_limit: Option<Decimal>,
    pub minimum_payment: Option<Decimal>,
    pub minimum_payment_percent: Option<Decimal>,
    pub minimum_payment_floor: Option<Decimal>,
    pub apr: Option<Decimal>,
    pub intro_apr_expires_on: Option<NaiveDate>,
    pub after_intro_apr: Option<Decimal>,
    pub expiration_date: Option<NaiveDate>,
    pub annual_fee: Option<Decimal>,
    pub statement_close_day: Option<i32>,
    pub due_day: Option<i32>,
    pub due_days_after_close: Option<i32>,
    /// `None` keeps the stored interest basis: the form did not send one.
    pub day_count_convention: Option<String>,
}

/// Writes a property's own columns to the `properties` row `accountable_id`.
pub(crate) async fn write_property_columns(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    accountable_id: Uuid,
    columns: &PropertyColumns,
    now: NaiveDateTime,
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

/// Writes a vehicle's own columns to the `vehicles` row `accountable_id`.
pub(crate) async fn write_vehicle_columns(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    accountable_id: Uuid,
    columns: &VehicleColumns,
    now: NaiveDateTime,
) -> anyhow::Result<()> {
    sqlx::query(
        "UPDATE vehicles SET make = $2, model = $3, year = $4, mileage_value = $5, \
             mileage_unit = $6, updated_at = $7 \
          WHERE id = $1",
    )
    .bind(accountable_id)
    .bind(columns.make.as_deref())
    .bind(columns.model.as_deref())
    .bind(columns.year)
    .bind(columns.mileage_value)
    .bind(columns.mileage_unit.as_deref())
    .bind(now)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Writes a credit card's own columns to the `credit_cards` row `accountable_id`. A blank field
/// is stored as no value, so a cleared statement cycle reads as no cycle.
pub(crate) async fn write_credit_card_columns(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    accountable_id: Uuid,
    columns: &CreditCardColumns,
    now: NaiveDateTime,
) -> anyhow::Result<()> {
    sqlx::query(
        "UPDATE credit_cards SET available_credit = $2, minimum_payment = $3, apr = $4, \
             expiration_date = $5, annual_fee = $6, statement_close_day = $7, due_day = $8, \
             credit_limit = $9, minimum_payment_percent = $10, minimum_payment_floor = $11, \
             intro_apr_expires_on = $12, after_intro_apr = $13, due_days_after_close = $14, \
             day_count_convention = COALESCE($15, day_count_convention), updated_at = $16 \
          WHERE id = $1",
    )
    .bind(accountable_id)
    .bind(columns.available_credit)
    .bind(columns.minimum_payment)
    .bind(columns.apr)
    .bind(columns.expiration_date)
    .bind(columns.annual_fee)
    .bind(columns.statement_close_day)
    .bind(columns.due_day)
    .bind(columns.credit_limit)
    .bind(columns.minimum_payment_percent)
    .bind(columns.minimum_payment_floor)
    .bind(columns.intro_apr_expires_on)
    .bind(columns.after_intro_apr)
    .bind(columns.due_days_after_close)
    .bind(columns.day_count_convention.as_deref())
    .bind(now)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Applies `edit` to the account `account_id` of `family_id`. `today` is the family's local date,
/// the day a changed balance is recorded on. A changed balance fires an entry-changed event for the
/// entry it wrote, once the edit has committed.
pub async fn update_account(
    state: &AppState,
    family_id: Uuid,
    account_id: Uuid,
    kind: AccountableType,
    today: NaiveDate,
    edit: AccountEdit,
) -> anyhow::Result<Outcome> {
    update_account_with(
        state,
        family_id,
        account_id,
        kind,
        today,
        edit,
        NoAccountableWrite,
    )
    .await
}

/// [`update_account`] with the accountable's own write run in the same transaction, once the account
/// row is locked, so one lock covers both writes. A sync is requested when the edit wrote a balance
/// or the accountable asks for one.
pub async fn update_account_with(
    state: &AppState,
    family_id: Uuid,
    account_id: Uuid,
    kind: AccountableType,
    today: NaiveDate,
    edit: AccountEdit,
    accountable: impl AccountableWrite,
) -> anyhow::Result<Outcome> {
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
        return Ok(Outcome::NotFound);
    };

    sqlx::query(
        "UPDATE accounts \
            SET name = $3, notes = CASE WHEN $10 THEN notes ELSE $4 END, institution_name = $5, institution_domain = $6, \
                exclude_from_reports = $7, updated_at = $8, currency = COALESCE($9, currency) \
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
    .bind(edit.currency.as_deref())
    .bind(edit.keep_notes)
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

    let sync = match accountable.write(&mut tx, accountable_id).await? {
        AccountableOutcome::Written { sync } => sync,
        AccountableOutcome::Refused(message) => {
            // Rolled back now, not when the transaction is dropped, so the locks are free before the
            // refusal's page is built.
            tx.rollback().await?;
            return Ok(Outcome::AccountableRefused(message));
        }
    };

    if let Some(columns) = &edit.property {
        write_property_columns(&mut tx, accountable_id, columns, now).await?;
    }
    if let Some(vehicle) = &edit.vehicle {
        write_vehicle_columns(&mut tx, accountable_id, &vehicle.columns, now).await?;
    }
    if let Some(columns) = &edit.credit_card {
        write_credit_card_columns(&mut tx, accountable_id, columns, now).await?;
    }

    let account = balances::Account {
        id: account_id,
        currency,
        kind,
    };
    let mut written: Option<Written> = None;
    let mut current = balance;
    if let Some(new_balance) = edit.balance.filter(|new| *new != balance) {
        // The manager reads the cached balance under its own row lock, so it runs before the cache is
        // rewritten here.
        let outcome =
            balances::set_manual_current_balance(&mut tx, &account, new_balance, today, now)
                .await?;
        written = outcome.written;
        sqlx::query("UPDATE accounts SET cash_balance = $2, updated_at = $3 WHERE id = $1")
            .bind(account_id)
            .bind(new_balance)
            .bind(now)
            .execute(&mut *tx)
            .await?;
        current = new_balance;
    }

    if let Some(vehicle) = &edit.vehicle {
        match apply_purchase(&mut tx, &account, current, &vehicle.purchase, today, now).await? {
            Ok(purchase_written) => written = purchase_written.or(written),
            Err(message) => return Ok(Outcome::PurchaseDate(message)),
        }
    }

    if sync || written.is_some() {
        kernel::sync::request_in(&mut tx, account_id, None, now).await?;
    }
    tx.commit().await?;

    if let Some(written) = written {
        let change = if written.created {
            EntryChange::Created
        } else {
            EntryChange::Updated
        };
        fire_entry_changed(
            state,
            EntryChanged {
                family_id,
                account_id,
                entry_id: written.entry_id,
                change,
                date: written.date,
            },
        )
        .await;
    }
    Ok(Outcome::Saved)
}

/// Sure's `Vehicle#update_purchase_anchor`: a purchase price or date that the form changed moves the
/// opening anchor. An unchanged price is kept (the anchor's own amount, or the price shown when the
/// anchor is dated today). `Err` carries the reason the date was refused, with nothing written.
async fn apply_purchase(
    conn: &mut PgConnection,
    account: &balances::Account,
    current: Decimal,
    purchase: &PurchaseEdit,
    today: NaiveDate,
    now: NaiveDateTime,
) -> anyhow::Result<Result<Option<Written>, String>> {
    let anchor = balances::opening_anchor(conn, account.id).await?;
    let anchor_date = anchor.as_ref().map(|a| a.date);
    let baseline = match anchor.as_ref() {
        Some(anchor) => anchor.amount,
        None => first_valuation_amount(conn, account.id)
            .await?
            .unwrap_or(current),
    };
    let precision = kernel::money::Currency::find(&account.currency)
        .map_or(2, |currency| currency.default_precision);
    let rounded = |value: Decimal| value.round_dp(precision);

    let price_edited = purchase
        .price
        .is_some_and(|price| rounded(price) != rounded(purchase.price_shown.unwrap_or(baseline)));
    let date_edited = purchase.date.is_some_and(|date| Some(date) != anchor_date);
    if !price_edited && !date_edited {
        return Ok(Ok(None));
    }
    // The vehicle form's own validation (Sure's `Vehicle#purchase_date_is_valid`), not the
    // opening balance's, which the value step shows.
    let refused = date_edited
        && balances::opening_date_error(conn, account.id, purchase.date)
            .await?
            .is_some();
    if refused {
        let message =
            t("activerecord.errors.models.vehicle.attributes.purchase_date.must_precede_entries");
        return Ok(Err(purchase_date_message(&message)));
    }

    let unedited = match (purchase.price_shown, anchor_date) {
        (Some(shown), Some(date)) if date == today => shown,
        _ => baseline,
    };
    let anchor_balance = match (price_edited, purchase.price) {
        (true, Some(price)) => price,
        _ => unedited,
    };
    let date = if date_edited { purchase.date } else { None };
    let outcome =
        balances::set_opening_balance(conn, account, anchor_balance, date, today, now).await?;
    if let Some(error) = outcome.error {
        return Ok(Err(error));
    }
    let mut written = outcome.written;

    // With no valuation between the anchor and today, the anchor carries forward to today, so
    // a new anchor balance would also move the current value. Pin today's value to the current
    // balance, as Sure does.
    let new_date = date.or(anchor_date).unwrap_or(today);
    if anchor_balance != current
        && new_date < today
        && !has_valuation_between(conn, account.id, new_date, today).await?
    {
        let pinned =
            balances::set_manual_current_balance(conn, account, current, today, now).await?;
        written = pinned.written.or(written);
    }
    Ok(Ok(written))
}

/// The amount of the account's earliest valuation, the purchase price when there is no anchor.
async fn first_valuation_amount(
    conn: &mut PgConnection,
    account_id: Uuid,
) -> anyhow::Result<Option<Decimal>> {
    let amount = sqlx::query_scalar(
        "SELECT amount FROM entries \
          WHERE account_id = $1 AND entryable_type = 'Valuation' ORDER BY date LIMIT 1",
    )
    .bind(account_id)
    .fetch_optional(&mut *conn)
    .await?;
    Ok(amount)
}

/// Whether the account has a valuation dated after `after` and up to `through`.
async fn has_valuation_between(
    conn: &mut PgConnection,
    account_id: Uuid,
    after: NaiveDate,
    through: NaiveDate,
) -> anyhow::Result<bool> {
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM entries \
          WHERE account_id = $1 AND entryable_type = 'Valuation' AND date > $2 AND date <= $3",
    )
    .bind(account_id)
    .bind(after)
    .bind(through)
    .fetch_one(&mut *conn)
    .await?;
    Ok(count > 0)
}
