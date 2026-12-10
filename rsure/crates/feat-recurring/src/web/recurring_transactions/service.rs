//! The reads and small writes the recurring-transactions pages share: the family's series with their
//! display names and cadence labels, the accounts and categories the forms offer, the entries the
//! dialogs start from, and the detected candidates. Every query carries `family_id`.

use std::collections::HashMap;

use chrono::NaiveDate;
use kernel::db::Db;
use kernel::models::{Account, Entry, RecurrenceRule, RecurringTransaction};
use kernel::money::Money;
use rust_decimal::Decimal;
use uuid::Uuid;

use super::form::CategoryOption;
use crate::engine::frequency_preset::{Cadence, label};
use crate::engine::identifier::{Identifier, Sign};
use crate::engine::occurrence_generator::Clock;
use crate::engine::series;
use crate::engine::series_create::{self, EntryRow};

/// A series as the pages list it: the row, what it is called, its cadence and its amount as text.
#[derive(Debug, Clone)]
pub struct SeriesView {
    pub row: RecurringTransaction,
    /// `display_name`: the typed name, else the merchant's.
    pub display_name: String,
    /// `frequency_label`, in the request's locale.
    pub frequency: String,
    /// `format_money(amount_money.abs)`.
    pub amount_text: String,
}

/// Every merchant of the family, id to name (`merchant.name` behind a series' display name).
pub async fn merchant_names(db: &Db, family_id: Uuid) -> sqlx::Result<HashMap<Uuid, String>> {
    let rows: Vec<(Uuid, String)> =
        sqlx::query_as("SELECT id, name FROM merchants WHERE family_id = $1")
            .bind(family_id)
            .fetch_all(db)
            .await?;
    Ok(rows.into_iter().collect())
}

/// The family's series, each with its display name, cadence label and amount text.
pub async fn series_views(db: &Db, family_id: Uuid, locale: &str) -> sqlx::Result<Vec<SeriesView>> {
    let rows = series::scopes::for_family(db, family_id).await?;
    let merchants = merchant_names(db, family_id).await?;
    let rules = all_rules(db, family_id).await?;

    Ok(rows
        .into_iter()
        .map(|row| {
            let merchant = row
                .merchant_id
                .and_then(|id| merchants.get(&id))
                .map(String::as_str);
            let display_name = series::display_name(&row, merchant)
                .unwrap_or_default()
                .to_string();
            let own_rules: Vec<RecurrenceRule> = rules
                .iter()
                .filter(|rule| rule.recurring_transaction_id == row.id)
                .cloned()
                .collect();
            let frequency = label(&Cadence::from_row(&row, &own_rules), locale);
            let amount_text =
                super::helper::money_text(&Money::new(row.amount.abs(), &row.currency));
            SeriesView {
                row,
                display_name,
                frequency,
                amount_text,
            }
        })
        .collect())
}

/// Every recurrence rule of the family's series, in position order.
pub async fn all_rules(db: &Db, family_id: Uuid) -> sqlx::Result<Vec<RecurrenceRule>> {
    sqlx::query_as(
        "SELECT r.* FROM recurrence_rules r \
         JOIN recurring_transactions t ON t.id = r.recurring_transaction_id \
         WHERE t.family_id = $1 ORDER BY r.position",
    )
    .bind(family_id)
    .fetch_all(db)
    .await
}

/// The family's visible accounts, alphabetically (`accessible_accounts.visible.alphabetically`).
pub async fn visible_accounts(db: &Db, family_id: Uuid) -> sqlx::Result<Vec<Account>> {
    sqlx::query_as(
        "SELECT * FROM accounts WHERE family_id = $1 AND status IN ('active', 'draft') ORDER BY name",
    )
    .bind(family_id)
    .fetch_all(db)
    .await
}

/// The family's categories, each parent followed by its subcategories (`alphabetically_by_hierarchy`).
pub async fn category_options(db: &Db, family_id: Uuid) -> sqlx::Result<Vec<CategoryOption>> {
    let rows: Vec<(Uuid, String, Option<Uuid>)> = sqlx::query_as(
        "SELECT id, name, parent_id FROM categories WHERE family_id = $1 ORDER BY name",
    )
    .bind(family_id)
    .fetch_all(db)
    .await?;
    let ids: Vec<Uuid> = rows.iter().map(|(id, _, _)| *id).collect();

    let mut options = Vec::with_capacity(rows.len());
    for (id, name, parent) in &rows {
        let top = parent.is_none_or(|parent| !ids.contains(&parent));
        if top {
            options.push(CategoryOption {
                id: *id,
                name: name.clone(),
                subcategory: false,
            });
            for (child_id, child_name, child_parent) in &rows {
                if *child_parent == Some(*id) {
                    options.push(CategoryOption {
                        id: *child_id,
                        name: child_name.clone(),
                        subcategory: true,
                    });
                }
            }
        }
    }
    Ok(options)
}

