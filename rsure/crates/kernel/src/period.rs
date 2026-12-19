//! `Period` presets and parsing, `Series` and `Trend`, and the family's "today" and month boundaries.
//!
//! Nothing here reads the system clock for the family's date: callers pass "today"
//! (`today_in(families.timezone)`), so the results are the same in tests and in production.

mod series;
mod trend;

pub use series::{Series, SeriesError, SeriesValue};
pub use trend::{Amount, Direction, Trend};

use std::cmp::Ordering;
use std::fmt;

use chrono::{DateTime, Datelike, Days, Months, NaiveDate, Utc};

use crate::i18n;

struct Preset {
    key: &'static str,
    label_short: &'static str,
    label: &'static str,
    comparison_label: &'static str,
}

const PRESETS: [Preset; 12] = [
    Preset {
        key: "last_day",
        label_short: "1D",
        label: "Last Day",
        comparison_label: "vs. yesterday",
    },
    Preset {
        key: "current_week",
        label_short: "WTD",
        label: "Current Week",
        comparison_label: "vs. start of week",
    },
    Preset {
        key: "last_7_days",
        label_short: "7D",
        label: "Last 7 Days",
        comparison_label: "vs. last week",
    },
    Preset {
        key: "current_month",
        label_short: "MTD",
        label: "Current Month",
        comparison_label: "vs. start of month",
    },
    Preset {
        key: "last_month",
        label_short: "LM",
        label: "Last Month",
        comparison_label: "vs. last month",
    },
    Preset {
        key: "last_30_days",
        label_short: "30D",
        label: "Last 30 Days",
        comparison_label: "vs. last 30 days",
    },
    Preset {
        key: "last_90_days",
        label_short: "90D",
        label: "Last 90 Days",
        comparison_label: "vs. last quarter",
    },
    Preset {
        key: "current_year",
        label_short: "YTD",
        label: "Current Year",
        comparison_label: "vs. start of year",
    },
    Preset {
        key: "last_365_days",
        label_short: "365D",
        label: "Last 365 Days",
        comparison_label: "vs. 1 year ago",
    },
    Preset {
        key: "last_5_years",
        label_short: "5Y",
        label: "Last 5 Years",
        comparison_label: "vs. 5 years ago",
    },
    Preset {
        key: "last_10_years",
        label_short: "10Y",
        label: "Last 10 Years",
        comparison_label: "vs. 10 years ago",
    },
    Preset {
        key: "all_time",
        label_short: "All",
        label: "All Time",
        comparison_label: "vs. beginning",
    },
];

/// `Period::InvalidKeyError`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeriodKeyError(pub String);

impl fmt::Display for PeriodKeyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Invalid period key: {}", self.0)
    }
}

impl std::error::Error for PeriodKeyError {}

/// `ActiveModel::ValidationError` for a period whose start is after its end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeriodRangeError;

impl fmt::Display for PeriodRangeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Validation failed: Start date must be before end date")
    }
}

impl std::error::Error for PeriodRangeError {}

/// A date range, usually one of Sure's presets (which then has a `key`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Period {
    key: Option<String>,
    start_date: NaiveDate,
    end_date: NaiveDate,
}

fn months_ago(date: NaiveDate, months: u32) -> NaiveDate {
    date.checked_sub_months(Months::new(months))
        .unwrap_or(NaiveDate::MIN)
}

fn days_ago(date: NaiveDate, days: u64) -> NaiveDate {
    date.checked_sub_days(Days::new(days))
        .unwrap_or(NaiveDate::MIN)
}

fn beginning_of_month(date: NaiveDate) -> NaiveDate {
    date.with_day(1).expect("day 1 exists")
}

fn end_of_month(date: NaiveDate) -> NaiveDate {
    beginning_of_month(date) + Months::new(1) - Days::new(1)
}

impl Period {
    /// The preset keys in picker order.
    pub const PRESET_KEYS: [&'static str; 12] = [
        "last_day",
        "current_week",
        "last_7_days",
        "current_month",
        "last_month",
        "last_30_days",
        "last_90_days",
        "current_year",
        "last_365_days",
        "last_5_years",
        "last_10_years",
        "all_time",
    ];

    pub fn valid_key(key: &str) -> bool {
        PRESETS.iter().any(|preset| preset.key == key)
    }

