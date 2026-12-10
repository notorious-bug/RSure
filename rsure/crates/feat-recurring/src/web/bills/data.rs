//! The queries behind the bills pages: the payable occurrences (Sure's `payable_occurrences` and
//! `payable_series_ids`), the rows built from them, the review queues, and the facts the overview
//! asks (detection awaiting review, transaction history, the notices).

use std::collections::{BTreeSet, HashMap};

use chrono::{Datelike, NaiveDate};
use kernel::db::Db;
use kernel::models::{
    AllocationSource, BillType, RecurrenceRule, RecurringAllocation, RecurringOccurrence,
    RecurringPriceChange, RecurringStatus, RecurringTransaction,
};
use kernel::money::Money;
use rust_decimal::Decimal;
use uuid::Uuid;

use crate::engine::occurrence;
use crate::web::bills::row::Row;
use crate::web::recurring_transactions::service::{SeriesView, series_views};

/// How far past today the overview lists open bills (Sure's `payable_occurrences`).
pub const LIST_HORIZON_DAYS: i64 = 90;

/// The series the bills pages list: active or paused, and an expense or a transfer into a card or a
/// loan of the same family (Sure's `payable_series_ids`). Binds the family as `$1`.
pub const PAYABLE_SERIES_SQL: &str = "SELECT rt.id FROM recurring_transactions rt \
     WHERE rt.family_id = $1 AND rt.status IN ('active', 'inactive') AND rt.amount > 0 \
       AND (rt.destination_account_id IS NULL OR EXISTS ( \
            SELECT 1 FROM accounts a \
            WHERE a.id = rt.destination_account_id \
              AND a.family_id = rt.family_id \
              AND a.accountable_type IN ('CreditCard', 'Loan')))";

/// Occurrences the overview lists: open rows and this month's closed ones, due within the horizon.
/// Binds the family as `$1`, the beginning of the month as `$2` and the horizon end as `$3`.
pub async fn payable_occurrences(
    db: &Db,
    family_id: Uuid,
    today: NaiveDate,
) -> sqlx::Result<Vec<RecurringOccurrence>> {
    let month_start = today.with_day(1).unwrap_or(today);
    let horizon = today + chrono::Duration::days(LIST_HORIZON_DAYS);
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT o.* FROM recurring_occurrences o \
         WHERE o.family_id = $1 \
           AND o.recurring_transaction_id IN ({PAYABLE_SERIES_SQL}) \
           AND (GREATEST(o.due_on, o.snoozed_until) >= $2 OR o.status = 'scheduled') \
           AND o.due_on <= $3 \
         ORDER BY o.due_on, o.id"
    )))
    .bind(family_id)
    .bind(month_start)
    .bind(horizon)
    .fetch_all(db)
    .await
}

/// Sure's `Money#exchange_to` for a row total: `None` when no rate exists.
async fn convert(
    db: &Db,
    amount: Decimal,
    from: &str,
    to: &str,
    date: NaiveDate,
) -> Option<Decimal> {
    Money::new(amount, from)
        .exchange_to(db, to, date, None)
        .await
        .ok()
        .map(|money| money.amount())
}

