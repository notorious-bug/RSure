//! Port of Sure's `test/models/recurring_transaction/frequency_preset_test.rb`, same expectations.
//!
//! The series is `netflix_subscription` from Sure's fixtures, held in memory. `save!` becomes
//! [`Row::save`], which makes the live cadence the saved one, and `reload` reads the saved one back.
#![allow(clippy::expect_used)]

mod common;

use std::collections::BTreeSet;

use chrono::{Datelike, NaiveDate, Weekday};
use feat_recurring::engine::frequency_preset::{
    self as preset, ApplyEnv, ApplyError, Cadence, PresetInput, PresetKey,
};
use feat_recurring::engine::recurrence_rule::{LAST, RecurrenceRule};
use kernel::models::{BillType, EndMode, Frequency, WeekendAdjust};

fn d(year: i32, month: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(year, month, day).expect("valid calendar date")
}

/// `recurring_transactions(:netflix_subscription)`: monthly on the 5th, no rules, saved.
fn netflix() -> Cadence {
    Cadence {
        anchor_date: None,
        last_occurrence_date: common::days_ago(31),
        next_expected_date: common::days_from_now(5),
        expected_day_of_month: 5,
        bill_type: BillType::Bill,
        weekend_adjust: WeekendAdjust::None,
        end_mode: EndMode::Never,
        end_on: None,
        end_after_count: None,
        rules: Vec::new(),
    }
}

/// A series as the database holds it (`saved`) and as the caller has changed it in memory (`live`).
struct Row {
    saved: Option<Cadence>,
    live: Cadence,
    next_due: NaiveDate,
}

impl Row {
    fn new(cadence: Cadence) -> Self {
        kernel::i18n::ensure_loaded();
        Self {
            saved: Some(cadence.clone()),
            next_due: cadence.next_expected_date,
            live: cadence,
        }
    }

    /// `Preset.apply(...)` with nothing settled.
    fn apply(&mut self, input: PresetInput<'_>) -> Result<bool, ApplyError> {
        self.apply_settled(input, &|_| false)
    }

    fn apply_settled(
        &mut self,
        input: PresetInput<'_>,
        is_settled: &dyn Fn(NaiveDate) -> bool,
    ) -> Result<bool, ApplyError> {
        let env = ApplyEnv {
            next_due_date: self.next_due,
            is_settled,
        };
        preset::apply(&mut self.live, self.saved.as_ref(), &input, &env)
    }

    /// `save!`
    fn save(&mut self) {
        self.saved = Some(self.live.clone());
    }

    /// `update!` / `update_columns`: change the saved row directly.
    fn update(&mut self, change: impl Fn(&mut Cadence)) {
        change(&mut self.live);
        self.save();
    }

    fn rules(&self) -> Vec<RecurrenceRule> {
        self.saved
            .as_ref()
            .map(|saved| saved.rules.clone())
            .unwrap_or_default()
    }

    fn saved(&self) -> &Cadence {
        self.saved.as_ref().expect("the series was saved")
    }
}

fn input(preset: &str) -> PresetInput<'_> {
    PresetInput {
        preset,
        ..Default::default()
    }
}

fn detect_key(cadence: &Cadence) -> PresetKey {
    preset::detect(cadence).key
}

#[test]
fn detect_reads_zero_rules_as_legacy_monthly_on_the_expected_day() {
    let found = preset::detect(&netflix());
    assert_eq!(found.key, PresetKey::Monthly);
    assert_eq!(found.day_of_month, Some(netflix().expected_day_of_month));
}

#[test]
fn apply_weekly_replaces_the_rules_and_syncs_the_non_authoritative_day() {
    let mut row = Row::new(netflix());
    row.update(|c| c.anchor_date = Some(d(2026, 8, 7)));
    row.apply(PresetInput {
        weekday: Some(5),
        ..input("weekly")
    })
    .expect("applies");
    row.save();

    let rules = row.rules();
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0].frequency, Frequency::Weekly);
    assert_eq!(rules[0].weekday, Some(5));
    // Weekly bills carry the anchor's day, not the old monthly day.
    assert_eq!(row.saved().expected_day_of_month, 7);

    assert_eq!(detect_key(row.saved()), PresetKey::Weekly);
}