/// The entry an add dialog starts from, when it belongs to the family (`Current.accessible_entries`).
pub async fn family_entry(
    db: &Db,
    family_id: Uuid,
    entry_id: Uuid,
) -> sqlx::Result<Option<EntryRow>> {
    Ok(series_create::load_entry(db, entry_id)
        .await?
        .filter(|entry| entry.family_id == family_id))
}

/// The series a transaction is already covered by, within the family.
pub async fn covering_series(
    db: &Db,
    family_id: Uuid,
    entry_id: Uuid,
) -> Result<Option<RecurringTransaction>, series_create::SeriesError> {
    Ok(series_create::covering_in_db(db, entry_id)
        .await?
        .filter(|row| row.family_id == family_id))
}

/// A transaction the picker lists.
#[derive(Debug, Clone)]
pub struct PickerEntry {
    pub id: Uuid,
    pub name: String,
    pub date: NaiveDate,
    pub amount: Decimal,
    pub currency: String,
    pub account_name: Option<String>,
    /// The bill this charge already backs, when one does.
    pub claimed_by: Option<String>,
}

/// The transactions the picker offers for `income` or a bill, newest first, matching `query` on the
/// name, notes or merchant. Transfers and excluded rows stay out (`picker_entries`).
pub async fn picker_entries(
    db: &Db,
    family_id: Uuid,
    income: bool,
    query: &str,
) -> sqlx::Result<Vec<PickerEntry>> {
    let sign = if income {
        "e.amount < 0"
    } else {
        "e.amount > 0"
    };
    let pattern = format!("%{}%", escape_like(query));
    let rows: Vec<(Uuid, String, NaiveDate, Decimal, String, Option<String>)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT e.id, e.name, e.date, e.amount, e.currency, a.name \
         FROM entries e \
         JOIN accounts a ON a.id = e.account_id \
         JOIN transactions t ON t.id = e.entryable_id AND e.entryable_type = 'Transaction' \
         LEFT JOIN merchants m ON m.id = t.merchant_id \
         WHERE a.family_id = $1 AND e.excluded = false AND {sign} \
           AND t.kind NOT IN ('funds_movement', 'cc_payment', 'loan_payment', 'investment_contribution') \
           AND ($2 = '' OR e.name ILIKE $3 OR e.notes ILIKE $3 OR m.name ILIKE $3) \
         ORDER BY e.date DESC, e.created_at DESC LIMIT 20"
    )))
    .bind(family_id)
    .bind(query)
    .bind(&pattern)
    .fetch_all(db)
    .await?;

    let ids: Vec<Uuid> = rows.iter().map(|row| row.0).collect();
    let claimed: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT al.entry_id, COALESCE(rt.name, m.name, '') \
         FROM recurring_allocations al \
         JOIN recurring_occurrences o ON o.id = al.recurring_occurrence_id \
         JOIN recurring_transactions rt ON rt.id = o.recurring_transaction_id \
         LEFT JOIN merchants m ON m.id = rt.merchant_id \
         WHERE al.state = 'confirmed' AND al.entry_id = ANY($1)",
    )
    .bind(&ids)
    .fetch_all(db)
    .await?;
    let claimed: HashMap<Uuid, String> = claimed.into_iter().collect();

    Ok(rows
        .into_iter()
        .map(
            |(id, name, date, amount, currency, account_name)| PickerEntry {
                claimed_by: claimed.get(&id).cloned(),
                id,
                name,
                date,
                amount,
                currency,
                account_name,
            },
        )
        .collect())
}

