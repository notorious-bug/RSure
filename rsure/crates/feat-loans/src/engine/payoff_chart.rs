//! Sure: app/models/loan/payoff_chart.rb
//!
//! The series the loan balance chart draws and the figures its accessible description quotes. The
//! payload is the JSON the `loan_payoff_chart_controller` reads: [`PayoffChartPayload`] serializes to
//! Sure's keys, in Sure's order. The recorded series is read from the ledger, so building the payload
//! takes a database handle; `as_of`, the window and the locale are arguments.

use std::fmt::Display;
use std::iter;

use chrono::{Duration, NaiveDate};
use engine_balances::chart::ChartError;
use engine_balances::chartable;
use engine_balances::normalizer::View;
use kernel::db::Db;
use kernel::i18n::{self, l_date_in, t_in, t_in_with};
use kernel::money::{Money, round};
use kernel::period::Period;
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use serde::{Serialize, Serializer};
use uuid::Uuid;

use crate::engine::amortization_math::ArgumentError;
use crate::engine::amortization_schedule::{AmortizationSchedule, Payment};
use crate::engine::payoff_projection::PayoffProjection;
use crate::loan::Loan;

/// Sure's `PayoffChart::SERIES`: the series every payload has, before the optional extra.
pub const SERIES: [&str; 3] = ["actual", "scheduled", "projected"];

/// Sure's `PayoffChart::WINDOW_KEYS`: the shared period keys the loan chart offers as windows.
pub const WINDOW_KEYS: [&str; 7] = [
    "current_month",
    "last_90_days",
    "current_year",
    "last_365_days",
    "last_5_years",
    "last_10_years",
    "all_time",
];

/// Sure's `PayoffChart::FIRST_AND_FINAL_YEAR_MINIMUM`: under this many payments the first and final
/// years would overlap, so the description quotes one share for all of them.
const FIRST_AND_FINAL_YEAR_MINIMUM: usize = 24;

const ISO_DATE: &str = "%Y-%m-%d";

/// The period a loan chart is drawn over: Sure's `Period`, reduced to what the chart reads (its key,
/// which decides whether it is a window, and its dates).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChartPeriod {
    key: Option<String>,
    start_date: NaiveDate,
    end_date: NaiveDate,
}

impl ChartPeriod {
    /// Sure's `Period.new(key:, start_date:, end_date:)`.
    pub fn new(key: Option<&str>, start_date: NaiveDate, end_date: NaiveDate) -> Self {
        Self {
            key: key.map(str::to_string),
            start_date,
            end_date,
        }
    }

    /// No key, "All", and any key the loan chart does not offer mean the whole life. The picker's
    /// choice is shared with every account, so a saved key can be one this chart has no window for.
    fn is_whole_life(&self) -> bool {
        match self.key.as_deref() {
            None => true,
            Some(key) => key == "all_time" || !WINDOW_KEYS.contains(&key),
        }
    }
}

impl From<&Period> for ChartPeriod {
    fn from(period: &Period) -> Self {
        Self {
            key: period.key().map(str::to_string),
            start_date: period.start_date(),
            end_date: period.end_date(),
        }
    }
}

/// Sure's `PayoffChart.window_options`: `(key, label)` pairs for the period picker, under the shared
/// periods' short labels. `today` anchors the preset, which the label does not depend on.
pub fn window_options(today: NaiveDate) -> Vec<(&'static str, String)> {
    WINDOW_KEYS
        .iter()
        .map(|key| {
            let period = Period::from_key(key, today).expect("a loan window is a period key");
            (*key, period.label_short())
        })
        .collect()
}

/// One point of a series: a date and the balance on it. The scheduled payments also carry the split
/// the tooltip shows; the opening point and the other series do not.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Point {
    #[serde(serialize_with = "serialize_date")]
    pub date: NaiveDate,
    pub balance: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub principal: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interest: Option<f64>,
}

impl Point {
    fn balance(date: NaiveDate, balance: Decimal) -> Self {
        Self {
            date,
            balance: to_f64(balance),
            principal: None,
            interest: None,
        }
    }
}

/// The legend and tooltip names. Keys are in Sure's order; `extra` is there only with an extra
/// projection.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Labels {
    pub actual: String,
    pub scheduled: String,
    pub projected: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extra: Option<String>,
    pub principal: String,
    pub interest: String,
    pub interest_share: String,
    pub principal_share: String,
    pub today: String,
    pub interactive_chart: String,
}

