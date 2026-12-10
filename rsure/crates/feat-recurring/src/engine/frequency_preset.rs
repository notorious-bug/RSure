//! Sure's `RecurringTransaction::FrequencyPreset`: translates between the frequency picker's presets
//! and recurrence rules. A preset is a named rule shape (biweekly is one weekly rule with interval
//! 2). Anything the picker cannot express reads back as `Custom` and is left untouched.
//!
//! Pure: the caller loads the series, passes the saved state as `persisted`, and supplies the two
//! database facts `apply` needs (the next due date and whether a date's occurrence is settled).

use chrono::{Datelike, NaiveDate};
use kernel::i18n::{l_date_in, t_in_with};
use kernel::models::{
    BillType, EndMode, Frequency, RecurrenceRule as Row, RecurringTransaction, WeekendAdjust,
};

use super::recurrence_rule::{LAST, RecurrenceRule};
use super::schedule::{Schedule, ScheduleError, ScheduleSpec};

/// The largest interval the "every N" form accepts.
pub const MAX_INTERVAL: i32 = 99;

/// The keys of the picker, as Sure's `FrequencyPreset` constants.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PresetKey {
    /// One occurrence on a date, stored as a yearly rule capped at a single payment.
    Once,
    Monthly,
    Weekly,
    Biweekly,
    Semimonthly,
    Quarterly,
    Semiannual,
    Annual,
    /// "Every N weeks, months or years": one rule of any interval.
    Interval,
    Custom,
}

/// Sure's `PRESETS`: the named presets, offered by the picker and the assistant alike.
pub const PRESETS: [PresetKey; 8] = [
    PresetKey::Once,
    PresetKey::Monthly,
    PresetKey::Weekly,
    PresetKey::Biweekly,
    PresetKey::Semimonthly,
    PresetKey::Quarterly,
    PresetKey::Semiannual,
    PresetKey::Annual,
];

/// Sure's `INTERVAL_UNITS`.
pub const INTERVAL_UNITS: [Frequency; 3] =
    [Frequency::Weekly, Frequency::Monthly, Frequency::Yearly];

impl PresetKey {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Once => "once",
            Self::Monthly => "monthly",
            Self::Weekly => "weekly",
            Self::Biweekly => "biweekly",
            Self::Semimonthly => "semimonthly",
            Self::Quarterly => "quarterly",
            Self::Semiannual => "semiannual",
            Self::Annual => "annual",
            Self::Interval => "interval",
            Self::Custom => "custom",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        [
            Self::Once,
            Self::Monthly,
            Self::Weekly,
            Self::Biweekly,
            Self::Semimonthly,
            Self::Quarterly,
            Self::Semiannual,
            Self::Annual,
            Self::Interval,
            Self::Custom,
        ]
        .into_iter()
        .find(|key| key.as_str() == text)
    }
}

/// What the picker shows for a series. Fields a key does not use stay `None`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Detection {
    pub key: PresetKey,
    pub day_of_month: Option<i32>,
    pub second_day_of_month: Option<i32>,
    pub weekday: Option<i32>,
    pub month_of_year: Option<i32>,
    pub interval: Option<i32>,
    pub interval_unit: Option<Frequency>,
    pub once_on: Option<NaiveDate>,
}

impl Detection {
    fn new(key: PresetKey) -> Self {
        Self {
            key,
            day_of_month: None,
            second_day_of_month: None,
            weekday: None,
            month_of_year: None,
            interval: None,
            interval_unit: None,
            once_on: None,
        }
    }
}

/// The series fields the frequency logic reads and writes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cadence {
    pub anchor_date: Option<NaiveDate>,
    pub last_occurrence_date: NaiveDate,
    pub next_expected_date: NaiveDate,
    pub expected_day_of_month: i32,
    pub bill_type: BillType,
    pub weekend_adjust: WeekendAdjust,
    pub end_mode: EndMode,
    pub end_on: Option<NaiveDate>,
    pub end_after_count: Option<i32>,
    /// Sorted by `position`.
    pub rules: Vec<RecurrenceRule>,
}

