//! Sure's `Series`: dated values with a trend per point, as charts consume them.

use std::fmt;

use chrono::NaiveDate;
use serde_json::{Value, json};

use super::trend::{Amount, Trend};
use crate::i18n;

#[derive(Debug, Clone, PartialEq)]
pub struct SeriesValue<T: Amount> {
    pub date: NaiveDate,
    pub date_formatted: String,
    pub value: T,
    pub trend: Trend<T>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeriesError(pub &'static str);

impl fmt::Display for SeriesError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for SeriesError {}

#[derive(Debug, Clone, PartialEq)]
pub struct Series<T: Amount> {
    start_date: NaiveDate,
    end_date: NaiveDate,
    interval: String,
    values: Vec<SeriesValue<T>>,
    favorable_direction: String,
}

impl<T: Amount> Series<T> {
    pub fn new(
        start_date: NaiveDate,
        end_date: NaiveDate,
        interval: &str,
        values: Vec<SeriesValue<T>>,
        favorable_direction: &str,
    ) -> Series<T> {
        Series {
            start_date,
            end_date,
            interval: interval.to_string(),
            values,
            favorable_direction: favorable_direction.to_string(),
        }
    }

    /// Formats a chart date with the family's `date_format` (a strftime pattern), or the locale's `long` format.
    pub fn format_date(date: NaiveDate, family_date_format: Option<&str>) -> String {
        i18n::l_date(
            date,
            family_date_format
                .filter(|f| !f.trim().is_empty())
                .unwrap_or("long"),
        )
    }

    /// Builds a series and its per-point trends from unordered `(date, value)` pairs.
    /// The first point has no previous value, which counts as zero.
    pub fn from_raw_values(
        mut values: Vec<(NaiveDate, T)>,
        interval: &str,
        family_date_format: Option<&str>,
    ) -> Result<Series<T>, SeriesError> {
        if values.len() < 2 {
            return Err(SeriesError("Must be an array of at least 2 values"));
        }
        values.sort_by_key(|(date, _)| *date);
        let (start_date, end_date) = (values[0].0, values[values.len() - 1].0);

        let mut previous: Option<T> = None;
        let points = values
            .into_iter()
            .map(|(date, value)| {
                let point = SeriesValue {
                    date,
                    date_formatted: Self::format_date(date, family_date_format),
                    value,
                    trend: Trend::new(value, previous, None),
                };
                previous = Some(value);
                point
            })
            .collect();
        Ok(Series::new(start_date, end_date, interval, points, "up"))
    }

    /// The first point has nothing before it, so `from_raw_values` measures it against zero, which
    /// a tooltip would show as a gain of the whole value. This reads it as no change.
    pub fn flatten_first_trend(&mut self) {
        let direction = self.favorable_direction.clone();
        if let Some(first) = self.values.first_mut() {
            first.trend = Trend::new(first.value, Some(first.value), Some(&direction));
        }
    }

    pub fn start_date(&self) -> NaiveDate {
        self.start_date
    }

    pub fn end_date(&self) -> NaiveDate {
        self.end_date
    }

    pub fn interval(&self) -> &str {
        &self.interval
    }

    pub fn values(&self) -> &[SeriesValue<T>] {
        &self.values
    }

    pub fn favorable_direction(&self) -> &str {
        &self.favorable_direction
    }

    /// Rounded like the serialized values: this trend is only ever rendered next to them, so a
    /// change between two amounts that print identically has to read as no change here too.
    pub fn trend(&self) -> Option<Trend<T>> {
        let (first, last) = (self.values.first()?, self.values.last()?);
        Some(Trend::new(
            last.value.for_display(),
            Some(first.value.for_display()),
            Some(&self.favorable_direction),
        ))
    }

    /// The values as a chart draws them, rounded at the currency's display precision: a sub-unit
    /// residue would otherwise plot as a visible move between two points that print the same.
    pub fn display_values(&self) -> Vec<SeriesValue<T>> {
        self.values
            .iter()
            .map(|point| SeriesValue {
                date: point.date,
                date_formatted: point.date_formatted.clone(),
                value: point.value.for_display(),
                trend: Trend::new(
                    point.trend.current().for_display(),
                    Some(point.trend.previous().for_display()),
                    Some(point.trend.favorable_direction().as_str()),
                ),
            })
            .collect()
    }

    pub fn as_json(&self) -> Value {
        json!({
            "start_date": self.start_date.to_string(),
            "end_date": self.end_date.to_string(),
            "interval": self.interval,
            "trend": self.trend().map(|trend| trend.as_json()),
            "values": self.display_values().iter().map(|point| json!({
                "date": point.date.to_string(),
                "date_formatted": point.date_formatted,
                "value": point.value.as_json(),
                "trend": point.trend.as_json(),
            })).collect::<Vec<_>>(),
        })
    }
}