/// Sure's `PayoffChart#payload`. Field order is the JSON key order the chart and the tests read.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PayoffChartPayload {
    #[serde(serialize_with = "serialize_date")]
    pub today: NaiveDate,
    pub locale: String,
    pub currency: String,
    pub currency_precision: u32,
    #[serde(serialize_with = "serialize_date")]
    pub domain_start: NaiveDate,
    #[serde(serialize_with = "serialize_date")]
    pub domain_end: NaiveDate,
    pub actual: Vec<Point>,
    pub scheduled: Vec<Point>,
    pub projected: Vec<Point>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extra: Option<Vec<Point>>,
    pub visible: Vec<&'static str>,
    #[serde(serialize_with = "serialize_optional_date")]
    pub scheduled_payoff_date: Option<NaiveDate>,
    #[serde(serialize_with = "serialize_optional_date")]
    pub projected_payoff_date: Option<NaiveDate>,
    /// Present only with an extra projection; the inner `None` is an extra that does not clear the loan.
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "serialize_extra_payoff_date"
    )]
    pub extra_payoff_date: Option<Option<NaiveDate>>,
    pub months_saved: Option<i64>,
    pub interest_saved: Option<f64>,
    pub balloon: Option<f64>,
    pub labels: Labels,
    pub aria_description: String,
}

