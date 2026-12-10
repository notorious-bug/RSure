//! The accounts a family sees in the sidebar and on the index page. Only `draft` and `active`
//! accounts are listed, as Sure's `Account.visible` does.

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