impl Cadence {
    /// The cadence of a stored series and its rules. Rows are sorted by `position` here.
    pub fn from_row(row: &RecurringTransaction, rules: &[Row]) -> Self {
        let mut rules: Vec<RecurrenceRule> = rules.iter().map(RecurrenceRule::from_row).collect();
        rules.sort_by_key(|rule| rule.position);
        Self {
            anchor_date: row.anchor_date,
            last_occurrence_date: row.last_occurrence_date,
            next_expected_date: row.next_expected_date,
            expected_day_of_month: row.expected_day_of_month,
            bill_type: row.bill_type,
            weekend_adjust: row.weekend_adjust,
            end_mode: row.end_mode,
            end_on: row.end_on,
            end_after_count: row.end_after_count,
            rules,
        }
    }

    /// The occurrence schedule this cadence describes.
    pub fn schedule(&self) -> Result<Schedule, ScheduleError> {
        Schedule::new(ScheduleSpec {
            expected_day_of_month: Some(self.expected_day_of_month),
            rules: self.rules.clone(),
            anchor_date: self.anchor_date.or(Some(self.last_occurrence_date)),
            weekend_adjust: self.weekend_adjust,
            end_mode: self.end_mode,
            end_on: self.end_on,
            end_after_count: self.end_after_count,
        })
    }
}

/// The values the picker submits. Numbers come parsed; `interval` and `once_on` stay text, because
/// they are parsed strictly (see [`apply`]).
#[derive(Debug, Clone, Copy, Default)]
pub struct PresetInput<'a> {
    pub preset: &'a str,
    pub day_of_month: Option<i32>,
    pub second_day_of_month: Option<i32>,
    pub weekday: Option<i32>,
    pub month_of_year: Option<i32>,
    pub interval: Option<&'a str>,
    pub interval_unit: Option<&'a str>,
    pub once_on: Option<&'a str>,
}

/// Database facts `apply` needs but does not read itself.
pub struct ApplyEnv<'a> {
    /// The bill's current due date (`next_due_date`): where a one-off without a date lands.
    pub next_due_date: NaiveDate,
    /// Whether the occurrence on this date is closed or carries an allocation.
    pub is_settled: &'a dyn Fn(NaiveDate) -> bool,
}

/// Refusals. Sure reports these as model errors and returns false.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ApplyError {
    /// Sure's `frequency_interval: :invalid`.
    #[error("interval must be a whole number from 1 to 99, with unit weekly, monthly or yearly")]
    InvalidInterval,
    /// Sure's `recurring_transactions.create.due_date_required`: the typed date does not parse.
    #[error("Enter the bill's next due date")]
    DueDateRequired,
    /// Sure's `recurring_transactions.update.once_date_locked`.
    #[error("This payment is already recorded, so its date can't be moved.")]
    OnceDateLocked,
}

/// Reads the series' rules back as picker values. Zero rules is the legacy implicit monthly.
pub fn detect(cadence: &Cadence) -> Detection {
    let rules = cadence.rules.as_slice();

    if let Some(rule) = once_rule(cadence) {
        return Detection {
            once_on: Some(cadence.anchor_date.unwrap_or(cadence.next_expected_date)),
            day_of_month: rule.day_of_month,
            month_of_year: rule.month_of_year,
            ..Detection::new(PresetKey::Once)
        };
    }

    match rules {
        [] => Detection {
            day_of_month: Some(cadence.expected_day_of_month),
            ..Detection::new(PresetKey::Monthly)
        },
        [rule] => detect_single(rule),
        [first, second] if is_monthly_day_rule(first) && is_monthly_day_rule(second) => {
            let (low, high) = canonical_days(
                first.day_of_month.unwrap_or(0),
                second.day_of_month.unwrap_or(0),
            );
            if low == high {
                Detection {
                    day_of_month: Some(low),
                    ..Detection::new(PresetKey::Monthly)
                }
            } else {
                Detection {
                    day_of_month: Some(low),
                    second_day_of_month: Some(high),
                    ..Detection::new(PresetKey::Semimonthly)
                }
            }
        }
        _ => Detection::new(PresetKey::Custom),
    }
}

