use chrono::{Datelike, Days, Months, NaiveDate};
use kernel::period::{Period, PeriodRangeError};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PeriodType {
    Monthly,
    Quarterly,
    Ytd,
    LastSixMonths,
    LastTwelveMonths,
    AllTime,
    Custom,
}

impl PeriodType {
    pub(crate) const ALL: [Self; 7] = [
        Self::Monthly,
        Self::Quarterly,
        Self::Ytd,
        Self::LastSixMonths,
        Self::LastTwelveMonths,
        Self::AllTime,
        Self::Custom,
    ];

    pub(crate) fn parse(value: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|period| period.key() == value)
            .unwrap_or(Self::Monthly)
    }

    pub(crate) fn key(self) -> &'static str {
        match self {
            Self::Monthly => "monthly",
            Self::Quarterly => "quarterly",
            Self::Ytd => "ytd",
            Self::LastSixMonths => "last_6_months",
            Self::LastTwelveMonths => "last_12_months",
            Self::AllTime => "all_time",
            Self::Custom => "custom",
        }
    }

    pub(crate) fn label(self, period: &Period, today: NaiveDate) -> String {
        use kernel::i18n::l_date as l;
        use ui::i18n::t_with;
        let start = period.start_date();
        let end = period.end_date();
        let year = start.year().to_string();
        let key = "reports.index.period_label";
        match self {
            Self::Monthly => l(start, "month_year"),
            Self::Quarterly => t_with(
                &format!("{key}.quarterly"),
                &[("quarter", &quarter(start).to_string()), ("year", &year)],
            ),
            Self::Ytd if start.year() == today.year() => {
                t_with(&format!("{key}.ytd"), &[("year", &year)])
            }
            Self::Ytd => t_with(&format!("{key}.past_year"), &[("year", &year)]),
            Self::Custom => format!(
                "{} – {}",
                l(start, "short_month_year"),
                l(end, "short_month_year")
            ),
            _ => t_with(
                &format!("{key}.{}", self.key()),
                &[
                    ("start", &l(start, "short_month_year")),
                    ("end", &l(end, "short_month_year")),
                ],
            ),
        }
    }

    pub(crate) fn resolve(
        self,
        today: NaiveDate,
        start: Option<NaiveDate>,
        end: Option<NaiveDate>,
        earliest: Option<NaiveDate>,
    ) -> Result<ReportPeriod, PeriodRangeError> {
        let start = start.unwrap_or_else(|| match self {
            Self::Monthly => month_start(today),
            Self::Quarterly => quarter_start(today),
            Self::Ytd => year_start(today.year()),
            Self::LastSixMonths => month_start(today) - Months::new(5),
            Self::LastTwelveMonths => month_start(today) - Months::new(11),
            Self::AllTime => earliest.unwrap_or_else(|| month_start(today)),
            Self::Custom => today - Months::new(1),
        });
        let end = end.unwrap_or_else(|| match self {
            Self::Monthly | Self::LastSixMonths | Self::LastTwelveMonths => month_end(today),
            Self::Quarterly => span_end(quarter_start(today), 3),
            Self::Ytd | Self::AllTime | Self::Custom => today,
        });
        let (start, end, swapped) = if start > end {
            (end, start, true)
        } else {
            (start, end, false)
        };

        let previous_end = start.pred_opt().ok_or(PeriodRangeError)?;
        let duration = (end - start).num_days().unsigned_abs();
        let previous_start = previous_end
            .checked_sub_days(Days::new(duration))
            .ok_or(PeriodRangeError)?;
        Ok(ReportPeriod {
            period: Period::custom(start, end)?,
            previous: Period::custom(previous_start, previous_end)?,
            swapped,
        })
    }

    pub(crate) fn navigation(self, period: &Period, today: NaiveDate) -> Option<Navigation> {
        let start = period.start_date();
        let end = period.end_date();
        let (previous, next, at_latest) = match self {
            Self::Monthly => (
                month_start(start).checked_sub_months(Months::new(1))?,
                month_start(start).checked_add_months(Months::new(1))?,
                month_start(start) >= month_start(today),
            ),
            Self::Quarterly => (
                quarter_start(start).checked_sub_months(Months::new(3))?,
                quarter_start(end).checked_add_months(Months::new(3))?,
                quarter_start(start) >= quarter_start(today),
            ),
            Self::Ytd => (
                year_start(start.year() - 1),
                year_start(start.year() + 1),
                start.year() >= today.year(),
            ),
            Self::LastSixMonths | Self::LastTwelveMonths => {
                let months = self.months();
                let previous = month_start(start).checked_sub_months(Months::new(months))?;
                let candidate = month_start(start).checked_add_months(Months::new(months))?;
                let next =
                    if candidate.checked_add_months(Months::new(months))? >= month_start(today) {
                        month_start(today).checked_sub_months(Months::new(months - 1))?
                    } else {
                        candidate
                    };
                (previous, next, end >= month_end(today))
            }
            Self::AllTime | Self::Custom => return None,
        };
        let next_end = if self == Self::Ytd && next.year() == today.year() {
            today
        } else {
            checked_span_end(next, self.months())?
        };
        Some(Navigation {
            previous: (previous, checked_span_end(previous, self.months())?),
            next: (!at_latest).then_some((next, next_end)),
        })
    }

    fn months(self) -> u32 {
        match self {
            Self::Quarterly => 3,
            Self::LastSixMonths => 6,
            Self::LastTwelveMonths | Self::Ytd => 12,
            _ => 1,
        }
    }
}

