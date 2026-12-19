//! The accounts a family sees in the sidebar and on the index page. Only `draft` and `active`
//! accounts are listed, as Sure's `Account.visible` does.

use crate::credit_card_form::CardFormValues;
use crate::credit_card_input::StoredCard;
use kernel::db::Db;
use kernel::models::AccountableType;
use rust_decimal::Decimal;
use uuid::Uuid;

/// One row of the sidebar: what a group line and an account link need.
#[derive(Debug, Clone, PartialEq)]
pub struct AccountSummary {
    pub id: Uuid,
    pub name: String,
    pub accountable_type: String,
    /// `asset` or `liability`, from the generated `accounts.classification` column.
    pub classification: String,
    pub balance: Decimal,
    pub currency: String,
    /// `active`, `disabled` or `draft`. The index lists disabled accounts; the sidebar does not.
    pub status: String,
    pub exclude_from_reports: bool,
}

/// `Accountable#color`: the colour an account's avatar takes from its type.
pub fn color_of(kind: kernel::models::AccountableType) -> &'static str {
    use kernel::models::AccountableType::*;
    match kind {
        Depository => "#875BF7",
        CreditCard => "#F13636",
        Investment => "#1570EF",
        Property => "#06AED4",
        Vehicle => "#F23E94",
        Loan => "#D444F1",
        OtherAsset => "#12B76A",
        OtherLiability => "#737373",
    }
}

/// The visible accounts of a family, by name. Balances are the cached `accounts.balance`; the
/// balance engine (WS-12) owns the figures the balance sheet shows.
pub async fn visible_for_family(db: &Db, family_id: Uuid) -> sqlx::Result<Vec<AccountSummary>> {
    summaries(db, family_id, "status IN ('active', 'draft')").await
}

/// The accounts the index lists: all but those being deleted, so a disabled account stays
/// visible, as Sure's `listable_manual` scope has it.
pub async fn listable_for_family(db: &Db, family_id: Uuid) -> sqlx::Result<Vec<AccountSummary>> {
    summaries(db, family_id, "status <> 'pending_deletion'").await
}

async fn summaries(
    db: &Db,
    family_id: Uuid,
    status_filter: &str,
) -> sqlx::Result<Vec<AccountSummary>> {
    type Row = (Uuid, String, String, String, Decimal, String, String, bool);
    let rows: Vec<Row> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT id, COALESCE(name, ''), COALESCE(accountable_type, ''), \
                COALESCE(classification, 'asset'), COALESCE(balance, 0), COALESCE(currency, ''), \
                COALESCE(status, 'active'), exclude_from_reports \
           FROM accounts \
          WHERE family_id = $1 AND {status_filter} \
          ORDER BY name ASC, id ASC"
    )))
    .bind(family_id)
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(
            |(id, name, accountable_type, classification, balance, currency, status, excluded)| {
                AccountSummary {
                    id,
                    name,
                    accountable_type,
                    classification,
                    balance,
                    currency,
                    status,
                    exclude_from_reports: excluded,
                }
            },
        )
        .collect())
}

/// One account's row as its page and actions read it.
#[derive(Debug, Clone, PartialEq)]
pub struct AccountDetail {
    pub id: Uuid,
    pub name: String,
    pub accountable_type: String,
    pub balance: Decimal,
    pub currency: String,
    pub status: String,
    pub exclude_from_reports: bool,
    /// The accountable's subtype (`depositories.subtype` and its siblings), if it has one.
    pub subtype: Option<String>,
}

/// What an edit form shows: the account's own columns and its type's subtype.
#[derive(Debug, Clone, PartialEq)]
pub struct EditFields {
    pub id: Uuid,
    pub name: String,
    pub balance: Decimal,
    pub currency: String,
    pub subtype: Option<String>,
    pub notes: Option<String>,
    pub institution_name: Option<String>,
    pub institution_domain: Option<String>,
    pub exclude_from_reports: bool,
    /// A property's own columns; `None` for the other types.
    pub year_built: Option<i32>,
    pub area_value: Option<i32>,
    pub area_unit: Option<String>,
    /// A vehicle's own columns and purchase, empty for the other types.
    pub make: Option<String>,
    pub model: Option<String>,
    pub year: Option<i32>,
    pub mileage_value: Option<i32>,
    pub mileage_unit: Option<String>,
    pub purchase_price: Option<Decimal>,
    pub purchase_date: Option<chrono::NaiveDate>,
    /// A credit card's own columns; `None` for the other types.
    pub card: Option<CardFormValues>,
}