/// Whether the picker reads this series as a single payment on a date.
pub fn is_one_off(cadence: &Cadence) -> bool {
    detect(cadence).key == PresetKey::Once
}

/// Replaces the series' rules with the preset's shape. Only the cadence changes: the caller saves.
/// Returns `Ok(true)` only when the cadence was actually rewritten, so a caller can tell a deliberate
/// schedule change from an unrelated edit. An unchanged cadence is a no-op. Unknown presets and
/// `custom` change nothing.
///
/// `persisted` is the series as last saved (`None` for a new series). Refusals are returned as
/// errors, and nothing is changed when one is.
pub fn apply(
    cadence: &mut Cadence,
    persisted: Option<&Cadence>,
    input: &PresetInput<'_>,
    env: &ApplyEnv<'_>,
) -> Result<bool, ApplyError> {
    let preset = match PresetKey::parse(input.preset) {
        Some(PresetKey::Custom) | None => return Ok(false),
        Some(preset) => preset,
    };

    let interval = if preset == PresetKey::Interval {
        Some(parse_interval(input)?)
    } else {
        None
    };

    let mut was_once = once_rule(cadence).is_some();
    let mut once_date = None;
    if preset == PresetKey::Once {
        // Read the saved state: a paid one-off changed to an installment in memory must still
        // count as a paid one-off, or moving its date would be allowed.
        was_once = persisted.is_some_and(|saved| once_rule(saved).is_some());
        once_date = Some(resolve_once_date(
            cadence,
            persisted,
            input.once_on,
            was_once,
            env,
        )?);
        if let Some(date) = once_date {
            let locked_on = match persisted.filter(|_| was_once) {
                Some(saved) => saved.anchor_date.unwrap_or(saved.next_expected_date),
                None => current_once_date(cadence),
            };
            // A paid one-off is that payment. Moving its date would keep the paid row and generate
            // a second, open one.
            if was_once && date != locked_on && (env.is_settled)(locked_on) {
                return Err(ApplyError::OnceDateLocked);
            }
        }
    }

    let reference = cadence.anchor_date.unwrap_or(cadence.last_occurrence_date);
    let target = target_detection(cadence, reference, preset, input, once_date, interval)?;
    if target == detect(cadence) {
        return Ok(false);
    }

    write(cadence, &target, reference);

    // Leaving "once" drops the one-payment cap, or the next cadence would also end after one
    // occurrence. An installment owns that cap itself, so its count stays.
    if was_once && preset != PresetKey::Once && cadence.bill_type != BillType::Installment {
        cadence.end_mode = EndMode::Never;
        cadence.end_after_count = None;
        cadence.end_on = None;
    }
    Ok(true)
}

