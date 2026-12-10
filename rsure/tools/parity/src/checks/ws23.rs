//! WS-23: recurring bills and transactions, checked against Sure's rows on a copy of Sure's data.
//!
//! Three read-only checks run on the same database, each taking `today` as an argument:
//!
//! 1. Occurrences. For every Active series (the only status Sure's `OccurrenceGenerator` writes
//!    for), the schedule's pairs for `today..=today + HORIZON_DAYS` are compared with the
//!    `recurring_occurrences` rows stored for that window. Rows are matched on `original_due_on`,
//!    the key the generator upserts on. Reported per series: missing, extra and date-shifted.
//!    Stand-in rows Sure keeps after a schedule edit are not produced by the current schedule, so
//!    they show up as extra; the report cannot tell them apart from stale rows.
//! 2. Allocations. Every stored allocation with an entry is scored again with `Matcher::explain`.
//!    A pair the matcher no longer explains is reported. An auto-matched allocation whose stored
//!    `match_confidence` differs from the derived confidence by more than `CONFIDENCE_TOLERANCE`
//!    is reported with both values.
//!    Limitation: `Matcher` has no public read-only enumeration of the entries it would link, so
//!    an entry that should be linked but has no allocation is not reported.
//! 3. Detection. `Identifier::candidate_patterns` for both signs, at Sure's three-occurrence
//!    threshold, is compared with the stored `suggested` series by identity (merchant or name,
//!    currency, account). Candidates without a suggestion are reported.
//!    Limitation: `candidate_patterns` returns only unclaimed patterns, so a suggestion that
//!    Sure's `identify` would no longer produce, but that still claims its pattern, is not
//!    reported. `income_source_candidates` is not compared: Sure only uses it for the add dialog.

#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet};

use chrono::{Duration, NaiveDate, NaiveTime};
use feat_recurring::engine::identifier::{Identifier, Sign};
use feat_recurring::engine::matcher::Matcher;
use feat_recurring::engine::occurrence_generator::{Clock, HORIZON_DAYS};
use feat_recurring::engine::schedule::{Pair, Schedule};
use feat_recurring::engine::series::{normalize_name, scopes};
use kernel::db::Db;
use kernel::models::{AllocationSource, RecurrenceRule, RecurringAllocation, RecurringStatus};
use rust_decimal::Decimal;
use uuid::Uuid;

/// Stored and derived confidences are compared within this much.
pub const CONFIDENCE_TOLERANCE: Decimal = Decimal::from_parts(1, 0, 0, false, 2);

/// Sure's `identify_recurring_patterns` creates a suggestion from three occurrences.
pub const MIN_SUGGESTION_OCCURRENCES: usize = 3;

/// How far beyond the window the schedule is read, so a cycle straddling an edge is complete.
const REACH_DAYS: i64 = 400;

/// One difference between the occurrences the schedule expects and the rows stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OccurrenceDifference {
    /// The schedule expects this occurrence and no row is stored for its original date.
    Missing {
        series_id: Uuid,
        original_due_on: NaiveDate,
        due_on: NaiveDate,
    },
    /// A row is stored for an original date the schedule does not produce.
    Extra {
        series_id: Uuid,
        original_due_on: NaiveDate,
        stored_due_on: NaiveDate,
    },
    /// A row is stored for the expected occurrence, but on a different due date.
    DateShifted {
        series_id: Uuid,
        original_due_on: NaiveDate,
        expected_due_on: NaiveDate,
        stored_due_on: NaiveDate,
    },
}

/// One stored allocation the matcher no longer agrees with.
#[derive(Debug, Clone, PartialEq)]
pub enum AllocationDifference {
    /// `Matcher::explain` returns `None`: the entry could never belong to this occurrence now.
    NoLongerExplains {
        allocation_id: Uuid,
        occurrence_id: Uuid,
        entry_id: Uuid,
        source: AllocationSource,
    },
    /// An auto-matched allocation scores differently from its stored confidence.
    ConfidenceChanged {
        allocation_id: Uuid,
        occurrence_id: Uuid,
        entry_id: Uuid,
        stored: Option<Decimal>,
        derived: Decimal,
    },
}