#[test]
fn apply_biweekly_ensures_an_anchor_and_an_interval_of_2() {
    let mut row = Row::new(netflix());
    row.update(|c| c.anchor_date = None);
    row.apply(PresetInput {
        weekday: Some(5),
        ..input("biweekly")
    })
    .expect("applies");
    row.save();

    let rule = row.rules().into_iter().next().expect("one rule");
    assert_eq!(rule.interval, 2);
    assert_eq!(
        Some(row.saved().last_occurrence_date),
        row.saved().anchor_date
    );
    assert_eq!(detect_key(row.saved()), PresetKey::Biweekly);
}

#[test]
fn apply_semimonthly_builds_two_sorted_monthly_rules() {
    let mut row = Row::new(netflix());
    row.apply(PresetInput {
        day_of_month: Some(20),
        second_day_of_month: Some(5),
        ..input("semimonthly")
    })
    .expect("applies");
    row.save();

    let days: Vec<Option<i32>> = row.rules().iter().map(|rule| rule.day_of_month).collect();
    assert_eq!(days, vec![Some(5), Some(20)]);
    assert_eq!(row.saved().expected_day_of_month, 5);

    let found = preset::detect(row.saved());
    assert_eq!(found.key, PresetKey::Semimonthly);
    assert_eq!(found.day_of_month, Some(5));
    assert_eq!(found.second_day_of_month, Some(20));
}

#[test]
fn apply_annual_defaults_month_and_day_from_the_anchor() {
    let mut row = Row::new(netflix());
    row.update(|c| c.anchor_date = Some(d(2026, 3, 14)));
    row.apply(input("annual")).expect("applies");
    row.save();

    let rule = row.rules().into_iter().next().expect("one rule");
    assert_eq!(rule.frequency, Frequency::Yearly);
    assert_eq!(rule.month_of_year, Some(3));
    assert_eq!(rule.day_of_month, Some(14));
}

#[test]
fn apply_is_a_no_op_when_the_submitted_cadence_matches_the_current_one() {
    let mut row = Row::new(netflix());
    row.apply(PresetInput {
        day_of_month: Some(10),
        ..input("quarterly")
    })
    .expect("applies");
    row.save();
    let rules_before = row.rules();

    let changed = row
        .apply(PresetInput {
            day_of_month: Some(10),
            ..input("quarterly")
        })
        .expect("applies");
    row.save();

    assert!(!changed);
    assert_eq!(row.rules(), rules_before);
}

#[test]
fn apply_with_last_day_sets_expected_day_of_month_to_31() {
    let mut row = Row::new(netflix());
    row.apply(PresetInput {
        day_of_month: Some(LAST),
        ..input("monthly")
    })
    .expect("applies");
    row.save();

    assert_eq!(
        row.rules().first().and_then(|rule| rule.day_of_month),
        Some(LAST)
    );
    assert_eq!(row.saved().expected_day_of_month, 31);
}

#[test]
fn apply_ignores_unknown_presets_and_custom() {
    let mut row = Row::new(netflix());
    assert_eq!(row.apply(input("custom")), Ok(false));
    assert_eq!(row.apply(input("hourly")), Ok(false));
    assert!(row.live.rules.is_empty());
}

#[test]
fn shapes_the_picker_cannot_express_detect_as_custom() {
    let mut row = Row::new(netflix());
    row.update(|c| {
        c.rules.push(RecurrenceRule {
            frequency: Frequency::Monthly,
            interval: 1,
            day_of_month: None,
            weekday: Some(5),
            weekday_ordinal: Some(3),
            month_of_year: None,
            position: 0,
        })
    });
    assert_eq!(detect_key(row.saved()), PresetKey::Custom);
}