/// Human-readable cadence in `locale`, e.g. "Every 2 weeks on Friday".
pub fn label(cadence: &Cadence, locale: &str) -> String {
    let found = detect(cadence);
    let t = |key: &str, args: &[(&str, &dyn std::fmt::Display)]| t_in_with(locale, key, args);

    match found.key {
        PresetKey::Monthly => t(
            "recurring_transactions.frequency.monthly",
            &[("day", &day_phrase(found.day_of_month, locale))],
        ),
        PresetKey::Weekly => t(
            "recurring_transactions.frequency.weekly",
            &[("weekday", &weekday_name(found.weekday, locale))],
        ),
        PresetKey::Biweekly => t(
            "recurring_transactions.frequency.biweekly",
            &[("weekday", &weekday_name(found.weekday, locale))],
        ),
        PresetKey::Semimonthly => t(
            "recurring_transactions.frequency.semimonthly",
            &[
                ("first", &day_phrase(found.day_of_month, locale)),
                ("second", &day_phrase(found.second_day_of_month, locale)),
            ],
        ),
        PresetKey::Quarterly => t(
            "recurring_transactions.frequency.quarterly",
            &[("day", &day_phrase(found.day_of_month, locale))],
        ),
        PresetKey::Semiannual => t(
            "recurring_transactions.frequency.semiannual",
            &[("day", &day_phrase(found.day_of_month, locale))],
        ),
        PresetKey::Annual => t(
            "recurring_transactions.frequency.annual",
            &[
                ("month", &month_name(found.month_of_year, locale)),
                ("day", &day_phrase(found.day_of_month, locale)),
            ],
        ),
        PresetKey::Once => match found.once_on {
            Some(date) => t(
                "recurring_transactions.frequency.once_on",
                &[("date", &l_date_in(locale, date, "long"))],
            ),
            None => t("recurring_transactions.frequency.once", &[]),
        },
        PresetKey::Interval => interval_label(&found, locale),
        PresetKey::Custom => t("recurring_transactions.frequency.custom", &[]),
    }
}

/// A rule is "once" when it is a single yearly payment on a day of month, not an installment.
fn once_rule(cadence: &Cadence) -> Option<&RecurrenceRule> {
    if cadence.bill_type == BillType::Installment {
        return None;
    }
    if cadence.end_mode != EndMode::AfterCount || cadence.end_after_count != Some(1) {
        return None;
    }
    let [rule] = cadence.rules.as_slice() else {
        return None;
    };
    (rule.frequency == Frequency::Yearly
        && rule.interval == 1
        && rule.day_of_month.is_some()
        && rule.weekday.is_none())
    .then_some(rule)
}

fn current_once_date(cadence: &Cadence) -> NaiveDate {
    cadence.anchor_date.unwrap_or(cadence.next_expected_date)
}

/// A blank date keeps an existing one-off where it is. Anything else becomes due on the bill's
/// current due date. A typed date that does not parse is refused, not quietly kept.
fn resolve_once_date(
    cadence: &Cadence,
    persisted: Option<&Cadence>,
    once_on: Option<&str>,
    was_once: bool,
    env: &ApplyEnv<'_>,
) -> Result<NaiveDate, ApplyError> {
    let typed = once_on.map(str::trim).filter(|text| !text.is_empty());
    if let Some(text) = typed {
        return NaiveDate::parse_from_str(text, "%Y-%m-%d")
            .map_err(|_| ApplyError::DueDateRequired);
    }
    if was_once || persisted.is_none() {
        return Ok(current_once_date(cadence));
    }
    Ok(env.next_due_date)
}

fn detect_single(rule: &RecurrenceRule) -> Detection {
    if rule.frequency != Frequency::Weekly && rule.day_of_month.is_none() {
        // Monthly and yearly rules anchored on an nth weekday ("3rd Friday") have no picker shape.
        return Detection::new(PresetKey::Custom);
    }
    every(
        rule.frequency,
        rule.interval,
        rule.day_of_month,
        rule.weekday,
        rule.month_of_year,
    )
}

/// One rule of `interval` units, read as the named preset it is when one exists, so "every 3 months"
/// and "quarterly" are the same schedule however they were entered.
fn every(
    unit: Frequency,
    interval: i32,
    day_of_month: Option<i32>,
    weekday: Option<i32>,
    month_of_year: Option<i32>,
) -> Detection {
    match (unit, interval) {
        (Frequency::Weekly, 1) => Detection {
            weekday,
            ..Detection::new(PresetKey::Weekly)
        },
        (Frequency::Weekly, 2) => Detection {
            weekday,
            ..Detection::new(PresetKey::Biweekly)
        },
        (Frequency::Monthly, 1) => Detection {
            day_of_month,
            ..Detection::new(PresetKey::Monthly)
        },
        (Frequency::Monthly, 3) => Detection {
            day_of_month,
            ..Detection::new(PresetKey::Quarterly)
        },
        (Frequency::Monthly, 6) => Detection {
            day_of_month,
            ..Detection::new(PresetKey::Semiannual)
        },
        (Frequency::Yearly, 1) => Detection {
            day_of_month,
            month_of_year,
            ..Detection::new(PresetKey::Annual)
        },
        _ => Detection {
            interval: Some(interval),
            interval_unit: Some(unit),
            weekday: if unit == Frequency::Weekly {
                weekday
            } else {
                None
            },
            day_of_month: if unit == Frequency::Weekly {
                None
            } else {
                day_of_month
            },
            month_of_year: if unit == Frequency::Yearly {
                month_of_year
            } else {
                None
            },
            ..Detection::new(PresetKey::Interval)
        },
    }
}

