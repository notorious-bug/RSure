//! `LanguagesHelper#timezone_options`: one `<option>` row per IANA zone, labelled with its standard
//! offset.

use std::sync::OnceLock;

use chrono::{TimeZone, Utc};
use chrono_tz::{OffsetComponents, Tz};

/// tzdata renamed these zones but Rails still maps to the old spelling.
pub const RENAMED_TIMEZONES: &[(&str, &str)] = &[
    ("Europe/Kiev", "Europe/Kyiv"),
    ("Asia/Rangoon", "Asia/Yangon"),
];

/// TZInfo's country zones plus the zones Rails offers, each with its standard offset in seconds, as
/// Sure's tzdata has them. Fixed here so the list does not drift with the tzdata of this build.
const IDENTIFIERS: &str = include_str!("data/timezone_identifiers.txt");

#[derive(Clone, Debug, PartialEq, Eq)]
struct Row {
    identifier: String,
    offset: i32,
    label: String,
}

/// The standard (base) offset of a zone outside the list, from the tzdata this build ships.
fn standard_offset(identifier: &str) -> Option<i32> {
    let zone: Tz = identifier.parse().ok()?;
    let offset = zone.offset_from_utc_datetime(&Utc::now().naive_utc());
    Some(offset.base_utc_offset().num_seconds() as i32)
}

/// `ActiveSupport::TimeZone.seconds_to_utc_offset`: `+03:00`.
fn utc_offset(seconds: i32) -> String {
    let sign = if seconds < 0 { '-' } else { '+' };
    let seconds = seconds.abs();
    format!("{sign}{:02}:{:02}", seconds / 3600, seconds % 3600 / 60)
}

fn row(identifier: &str, offset: i32) -> Row {
    Row {
        identifier: identifier.into(),
        offset,
        label: format!("({}) {}", utc_offset(offset), identifier.replace('_', " ")),
    }
}

fn renamed(old: &str) -> Option<&'static str> {
    RENAMED_TIMEZONES
        .iter()
        .find(|(o, _)| *o == old)
        .map(|(_, new)| *new)
}

fn rows() -> &'static [Row] {
    static ROWS: OnceLock<Vec<Row>> = OnceLock::new();
    ROWS.get_or_init(|| {
        let zones: Vec<(&str, i32)> = IDENTIFIERS
            .lines()
            .filter_map(|line| {
                let (id, offset) = line.split_once('\t')?;
                Some((id, offset.parse().ok()?))
            })
            .collect();
        let mut rows: Vec<Row> = zones
            .iter()
            .filter(|(id, _)| !renamed(id).is_some_and(|new| zones.iter().any(|(z, _)| *z == new)))
            .map(|(id, offset)| row(id, *offset))
            .collect();
        rows.sort_by(|a, b| (a.offset, &a.identifier).cmp(&(b.offset, &b.identifier)));
        rows
    })
}

/// `(label, identifier)` pairs sorted by offset. A saved identifier outside the list (such as an
/// old spelling) is added, in place of its renamed zone, so it stays selected; an unknown one is
/// ignored.
pub fn timezone_options(current: Option<&str>) -> Vec<(String, String)> {
    let mut rows = rows().to_vec();
    if let Some(current) = current.filter(|c| !c.is_empty())
        && !rows.iter().any(|r| r.identifier == current)
        && let Some(offset) = standard_offset(current)
    {
        let replaced = renamed(current);
        rows.retain(|r| Some(r.identifier.as_str()) != replaced);
        rows.push(row(current, offset));
        rows.sort_by(|a, b| (a.offset, &a.identifier).cmp(&(b.offset, &b.identifier)));
    }
    rows.into_iter().map(|r| (r.label, r.identifier)).collect()
}
