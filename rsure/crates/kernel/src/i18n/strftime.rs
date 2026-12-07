//! Ruby's `strftime` with Rails-i18n's translated names for `%a %A %b %B %p %P`.

use chrono::{Datelike, NaiveDate, NaiveDateTime, NaiveTime, Timelike};

/// Translated names for one locale. Months are 1-based in `month_names`, as in the YAML (index 0 is nil).
pub(super) struct Names {
    pub day_names: Vec<String>,
    pub abbr_day_names: Vec<String>,
    pub month_names: Vec<String>,
    pub abbr_month_names: Vec<String>,
    pub am: String,
    pub pm: String,
}

pub(super) fn format_date(pattern: &str, date: NaiveDate, names: &Names) -> String {
    format(pattern, date.and_time(NaiveTime::MIN), names)
}

pub(super) fn format(pattern: &str, at: NaiveDateTime, names: &Names) -> String {
    let mut out = String::new();
    let mut chars = pattern.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        let mut flags = String::new();
        while let Some(&f) = chars.peek() {
            if "-_0^#".contains(f) {
                flags.push(f);
                chars.next();
            } else {
                break;
            }
        }
        let mut width = String::new();
        while let Some(&d) = chars.peek() {
            if d.is_ascii_digit() {
                width.push(d);
                chars.next();
            } else {
                break;
            }
        }
        let Some(conv) = chars.next() else {
            out.push('%');
            out.push_str(&flags);
            out.push_str(&width);
            break;
        };
        let width: Option<usize> = width.parse().ok();
        match directive(conv, at, names) {
            Some(Piece::Text(text)) => {
                let text = if flags.contains('^') {
                    text.to_uppercase()
                } else {
                    text
                };
                out.push_str(&pad(&text, ' ', width));
            }
            Some(Piece::Number(n, default_width, default_pad)) => {
                let (fill, w) = if flags.contains('-') {
                    ('0', None)
                } else if flags.contains('_') {
                    (' ', width.or(Some(default_width)))
                } else if flags.contains('0') {
                    ('0', width.or(Some(default_width)))
                } else {
                    (default_pad, width.or(Some(default_width)))
                };
                out.push_str(&pad(&n.to_string(), fill, w));
            }
            Some(Piece::Expand(sub)) => out.push_str(&format(sub, at, names)),
            None => {
                out.push('%');
                out.push_str(&flags);
                out.push_str(&width.map(|w| w.to_string()).unwrap_or_default());
                out.push(conv);
            }
        }
    }
    out
}

enum Piece {
    Text(String),
    /// Value, default width, default fill.
    Number(i64, usize, char),
    Expand(&'static str),
}

fn pad(text: &str, fill: char, width: Option<usize>) -> String {
    let len = text.chars().count();
    match width {
        Some(w) if w > len => {
            let mut s: String = std::iter::repeat_n(fill, w - len).collect();
            if fill == '0' && text.starts_with('-') {
                return format!("-{}{}", s, &text[1..]);
            }
            s.push_str(text);
            s
        }
        _ => text.to_string(),
    }
}

fn directive(conv: char, at: NaiveDateTime, names: &Names) -> Option<Piece> {
    let name = |list: &[String], index: usize| list.get(index).cloned().unwrap_or_default();
    let hour12 = match at.hour() % 12 {
        0 => 12,
        h => h,
    };
    Some(match conv {
        'Y' => Piece::Number(at.year() as i64, 1, '0'),
        'C' => Piece::Number((at.year() / 100) as i64, 2, '0'),
        'y' => Piece::Number((at.year().rem_euclid(100)) as i64, 2, '0'),
        'm' => Piece::Number(at.month() as i64, 2, '0'),
        'd' => Piece::Number(at.day() as i64, 2, '0'),
        'e' => Piece::Number(at.day() as i64, 2, ' '),
        'j' => Piece::Number(at.ordinal() as i64, 3, '0'),
        'H' => Piece::Number(at.hour() as i64, 2, '0'),
        'k' => Piece::Number(at.hour() as i64, 2, ' '),
        'I' => Piece::Number(hour12 as i64, 2, '0'),
        'l' => Piece::Number(hour12 as i64, 2, ' '),
        'M' => Piece::Number(at.minute() as i64, 2, '0'),
        'S' => Piece::Number(at.second() as i64, 2, '0'),
        'L' => Piece::Number((at.nanosecond() / 1_000_000) as i64, 3, '0'),
        'N' => Piece::Number(at.nanosecond() as i64, 9, '0'),
        'u' => Piece::Number(at.weekday().number_from_monday() as i64, 1, '0'),
        'w' => Piece::Number(at.weekday().num_days_from_sunday() as i64, 1, '0'),
        's' => Piece::Number(at.and_utc().timestamp(), 1, '0'),
        'A' => Piece::Text(name(
            &names.day_names,
            at.weekday().num_days_from_sunday() as usize,
        )),
        'a' => Piece::Text(name(
            &names.abbr_day_names,
            at.weekday().num_days_from_sunday() as usize,
        )),
        'B' => Piece::Text(name(&names.month_names, at.month() as usize)),
        'b' | 'h' => Piece::Text(name(&names.abbr_month_names, at.month() as usize)),
        'p' => Piece::Text(if at.hour() < 12 { &names.am } else { &names.pm }.to_uppercase()),
        'P' => Piece::Text(if at.hour() < 12 { &names.am } else { &names.pm }.to_lowercase()),
        'z' => Piece::Text("+0000".into()),
        'Z' => Piece::Text("UTC".into()),
        'F' => Piece::Expand("%Y-%m-%d"),
        'T' | 'X' => Piece::Expand("%H:%M:%S"),
        'R' => Piece::Expand("%H:%M"),
        'D' | 'x' => Piece::Expand("%m/%d/%y"),
        'c' => Piece::Expand("%a %b %e %H:%M:%S %Y"),
        'n' => Piece::Text("\n".into()),
        't' => Piece::Text("\t".into()),
        '%' => Piece::Text("%".into()),
        _ => return None,
    })
}