fn is_monthly_day_rule(rule: &RecurrenceRule) -> bool {
    rule.frequency == Frequency::Monthly && rule.interval == 1 && rule.day_of_month.is_some()
}

/// `LAST` sorts as the end of the month, so `(15, LAST)` and `(LAST, 15)` are one schedule. Without
/// one canonical order each reapply would rewrite the rules instead of doing nothing.
fn canonical_days(a: i32, b: i32) -> (i32, i32) {
    let key = |day: i32| if day == LAST { 32 } else { day };
    if key(a) <= key(b) { (a, b) } else { (b, a) }
}

/// The detection the submitted values resolve to, with the same defaults `write` will use, so that
/// comparing against [`detect`] is exact.
fn target_detection(
    cadence: &Cadence,
    reference: NaiveDate,
    preset: PresetKey,
    input: &PresetInput<'_>,
    once_date: Option<NaiveDate>,
    interval: Option<(i32, Frequency)>,
) -> Result<Detection, ApplyError> {
    let expected = cadence.expected_day_of_month;
    let target = match preset {
        PresetKey::Once => {
            let date = once_date.unwrap_or(reference);
            Detection {
                once_on: Some(date),
                day_of_month: Some(date.day() as i32),
                month_of_year: Some(date.month() as i32),
                ..Detection::new(PresetKey::Once)
            }
        }
        PresetKey::Monthly | PresetKey::Quarterly | PresetKey::Semiannual => Detection {
            day_of_month: Some(input.day_of_month.unwrap_or(expected)),
            ..Detection::new(preset)
        },
        PresetKey::Weekly | PresetKey::Biweekly => Detection {
            weekday: input.weekday,
            ..Detection::new(preset)
        },
        PresetKey::Semimonthly => {
            let (low, high) = canonical_days(
                input.day_of_month.unwrap_or(1),
                input.second_day_of_month.unwrap_or(15),
            );
            if low == high {
                Detection {
                    day_of_month: Some(low),
                    ..Detection::new(PresetKey::Monthly)
                }
            } else {
                Detection {
                    day_of_month: Some(low),
                    second_day_of_month: Some(high),
                    ..Detection::new(PresetKey::Semimonthly)
                }
            }
        }
        PresetKey::Annual => Detection {
            day_of_month: Some(input.day_of_month.unwrap_or(reference.day() as i32)),
            month_of_year: Some(input.month_of_year.unwrap_or(reference.month() as i32)),
            ..Detection::new(preset)
        },
        PresetKey::Interval => {
            let Some((interval, unit)) = interval else {
                return Err(ApplyError::InvalidInterval);
            };
            let day_default = if unit == Frequency::Yearly {
                reference.day() as i32
            } else {
                expected
            };
            every(
                unit,
                interval,
                Some(input.day_of_month.unwrap_or(day_default)),
                Some(input.weekday.unwrap_or(wday(reference))),
                Some(input.month_of_year.unwrap_or(reference.month() as i32)),
            )
        }
        PresetKey::Custom => Detection::new(PresetKey::Custom),
    };
    Ok(target)
}