    /// A preset's range as of `today`. `all_time` uses the five-year fallback; use `all_time` with the
    /// family's dates for the real range.
    pub fn from_key(key: &str, today: NaiveDate) -> Result<Period, PeriodKeyError> {
        let (start, end) = match key {
            "last_day" => (days_ago(today, 1), today),
            "current_week" => (
                today - Days::new(u64::from(today.weekday().num_days_from_monday())),
                today,
            ),
            "last_7_days" => (days_ago(today, 7), today),
            "current_month" => (beginning_of_month(today), today),
            "last_month" => {
                let last = months_ago(today, 1);
                (beginning_of_month(last), end_of_month(last))
            }
            "last_30_days" => (days_ago(today, 30), today),
            "last_90_days" => (days_ago(today, 90), today),
            "current_year" => (
                NaiveDate::from_ymd_opt(today.year(), 1, 1).expect("Jan 1 exists"),
                today,
            ),
            "last_365_days" => (days_ago(today, 365), today),
            "last_5_years" => (months_ago(today, 60), today),
            "last_10_years" => (months_ago(today, 120), today),
            "all_time" => (months_ago(today, 60), today),
            other => return Err(PeriodKeyError(other.to_string())),
        };
        Ok(Period {
            key: Some(key.to_string()),
            start_date: start,
            end_date: end,
        })
    }

    /// The "All Time" range, anchored one month before the first real activity (a transaction or trade),
    /// not to the oldest entry of any kind: a stray valuation dated long ago would stretch every chart
    /// into a flat line. Only a family with no transactions or trades falls back to its oldest entry.
    /// A start of today or later is not a meaningful range, so it degrades to five years.
    pub fn all_time(
        today: NaiveDate,
        earliest_activity_date: Option<NaiveDate>,
        oldest_entry_date: Option<NaiveDate>,
    ) -> Period {
        let start = match earliest_activity_date {
            Some(first) => Some(months_ago(first, 1)),
            None => oldest_entry_date,
        };
        let start = start
            .filter(|start| *start < today)
            .unwrap_or_else(|| months_ago(today, 60));
        Period {
            key: Some("all_time".into()),
            start_date: start,
            end_date: today,
        }
    }

    /// A range without a preset key.
    pub fn custom(start_date: NaiveDate, end_date: NaiveDate) -> Result<Period, PeriodRangeError> {
        Period::new(None, start_date, end_date)
    }

    /// The same period, keeping its key, starting on `start_date` (Sure's
    /// `Period.new(key:, start_date:, end_date:)` for an all-time range clamped to an account's
    /// history). A start after the end is kept as it is: the caller clamps only earlier starts.
    pub fn starting_at(&self, start_date: NaiveDate) -> Period {
        Period {
            key: self.key.clone(),
            start_date,
            end_date: self.end_date,
        }
    }

    fn new(
        key: Option<&str>,
        start_date: NaiveDate,
        end_date: NaiveDate,
    ) -> Result<Period, PeriodRangeError> {
        if start_date > end_date {
            return Err(PeriodRangeError);
        }
        Ok(Period {
            key: key.map(String::from),
            start_date,
            end_date,
        })
    }

    pub fn all(today: NaiveDate) -> Vec<Period> {
        Self::PRESET_KEYS
            .iter()
            .map(|key| Period::from_key(key, today).expect("preset keys are valid"))
            .collect()
    }

    /// `[key, short label]` for every preset, without evaluating the date ranges (All Time's range
    /// needs the family's first activity).
    pub fn key_options() -> Vec<(String, String)> {
        PRESETS
            .iter()
            .map(|preset| {
                let period = Period {
                    key: Some(preset.key.into()),
                    start_date: NaiveDate::MIN,
                    end_date: NaiveDate::MIN,
                };
                (preset.key.to_string(), period.label_short())
            })
            .collect()
    }

    /// `[short label, key]`, for select boxes.
    pub fn as_options() -> Vec<(String, String)> {
        Self::key_options()
            .into_iter()
            .map(|(key, label)| (label, key))
            .collect()
    }

    /// The current month: the calendar month, or the family's custom month when `month_start_day`
    /// is not 1. The key stays `current_month` so the period picker can recognise it.
    pub fn current_month_for(month_start_day: u32, today: NaiveDate) -> Period {
        if month_start_day == 1 {
            return Period::from_key("current_month", today).expect("preset key");
        }
        let (start, end) = (
            custom_month_start_for(month_start_day, today),
            custom_month_end_for(month_start_day, today),
        );
        Period {
            key: Some("current_month".into()),
            start_date: start,
            end_date: end,
        }
    }