#[test]
fn labels_read_naturally() {
    let mut row = Row::new(netflix());
    assert_eq!(preset::label(&row.live, "en"), "Monthly on the 5th");

    row.apply(PresetInput {
        weekday: Some(5),
        ..input("biweekly")
    })
    .expect("applies");
    row.save();
    assert_eq!(preset::label(row.saved(), "en"), "Every 2 weeks on Friday");

    row.apply(PresetInput {
        day_of_month: Some(LAST),
        ..input("monthly")
    })
    .expect("applies");
    row.save();
    assert_eq!(preset::label(row.saved(), "en"), "Monthly on the last day");
}

#[test]
fn labels_in_spanish_write_the_day_as_a_plain_number() {
    let mut row = Row::new(netflix());
    assert_eq!(preset::label(&row.live, "es"), "Mensual, el día 5");

    row.apply(PresetInput {
        interval: Some("2"),
        interval_unit: Some("yearly"),
        day_of_month: Some(1),
        month_of_year: Some(9),
        ..input("interval")
    })
    .expect("applies");
    row.save();
    assert_eq!(
        preset::label(row.saved(), "es"),
        "Cada 2 años, el 1 de septiembre"
    );
}

#[test]
#[ignore = "monthly_equivalent_amount is a method of the series model, which is not part of this port (the cadence math it uses is Schedule::occurrences_per_year, tested in schedule_test)"]
fn monthly_equivalent_amount_normalizes_cadence() {}

// (15, LAST) and (LAST, 15) are one schedule. Without a canonical order each reapply rewrote the rules
// instead of no-opping, and two equal anchors made two identical monthly rules read back as semimonthly.
#[test]
fn semimonthly_with_a_last_day_anchor_round_trips_as_a_no_op() {
    let mut row = Row::new(netflix());
    row.apply(PresetInput {
        day_of_month: Some(15),
        second_day_of_month: Some(LAST),
        ..input("semimonthly")
    })
    .expect("applies");
    row.save();
    let first_shape = shape(&row.rules());

    let found = preset::detect(row.saved());
    assert_eq!(found.key, PresetKey::Semimonthly);

    let changed = row
        .apply(PresetInput {
            day_of_month: found.day_of_month,
            second_day_of_month: found.second_day_of_month,
            ..input("semimonthly")
        })
        .expect("applies");
    row.save();

    assert!(!changed);
    assert_eq!(
        shape(&row.rules()),
        first_shape,
        "reapplying what detect reported must change nothing"
    );
}

/// Sure's `[frequency, day_of_month]` pairs, sorted: the shape of a rule set.
fn shape(rules: &[RecurrenceRule]) -> BTreeSet<(String, Option<i32>)> {
    rules
        .iter()
        .map(|rule| (rule.frequency.as_str().to_string(), rule.day_of_month))
        .collect()
}

#[test]
fn two_equal_anchors_are_one_monthly_schedule() {
    let mut row = Row::new(netflix());
    row.apply(PresetInput {
        day_of_month: Some(5),
        second_day_of_month: Some(5),
        ..input("semimonthly")
    })
    .expect("applies");
    row.save();

    assert_eq!(detect_key(row.saved()), PresetKey::Monthly);
}