/// A candidate the identifier would offer as a series that has no stored suggestion.
#[derive(Debug, Clone, PartialEq)]
pub struct DetectionDifference {
    pub sign: Sign,
    pub key: String,
    pub name: Option<String>,
    pub currency: String,
    pub account_id: Uuid,
    pub expected_amount_avg: Decimal,
    pub occurrence_count: i32,
}

/// Everything the check found for one family.
#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    pub family_id: Uuid,
    pub today: NaiveDate,
    pub occurrences: Vec<OccurrenceDifference>,
    pub allocations: Vec<AllocationDifference>,
    pub detection: Vec<DetectionDifference>,
}

impl Report {
    pub fn is_clean(&self) -> bool {
        self.occurrences.is_empty() && self.allocations.is_empty() && self.detection.is_empty()
    }
}

/// Compares the family's occurrences, allocations and detection with the stored rows, as of `today`.
pub async fn run(db: &Db, family_id: Uuid, today: NaiveDate) -> anyhow::Result<Report> {
    let window = Window::horizon(today);
    Ok(Report {
        family_id,
        today,
        occurrences: occurrence_differences(db, family_id, window).await?,
        allocations: allocation_differences(db, family_id, today).await?,
        detection: detection_differences(db, family_id, today).await?,
    })
}

/// The inclusive window the occurrence check covers: today through the generator's horizon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Window {
    start: NaiveDate,
    end: NaiveDate,
}

impl Window {
    fn horizon(today: NaiveDate) -> Self {
        Self {
            start: today,
            end: today + Duration::days(HORIZON_DAYS),
        }
    }

    fn contains(self, date: NaiveDate) -> bool {
        date >= self.start && date <= self.end
    }

    /// An occurrence belongs to the window when either of its dates falls inside it.
    fn includes(self, original_due_on: NaiveDate, due_on: NaiveDate) -> bool {
        self.contains(original_due_on) || self.contains(due_on)
    }
}

fn clock_for(today: NaiveDate) -> Clock {
    Clock {
        today,
        now: today.and_time(NaiveTime::MIN),
    }
}

async fn occurrence_differences(
    db: &Db,
    family_id: Uuid,
    window: Window,
) -> anyhow::Result<Vec<OccurrenceDifference>> {
    let mut out = Vec::new();
    for series in scopes::for_family(db, family_id).await? {
        if series.status != RecurringStatus::Active {
            continue;
        }
        let rules: Vec<RecurrenceRule> = sqlx::query_as(
            "SELECT * FROM recurrence_rules WHERE recurring_transaction_id = $1 ORDER BY position",
        )
        .bind(series.id)
        .fetch_all(db)
        .await?;
        let schedule = Schedule::from_row(&series, &rules)?;

        let wide_start = window.start - Duration::days(REACH_DAYS);
        let wide_end = window.end + Duration::days(REACH_DAYS);
        let expected: Vec<Pair> = schedule
            .occurrence_pairs_between(wide_start, wide_end)?
            .into_iter()
            .filter(|pair| window.includes(pair.original_due_on, pair.due_on))
            .collect();

        let stored: Vec<(NaiveDate, NaiveDate)> = sqlx::query_as(
            "SELECT original_due_on, due_on FROM recurring_occurrences \
             WHERE family_id = $1 AND recurring_transaction_id = $2 \
               AND (original_due_on BETWEEN $3 AND $4 OR due_on BETWEEN $3 AND $4)",
        )
        .bind(family_id)
        .bind(series.id)
        .bind(wide_start)
        .bind(wide_end)
        .fetch_all(db)
        .await?;
        let stored: Vec<(NaiveDate, NaiveDate)> = stored
            .into_iter()
            .filter(|(original, due)| window.includes(*original, *due))
            .collect();

        out.extend(compare_occurrences(series.id, &expected, &stored));
    }
    Ok(out)
}

