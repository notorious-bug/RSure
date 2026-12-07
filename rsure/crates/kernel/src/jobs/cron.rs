//! Five-field cron expressions (`minute hour day-of-month month day-of-week`), as in
//! `config/schedule.yml`: `*`, lists, ranges and steps. Like Vixie cron, a restricted day of month
//! and a restricted day of week match as alternatives.

use chrono::{DateTime, Datelike, Duration, NaiveDateTime, TimeZone, Timelike, Utc};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid cron expression {expression:?}: {reason}")]
pub struct CronError {
    pub expression: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cron {
    minutes: u64,
    hours: u64,
    days_of_month: u64,
    months: u64,
    days_of_week: u64,
    day_of_month_restricted: bool,
    day_of_week_restricted: bool,
}

impl Cron {
    pub fn parse(expression: &str) -> Result<Self, CronError> {
        let fail = |reason: String| CronError {
            expression: expression.to_string(),
            reason,
        };
        let fields: Vec<&str> = expression.split_whitespace().collect();
        let [minute, hour, day, month, weekday] = fields[..] else {
            return Err(fail(format!("expected 5 fields, found {}", fields.len())));
        };
        let minutes = field(minute, 0, 59).map_err(&fail)?;
        let hours = field(hour, 0, 23).map_err(&fail)?;
        let days_of_month = field(day, 1, 31).map_err(&fail)?;
        let months = field(month, 1, 12).map_err(&fail)?;
        // 7 is Sunday too.
        let mut days_of_week = field(weekday, 0, 7).map_err(&fail)?;
        if days_of_week & (1 << 7) != 0 {
            days_of_week = (days_of_week | 1) & !(1 << 7);
        }
        Ok(Self {
            minutes,
            hours,
            days_of_month,
            months,
            days_of_week,
            day_of_month_restricted: !day.starts_with('*'),
            day_of_week_restricted: !weekday.starts_with('*'),
        })
    }

    /// Whether the wall-clock minute (seconds ignored) is a fire time.
    pub fn matches(&self, local: NaiveDateTime) -> bool {
        let has = |set: u64, value: u32| set & (1 << value) != 0;
        let day_of_month = has(self.days_of_month, local.day());
        let day_of_week = has(self.days_of_week, local.weekday().num_days_from_sunday());
        let day = match (self.day_of_month_restricted, self.day_of_week_restricted) {
            (true, true) => day_of_month || day_of_week,
            (true, false) => day_of_month,
            (false, true) => day_of_week,
            (false, false) => true,
        };
        has(self.minutes, local.minute())
            && has(self.hours, local.hour())
            && has(self.months, local.month())
            && day
    }

    /// The fire times in `(after, until]`, read as wall-clock times in `tz`.
    pub fn fires_between<Z: TimeZone>(
        &self,
        tz: &Z,
        after: DateTime<Utc>,
        until: DateTime<Utc>,
    ) -> Vec<DateTime<Utc>> {
        let mut minute = after
            .with_second(0)
            .and_then(|t| t.with_nanosecond(0))
            .expect("a valid time")
            + Duration::minutes(1);
        let mut fires = Vec::new();
        while minute <= until {
            if self.matches(minute.with_timezone(tz).naive_local()) {
                fires.push(minute);
            }
            minute += Duration::minutes(1);
        }
        fires
    }
}

fn field(text: &str, min: u32, max: u32) -> Result<u64, String> {
    let mut set = 0u64;
    for item in text.split(',') {
        let (range, step) = match item.split_once('/') {
            Some((range, step)) => {
                let step: u32 = step
                    .parse()
                    .ok()
                    .filter(|s| *s > 0)
                    .ok_or_else(|| format!("bad step in {item:?}"))?;
                (range, step)
            }
            None => (item, 1),
        };
        let (from, to) = if range == "*" {
            (min, max)
        } else if let Some((from, to)) = range.split_once('-') {
            (number(from, min, max)?, number(to, min, max)?)
        } else {
            let value = number(range, min, max)?;
            // `5/10` runs from 5 to the end of the field, as in Vixie cron.
            (value, if item.contains('/') { max } else { value })
        };
        if from > to {
            return Err(format!("range {item:?} runs backwards"));
        }
        let mut value = from;
        while value <= to {
            set |= 1 << value;
            value += step;
        }
    }
    Ok(set)
}

fn number(text: &str, min: u32, max: u32) -> Result<u32, String> {
    text.parse::<u32>()
        .ok()
        .filter(|n| (min..=max).contains(n))
        .ok_or_else(|| format!("{text:?} is not a number from {min} to {max}"))
}