/// Why a payoff chart payload cannot be built.
#[derive(Debug, thiserror::Error)]
pub enum PayoffChartError {
    #[error(transparent)]
    Projection(#[from] ArgumentError),
    #[error(transparent)]
    Balances(#[from] ChartError),
    #[error(transparent)]
    Db(#[from] sqlx::Error),
}

/// Sure's `Loan::PayoffChart`. The projections are built here when the caller does not pass them; a
/// caller that also shows the forecast passes its own, which must be the loan's projection for `as_of`.
#[derive(Debug, Clone, Copy)]
pub struct PayoffChart<'a> {
    loan: &'a Loan,
    as_of: NaiveDate,
    locale: &'a str,
    window: Option<&'a ChartPeriod>,
    projection: Option<&'a PayoffProjection<'a>>,
    extra_projection: Option<&'a PayoffProjection<'a>>,
}

impl<'a> PayoffChart<'a> {
    pub fn new(loan: &'a Loan, as_of: NaiveDate, locale: &'a str) -> Self {
        Self {
            loan,
            as_of,
            locale,
            window: None,
            projection: None,
            extra_projection: None,
        }
    }

    pub fn with_period(mut self, window: &'a ChartPeriod) -> Self {
        self.window = Some(window);
        self
    }

    pub fn with_projection(mut self, projection: &'a PayoffProjection<'a>) -> Self {
        self.projection = Some(projection);
        self
    }

    /// Adds the `extra` series: the same loan and `as_of` with an extra amount on every repayment.
    pub fn with_extra_projection(mut self, extra: &'a PayoffProjection<'a>) -> Self {
        self.extra_projection = Some(extra);
        self
    }

    /// `None` when there is nothing to draw. The page then falls back to the plain balance chart.
    pub async fn payload(&self, db: &Db) -> Result<Option<PayoffChartPayload>, PayoffChartError> {
        i18n::ensure_loaded();
        let schedule = match self.loan.amortization_schedule() {
            Some(schedule) if !schedule.payments().is_empty() => schedule,
            _ => return Ok(None),
        };
        let own_projection;
        let projection = match self.projection {
            Some(projection) => projection,
            None => {
                own_projection = self.loan.payoff_projection(self.as_of, None, "monthly")?;
                &own_projection
            }
        };
        let account = self
            .loan
            .account
            .as_ref()
            .expect("a loan's chart reads its account");
        let origination = self
            .loan
            .origination_date()
            .expect("an amortised loan has an origination date");
        let domain = self.domain(origination, &schedule, projection);

        let actual = self.actual_series(db, account.id, domain).await?;
        let series = Series {
            actual,
            scheduled: scheduled_series(&schedule, origination),
            projected: projection_series(projection, self.as_of),
            extra: self
                .extra_projection
                .map(|extra| projection_series(extra, self.as_of)),
        };

        let visible = series
            .named()
            .into_iter()
            .filter(|(_, points)| is_visible(points, domain))
            .map(|(name, _)| name)
            .collect();
        let converged = projection.converged();
        let currency = account.currency.clone();
        let currency_precision = Money::new(Decimal::ZERO, &currency)
            .currency()
            .default_precision;

        Ok(Some(PayoffChartPayload {
            today: self.as_of,
            locale: self.locale.to_string(),
            currency_precision,
            domain_start: domain.start,
            domain_end: domain.end,
            visible,
            scheduled_payoff_date: schedule.payoff_date(),
            projected_payoff_date: projection.payoff_date(),
            extra_payoff_date: self.extra_projection.map(|extra| extra.payoff_date()),
            months_saved: converged.then(|| projection.months_saved()),
            interest_saved: converged.then(|| to_f64(projection.interest_saved().amount())),
            balloon: (projection.applicable() && !converged)
                .then(|| to_f64(projection.balloon_amount().amount())),
            labels: self.labels(series.extra.is_some()),
            aria_description: self.aria_description(&schedule, projection, &series, domain),
            currency,
            actual: series.actual,
            scheduled: series.scheduled,
            projected: series.projected,
            extra: series.extra,
        }))
    }

    /// Sure's `domain_start` and `domain_end`. The whole life reaches every line; a window ends where
    /// the period does, but never before it opens, and never before origination.
    fn domain(
        &self,
        origination: NaiveDate,
        schedule: &AmortizationSchedule,
        projection: &PayoffProjection<'_>,
    ) -> Domain {
        let whole_life_end = [
            schedule.payoff_date(),
            projection.payoff_date(),
            Some(self.as_of),
        ]
        .into_iter()
        .flatten()
        .max()
        .expect("as_of is always present");
        match self.window {
            Some(window) if !window.is_whole_life() => {
                let start = window.start_date.max(origination);
                let end = window
                    .end_date
                    .min(whole_life_end)
                    .max(start + Duration::days(1));
                Domain { start, end }
            }
            _ => Domain {
                start: origination,
                end: whole_life_end,
            },
        }
    }

    /// The recorded balances inside the domain and no later than today. Nothing before the first
    /// balance: the series builder carries the last observation forward, and a flat lead-in would read
    /// as a balance that was not there.
    async fn actual_series(
        &self,
        db: &Db,
        account_id: Uuid,
        domain: Domain,
    ) -> Result<Vec<Point>, PayoffChartError> {
        let first_balance: Option<NaiveDate> =
            sqlx::query_scalar("SELECT MIN(date) FROM balances WHERE account_id = $1")
                .bind(account_id)
                .fetch_one(db)
                .await?;
        let Some(first_balance) = first_balance else {
            return Ok(Vec::new());
        };
        let from = domain.start.max(first_balance);
        let to = domain.end.min(self.as_of);
        if from > to {
            return Ok(Vec::new());
        }
        let period = Period::custom(from, to).expect("the window starts no later than it ends");
        let series =
            chartable::balance_series(db, account_id, &period, View::Balance, None).await?;
        Ok(series
            .values()
            .iter()
            .map(|value| Point::balance(value.date, value.value.amount()))
            .collect())
    }

    fn labels(&self, has_extra: bool) -> Labels {
        let chart = |key: &str| t_in(self.locale, &format!("UI.account.chart.loan.{key}"));
        Labels {
            actual: chart("actual"),
            scheduled: chart("scheduled"),
            projected: chart("projected"),
            extra: has_extra.then(|| chart("extra")),
            principal: t_in(self.locale, "loans.tabs.schedule.principal"),
            interest: t_in(self.locale, "loans.tabs.schedule.interest"),
            interest_share: chart("interest_share"),
            principal_share: chart("principal_share"),
            today: chart("today"),
            interactive_chart: chart("interactive_chart"),
        }
    }

    /// Names every series the chart draws, with its payoff date, the shading under the scheduled line
    /// in words when it is drawn, and the split the tooltip adds when it can reach one.
    fn aria_description(
        &self,
        schedule: &AmortizationSchedule,
        projection: &PayoffProjection<'_>,
        series: &Series,
        domain: Domain,
    ) -> String {
        let locale = self.locale;
        let no_payoff = t_in(locale, "UI.account.chart.loan.no_payoff");
        let current_balance = projection.current_balance().format();
        let scheduled_payoff = long_date(
            locale,
            schedule.payoff_date(),
            t_in(locale, "loans.tabs.overview.unknown"),
        );
        let projected_payoff = long_date(locale, projection.payoff_date(), no_payoff.clone());
        let mut description = t_in_with(
            locale,
            "UI.account.chart.loan.aria_description",
            &[
                ("current_balance", &current_balance as &dyn Display),
                ("scheduled_payoff_date", &scheduled_payoff as &dyn Display),
                ("projected_payoff_date", &projected_payoff as &dyn Display),
            ],
        );

        if let Some(extra) = self.extra_projection {
            let date = long_date(locale, extra.payoff_date(), no_payoff);
            let sentence = t_in_with(
                locale,
                "UI.account.chart.loan.aria_extra_payoff",
                &[("date", &date as &dyn Display)],
            );
            description = format!("{description} {sentence}");
        }

        if let Some(first) = series
            .actual
            .first()
            .filter(|first| first.date > domain.start)
        {
            let date = l_date_in(locale, first.date, "long");
            let sentence = t_in_with(
                locale,
                "UI.account.chart.loan.aria_actual_history_starts",
                &[("date", &date as &dyn Display)],
            );
            description = format!("{description} {sentence}");
        }

        if is_visible(&series.scheduled, domain) {
            let sentence = interest_share_sentence(locale, schedule);
            description = format!("{description} {sentence}");
        }

        // The tooltip's split of each scheduled payment is drawn nowhere else, so the description says
        // it is there whenever the tooltip can reach one.
        if split_reachable(series, domain) {
            let principal = t_in(locale, "loans.tabs.schedule.principal");
            let interest = t_in(locale, "loans.tabs.schedule.interest");
            let sentence = t_in_with(
                locale,
                "UI.account.chart.loan.aria_composition",
                &[
                    ("principal", &principal as &dyn Display),
                    ("interest", &interest as &dyn Display),
                ],
            );
            description = format!("{description} {sentence}");
        }

        description
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Domain {
    start: NaiveDate,
    end: NaiveDate,
}

impl Domain {
    fn contains(self, date: NaiveDate) -> bool {
        self.start <= date && date <= self.end
    }
}

/// The three series, and the extra when there is one, held until the payload is assembled.
struct Series {
    actual: Vec<Point>,
    scheduled: Vec<Point>,
    projected: Vec<Point>,
    extra: Option<Vec<Point>>,
}

impl Series {
    fn named(&self) -> Vec<(&'static str, &[Point])> {
        let mut named = vec![
            ("actual", self.actual.as_slice()),
            ("scheduled", self.scheduled.as_slice()),
            ("projected", self.projected.as_slice()),
        ];
        if let Some(extra) = &self.extra {
            named.push(("extra", extra.as_slice()));
        }
        named
    }
}

/// The original contract: opens at origination with the full principal, then one point per payment.
/// Starting at the first payment would omit the amount borrowed.
fn scheduled_series(schedule: &AmortizationSchedule, origination: NaiveDate) -> Vec<Point> {
    let rows = schedule.payments();
    if rows.is_empty() {
        return Vec::new();
    }
    let opening = Point::balance(origination, schedule.principal());
    iter::once(opening)
        .chain(rows.iter().map(scheduled_point))
        .collect()
}

fn scheduled_point(payment: &Payment) -> Point {
    Point {
        date: payment.date,
        balance: to_f64(payment.ending_balance.amount()),
        principal: Some(to_f64(payment.principal.amount())),
        interest: Some(to_f64(payment.interest.amount())),
    }
}

/// A projection opens at today's real balance, so its line starts there rather than at its first
/// payment.
fn projection_series(source: &PayoffProjection<'_>, as_of: NaiveDate) -> Vec<Point> {
    if !source.applicable() {
        return Vec::new();
    }
    let opening = Point::balance(as_of, source.current_balance().amount());
    iter::once(opening)
        .chain(
            source
                .payments()
                .iter()
                .map(|row| Point::balance(row.payment_date, row.ending_balance)),
        )
        .collect()
}

/// A series is worth a legend entry when it draws a line inside the domain: two or more points that
/// start before the domain ends and finish after it starts. One point is not a line, and a series
/// that only touches an edge draws nothing inside.
fn is_visible(points: &[Point], domain: Domain) -> bool {
    match (points.first(), points.last()) {
        (Some(first), Some(last)) if points.len() >= 2 => {
            first.date < domain.end && last.date > domain.start
        }
        _ => false,
    }
}

/// Whether the tooltip shows a split at any of its stops, read as the chart controller reads them.
/// The stops are the scheduled dates in the window, both edges included, or every plotted date in it
/// when there are none; past either end of the schedule the tooltip shows nothing.
fn split_reachable(series: &Series, domain: Domain) -> bool {
    if series.scheduled.len() < 2 {
        return false;
    }
    let scheduled: Vec<(NaiveDate, bool)> = series
        .scheduled
        .iter()
        .map(|point| (point.date, point.principal.is_some()))
        .collect();
    let in_window: Vec<bool> = scheduled
        .iter()
        .filter(|(date, _)| domain.contains(*date))
        .map(|(_, split)| *split)
        .collect();
    if !in_window.is_empty() {
        return in_window.iter().any(|split| *split);
    }
    let (first, last) = (scheduled[0].0, scheduled[scheduled.len() - 1].0);
    series
        .named()
        .iter()
        .filter(|(_, points)| points.len() > 1)
        .flat_map(|(_, points)| points.iter())
        .map(|point| point.date)
        .filter(|date| domain.contains(*date) && *date >= first && *date <= last)
        .any(|date| nearest_scheduled(&scheduled, date).1)
}

/// The scheduled point nearest `date`, the earlier on a tie.
fn nearest_scheduled(scheduled: &[(NaiveDate, bool)], date: NaiveDate) -> (NaiveDate, bool) {
    let after = scheduled
        .iter()
        .position(|(point_date, _)| *point_date >= date)
        .unwrap_or(scheduled.len() - 1);
    let before = scheduled[after.saturating_sub(1)];
    let after = scheduled[after];
    if (date - before.0).num_days() <= (after.0 - date).num_days() {
        before
    } else {
        after
    }
}

/// Interest over what was paid, across the first twelve payments and the last twelve; under
/// [`FIRST_AND_FINAL_YEAR_MINIMUM`] payments, one share over all of them.
fn interest_share_sentence(locale: &str, schedule: &AmortizationSchedule) -> String {
    let rows = schedule.payments();
    if rows.len() < FIRST_AND_FINAL_YEAR_MINIMUM {
        let share = interest_percent(rows);
        t_in_with(
            locale,
            "UI.account.chart.loan.aria_interest_share_overall",
            &[("share", &share as &dyn Display)],
        )
    } else {
        let first = interest_percent(&rows[..12]);
        let last = interest_percent(&rows[rows.len() - 12..]);
        t_in_with(
            locale,
            "UI.account.chart.loan.aria_interest_share",
            &[
                ("first", &first as &dyn Display),
                ("last", &last as &dyn Display),
            ],
        )
    }
}

/// Interest as a whole percentage of what the rows paid.
fn interest_percent(rows: &[Payment]) -> i64 {
    let interest: Decimal = rows.iter().map(|row| row.interest.amount()).sum();
    let paid = interest
        + rows
            .iter()
            .map(|row| row.principal.amount())
            .sum::<Decimal>();
    if paid.is_zero() {
        return 0;
    }
    round(interest / paid * Decimal::from(100), 0)
        .to_i64()
        .expect("a percentage fits an integer")
}

fn long_date(locale: &str, date: Option<NaiveDate>, fallback: String) -> String {
    date.map_or(fallback, |date| l_date_in(locale, date, "long"))
}

fn to_f64(value: Decimal) -> f64 {
    value.to_f64().expect("a decimal converts to a float")
}

fn serialize_date<S: Serializer>(date: &NaiveDate, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_str(&date.format(ISO_DATE))
}

fn serialize_optional_date<S: Serializer>(
    date: &Option<NaiveDate>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    match date {
        Some(date) => serialize_date(date, serializer),
        None => serializer.serialize_none(),
    }
}

fn serialize_extra_payoff_date<S: Serializer>(
    date: &Option<Option<NaiveDate>>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    match date {
        Some(date) => serialize_optional_date(date, serializer),
        None => serializer.serialize_none(),
    }
}