/// Escapes the LIKE metacharacters, as `sanitize_sql_like` does.
fn escape_like(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

/// A detected pattern the first dialog offers as a starting point.
#[derive(Debug, Clone)]
pub struct Candidate {
    pub name: String,
    pub amount: Decimal,
    pub currency: String,
    pub last_date: NaiveDate,
    pub count: usize,
    pub entry_id: Uuid,
}

/// Sure's `declare_candidates`: the detected outflows, newest first, or the income sources.
pub async fn declare_candidates(
    db: &Db,
    family_id: Uuid,
    clock: Clock,
    income: bool,
) -> sqlx::Result<Vec<Candidate>> {
    let identifier = Identifier::new(db, family_id, clock);
    let mut out = Vec::new();
    if income {
        let sources = identifier
            .income_source_candidates(90, 2)
            .await
            .map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
        for source in sources.into_iter().take(8) {
            let Some(latest) = source.entries.iter().max_by_key(|entry| entry.date) else {
                continue;
            };
            out.push(Candidate {
                name: source.name.clone().unwrap_or_else(|| latest.name.clone()),
                amount: source.expected_amount_avg.abs(),
                currency: source.currency.clone(),
                last_date: source.last_occurrence_date,
                count: source.occurrence_count,
                entry_id: latest.id,
            });
        }
    } else {
        let mut patterns = identifier
            .candidate_patterns(Sign::Outflow, 2)
            .await
            .map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
        patterns.sort_by_key(|pattern| std::cmp::Reverse(pattern.last_occurrence_date));
        for pattern in patterns.into_iter().take(8) {
            let Some(latest) = pattern.entries.iter().max_by_key(|entry| entry.date) else {
                continue;
            };
            out.push(Candidate {
                name: pattern.name.clone().unwrap_or_else(|| latest.name.clone()),
                amount: pattern.expected_amount_avg.abs(),
                currency: pattern.currency.clone(),
                last_date: pattern.last_occurrence_date,
                count: pattern.occurrence_count as usize,
                entry_id: latest.id,
            });
        }
    }
    Ok(out)
}

/// The kernel `Entry` row of an id, for the allocator's entry lock.
pub async fn entry_row(db: &Db, entry_id: Uuid) -> sqlx::Result<Option<Entry>> {
    sqlx::query_as("SELECT * FROM entries WHERE id = $1")
        .bind(entry_id)
        .fetch_optional(db)
        .await
}

/// The entry of a transaction, when the family owns its account.
pub async fn entry_of_owned_transaction(
    db: &Db,
    family_id: Uuid,
    transaction_id: Uuid,
) -> sqlx::Result<Option<series_create::EntryRow>> {
    let entry_id: Option<Uuid> = sqlx::query_scalar(
        "SELECT e.id FROM entries e \
         JOIN accounts a ON a.id = e.account_id \
         WHERE e.entryable_id = $1 AND e.entryable_type = 'Transaction' AND a.family_id = $2 \
         LIMIT 1",
    )
    .bind(transaction_id)
    .bind(family_id)
    .fetch_optional(db)
    .await?;
    match entry_id {
        Some(id) => series_create::load_entry(db, id).await,
        None => Ok(None),
    }
}

/// The two accounts of a transfer, when the family owns its outflow.
pub struct TransferLegs {
    pub from: Option<Uuid>,
    pub to: Option<Uuid>,
}

pub async fn transfer_accounts(
    db: &Db,
    family_id: Uuid,
    transfer_id: Uuid,
) -> sqlx::Result<Option<TransferLegs>> {
    let row: Option<(Option<Uuid>, Option<Uuid>)> = sqlx::query_as(
        "SELECT \
           (SELECT e.account_id FROM entries e WHERE e.entryable_id = tr.outflow_transaction_id \
              AND e.entryable_type = 'Transaction' LIMIT 1), \
           (SELECT e.account_id FROM entries e WHERE e.entryable_id = tr.inflow_transaction_id \
              AND e.entryable_type = 'Transaction' LIMIT 1) \
         FROM transfers tr \
         WHERE tr.id = $1 AND EXISTS ( \
           SELECT 1 FROM entries e JOIN accounts a ON a.id = e.account_id \
           WHERE e.entryable_id = tr.outflow_transaction_id AND e.entryable_type = 'Transaction' \
             AND a.family_id = $2)",
    )
    .bind(transfer_id)
    .bind(family_id)
    .fetch_optional(db)
    .await?;
    Ok(row.map(|(from, to)| TransferLegs { from, to }))
}

/// Whether `category_id` is a category of `family_id`.
pub async fn category_owned(db: &Db, family_id: Uuid, category_id: Uuid) -> sqlx::Result<bool> {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM categories WHERE id = $1 AND family_id = $2)")
        .bind(category_id)
        .bind(family_id)
        .fetch_one(db)
        .await
}