    pub fn last_month_for(month_start_day: u32, today: NaiveDate) -> Period {
        if month_start_day == 1 {
            return Period::from_key("last_month", today).expect("preset key");
        }
        let current_start = custom_month_start_for(month_start_day, today);
        let last = current_start - Days::new(1);
        Period {
            key: Some("last_month".into()),
            start_date: custom_month_start_for(month_start_day, last),
            end_date: custom_month_end_for(month_start_day, last),
        }
    }

    pub fn key(&self) -> Option<&str> {
        self.key.as_deref()
    }

    pub fn start_date(&self) -> NaiveDate {
        self.start_date
    }

    pub fn end_date(&self) -> NaiveDate {
        self.end_date
    }

    pub fn days(&self) -> i64 {
        (self.end_date - self.start_date).num_days() + 1
    }

    pub fn within(&self, other: &Period) -> bool {
        self.start_date >= other.start_date && self.end_date <= other.end_date
    }

    /// The chart interval: monthly beyond five calendar years, weekly beyond one, else daily.
    pub fn interval(&self) -> &'static str {
        if self.end_date > self.start_date + Months::new(60) {
            "1 month"
        } else if self.end_date > self.start_date + Months::new(12) {
            "1 week"
        } else {
            "1 day"
        }
    }

    fn preset(&self) -> Option<&'static Preset> {
        let key = self.key.as_deref()?;
        PRESETS.iter().find(|preset| preset.key == key)
    }

    pub fn label(&self) -> String {
        match &self.key {
            Some(key) => i18n::t_or(
                &format!("period.{key}.label"),
                self.preset().map_or("Custom Period", |p| p.label),
            ),
            None => i18n::t_or("period.custom.label", "Custom Period"),
        }
    }

    pub fn label_short(&self) -> String {
        match &self.key {
            Some(key) => i18n::t_or(
                &format!("period.{key}.label_short"),
                self.preset().map_or("Custom", |p| p.label_short),
            ),
            None => i18n::t_or("period.custom.label_short", "Custom"),
        }
    }

    pub fn comparison_label(&self) -> String {
        match &self.key {
            Some(key) => match self.preset() {
                Some(preset) => i18n::t_or(
                    &format!("period.{key}.comparison_label"),
                    preset.comparison_label,
                ),
                None => i18n::t_or(
                    &format!("period.{key}.comparison_label"),
                    &self.custom_comparison_label(),
                ),
            },
            None => self.custom_comparison_label(),
        }
    }

    /// Both the separator and the date order are translatable: `to` is a word, and locales disagree on
    /// where the day, month and year go.
    fn custom_comparison_label(&self) -> String {
        i18n::t_with(
            "period.custom.comparison_label",
            &[
                (
                    "start_date",
                    &i18n::l_date(self.start_date, "short_with_year"),
                ),
                ("end_date", &i18n::l_date(self.end_date, "short_with_year")),
            ],
        )
    }

    /// Compact rendering of the actual dates, sized for the period picker's button. The year is
    /// dropped while the whole range sits inside `today`'s year.
    pub fn label_range(&self, today: NaiveDate) -> String {
        let inside_current_year =
            self.start_date.year() == self.end_date.year() && self.end_date.year() == today.year();
        let format = if inside_current_year {
            "short"
        } else {
            "short_with_year"
        };
        i18n::t_or_with(
            "period.range",
            "%{start_date} – %{end_date}",
            &[
                ("start_date", &i18n::l_date(self.start_date, format)),
                ("end_date", &i18n::l_date(self.end_date, format)),
            ],
        )
    }
}

/// The raw request and user values `Periodable#set_period` reads.
#[derive(Debug, Clone, Copy, Default)]
pub struct PeriodParams<'a> {
    pub start_date: Option<&'a str>,
    pub end_date: Option<&'a str>,
    /// `params[:period]`.
    pub period: Option<&'a str>,
    /// `users.default_period`.
    pub default_period: Option<&'a str>,
}

/// The family facts a period depends on.
#[derive(Debug, Clone, Copy)]
pub struct PeriodContext {
    pub today: NaiveDate,
    pub month_start_day: u32,
    pub earliest_activity_date: Option<NaiveDate>,
    pub oldest_entry_date: Option<NaiveDate>,
}