#[derive(Debug)]
pub(crate) struct ReportPeriod {
    pub(crate) period: Period,
    pub(crate) previous: Period,
    pub(crate) swapped: bool,
}

#[derive(Debug)]
pub(crate) struct Navigation {
    pub(crate) previous: (NaiveDate, NaiveDate),
    pub(crate) next: Option<(NaiveDate, NaiveDate)>,
}

pub(crate) fn parse_date(value: &str) -> Option<NaiveDate> {
    let date = value.trim().parse::<NaiveDate>().ok()?;
    (1..=9999).contains(&date.year()).then_some(date)
}

pub(crate) fn month_start(date: NaiveDate) -> NaiveDate {
    date.with_day(1).expect("every month has a first day")
}

pub(crate) fn month_end(date: NaiveDate) -> NaiveDate {
    span_end(month_start(date), 1)
}

pub(crate) fn year_start(year: i32) -> NaiveDate {
    NaiveDate::from_ymd_opt(year, 1, 1).expect("report year is in range")
}

pub(crate) fn quarter(date: NaiveDate) -> u32 {
    date.month0() / 3 + 1
}

pub(crate) fn quarter_start(date: NaiveDate) -> NaiveDate {
    year_start(date.year()) + Months::new((quarter(date) - 1) * 3)
}

pub(crate) fn span_end(start: NaiveDate, months: u32) -> NaiveDate {
    checked_span_end(start, months).expect("report period is in range")
}

fn checked_span_end(start: NaiveDate, months: u32) -> Option<NaiveDate> {
    start.checked_add_months(Months::new(months))?.pred_opt()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(value: &str) -> NaiveDate {
        parse_date(value).expect("valid test date")
    }

    #[test]
    fn report_period_presets_match_sure_calendar_boundaries() {
        let today = date("2026-08-14");
        let earliest = date("2019-04-15");
        for (kind, start, end) in [
            (PeriodType::Monthly, "2026-08-01", "2026-08-31"),
            (PeriodType::Quarterly, "2026-07-01", "2026-09-30"),
            (PeriodType::Ytd, "2026-01-01", "2026-08-14"),
            (PeriodType::LastSixMonths, "2026-03-01", "2026-08-31"),
            (PeriodType::LastTwelveMonths, "2025-09-01", "2026-08-31"),
            (PeriodType::AllTime, "2019-04-15", "2026-08-14"),
            (PeriodType::Custom, "2026-07-14", "2026-08-14"),
        ] {
            let period = kind
                .resolve(today, None, None, Some(earliest))
                .expect("valid preset")
                .period;
            assert_eq!(
                (period.start_date(), period.end_date()),
                (date(start), date(end)),
                "{kind:?}"
            );
        }
    }

    #[test]
    fn reversed_dates_are_swapped_and_previous_range_has_equal_length() {
        let period = PeriodType::Custom
            .resolve(
                date("2026-08-14"),
                Some(date("2026-06-03")),
                Some(date("2026-06-01")),
                None,
            )
            .expect("valid custom period");
        assert!(period.swapped);
        assert_eq!(period.period.start_date(), date("2026-06-01"));
        assert_eq!(period.period.end_date(), date("2026-06-03"));
        assert_eq!(period.previous.start_date(), date("2026-05-29"));
        assert_eq!(period.previous.end_date(), date("2026-05-31"));
    }

    #[test]
    fn ytd_links_to_today_in_the_current_year_and_has_no_next_period() {
        let today = date("2026-08-14");
        let previous_year =
            Period::custom(date("2025-01-01"), date("2025-12-31")).expect("valid year");
        let navigation = PeriodType::Ytd
            .navigation(&previous_year, today)
            .expect("navigable year");
        assert_eq!(navigation.next, Some((date("2026-01-01"), today)));
        let current = PeriodType::Ytd
            .resolve(today, None, None, None)
            .expect("valid year");
        assert!(
            PeriodType::Ytd
                .navigation(&current.period, today)
                .expect("navigable year")
                .next
                .is_none()
        );
    }
}
