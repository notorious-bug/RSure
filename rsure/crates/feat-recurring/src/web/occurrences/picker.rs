//! The payment candidates of the occurrence drawer: Sure's `RecurringOccurrencesController`
//! `ranked_candidates`, `reference_candidates`, `candidate_entries` and their shared
//! `candidate_scope`. The ranked list is scored by the matcher, so the picker and the pipeline agree
//! on what a match is; the fallback list is ordered by how close the amount is.

use chrono::NaiveDate;
use kernel::db::Db;
use kernel::models::{Entry, RecurringOccurrence, RecurringTransaction};
use rust_decimal::Decimal;
use sqlx::{FromRow, Postgres, QueryBuilder};
use uuid::Uuid;

use crate::engine::matcher::{self, Explanation, Matcher};
use crate::engine::occurrence_generator::Clock;
use crate::engine::series;

/// `RANKED_SCAN_LIMIT`: how many entries the ranked pass scans (and scores in Rust) per source.
pub const RANKED_SCAN_LIMIT: i64 = 200;
/// `RANKED_SHOWN`: rows of the ranked list.
pub const RANKED_SHOWN: usize = 6;
/// `FALLBACK_SHOWN`: rows of the fallback list.
pub const FALLBACK_SHOWN: usize = 15;

/// The scan limit of the drawer's candidate queries. Production uses [`RANKED_SCAN_LIMIT`]; a test
/// router can install a smaller one as a request extension.
#[derive(Debug, Clone, Copy)]
pub struct ScanLimit(pub i64);

/// `TRANSFER_KINDS`, as the kind column stores them.
const TRANSFER_KINDS: [&str; 4] = [
    "funds_movement",
    "cc_payment",
    "loan_payment",
    "investment_contribution",
];

/// A transaction offered as a payment: the entry and the name of its account.
#[derive(Debug, Clone, FromRow)]
pub struct Candidate {
    #[sqlx(flatten)]
    pub entry: Entry,
    pub account_name: Option<String>,
}

/// The inputs every candidate query of one drawer shares.
pub struct Bill<'a> {
    pub family_id: Uuid,
    pub occurrence: &'a RecurringOccurrence,
    pub series: &'a RecurringTransaction,
    /// `remaining_amount`, used as the amount to aim the fallback list at.
    pub remaining: Decimal,
    /// `resolved_expected_amount`, the amount when nothing is left to pay.
    pub resolved: Decimal,
}

/// `candidate_window`: 40 days either side of the due date, clipped at today.
fn window(occurrence: &RecurringOccurrence, today: NaiveDate) -> (NaiveDate, NaiveDate) {
    let due = occurrence.due_on;
    let end = (due + chrono::Duration::days(40)).min(today);
    (due - chrono::Duration::days(40), end)
}

/// `candidate_scope`: the hard filters both lists share. Right account (or the family's accounts for
/// an accountless bill), sign, currency, a real transaction not already allocated to this
/// occurrence, and never a transfer kind unless the bill is a transfer.
fn push_candidate_scope(query: &mut QueryBuilder<Postgres>, bill: &Bill<'_>) {
    query.push(
        " FROM entries e \
             JOIN transactions t ON t.id = e.entryable_id \
             JOIN accounts a ON a.id = e.account_id \
             WHERE e.entryable_type = 'Transaction' ",
    );
    match bill.series.account_id {
        Some(account_id) => {
            query.push("AND e.account_id = ").push_bind(account_id);
        }
        None => {
            query.push("AND a.family_id = ").push_bind(bill.family_id);
        }
    }
    let negative = bill.series.amount.is_sign_negative();
    query
        .push(" AND e.currency = ")
        .push_bind(bill.occurrence.currency.clone())
        .push(if negative {
            " AND e.amount < 0 "
        } else {
            " AND e.amount > 0 "
        })
        .push(
            " AND e.id NOT IN (SELECT ra.entry_id FROM recurring_allocations ra \
               WHERE ra.recurring_occurrence_id = ",
        )
        .push_bind(bill.occurrence.id)
        .push(" AND ra.entry_id IS NOT NULL) ");
    if !series::is_transfer(bill.series) {
        query
            .push(" AND t.kind::text <> ALL(")
            .push_bind(TRANSFER_KINDS.map(str::to_string).to_vec())
            .push(") ");
    }
}

/// `not_excluded_or_split_parent` plus the rejections of this series.
fn push_eligible(query: &mut QueryBuilder<Postgres>, bill: &Bill<'_>) {
    query
        .push(" AND (e.excluded = FALSE OR EXISTS (SELECT 1 FROM entries ce WHERE ce.parent_entry_id = e.id)) ")
        .push(" AND e.id NOT IN (SELECT rr.entry_id FROM recurring_match_rejections rr WHERE rr.recurring_transaction_id = ")
        .push_bind(bill.series.id)
        .push(") ");
}

fn select_candidates(query: &mut QueryBuilder<Postgres>) {
    query.push("SELECT e.*, a.name AS account_name");
}

/// `escape_like` as Rails' `sanitize_sql_like`, wrapped for a substring match.
fn contains_pattern(name: &str) -> String {
    let escaped = name
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_");
    format!("%{escaped}%")
}

/// `matcher_name_patterns`: the series' name, its matcher name and the aliases a manual attach has
/// taught the matcher.
fn name_patterns(series: &RecurringTransaction) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    names.extend(
        series
            .name
            .as_deref()
            .filter(|name| !name.trim().is_empty())
            .map(str::to_string),
    );
    if let Some(name) = series::matcher_name(series) {
        names.push(name.to_string());
    }
    if let Some(aliases) = series
        .matcher_hints
        .get("name_aliases")
        .and_then(|v| v.as_array())
    {
        names.extend(
            aliases
                .iter()
                .filter_map(|alias| alias.as_str())
                .filter(|alias| !alias.trim().is_empty())
                .map(str::to_string),
        );
    }
    names.iter().map(|name| contains_pattern(name)).collect()
}