fn write(cadence: &mut Cadence, target: &Detection, reference: NaiveDate) {
    let mut rules = Vec::new();
    match target.key {
        PresetKey::Monthly => rules.push(RecurrenceRule {
            day_of_month: target.day_of_month,
            ..base_rule(Frequency::Monthly)
        }),
        PresetKey::Weekly => rules.push(RecurrenceRule {
            weekday: target.weekday,
            ..base_rule(Frequency::Weekly)
        }),
        PresetKey::Biweekly => {
            ensure_anchor(cadence, reference);
            rules.push(RecurrenceRule {
                weekday: target.weekday,
                interval: 2,
                ..base_rule(Frequency::Weekly)
            });
        }
        PresetKey::Semimonthly => {
            rules.push(RecurrenceRule {
                day_of_month: target.day_of_month,
                ..base_rule(Frequency::Monthly)
            });
            rules.push(RecurrenceRule {
                day_of_month: target.second_day_of_month,
                position: 1,
                ..base_rule(Frequency::Monthly)
            });
        }
        PresetKey::Quarterly => {
            ensure_anchor(cadence, reference);
            rules.push(RecurrenceRule {
                day_of_month: target.day_of_month,
                interval: 3,
                ..base_rule(Frequency::Monthly)
            });
        }
        PresetKey::Semiannual => {
            ensure_anchor(cadence, reference);
            rules.push(RecurrenceRule {
                day_of_month: target.day_of_month,
                interval: 6,
                ..base_rule(Frequency::Monthly)
            });
        }
        PresetKey::Annual => rules.push(RecurrenceRule {
            day_of_month: target.day_of_month,
            month_of_year: target.month_of_year,
            ..base_rule(Frequency::Yearly)
        }),
        PresetKey::Once => {
            if let Some(on) = target.once_on {
                // The anchor is the only due date. next_expected_date is the hint the bills list
                // reads, so it moves with it.
                cadence.anchor_date = Some(on);
                cadence.next_expected_date = on;
            }
            cadence.end_mode = EndMode::AfterCount;
            cadence.end_after_count = Some(1);
            cadence.end_on = None;
            rules.push(RecurrenceRule {
                day_of_month: target.day_of_month,
                month_of_year: target.month_of_year,
                ..base_rule(Frequency::Yearly)
            });
        }
        PresetKey::Interval => {
            ensure_anchor(cadence, reference);
            if let Some(unit) = target.interval_unit {
                rules.push(RecurrenceRule {
                    interval: target.interval.unwrap_or(1),
                    day_of_month: target.day_of_month,
                    weekday: target.weekday,
                    month_of_year: target.month_of_year,
                    ..base_rule(unit)
                });
            }
        }
        PresetKey::Custom => {}
    }

    cadence.rules = rules;
    cadence.expected_day_of_month = authoritative_day(target, reference);
}

fn base_rule(frequency: Frequency) -> RecurrenceRule {
    RecurrenceRule {
        frequency,
        interval: 1,
        day_of_month: None,
        weekday: None,
        weekday_ordinal: None,
        month_of_year: None,
        position: 0,
    }
}

/// `anchor_date ||= reference`
fn ensure_anchor(cadence: &mut Cadence, reference: NaiveDate) {
    cadence.anchor_date.get_or_insert(reference);
}

/// `expected_day_of_month` stays authoritative for day-anchored cadences. Weekly cadences only
/// populate it from the anchor.
fn authoritative_day(target: &Detection, reference: NaiveDate) -> i32 {
    let day_anchored = match target.key {
        PresetKey::Monthly
        | PresetKey::Semimonthly
        | PresetKey::Quarterly
        | PresetKey::Semiannual
        | PresetKey::Annual
        | PresetKey::Once => true,
        PresetKey::Interval => target.interval_unit != Some(Frequency::Weekly),
        _ => false,
    };
    if !day_anchored {
        return reference.day() as i32;
    }
    match target.day_of_month {
        Some(LAST) => 31,
        Some(day) => day,
        None => reference.day() as i32,
    }
}