/// Pure comparison of one series' expected pairs with its stored `(original_due_on, due_on)` rows,
/// both already limited to the window. Rows are matched on the original date.
pub fn compare_occurrences(
    series_id: Uuid,
    expected: &[Pair],
    stored: &[(NaiveDate, NaiveDate)],
) -> Vec<OccurrenceDifference> {
    let mut stored_by_original: BTreeMap<NaiveDate, NaiveDate> = stored.iter().copied().collect();
    let mut out = Vec::new();
    for pair in expected {
        match stored_by_original.remove(&pair.original_due_on) {
            None => out.push(OccurrenceDifference::Missing {
                series_id,
                original_due_on: pair.original_due_on,
                due_on: pair.due_on,
            }),
            Some(stored_due_on) if stored_due_on != pair.due_on => {
                out.push(OccurrenceDifference::DateShifted {
                    series_id,
                    original_due_on: pair.original_due_on,
                    expected_due_on: pair.due_on,
                    stored_due_on,
                })
            }
            Some(_) => {}
        }
    }
    for (original_due_on, stored_due_on) in stored_by_original {
        out.push(OccurrenceDifference::Extra {
            series_id,
            original_due_on,
            stored_due_on,
        });
    }
    out
}

async fn allocation_differences(
    db: &Db,
    family_id: Uuid,
    today: NaiveDate,
) -> anyhow::Result<Vec<AllocationDifference>> {
    let allocations: Vec<RecurringAllocation> = sqlx::query_as(
        "SELECT a.* FROM recurring_allocations a \
         JOIN recurring_occurrences o ON o.id = a.recurring_occurrence_id \
         WHERE o.family_id = $1 AND a.entry_id IS NOT NULL \
         ORDER BY a.created_at, a.id",
    )
    .bind(family_id)
    .fetch_all(db)
    .await?;

    let mut matcher = Matcher::new(db, family_id, clock_for(today));
    let mut out = Vec::new();
    for allocation in allocations {
        let Some(entry_id) = allocation.entry_id else {
            continue;
        };
        let occurrence_id = allocation.recurring_occurrence_id;
        match matcher.explain(occurrence_id, entry_id).await? {
            None => out.push(AllocationDifference::NoLongerExplains {
                allocation_id: allocation.id,
                occurrence_id,
                entry_id,
                source: allocation.source,
            }),
            Some(explanation) => {
                let auto = matches!(allocation.source, AllocationSource::AutoMatched);
                if auto && confidence_differs(allocation.match_confidence, explanation.confidence) {
                    out.push(AllocationDifference::ConfidenceChanged {
                        allocation_id: allocation.id,
                        occurrence_id,
                        entry_id,
                        stored: allocation.match_confidence,
                        derived: explanation.confidence,
                    });
                }
            }
        }
    }
    Ok(out)
}

/// Whether a stored confidence disagrees with the derived one. A missing stored value differs.
pub fn confidence_differs(stored: Option<Decimal>, derived: Decimal) -> bool {
    match stored {
        None => true,
        Some(stored) => (stored - derived).abs() > CONFIDENCE_TOLERANCE,
    }
}

async fn detection_differences(
    db: &Db,
    family_id: Uuid,
    today: NaiveDate,
) -> anyhow::Result<Vec<DetectionDifference>> {
    let identifier = Identifier::new(db, family_id, clock_for(today));
    let suggested: BTreeSet<String> = scopes::for_family(db, family_id)
        .await?
        .iter()
        .filter(|row| row.status == RecurringStatus::Suggested)
        .map(|row| {
            identity_key(
                row.merchant_id,
                row.name.as_deref(),
                &row.currency,
                row.account_id,
            )
        })
        .collect();

    let mut out = Vec::new();
    for sign in [Sign::Outflow, Sign::Inflow] {
        for pattern in identifier
            .candidate_patterns(sign, MIN_SUGGESTION_OCCURRENCES)
            .await?
        {
            let key = identity_key(
                pattern.merchant_id,
                pattern.name.as_deref(),
                &pattern.currency,
                Some(pattern.account_id),
            );
            if !suggested.contains(&key) {
                out.push(DetectionDifference {
                    sign,
                    key,
                    name: pattern.name,
                    currency: pattern.currency,
                    account_id: pattern.account_id,
                    expected_amount_avg: pattern.expected_amount_avg,
                    occurrence_count: pattern.occurrence_count,
                });
            }
        }
    }
    Ok(out)
}