/// Builds the rows of `occurrences` (which must belong to `family_id`): the series, its names, its
/// rules and price changes, the expected and confirmed amounts, and every total in `currency`.
pub async fn rows_for(
    db: &Db,
    family_id: Uuid,
    occurrences: Vec<RecurringOccurrence>,
    today: NaiveDate,
    currency: &str,
) -> sqlx::Result<Vec<Row>> {
    if occurrences.is_empty() {
        return Ok(Vec::new());
    }
    let series_ids: Vec<Uuid> = occurrences
        .iter()
        .map(|occurrence| occurrence.recurring_transaction_id)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();

    let series_rows: Vec<RecurringTransaction> = sqlx::query_as(
        "SELECT * FROM recurring_transactions WHERE family_id = $1 AND id = ANY($2)",
    )
    .bind(family_id)
    .bind(&series_ids)
    .fetch_all(db)
    .await?;
    let series: HashMap<Uuid, RecurringTransaction> =
        series_rows.into_iter().map(|row| (row.id, row)).collect();

    let rules: Vec<RecurrenceRule> = sqlx::query_as(
        "SELECT * FROM recurrence_rules WHERE recurring_transaction_id = ANY($1) \
         ORDER BY recurring_transaction_id, position",
    )
    .bind(&series_ids)
    .fetch_all(db)
    .await?;
    let prices: Vec<RecurringPriceChange> = sqlx::query_as(
        "SELECT * FROM recurring_price_changes WHERE recurring_transaction_id = ANY($1) \
         ORDER BY effective_on DESC",
    )
    .bind(&series_ids)
    .fetch_all(db)
    .await?;

    let merchant_ids: Vec<Uuid> = series
        .values()
        .filter_map(|row| row.merchant_id)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let merchants: HashMap<Uuid, String> =
        sqlx::query_as::<_, (Uuid, String)>("SELECT id, name FROM merchants WHERE id = ANY($1)")
            .bind(&merchant_ids)
            .fetch_all(db)
            .await?
            .into_iter()
            .collect();

    let account_ids: Vec<Uuid> = series
        .values()
        .filter_map(|row| row.account_id)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let accounts: HashMap<Uuid, String> =
        sqlx::query_as::<_, (Uuid, String)>("SELECT id, name FROM accounts WHERE id = ANY($1)")
            .bind(&account_ids)
            .fetch_all(db)
            .await?
            .into_iter()
            .collect();

    let mut rows = Vec::with_capacity(occurrences.len());
    for occurrence in occurrences {
        let Some(series_row) = series.get(&occurrence.recurring_transaction_id).cloned() else {
            continue;
        };
        let (expected, confirmed, paid_count) = {
            let mut conn = db.acquire().await?;
            let expected =
                occurrence::resolve_expected_amount(&mut conn, &occurrence, &series_row).await?;
            let confirmed = occurrence::confirmed_allocated(&mut conn, occurrence.id).await?;
            let paid_count: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM recurring_occurrences \
                 WHERE recurring_transaction_id = $1 AND status = 'paid'",
            )
            .bind(series_row.id)
            .fetch_one(&mut *conn)
            .await?;
            (expected, confirmed, paid_count)
        };
        let remaining = occurrence::remaining_amount(expected, confirmed);
        let from = occurrence.currency.clone();
        let converted_expected = convert(db, expected, &from, currency, today).await;
        let converted_remaining = convert(db, remaining, &from, currency, today).await;
        let converted_paid = convert(db, confirmed, &from, currency, today).await;

        rows.push(Row {
            merchant_name: series_row
                .merchant_id
                .and_then(|id| merchants.get(&id).cloned()),
            account_name: series_row
                .account_id
                .and_then(|id| accounts.get(&id).cloned()),
            rules: rules
                .iter()
                .filter(|rule| rule.recurring_transaction_id == series_row.id)
                .cloned()
                .collect(),
            price_changes: prices
                .iter()
                .filter(|change| change.recurring_transaction_id == series_row.id)
                .cloned()
                .collect(),
            series: series_row,
            occurrence,
            expected,
            confirmed,
            paid_count,
            converted_expected,
            converted_remaining,
            converted_paid,
        });
    }
    Ok(rows)
}

/// A payment waiting for a yes or no (`RecurringAllocation.suggested`), with the entry it names.
#[derive(Debug, Clone)]
pub struct Suggestion {
    pub allocation: RecurringAllocation,
    /// The entry's name and absolute amount, when the entry still exists.
    pub entry_name: Option<String>,
    pub entry_amount: Option<Decimal>,
}