/// A vehicle's own columns as the edit loader reads them: make, model, year, mileage and unit.
type VehicleRow = (
    Option<String>,
    Option<String>,
    Option<i32>,
    Option<i32>,
    Option<String>,
);

/// The edit form's values for the account `id` of `family_id`, whose accountable lives in `table`.
pub async fn find_edit_fields(
    db: &Db,
    family_id: Uuid,
    id: Uuid,
    table: &'static str,
) -> sqlx::Result<Option<EditFields>> {
    type Row = (
        Uuid,
        String,
        Decimal,
        String,
        Option<String>,
        Option<String>,
        Option<String>,
        bool,
    );
    let row: Option<Row> = sqlx::query_as(
        "SELECT a.id, COALESCE(a.name, ''), COALESCE(a.balance, 0), COALESCE(a.currency, ''), \
                a.notes, a.institution_name, a.institution_domain, a.exclude_from_reports \
           FROM accounts a WHERE a.family_id = $1 AND a.id = $2",
    )
    .bind(family_id)
    .bind(id)
    .fetch_optional(db)
    .await?;
    let Some((id, name, balance, currency, notes, institution_name, institution_domain, excluded)) =
        row
    else {
        return Ok(None);
    };
    let subtype: Option<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT subtype FROM {table} WHERE id = (SELECT accountable_id FROM accounts WHERE id = $1)"
    )))
    .bind(id)
    .fetch_optional(db)
    .await?
    .flatten();
    let property: Option<(Option<i32>, Option<i32>, Option<String>)> = if table == "properties" {
        sqlx::query_as(
            "SELECT year_built, area_value, area_unit FROM properties \
              WHERE id = (SELECT accountable_id FROM accounts WHERE id = $1)",
        )
        .bind(id)
        .fetch_optional(db)
        .await?
    } else {
        None
    };
    let (year_built, area_value, area_unit) = property.unwrap_or((None, None, None));
    let vehicle: Option<VehicleRow> = if table == "vehicles" {
        sqlx::query_as(
            "SELECT make, model, year, mileage_value, mileage_unit FROM vehicles \
                  WHERE id = (SELECT accountable_id FROM accounts WHERE id = $1)",
        )
        .bind(id)
        .fetch_optional(db)
        .await?
    } else {
        None
    };
    let (make, model, year, mileage_value, mileage_unit) =
        vehicle.unwrap_or((None, None, None, None, None));
    let purchase: Option<(Decimal, chrono::NaiveDate)> = if table == "vehicles" {
        sqlx::query_as(
            "SELECT e.amount, e.date FROM valuations v \
               JOIN entries e ON e.entryable_id = v.id AND e.entryable_type = 'Valuation' \
              WHERE e.account_id = $1 AND v.kind = 'opening_anchor'",
        )
        .bind(id)
        .fetch_optional(db)
        .await?
    } else {
        None
    };
    let card = if table == "credit_cards" {
        card_form_values(db, id).await?
    } else {
        None
    };
    Ok(Some(EditFields {
        id,
        name,
        balance,
        currency,
        subtype,
        notes,
        institution_name,
        institution_domain,
        exclude_from_reports: excluded,
        year_built,
        area_value,
        area_unit,
        make,
        model,
        year,
        mileage_value,
        mileage_unit,
        purchase_price: purchase.map(|p| p.0),
        purchase_date: purchase.map(|p| p.1),
        card,
    }))
}