/// The identity Sure's identifier and unique indexes use: the merchant when there is one, else the
/// normalized name, then currency and account.
fn identity_key(
    merchant_id: Option<Uuid>,
    name: Option<&str>,
    currency: &str,
    account_id: Option<Uuid>,
) -> String {
    let subject = match merchant_id {
        Some(merchant) => format!("merchant:{merchant}"),
        None => format!("name:{}", normalize_name(name.unwrap_or_default())),
    };
    let account = account_id.map(|id| id.to_string()).unwrap_or_default();
    format!("{subject}|{currency}|{account}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use feat_recurring::engine::identifier::Identifier;
    use feat_recurring::engine::occurrence_generator::after_create;
    use kernel::test_support::{self, TestDb, identify};

    fn date(offset: i64) -> NaiveDate {
        Utc::now().date_naive() + Duration::days(offset)
    }

    fn pair(original: NaiveDate, due: NaiveDate) -> Pair {
        Pair {
            original_due_on: original,
            due_on: due,
        }
    }

    #[test]
    fn matching_pairs_have_no_differences() {
        let series = Uuid::nil();
        let expected = [pair(date(1), date(1)), pair(date(31), date(31))];
        let stored = [(date(1), date(1)), (date(31), date(31))];
        assert!(compare_occurrences(series, &expected, &stored).is_empty());
    }

    #[test]
    fn an_expected_occurrence_without_a_row_is_missing() {
        let series = Uuid::nil();
        let expected = [pair(date(1), date(1)), pair(date(31), date(31))];
        let stored = [(date(1), date(1))];
        assert_eq!(
            compare_occurrences(series, &expected, &stored),
            vec![OccurrenceDifference::Missing {
                series_id: series,
                original_due_on: date(31),
                due_on: date(31),
            }]
        );
    }

    #[test]
    fn a_row_for_an_unexpected_date_is_extra() {
        let series = Uuid::nil();
        let stored = [(date(7), date(7))];
        assert_eq!(
            compare_occurrences(series, &[], &stored),
            vec![OccurrenceDifference::Extra {
                series_id: series,
                original_due_on: date(7),
                stored_due_on: date(7),
            }]
        );
    }

    #[test]
    fn a_row_on_another_due_date_is_date_shifted() {
        let series = Uuid::nil();
        let expected = [pair(date(6), date(8))];
        let stored = [(date(6), date(6))];
        assert_eq!(
            compare_occurrences(series, &expected, &stored),
            vec![OccurrenceDifference::DateShifted {
                series_id: series,
                original_due_on: date(6),
                expected_due_on: date(8),
                stored_due_on: date(6),
            }]
        );
    }

    #[test]
    fn confidence_within_a_cent_matches_and_beyond_differs() {
        let derived = Decimal::new(8512, 4);
        assert!(!confidence_differs(Some(Decimal::new(85, 2)), derived));
        assert!(confidence_differs(Some(Decimal::new(70, 2)), derived));
        assert!(confidence_differs(None, derived));
    }

    #[test]
    fn identity_uses_the_merchant_then_the_normalized_name() {
        let merchant = Uuid::from_u128(7);
        let account = Uuid::from_u128(9);
        assert_eq!(
            identity_key(Some(merchant), Some("Netflix"), "USD", Some(account)),
            identity_key(Some(merchant), None, "USD", Some(account)),
        );
        assert_eq!(
            identity_key(None, Some("  Gym   Club "), "USD", None),
            identity_key(None, Some("gym club"), "USD", None),
        );
        assert_ne!(
            identity_key(None, Some("gym"), "USD", None),
            identity_key(None, Some("gym"), "EUR", None),
        );
    }

    /// Sure's fixtures, with a database the test owns.
    async fn fixture_db() -> TestDb {
        kernel::i18n::ensure_loaded();
        let db = test_support::test_db().await;
        test_support::fixtures(&db).await.expect("fixtures load");
        db
    }

    /// Writes the rows Sure's `after_create` writes for every series, since fixtures bypass
    /// callbacks. This makes the copy look like a database Sure has already run on.
    async fn materialize(db: &Db, family_id: Uuid, today: NaiveDate) -> anyhow::Result<()> {
        for series in scopes::for_family(db, family_id).await? {
            let rules: Vec<RecurrenceRule> = sqlx::query_as(
                "SELECT * FROM recurrence_rules WHERE recurring_transaction_id = $1 ORDER BY position",
            )
            .bind(series.id)
            .fetch_all(db)
            .await?;
            let mut conn = db.acquire().await?;
            after_create(&mut conn, &series, &rules, clock_for(today)).await?;
        }
        Ok(())
    }

    #[tokio::test]
    async fn clean_fixture_family_matches_its_stored_rows() {
        let test_db = fixture_db().await;
        let db: &Db = &test_db;
        let family = identify("dylan_family");
        let today = Utc::now().date_naive();

        let mut identifier = Identifier::new(db, family, clock_for(today));
        identifier
            .identify_recurring_patterns()
            .await
            .expect("identify");
        materialize(db, family, today).await.expect("materialize");

        let report = run(db, family, today).await.expect("parity run");
        assert!(report.is_clean(), "unexpected differences: {report:?}");
    }

    #[tokio::test]
    async fn a_deleted_stored_occurrence_is_reported_as_missing() {
        let test_db = fixture_db().await;
        let db: &Db = &test_db;
        let family = identify("dylan_family");
        let today = Utc::now().date_naive();
        materialize(db, family, today).await.expect("materialize");

        let (series_id, original, due): (Uuid, NaiveDate, NaiveDate) = sqlx::query_as(
            "DELETE FROM recurring_occurrences \
             WHERE id = (SELECT id FROM recurring_occurrences \
                         WHERE family_id = $1 AND due_on >= $2 ORDER BY due_on LIMIT 1) \
             RETURNING recurring_transaction_id, original_due_on, due_on",
        )
        .bind(family)
        .bind(today)
        .fetch_one(db)
        .await
        .expect("delete one stored occurrence");

        let report = run(db, family, today).await.expect("parity run");
        assert_eq!(
            report.occurrences,
            vec![OccurrenceDifference::Missing {
                series_id,
                original_due_on: original,
                due_on: due,
            }]
        );
        assert!(report.allocations.is_empty());
    }

    #[tokio::test]
    async fn a_moved_stored_occurrence_is_reported_as_date_shifted() {
        let test_db = fixture_db().await;
        let db: &Db = &test_db;
        let family = identify("dylan_family");
        let today = Utc::now().date_naive();
        materialize(db, family, today).await.expect("materialize");

        let (series_id, original, expected, stored): (Uuid, NaiveDate, NaiveDate, NaiveDate) =
            sqlx::query_as(
                "WITH moved AS (\
                   UPDATE recurring_occurrences SET due_on = due_on + 1 \
                   WHERE id = (SELECT id FROM recurring_occurrences \
                               WHERE family_id = $1 AND due_on >= $2 ORDER BY due_on LIMIT 1) \
                   RETURNING recurring_transaction_id, original_due_on, due_on - 1 AS expected, due_on AS stored) \
                 SELECT * FROM moved",
            )
            .bind(family)
            .bind(today)
            .fetch_one(db)
            .await
            .expect("move one stored occurrence");

        let report = run(db, family, today).await.expect("parity run");
        assert_eq!(
            report.occurrences,
            vec![OccurrenceDifference::DateShifted {
                series_id,
                original_due_on: original,
                expected_due_on: expected,
                stored_due_on: stored,
            }]
        );
    }
}