#[test]
fn apply_interval_writes_one_weekly_rule_every_n_weeks_and_reads_it_back() {
    let mut row = Row::new(netflix());
    row.update(|c| c.anchor_date = None);
    let changed = row
        .apply(PresetInput {
            interval: Some("3"),
            interval_unit: Some("weekly"),
            weekday: Some(5),
            ..input("interval")
        })
        .expect("applies");
    assert!(changed);
    row.save();

    let rules = row.rules();
    assert_eq!(rules.len(), 1);
    assert_eq!(
        (rules[0].frequency, rules[0].interval, rules[0].weekday),
        (Frequency::Weekly, 3, Some(5))
    );
    // An every-N cadence needs a phase.
    assert_eq!(
        row.saved().anchor_date,
        Some(row.saved().last_occurrence_date)
    );

    let found = preset::detect(row.saved());
    assert_eq!(
        (
            found.key,
            found.interval,
            found.interval_unit,
            found.weekday
        ),
        (
            PresetKey::Interval,
            Some(3),
            Some(Frequency::Weekly),
            Some(5)
        )
    );
    assert_eq!(preset::label(row.saved(), "en"), "Every 3 weeks on Friday");

    let anchor = row.saved().anchor_date.expect("anchor");
    let occurrences = row
        .saved()
        .schedule()
        .expect("schedule")
        .occurrences_between(anchor, anchor + chrono::Duration::days(70))
        .expect("occurrences");
    assert!(
        occurrences
            .iter()
            .all(|date| date.weekday() == Weekday::Fri)
    );
    let gaps: BTreeSet<i64> = occurrences
        .windows(2)
        .map(|pair| (pair[1] - pair[0]).num_days())
        .collect();
    assert_eq!(gaps, BTreeSet::from([21]));
}

#[test]
fn apply_interval_in_months_and_years_anchors_on_the_chosen_day() {
    let mut row = Row::new(netflix());
    row.apply(PresetInput {
        interval: Some("2"),
        interval_unit: Some("monthly"),
        day_of_month: Some(12),
        ..input("interval")
    })
    .expect("applies");
    row.save();

    let rule = row.rules().into_iter().next().expect("one rule");
    assert_eq!(
        (rule.frequency, rule.interval, rule.day_of_month),
        (Frequency::Monthly, 2, Some(12))
    );
    assert_eq!(row.saved().expected_day_of_month, 12);
    assert_eq!(
        preset::label(row.saved(), "en"),
        "Every 2 months on the 12th"
    );

    row.apply(PresetInput {
        interval: Some("2"),
        interval_unit: Some("yearly"),
        day_of_month: Some(1),
        month_of_year: Some(9),
        ..input("interval")
    })
    .expect("applies");
    row.save();

    let rule = row.rules().into_iter().next().expect("one rule");
    assert_eq!(
        (
            rule.frequency,
            rule.interval,
            rule.day_of_month,
            rule.month_of_year
        ),
        (Frequency::Yearly, 2, Some(1), Some(9))
    );
    assert_eq!(
        preset::label(row.saved(), "en"),
        "Every 2 years on September 1st"
    );
}

#[test]
fn an_interval_a_named_preset_covers_is_that_preset() {
    let mut row = Row::new(netflix());
    row.apply(PresetInput {
        interval: Some("3"),
        interval_unit: Some("monthly"),
        day_of_month: Some(10),
        ..input("interval")
    })
    .expect("applies");
    row.save();
    let rules_before = row.rules();

    assert_eq!(detect_key(row.saved()), PresetKey::Quarterly);
    let changed = row
        .apply(PresetInput {
            day_of_month: Some(10),
            ..input("quarterly")
        })
        .expect("applies");
    assert!(!changed, "quarterly entered either way is one schedule");
    assert_eq!(row.rules(), rules_before);
}

#[test]
fn reapplying_a_detected_interval_is_a_no_op() {
    let mut row = Row::new(netflix());
    row.apply(PresetInput {
        interval: Some("5"),
        interval_unit: Some("weekly"),
        weekday: Some(2),
        ..input("interval")
    })
    .expect("applies");
    row.save();
    let found = preset::detect(row.saved());

    let interval = found.interval.map(|n| n.to_string());
    let weekday = found.weekday;
    let unit = found.interval_unit.map(Frequency::as_str);
    let changed = row
        .apply(PresetInput {
            interval: interval.as_deref(),
            interval_unit: unit,
            weekday,
            ..input("interval")
        })
        .expect("applies");
    assert!(!changed);
}