/// The interval is typed, not picked from a list, so it is parsed whole: `2.5` and `3abc` are
/// refused rather than read as a cadence nobody asked for.
fn parse_interval(input: &PresetInput<'_>) -> Result<(i32, Frequency), ApplyError> {
    let unit = input
        .interval_unit
        .and_then(|text| {
            INTERVAL_UNITS
                .iter()
                .copied()
                .find(|unit| unit.as_str() == text)
        })
        .ok_or(ApplyError::InvalidInterval)?;
    let interval = input
        .interval
        .map(str::trim)
        .and_then(|text| text.parse::<i32>().ok())
        .filter(|interval| (1..=MAX_INTERVAL).contains(interval))
        .ok_or(ApplyError::InvalidInterval)?;
    Ok((interval, unit))
}

/// Ruby's `wday`: Sunday is 0.
fn wday(date: NaiveDate) -> i32 {
    date.weekday().num_days_from_sunday() as i32
}

fn interval_label(found: &Detection, locale: &str) -> String {
    let interval = found.interval.unwrap_or(1);
    match found.interval_unit {
        Some(Frequency::Weekly) => t_in_with(
            locale,
            "recurring_transactions.frequency.every_n_weeks",
            &[
                ("interval", &interval),
                ("weekday", &weekday_name(found.weekday, locale)),
            ],
        ),
        Some(Frequency::Monthly) => t_in_with(
            locale,
            "recurring_transactions.frequency.every_n_months",
            &[
                ("interval", &interval),
                ("day", &day_phrase(found.day_of_month, locale)),
            ],
        ),
        Some(Frequency::Yearly) => t_in_with(
            locale,
            "recurring_transactions.frequency.every_n_years",
            &[
                ("interval", &interval),
                ("month", &month_name(found.month_of_year, locale)),
                ("day", &day_phrase(found.day_of_month, locale)),
            ],
        ),
        None => t_in_with(locale, "recurring_transactions.frequency.custom", &[]),
    }
}

fn day_phrase(day: Option<i32>, locale: &str) -> String {
    match day {
        Some(LAST) => t_in_with(locale, "recurring_transactions.frequency.last_day", &[]),
        Some(day) => ordinal(day, locale),
        None => String::new(),
    }
}

/// Sure's `Integer#ordinalize`, in the locales that have their own rule. English adds
/// `st`/`nd`/`rd`/`th`, Catalan has its own suffixes, and other locales use the plain number.
fn ordinal(number: i32, locale: &str) -> String {
    let language = locale.split(['-', '_']).next().unwrap_or(locale);
    match language {
        "en" => {
            let suffix = match (number % 100, number % 10) {
                (11..=13, _) => "th",
                (_, 1) => "st",
                (_, 2) => "nd",
                (_, 3) => "rd",
                _ => "th",
            };
            format!("{number}{suffix}")
        }
        "ca" => {
            let suffix = match number {
                1 | 3 => "r",
                2 => "n",
                4 => "t",
                _ => "è",
            };
            format!("{number}{suffix}")
        }
        _ => number.to_string(),
    }
}

/// The name of a weekday (Sunday = 0), read from the locale's own date names.
fn weekday_name(weekday: Option<i32>, locale: &str) -> String {
    let Some(weekday) = weekday else {
        return String::new();
    };
    // 2026-01-04 is a Sunday.
    let sunday = NaiveDate::from_ymd_opt(2026, 1, 4).unwrap_or(NaiveDate::MIN);
    let day = sunday + chrono::Duration::days(i64::from(weekday.rem_euclid(7)));
    l_date_in(locale, day, "%A")
}

/// The name of a month (1 = January), read from the locale's own date names.
fn month_name(month: Option<i32>, locale: &str) -> String {
    let Some(month) = month.and_then(|m| u32::try_from(m).ok()) else {
        return String::new();
    };
    NaiveDate::from_ymd_opt(2026, month, 1)
        .map(|day| l_date_in(locale, day, "%B"))
        .unwrap_or_default()
}