/// The suggested allocations of the listed occurrences, most certain first (Sure's
/// `suggested_allocations`). Income never reviews here.
pub async fn suggested_allocations(
    db: &Db,
    family_id: Uuid,
    occurrence_ids: &[Uuid],
) -> sqlx::Result<Vec<Suggestion>> {
    if occurrence_ids.is_empty() {
        return Ok(Vec::new());
    }
    let allocations: Vec<RecurringAllocation> = sqlx::query_as(
        "SELECT a.* FROM recurring_allocations a \
         JOIN recurring_occurrences o ON o.id = a.recurring_occurrence_id \
         JOIN recurring_transactions rt ON rt.id = o.recurring_transaction_id \
         WHERE o.family_id = $1 AND a.state = 'suggested' AND o.id = ANY($2) \
           AND rt.bill_type <> 'income' \
         ORDER BY a.match_confidence DESC NULLS LAST, a.created_at ASC",
    )
    .bind(family_id)
    .bind(occurrence_ids)
    .fetch_all(db)
    .await?;

    let entry_ids: Vec<Uuid> = allocations.iter().filter_map(|a| a.entry_id).collect();
    let entries: HashMap<Uuid, (String, Decimal)> =
        sqlx::query_as::<_, (Uuid, Option<String>, Decimal)>(
            "SELECT id, name, amount FROM entries WHERE id = ANY($1)",
        )
        .bind(&entry_ids)
        .fetch_all(db)
        .await?
        .into_iter()
        .map(|(id, name, amount)| (id, (name.unwrap_or_default(), amount)))
        .collect();

    Ok(allocations
        .into_iter()
        .map(|allocation| {
            let entry = allocation.entry_id.and_then(|id| entries.get(&id));
            Suggestion {
                entry_name: entry
                    .map(|(name, _)| name.clone())
                    .filter(|name| !name.is_empty()),
                entry_amount: entry.map(|(_, amount)| amount.abs()),
                allocation,
            }
        })
        .collect())
}
/// Sure's `detected_awaiting_review`: how many detected bills nobody has worked with yet. Zero as
/// soon as the user has declared a bill, dismissed a suggestion or recorded a payment by hand.
pub async fn detected_awaiting_review(db: &Db, family_id: Uuid) -> sqlx::Result<i64> {
    let touched: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM recurring_transactions WHERE family_id = $1 AND manual = true) \
             OR EXISTS (SELECT 1 FROM recurring_transactions WHERE family_id = $1 AND status = 'ended') \
             OR EXISTS (SELECT 1 FROM recurring_allocations a \
                        JOIN recurring_occurrences o ON o.id = a.recurring_occurrence_id \
                        WHERE o.family_id = $1 AND a.source <> $2)",
    )
    .bind(family_id)
    .bind(AllocationSource::AutoMatched.as_str())
    .fetch_one(db)
    .await?;
    if touched {
        return Ok(0);
    }
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT COUNT(*) FROM recurring_transactions rt \
         WHERE rt.family_id = $1 AND rt.manual = false AND rt.status = 'active' \
           AND rt.id IN ({PAYABLE_SERIES_SQL})"
    )))
    .bind(family_id)
    .fetch_one(db)
    .await
}

/// Whether the family has any transaction (Sure's `entries.where(entryable_type: "Transaction")`).
pub async fn has_transaction_history(db: &Db, family_id: Uuid) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM entries e JOIN accounts a ON a.id = e.account_id \
         WHERE a.family_id = $1 AND e.entryable_type = 'Transaction')",
    )
    .bind(family_id)
    .fetch_one(db)
    .await
}

/// `accessible_suggested_series.order(next_expected_date: :asc)`: the detected bills still waiting for
/// a confirm or dismiss, soonest first. Income is reviewed in Settings, so it stays out.
pub async fn suggested_series(
    db: &Db,
    family_id: Uuid,
    locale: &str,
) -> sqlx::Result<Vec<SeriesView>> {
    let mut views: Vec<SeriesView> = series_views(db, family_id, locale)
        .await?
        .into_iter()
        .filter(|view| {
            view.row.status == RecurringStatus::Suggested && view.row.bill_type != BillType::Income
        })
        .collect();
    views.sort_by_key(|view| view.row.next_expected_date);
    Ok(views)
}

/// `Date#year` helper for the rail and the headings.
pub fn same_year(date: NaiveDate, today: NaiveDate) -> bool {
    date.year() == today.year()
}

/// Whether an occurrence's series is one of the payable ones, the overview's own scope.
pub fn is_listed(row: &Row) -> bool {
    matches!(
        row.series.status,
        kernel::models::RecurringStatus::Active | kernel::models::RecurringStatus::Inactive
    )
}