#[test]
fn apply_interval_reads_the_count_as_a_whole_base_10_number() {
    let mut row = Row::new(netflix());
    row.apply(PresetInput {
        interval: Some("08"),
        interval_unit: Some("weekly"),
        weekday: Some(5),
        ..input("interval")
    })
    .expect("applies");
    row.save();

    let rule = row.rules().into_iter().next().expect("one rule");
    assert_eq!(rule.interval, 8, "a leading zero is not octal");
}

#[test]
fn once_is_a_single_occurrence_on_the_chosen_date_and_not_a_monthly_rate()
-> Result<(), Box<dyn std::error::Error>> {
    let due = d(2026, 12, 1);
    let mut row = Row::new(netflix());

    assert!(row.apply(PresetInput {
        once_on: Some("2026-12-01"),
        ..input("once")
    })?);
    row.save();

    let rules = row.rules();
    assert_eq!(rules.len(), 1);
    let rule = rules[0];
    assert_eq!(
        (
            rule.frequency,
            rule.interval,
            rule.day_of_month,
            rule.month_of_year
        ),
        (Frequency::Yearly, 1, Some(1), Some(12))
    );
    assert_eq!(row.saved().end_mode, EndMode::AfterCount);
    assert_eq!(row.saved().end_after_count, Some(1));
    assert_eq!(row.saved().anchor_date, Some(due));
    assert_eq!(row.saved().next_expected_date, due);
    assert!(preset::is_one_off(row.saved()));

    let found = preset::detect(row.saved());
    assert_eq!((found.key, found.once_on), (PresetKey::Once, Some(due)));
    assert_eq!(
        preset::label(row.saved(), "en"),
        "Once on December 01, 2026"
    );

    let occurrences = row
        .saved()
        .schedule()?
        .occurrences_between(due, d(2027, 2, 5))?;
    assert_eq!(occurrences, vec![due]);

    assert!(
        !row.apply(PresetInput {
            once_on: Some("2026-12-01"),
            ..input("once")
        })?,
        "reapplying the same date must change nothing"
    );
    Ok(())
}

#[test]
fn once_rejects_a_date_that_was_typed_but_cannot_be_parsed() {
    let mut row = Row::new(netflix());
    assert_eq!(
        row.apply(PresetInput {
            once_on: Some("2026-13-40"),
            ..input("once")
        }),
        Err(ApplyError::DueDateRequired)
    );
    assert!(row.live.rules.is_empty());
}

#[test]
fn moving_a_paid_one_off_is_refused_and_leaves_the_schedule_untouched() -> Result<(), ApplyError> {
    let due = d(2026, 12, 1);
    let mut row = Row::new(netflix());
    row.apply(PresetInput {
        once_on: Some("2026-12-01"),
        ..input("once")
    })?;
    row.save();

    // Sure marks the occurrence paid through the allocator. Here the settled check says so.
    let settled = move |date: NaiveDate| date == due;
    assert_eq!(
        row.apply_settled(
            PresetInput {
                once_on: Some("2026-12-11"),
                ..input("once")
            },
            &settled
        ),
        Err(ApplyError::OnceDateLocked)
    );
    assert_eq!(row.saved().anchor_date, Some(due));
    assert_eq!(detect_key(row.saved()), PresetKey::Once);
    Ok(())
}

#[test]
fn changing_a_paid_one_off_to_an_installment_does_not_unlock_its_date() -> Result<(), ApplyError> {
    let due = d(2026, 12, 1);
    let mut row = Row::new(netflix());
    row.apply(PresetInput {
        once_on: Some("2026-12-01"),
        ..input("once")
    })?;
    row.save();

    let settled = move |date: NaiveDate| date == due;
    row.live.bill_type = BillType::Installment;

    assert_eq!(
        row.apply_settled(
            PresetInput {
                once_on: Some("2026-12-11"),
                ..input("once")
            },
            &settled
        ),
        Err(ApplyError::OnceDateLocked)
    );
    assert_eq!(row.saved().anchor_date, Some(due));
    Ok(())
}