/// `reference_candidates`: payments whose note carries the bill's reference, whatever their name or
/// date, nearest to the occurrence first.
async fn reference_candidates(
    db: &Db,
    bill: &Bill<'_>,
    today: NaiveDate,
    scan_limit: i64,
) -> sqlx::Result<Vec<Candidate>> {
    let Some(reference) = series::bank_reference(bill.series) else {
        return Ok(Vec::new());
    };
    let needle = matcher::normalize_name(reference);
    if needle.chars().count() < matcher::MIN_REFERENCE_LENGTH {
        return Ok(Vec::new());
    }
    let pattern = matcher::like_pattern(&needle);

    let mut query = QueryBuilder::<Postgres>::new("");
    select_candidates(&mut query);
    push_candidate_scope(&mut query, bill);
    push_eligible(&mut query, bill);
    matcher::with_note_patterns(&mut query, &[pattern]);
    query
        .push(" AND e.date <= ")
        .push_bind(today)
        .push(" ORDER BY ABS(e.date - ")
        .push_bind(bill.occurrence.due_on)
        .push(") ASC, e.id LIMIT ")
        .push_bind(scan_limit);
    query.build_query_as::<Candidate>().fetch_all(db).await
}

/// `ranked_candidates`: the payments the matcher would consider for this occurrence, strongest first,
/// with its explanation. A reference match leads, then confidence.
pub async fn ranked(
    db: &Db,
    bill: &Bill<'_>,
    clock: Clock,
    scan_limit: i64,
) -> anyhow::Result<Vec<(Candidate, Explanation)>> {
    let patterns = name_patterns(bill.series);
    let identity: Vec<Candidate> = {
        let mut query = QueryBuilder::<Postgres>::new("");
        select_candidates(&mut query);
        push_candidate_scope(&mut query, bill);
        push_eligible(&mut query, bill);
        let (from, to) = window(bill.occurrence, clock.today);
        query
            .push(" AND e.date BETWEEN ")
            .push_bind(from)
            .push(" AND ")
            .push_bind(to)
            .push(" AND (");
        match bill.series.merchant_id {
            Some(merchant_id) => {
                query.push("t.merchant_id = ").push_bind(merchant_id);
            }
            None if patterns.is_empty() => {
                query.push("FALSE");
            }
            None => {
                // `named_on?` for a merchant, with `normalize_name` written in SQL so the stored
                // name is normalised too.
                query
                    .push("e.name ILIKE ANY(")
                    .push_bind(patterns.clone())
                    .push(
                        ") OR (SELECT LOWER(TRIM(REGEXP_REPLACE(m.name, '\\s+', ' ', 'g'))) \
                         FROM merchants m WHERE m.id = t.merchant_id) = ANY(",
                    )
                    .push_bind(
                        series::own_names(bill.series)
                            .into_iter()
                            .collect::<Vec<_>>(),
                    )
                    .push(")");
            }
        }
        query.push(") ORDER BY e.id LIMIT ").push_bind(scan_limit);
        query.build_query_as::<Candidate>().fetch_all(db).await?
    };

    let mut entries = identity;
    for candidate in reference_candidates(db, bill, clock.today, scan_limit).await? {
        if !entries
            .iter()
            .any(|known| known.entry.id == candidate.entry.id)
        {
            entries.push(candidate);
        }
    }

    let mut matcher = Matcher::new(db, bill.family_id, clock);
    let mut scored = Vec::new();
    for candidate in entries {
        if let Some(explanation) = matcher
            .explain(bill.occurrence.id, candidate.entry.id)
            .await?
        {
            scored.push((candidate, explanation));
        }
    }
    scored.sort_by(|(_, left), (_, right)| {
        let rank = |explanation: &Explanation| {
            if explanation.signals.reference().is_some() {
                0
            } else {
                1
            }
        };
        rank(left)
            .cmp(&rank(right))
            .then_with(|| right.confidence.cmp(&left.confidence))
    });
    scored.truncate(RANKED_SHOWN);
    Ok(scored)
}

/// `candidate_entries`: the fallback list, ordered by how close the amount is to what the bill still
/// needs. A search (`q`) looks past the date window.
pub async fn fallback(
    db: &Db,
    bill: &Bill<'_>,
    clock: Clock,
    query_text: &str,
) -> sqlx::Result<Vec<Candidate>> {
    let target = if bill.remaining > Decimal::ZERO {
        bill.remaining
    } else {
        bill.resolved
    };
    let mut query = QueryBuilder::<Postgres>::new("");
    select_candidates(&mut query);
    push_candidate_scope(&mut query, bill);
    if query_text.is_empty() {
        let (from, to) = window(bill.occurrence, clock.today);
        query
            .push(" AND e.date BETWEEN ")
            .push_bind(from)
            .push(" AND ")
            .push_bind(to);
    } else {
        let pattern = contains_pattern(query_text);
        query
            .push(" AND (e.name ILIKE ")
            .push_bind(pattern.clone())
            .push(" OR e.notes ILIKE ")
            .push_bind(pattern)
            .push(")");
    }
    query
        .push(" ORDER BY ABS(ABS(e.amount) - ")
        .push_bind(target)
        .push(") ASC, ABS(e.date - ")
        .push_bind(bill.occurrence.due_on)
        .push(") ASC, e.date DESC LIMIT ")
        .push_bind((FALLBACK_SHOWN + RANKED_SHOWN) as i64);
    query.build_query_as::<Candidate>().fetch_all(db).await
}