/// A credit card's own columns as its edit form shows them.
async fn card_form_values(db: &Db, account_id: Uuid) -> sqlx::Result<Option<CardFormValues>> {
    #[derive(sqlx::FromRow)]
    struct Row {
        available_credit: Option<Decimal>,
        credit_limit: Option<Decimal>,
        minimum_payment: Option<Decimal>,
        minimum_payment_percent: Option<Decimal>,
        minimum_payment_floor: Option<Decimal>,
        apr: Option<Decimal>,
        intro_apr_expires_on: Option<chrono::NaiveDate>,
        after_intro_apr: Option<Decimal>,
        annual_fee: Option<Decimal>,
        expiration_date: Option<chrono::NaiveDate>,
        statement_close_day: Option<i32>,
        due_day: Option<i32>,
        due_days_after_close: Option<i32>,
        day_count_convention: String,
    }
    let row: Option<Row> = sqlx::query_as(
        "SELECT c.available_credit, c.credit_limit, c.minimum_payment, c.minimum_payment_percent, \
                c.minimum_payment_floor, c.apr, c.intro_apr_expires_on, c.after_intro_apr, \
                c.annual_fee, c.expiration_date, c.statement_close_day, c.due_day, \
                c.due_days_after_close, c.day_count_convention \
           FROM credit_cards c JOIN accounts a ON a.accountable_id = c.id WHERE a.id = $1",
    )
    .bind(account_id)
    .fetch_optional(db)
    .await?;
    let amount = CardFormValues::amount;
    let whole = |value: Option<i32>| value.map(|v| v.to_string()).unwrap_or_default();
    let date = |value: Option<chrono::NaiveDate>| value.map(|d| d.to_string()).unwrap_or_default();
    Ok(row.map(|row| CardFormValues {
        available_credit: amount(row.available_credit),
        credit_limit: amount(row.credit_limit),
        minimum_payment: amount(row.minimum_payment),
        minimum_payment_percent: amount(row.minimum_payment_percent),
        minimum_payment_floor: amount(row.minimum_payment_floor),
        apr: amount(row.apr),
        intro_apr_saved: row.intro_apr_expires_on.is_some(),
        intro_apr_expires_on: date(row.intro_apr_expires_on),
        after_intro_apr: amount(row.after_intro_apr),
        annual_fee: amount(row.annual_fee),
        expiration_date: date(row.expiration_date),
        statement_close_day: whole(row.statement_close_day),
        due_day: whole(row.due_day),
        due_days_after_close: whole(row.due_days_after_close),
        day_count_convention: row.day_count_convention,
    }))
}

/// The account with `id` if it belongs to `family_id`. Other families' accounts read as absent.
pub async fn find_for_family(
    db: &Db,
    family_id: Uuid,
    id: Uuid,
) -> sqlx::Result<Option<AccountDetail>> {
    let row: Option<(Uuid, String, String, Decimal, String, String, bool)> = sqlx::query_as(
        "SELECT id, COALESCE(name, ''), COALESCE(accountable_type, ''), COALESCE(balance, 0), \
                COALESCE(currency, ''), COALESCE(status, 'active'), exclude_from_reports \
           FROM accounts WHERE family_id = $1 AND id = $2",
    )
    .bind(family_id)
    .bind(id)
    .fetch_optional(db)
    .await?;
    let Some((id, name, accountable_type, balance, currency, status, exclude_from_reports)) = row
    else {
        return Ok(None);
    };
    let subtype = match AccountableType::parse(&accountable_type) {
        Some(kind) => sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT subtype FROM {} WHERE id = (SELECT accountable_id FROM accounts WHERE id = $1)",
            kind.table()
        )))
        .bind(id)
        .fetch_optional(db)
        .await?
        .flatten(),
        None => None,
    };
    Ok(Some(AccountDetail {
        id,
        name,
        accountable_type,
        balance,
        currency,
        status,
        exclude_from_reports,
        subtype,
    }))
}

/// What the credit card of account `account_id` holds that its validations compare with, or `None`
/// when the account is not one of the family's cards.
pub async fn stored_card(
    db: &Db,
    family_id: Uuid,
    account_id: Uuid,
) -> sqlx::Result<Option<StoredCard>> {
    let row: Option<(Option<chrono::NaiveDate>, Option<Decimal>, Option<Decimal>)> =
        sqlx::query_as(
            "SELECT c.intro_apr_expires_on, c.minimum_payment, c.minimum_payment_floor \
               FROM accounts a JOIN credit_cards c ON c.id = a.accountable_id \
              WHERE a.id = $1 AND a.family_id = $2 AND a.accountable_type = 'CreditCard'",
        )
        .bind(account_id)
        .bind(family_id)
        .fetch_optional(db)
        .await?;
    Ok(row.map(
        |(intro_apr_expires_on, minimum_payment, minimum_payment_floor)| StoredCard {
            intro_apr_expires_on,
            minimum_payment,
            minimum_payment_floor,
        },
    ))
}