#[test]
fn an_earlier_paid_occurrence_does_not_lock_a_one_offs_date() -> Result<(), ApplyError> {
    // The earlier payment on Nov 5 is settled; the one-off moves between dates that are not.
    let earlier = d(2026, 11, 5);
    let settled = move |date: NaiveDate| date == earlier;
    let mut row = Row::new(netflix());

    row.apply_settled(
        PresetInput {
            once_on: Some("2026-12-01"),
            ..input("once")
        },
        &settled,
    )?;
    row.save();

    assert!(row.apply_settled(
        PresetInput {
            once_on: Some("2026-12-20"),
            ..input("once")
        },
        &settled
    )?);
    Ok(())
}

#[test]
fn once_without_a_date_is_due_on_the_bills_current_due_date_not_its_first() -> Result<(), ApplyError>
{
    let stale = d(2026, 1, 5);
    let mut row = Row::new(netflix());
    row.update(|c| c.anchor_date = Some(stale));
    let due = d(2026, 8, 20);
    row.next_due = due;

    assert!(row.apply(input("once"))?);

    assert_eq!(row.live.anchor_date, Some(due));
    assert_eq!(row.live.next_expected_date, due);
    Ok(())
}

#[test]
fn leaving_once_drops_the_one_payment_cap() -> Result<(), Box<dyn std::error::Error>> {
    let due = d(2026, 12, 1);
    let mut row = Row::new(netflix());
    row.apply(PresetInput {
        once_on: Some("2026-12-01"),
        ..input("once")
    })?;
    row.save();

    assert!(row.apply(PresetInput {
        day_of_month: Some(due.day() as i32),
        ..input("monthly")
    })?);
    row.save();

    assert_eq!(row.saved().end_mode, EndMode::Never);
    assert_eq!(row.saved().end_after_count, None);
    assert_eq!(detect_key(row.saved()), PresetKey::Monthly);
    assert!(
        row.saved()
            .schedule()?
            .occurrences_between(due, due + chrono::Duration::days(70))?
            .len()
            > 1
    );
    Ok(())
}

#[test]
fn a_one_payment_installment_stays_an_installment_not_a_one_off()
-> Result<(), Box<dyn std::error::Error>> {
    let mut row = Row::new(netflix());
    row.update(|c| {
        c.bill_type = BillType::Installment;
        c.end_mode = EndMode::AfterCount;
        c.end_after_count = Some(1);
        c.anchor_date = Some(d(2026, 12, 1));
        c.rules.push(RecurrenceRule {
            frequency: Frequency::Yearly,
            interval: 1,
            day_of_month: Some(1),
            weekday: None,
            weekday_ordinal: None,
            month_of_year: Some(12),
            position: 0,
        });
    });

    assert_eq!(detect_key(row.saved()), PresetKey::Annual);
    assert!(!preset::is_one_off(row.saved()));
    Ok(())
}

#[test]
fn apply_interval_rejects_an_out_of_range_fractional_or_malformed_count_or_an_unknown_unit() {
    let cases = [
        ("0", "weekly"),
        ("", "monthly"),
        ("100", "monthly"),
        ("2", "daily"),
        ("2.5", "monthly"),
        ("3abc", "weekly"),
    ];
    for (interval, unit) in cases {
        let mut row = Row::new(netflix());
        assert_eq!(
            row.apply(PresetInput {
                interval: Some(interval),
                interval_unit: Some(unit),
                ..input("interval")
            }),
            Err(ApplyError::InvalidInterval),
            "{interval} {unit} must be refused"
        );
        assert!(row.live.rules.is_empty());
    }
}