impl Default for PeriodContext {
    fn default() -> Self {
        PeriodContext {
            today: NaiveDate::default(),
            month_start_day: 1,
            earliest_activity_date: None,
            oldest_entry_date: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PeriodSelection {
    pub period: Period,
    /// A valid `period` param is saved as the user's `default_period`.
    pub persist_default: Option<String>,
}

fn present(value: Option<&str>) -> Option<&str> {
    value.filter(|v| !v.trim().is_empty())
}

fn parse_date(text: &str) -> Option<NaiveDate> {
    [
        "%Y-%m-%d",
        "%Y/%m/%d",
        "%d-%m-%Y",
        "%d %b %Y",
        "%b %d, %Y",
        "%B %d, %Y",
    ]
    .iter()
    .find_map(|format| NaiveDate::parse_from_str(text.trim(), format).ok())
}

impl Period {
    /// Which period a request asks for: `start_date` and `end_date` together win (a bad or backwards
    /// range gives the last 30 days), then `period`, then the user's default; an unknown key gives the last 30 days.
    pub fn from_params(params: &PeriodParams, context: &PeriodContext) -> PeriodSelection {
        let last_30_days = || Period::from_key("last_30_days", context.today).expect("preset key");

        if let (Some(start), Some(end)) = (present(params.start_date), present(params.end_date)) {
            let custom = parse_date(start)
                .zip(parse_date(end))
                .and_then(|(start, end)| Period::custom(start, end).ok());
            return PeriodSelection {
                period: custom.unwrap_or_else(last_30_days),
                persist_default: None,
            };
        }

        let (key, persist_default) = match present(params.period) {
            Some(key) => (Some(key), Period::valid_key(key).then(|| key.to_string())),
            None => (present(params.default_period), None),
        };
        let period = match key {
            Some("current_month") => Some(Period::current_month_for(
                context.month_start_day,
                context.today,
            )),
            Some("last_month") => Some(Period::last_month_for(
                context.month_start_day,
                context.today,
            )),
            Some("all_time") => Some(Period::all_time(
                context.today,
                context.earliest_activity_date,
                context.oldest_entry_date,
            )),
            Some(key) => Period::from_key(key, context.today).ok(),
            None => None,
        };
        match period {
            Some(period) => PeriodSelection {
                period,
                persist_default,
            },
            // Sure raises InvalidKeyError after saving the param; an unknown key is never saved.
            None => PeriodSelection {
                period: last_30_days(),
                persist_default,
            },
        }
    }
}

impl PartialOrd for Period {
    fn partial_cmp(&self, other: &Period) -> Option<Ordering> {
        Some((self.start_date, self.end_date).cmp(&(other.start_date, other.end_date)))
    }
}

/// `families.month_start_day` must be 1 to 28.
pub fn valid_month_start_day(day: u32) -> bool {
    (1..=28).contains(&day)
}

pub fn uses_custom_month_start(month_start_day: u32) -> bool {
    month_start_day != 1
}

/// The first day of the family's month containing `date`.
pub fn custom_month_start_for(month_start_day: u32, date: NaiveDate) -> NaiveDate {
    if date.day() >= month_start_day {
        date.with_day(month_start_day)
            .expect("month_start_day is 1..=28")
    } else {
        months_ago(date, 1)
            .with_day(month_start_day)
            .expect("month_start_day is 1..=28")
    }
}

/// The day before the next custom month starts.
pub fn custom_month_end_for(month_start_day: u32, date: NaiveDate) -> NaiveDate {
    custom_month_start_for(month_start_day, date) + Months::new(1) - Days::new(1)
}

/// The family's current month as a custom period.
pub fn current_custom_month_period(month_start_day: u32, today: NaiveDate) -> Period {
    Period {
        key: None,
        start_date: custom_month_start_for(month_start_day, today),
        end_date: custom_month_end_for(month_start_day, today),
    }
}

/// "Today" in a family's time zone: an IANA name (`Europe/Rome`) or a Rails friendly name (`Rome`). A blank or unknown zone
/// falls back to UTC, the `Time.zone` of Sure's config (it never sets `config.time_zone`).
pub fn today_in(timezone: &str) -> NaiveDate {
    today_in_at(timezone, Utc::now())
}

pub fn today_in_at(timezone: &str, now: DateTime<Utc>) -> NaiveDate {
    match resolve_zone(timezone) {
        Some(zone) => now.with_timezone(&zone).date_naive(),
        None => now.date_naive(),
    }
}

/// `ActiveSupport::TimeZone[name]`: an IANA name, or one of Rails' friendly names
/// (`ActiveSupport::TimeZone::MAPPING`, in `data/time_zone_mapping.txt`).
pub fn resolve_zone(name: &str) -> Option<chrono_tz::Tz> {
    let name = name.trim();
    let iana = include_str!("../data/time_zone_mapping.txt")
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .find_map(|(friendly, iana)| (friendly == name).then_some(iana))
        .unwrap_or(name);
    iana.parse().ok()
}
