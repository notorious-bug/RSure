//! The bills overview (`BillsController#index`, `bills/index.html.erb`): the worklist of open and
//! closed bills for this month, the month pulse, the review queues and the notices. Sure's
//! `@overdue`, `@month_rows`, `@later`, `@dormant` and the KPIs are computed by [`Overview::build`]
//! from the rows; [`render`] writes the page.

use std::collections::HashMap;

use chrono::{Datelike, Duration, NaiveDate};
use kernel::i18n::{l_date, t, t_with};
use kernel::money::Money;
use rust_decimal::Decimal;
use ui::ds::disclosure::{Disclosure, Section};
use ui::ds::link::Link;
use ui::ds::simple::{EmptyState, ReviewRow};
use ui::html::{Html, escape};
use uuid::Uuid;

use super::data::Suggestion;
use super::helper::{self, Ctx, next_up_date};
use super::partials;
use super::pay_period_marker;
use super::row::Row;
use crate::engine::occurrence::DerivedState;
use crate::engine::paycheck_planner::Period;
use crate::engine::price_change;
use crate::web::bills::BILLS_PATH;
use crate::web::recurring_transactions::service::SeriesView;
use crate::web::recurring_transactions::views::suggested_series as suggested_series_strip;

/// Enough to answer "what happens next" without becoming a second bill list.
pub const NEXT_UP_LIMIT: usize = 4;
/// Trials this close (in days) are urgent notices.
pub const TRIAL_URGENT_DAYS: i64 = 3;
/// How far ahead trials and renewals are noticed.
pub const NOTICE_WINDOW_DAYS: i64 = 14;
/// How far back price changes are noticed.
pub const PRICE_NOTICE_DAYS: i64 = 30;

/// Which kind of review notice a row of the notice list is.
#[derive(Debug, Clone, PartialEq)]
pub enum NoticeKind {
    Trial,
    Renewal,
    Price {
        previous: Decimal,
        new: Decimal,
        currency: String,
        /// The change in whole percent (`(shift * 100).round`).
        percent: i64,
        material: bool,
    },
}

/// A notice on the overview: a trial, a renewal or a price change of an active bill.
#[derive(Debug, Clone, PartialEq)]
pub struct Notice {
    pub kind: NoticeKind,
    pub series_id: Uuid,
    pub series_name: String,
    pub date: NaiveDate,
    pub today: NaiveDate,
}

impl Notice {
    /// Sure's `Notice#urgent?`.
    pub fn urgent(&self) -> bool {
        match &self.kind {
            NoticeKind::Trial => self.date <= self.today + Duration::days(TRIAL_URGENT_DAYS),
            NoticeKind::Price { material, .. } => *material,
            NoticeKind::Renewal => false,
        }
    }

    /// Nearness to today in either direction (`Notice#distance`).
    pub fn distance(&self) -> i64 {
        (self.date - self.today).num_days().abs()
    }
}

/// The overview's data (Sure's instance variables of `BillsController#index`).
#[derive(Debug, Clone, Default)]
pub struct Overview {
    pub ctx: Option<Ctx>,
    /// The drawer's frame source, when the overview renders around a bill that was opened directly.
    pub drawer_src: Option<String>,
    /// Every payable row, for the lookups that need one by occurrence id.
    pub all: Vec<Row>,
    pub currency: String,
    pub detected_awaiting_review: i64,
    pub has_history: bool,
    /// `@suggested_series`: detected bills awaiting a confirm or dismiss, soonest first.
    pub suggested_series: Vec<SeriesView>,
    pub overdue: Vec<Row>,
    pub month_rows: Vec<Row>,
    pub later: Vec<Row>,
    pub dormant: Vec<Row>,
    pub open_upcoming: Vec<Row>,
    pub paid_this_month: Vec<Row>,
    pub next_up: Vec<Row>,
    pub month_bill_count: usize,
    pub month_pay_periods: Vec<Period>,
    pub remaining_this_month: Option<Money>,
    pub paid_this_month_total: Option<Money>,
    pub past_due_total: Option<Money>,
    pub due_next_seven: Option<Money>,
    pub next_seven_until: Option<NaiveDate>,
    pub unconvertible_count: u32,
    pub owed_count: usize,
    pub needs_action_count: usize,
    /// Payments waiting for a yes or no, with the row they belong to.
    pub suggestions: Vec<(Suggestion, Row)>,
    pub notices: Vec<Notice>,
}

/// `total_of`: the sum of `value` over `rows` in the family currency, with the rows that have no rate
/// counted apart. `None` for an empty list.
pub fn total_of(
    rows: &[&Row],
    currency: &str,
    value: impl Fn(&Row) -> Option<Decimal>,
) -> (Option<Money>, u32) {
    if rows.is_empty() {
        return (None, 0);
    }
    let mut total = Decimal::ZERO;
    let mut unconvertible = 0;
    for row in rows {
        match value(row) {
            Some(amount) => total += amount,
            None => unconvertible += 1,
        }
    }
    (Some(Money::new(total, currency)), unconvertible)
}

impl Overview {
    /// Sure's `index`: splits the payable rows into the overview's sections and computes the KPIs.
    /// `paid_this_month` is the closed rows dated inside the month.
    pub fn build(rows: Vec<Row>, ctx: Ctx, currency: &str, periods: Vec<Period>) -> Self {
        let today = ctx.today;
        let month_start = today.with_day(1).unwrap_or(today);
        let month_end = last_day_of_month(today);

        let all = rows.clone();
        let (open, closed): (Vec<Row>, Vec<Row>) =
            rows.into_iter().partition(|row| row.scheduled());
        let (active_open, dormant): (Vec<Row>, Vec<Row>) =
            open.into_iter().partition(|row| row.series_active());

        let (overdue, upcoming): (Vec<Row>, Vec<Row>) = active_open
            .into_iter()
            .partition(|row| row.derived_state(today) == DerivedState::Overdue);
        let (this_month, later): (Vec<Row>, Vec<Row>) = upcoming
            .clone()
            .into_iter()
            .partition(|row| row.effective_due_on() <= month_end);

        let mut overdue = overdue;
        overdue.sort_by_key(Row::effective_due_on);
        let mut dormant = dormant;
        dormant.sort_by_key(Row::effective_due_on);

        // One row per series beyond this month: a weekly bill's six next cycles are not six things.
        let mut first_by_series: HashMap<Uuid, Row> = HashMap::new();
        for row in &later {
            let entry = first_by_series
                .entry(row.series.id)
                .or_insert_with(|| row.clone());
            if row.effective_due_on() < entry.effective_due_on() {
                *entry = row.clone();
            }
        }
        let mut later: Vec<Row> = first_by_series.into_values().collect();
        later.sort_by_key(Row::effective_due_on);

        let paid_this_month: Vec<Row> = closed
            .into_iter()
            .filter(|row| {
                row.paid()
                    && row.effective_due_on() >= month_start
                    && row.effective_due_on() <= month_end
            })
            .collect();

        let mut month_rows: Vec<Row> = this_month
            .iter()
            .cloned()
            .chain(paid_this_month.iter().cloned())
            .collect();
        month_rows.sort_by_key(Row::effective_due_on);

        let owed_now: Vec<&Row> = overdue.iter().chain(this_month.iter()).collect();
        let (remaining_this_month, mut unconvertible_count) =
            total_of(&owed_now, currency, |row| row.converted_remaining);
        let paid_refs: Vec<&Row> = paid_this_month.iter().collect();
        let (paid_this_month_total, _) = total_of(&paid_refs, currency, |row| row.converted_paid);

        let next_seven_until = today + Duration::days(6);
        let window: Vec<&Row> = upcoming
            .iter()
            .filter(|row| {
                let due = row.effective_due_on();
                due >= today && due <= next_seven_until
            })
            .collect();
        let (due_next_seven, _) = total_of(&window, currency, |row| row.converted_remaining);
        let beyond_month: Vec<&Row> = window
            .iter()
            .copied()
            .filter(|row| {
                !this_month
                    .iter()
                    .any(|m| m.occurrence.id == row.occurrence.id)
            })
            .collect();
        let (_, beyond_unconvertible) =
            total_of(&beyond_month, currency, |row| row.converted_remaining);
        unconvertible_count += beyond_unconvertible;

        let overdue_refs: Vec<&Row> = overdue.iter().collect();
        let (past_due_total, _) = total_of(&overdue_refs, currency, |row| row.converted_remaining);

        let owed_count = owed_now.len();
        let needs_action_count = owed_now.iter().filter(|row| !row.autopay()).count();

        let mut next_up: Vec<Row> = this_month
            .iter()
            .chain(later.iter())
            .filter(|row| row.effective_due_on() >= today)
            .cloned()
            .collect();
        next_up.sort_by_key(Row::effective_due_on);
        next_up.truncate(NEXT_UP_LIMIT);

        let month_pay_periods: Vec<Period> = periods
            .into_iter()
            .filter(|period| period.starts_on <= month_end && period.ends_on >= today)
            .collect();
        let month_pay_periods = if month_pay_periods.len() > 1 {
            month_pay_periods
        } else {
            Vec::new()
        };

        Overview {
            ctx: Some(ctx),
            currency: currency.to_string(),
            month_bill_count: overdue.len() + month_rows.len(),
            overdue,
            month_rows,
            later,
            dormant,
            open_upcoming: upcoming,
            paid_this_month,
            next_up,
            all,
            month_pay_periods,
            remaining_this_month,
            paid_this_month_total,
            past_due_total,
            due_next_seven,
            next_seven_until: Some(next_seven_until),
            unconvertible_count,
            owed_count,
            needs_action_count,
            ..Overview::default()
        }
    }

    pub fn ctx(&self) -> Ctx {
        self.ctx.unwrap_or(Ctx {
            today: chrono::Utc::now().date_naive(),
            multiple_accounts: false,
        })
    }

    /// The occurrences the overview asks about: open rows and this month's paid ones.
    pub fn listed_ids(&self) -> Vec<Uuid> {
        self.all
            .iter()
            .filter(|row| {
                row.scheduled()
                    || self
                        .paid_this_month
                        .iter()
                        .any(|paid| paid.occurrence.id == row.occurrence.id)
            })
            .map(|row| row.occurrence.id)
            .collect()
    }

    /// The payable row of an occurrence.
    pub fn row_for(&self, occurrence: Uuid) -> Option<&Row> {
        self.all.iter().find(|row| row.occurrence.id == occurrence)
    }
}

/// The last day of the month of `date`.
pub fn last_day_of_month(date: NaiveDate) -> NaiveDate {
    let (year, month) = if date.month() == 12 {
        (date.year() + 1, 1)
    } else {
        (date.year(), date.month() + 1)
    };
    NaiveDate::from_ymd_opt(year, month, 1)
        .and_then(|first| first.pred_opt())
        .unwrap_or(date)
}

/// `BillsController#collect_notices` ordering: urgent first, then nearest to today.
pub fn sort_notices(notices: &mut [Notice]) {
    notices.sort_by_key(|notice| (if notice.urgent() { 0 } else { 1 }, notice.distance()));
}

/// The percent a price change moved by, as the notice rounds it (`(shift * 100).round`).
pub fn price_percent(change: &kernel::models::RecurringPriceChange) -> i64 {
    let shift = price_change::shift(change) * Decimal::from(100);
    let rounded = kernel::money::round(shift, 0);
    rounded.trunc().to_string().parse::<i64>().unwrap_or(0)
}

/// `bills/_month_pulse`: the month as one sentence, with what happens next.
fn month_pulse(overview: &Overview) -> String {
    let ctx = overview.ctx();
    let currency = overview.currency.as_str();
    let money = |amount: &Money| ui::helpers::format_money(Some(amount)).unwrap_or_default();

    let remaining = overview
        .remaining_this_month
        .as_ref()
        .map(money)
        .unwrap_or_else(|| "–".to_string());
    let paid = overview
        .paid_this_month_total
        .unwrap_or_else(|| Money::new(Decimal::ZERO, currency));

    let mut stats = format!(
        "<p><span class=\"font-medium text-primary privacy-sensitive\">{paid}</span> \
          <span class=\"text-secondary\">{pulse_paid}</span></p>",
        paid = escape(&money(&paid)),
        pulse_paid = escape(&t("bills.month_pulse.pulse_paid")),
    );
    if let Some(past_due) = overview
        .past_due_total
        .as_ref()
        .filter(|m| m.amount().is_sign_positive() && !m.amount().is_zero())
    {
        stats.push_str(&format!(
            "<p class=\"text-destructive\"><span class=\"font-medium privacy-sensitive\">{}</span> {}</p>",
            escape(&money(past_due)),
            escape(&t("bills.month_pulse.pulse_overdue")),
        ));
    }
    if let (Some(due), Some(until)) = (
        overview
            .due_next_seven
            .as_ref()
            .filter(|m| m.amount().is_sign_positive() && !m.amount().is_zero()),
        overview.next_seven_until,
    ) {
        stats.push_str(&format!(
            "<p><span class=\"font-medium text-primary privacy-sensitive\">{}</span> \
              <span class=\"text-secondary\">{}</span> \
              <span class=\"text-secondary\">{}</span></p>",
            escape(&money(due)),
            escape(&t("bills.month_pulse.pulse_next_seven")),
            escape(&t_with(
                "bills.month_pulse.pulse_until",
                &[("date", &l_date(until, "short"))]
            )),
        ));
    }

    let progress = helper::month_progress(
        overview
            .paid_this_month_total
            .as_ref()
            .map(|m| m.amount())
            .unwrap_or_default(),
        overview
            .remaining_this_month
            .as_ref()
            .map(|m| m.amount())
            .unwrap_or_default(),
        overview
            .past_due_total
            .as_ref()
            .map(|m| m.amount())
            .unwrap_or_default(),
    );
    let bar = if progress.total > Decimal::ZERO {
        let pct = |value: Decimal| kernel::money::round(value, 2).to_string();
        let mut segments = String::new();
        if progress.paid_pct > Decimal::ZERO {
            segments.push_str(&format!(
                "<div class=\"bg-success\" style=\"width: {}%\"></div>",
                pct(progress.paid_pct)
            ));
        }
        if progress.overdue_pct > Decimal::ZERO {
            segments.push_str(&format!(
                "<div class=\"bg-destructive\" style=\"width: {}%\"></div>",
                pct(progress.overdue_pct)
            ));
        }
        if progress.upcoming_pct > Decimal::ZERO {
            segments.push_str(&format!(
                "<div class=\"bg-secondary opacity-30\" style=\"width: {}%\"></div>",
                pct(progress.upcoming_pct)
            ));
        }
        format!(
            "<div class=\"flex h-1.5 rounded-full overflow-hidden bg-surface-inset\" role=\"img\" aria-label=\"{}\">{segments}</div>",
            escape(&t_with(
                "bills.month_pulse.pulse_bar_aria",
                &[("percent", &kernel::money::round(progress.paid_pct, 0))]
            )),
        )
    } else {
        String::new()
    };

    let unconvertible = if overview.unconvertible_count > 0 {
        format!(
            "<p class=\"text-xs text-warning\">{}</p>",
            escape(&t_with(
                "bills.month_pulse.unconvertible",
                &[("count", &overview.unconvertible_count)]
            ))
        )
    } else {
        String::new()
    };

    let next_up = if overview.next_up.is_empty() {
        String::new()
    } else {
        let items: String = overview
            .next_up
            .iter()
            .map(|row| {
                let autopay = if row.autopay() {
                    format!(" &middot; {}", escape(&t("recurring_transactions.pay_action.autopay")))
                } else {
                    String::new()
                };
                let amount = if row.partially_paid() {
                    format!(
                        "{} <span class=\"text-xs font-normal text-secondary\">{}</span>",
                        escape(&money(&Money::new(row.remaining(), &row.occurrence.currency))),
                        escape(&t("bills.remaining_label")),
                    )
                } else {
                    format!(
                        "{}{}",
                        if helper::occurrence_amount_estimated(row) { "~" } else { "" },
                        escape(&money(&Money::new(row.expected, &row.occurrence.currency))),
                    )
                };
                format!(
                    "<a href=\"{href}\" data-turbo-frame=\"drawer\" data-turbo-prefetch=\"false\" \
                        class=\"shrink-0 w-36 sm:w-auto rounded-lg px-2 py-1.5 hover:bg-surface-hover focus-ring -outline-offset-2\">\
                       <p class=\"text-xs text-secondary truncate\">{date}{autopay}</p>\
                       <p class=\"text-sm text-primary truncate\">{name}</p>\
                       <p class=\"text-sm font-medium text-primary privacy-sensitive\">{amount}</p>\
                     </a>",
                    href = escape(&partials::bill_drawer_path(row.series.id, Some(row.occurrence.id))),
                    date = escape(&next_up_date(row, ctx.today)),
                    name = escape(&row.display_name()),
                )
            })
            .collect();
        let calendar = Link::new()
            .text(&t("bills.month_pulse.view_calendar"))
            .variant("default")
            .href(&format!("{BILLS_PATH}?view=calendar"))
            .class("text-xs shrink-0")
            .render();
        format!(
            "<div class=\"pt-3 border-t border-subdued space-y-2\">\
               <div class=\"flex items-center justify-between gap-3\">\
                 <p class=\"text-xs font-medium uppercase text-secondary\">{next_up_label}</p>{calendar}\
               </div>\
               <div class=\"flex gap-2 overflow-x-auto no-scrollbar sm:grid sm:grid-cols-2 sm:overflow-visible lg:grid-cols-4\">{items}</div>\
             </div>",
            next_up_label = escape(&t("bills.month_pulse.next_up")),
            calendar = calendar.0,
        )
    };

    format!(
        "<div class=\"bg-container rounded-xl shadow-border-xs p-4 space-y-4\">\
           <div class=\"flex items-baseline justify-between gap-3\">\
             <p class=\"text-xs font-medium uppercase text-secondary\">{month}</p>\
             <p class=\"text-xs text-secondary\">{bill_count}</p>\
           </div>\
           <div>\
             <p class=\"text-3xl font-medium text-primary privacy-sensitive leading-tight\">{remaining}</p>\
             <p class=\"text-sm text-secondary\">{left}</p>\
           </div>\
           <div class=\"flex flex-wrap items-center gap-x-5 gap-y-1 text-sm\">{stats}</div>\
           {bar}\
           {unconvertible}\
           {next_up}\
         </div>",
        month = escape(&l_date(ctx.today, "%B")),
        bill_count = escape(&t_with(
            "bills.month_pulse.bill_count",
            &[("count", &overview.month_bill_count)]
        )),
        remaining = escape(&remaining),
        left = escape(&t("bills.month_pulse.left_to_pay")),
    )
}

/// `bills/index.html.erb`: the overview page body.
pub fn render(overview: &Overview) -> Html {
    let ctx = overview.ctx();
    let mut out = String::new();
    out.push_str(&partials::view_switcher("overview"));

    let mut body = String::new();
    if overview.detected_awaiting_review > 0 {
        let action = Link::new()
            .text(&t("bills.index.detected_review_action"))
            .variant("default")
            .href(&format!("{BILLS_PATH}?view=all"))
            .class("text-xs shrink-0")
            .render();
        body.push_str(&format!(
            "<div class=\"bg-container rounded-xl shadow-border-xs p-4 flex flex-wrap items-baseline justify-between gap-x-4 gap-y-1\">\
               <p class=\"text-sm text-primary\">{text}</p>{action}\
             </div>",
            text = escape(&t_with(
                "bills.index.detected_review",
                &[("count", &overview.detected_awaiting_review)]
            )),
            action = action.0,
        ));
    }

    let bill_rows_empty = overview.overdue.is_empty()
        && overview.month_rows.is_empty()
        && overview.later.is_empty()
        && overview.dormant.is_empty();
    if !(overview.overdue.is_empty() && overview.month_rows.is_empty() && overview.later.is_empty())
    {
        body.push_str(&month_pulse(overview));
    }

    if bill_rows_empty {
        if overview.suggested_series.is_empty() {
            body.push_str(&empty_state(overview));
        }
    } else {
        body.push_str(&list_sections(overview, ctx));
    }

    body.push_str(&review_queue(overview, ctx));
    if !overview.suggested_series.is_empty() {
        body.push_str(&suggested_series_strip(&overview.suggested_series, false).0);
    }

    if !overview.notices.is_empty() {
        body.push_str(&notices(overview));
    }

    out.push_str(&format!("<div class=\"space-y-4 min-w-0\">{body}</div>"));
    Html(format!(
        "<div class=\"space-y-4 pb-6 lg:pb-12\">{out}</div>"
    ))
}

fn empty_state(overview: &Overview) -> String {
    let description = if overview.has_history {
        t("bills.index.empty.description")
    } else {
        t("bills.index.empty.no_history_description")
    };
    let actions = if overview.has_history {
        let detect = Link::new()
            .text(&t("bills.index.empty.action"))
            .icon("search")
            .variant("primary")
            .href(&format!("{BILLS_PATH}/detect"))
            .method("post")
            .render();
        let add = Link::new()
            .text(&t("bills.index.add_bill"))
            .icon("plus")
            .variant("outline")
            .href("/recurring_transactions/new")
            .frame("modal")
            .render();
        format!("{}{}", detect.0, add.0)
    } else {
        Link::new()
            .text(&t("bills.index.add_bill"))
            .icon("plus")
            .variant("primary")
            .href("/recurring_transactions/new")
            .frame("modal")
            .render()
            .0
    };
    let state = EmptyState::new("receipt", &t("bills.index.empty.title"))
        .description(&description)
        .action(Html(format!(
            "<div class=\"flex flex-wrap items-center justify-center gap-2\">{actions}</div>"
        )))
        .render();
    format!(
        "<div class=\"bg-container rounded-xl shadow-border-xs p-4\">{}</div>",
        state.0
    )
}

fn list_sections(overview: &Overview, ctx: Ctx) -> String {
    let suggestions: HashMap<Uuid, Suggestion> = overview
        .suggestions
        .iter()
        .map(|(suggestion, row)| (row.occurrence.id, suggestion.clone()))
        .collect();
    let overdue_meta = overview
        .past_due_total
        .as_ref()
        .filter(|total| !total.amount().is_zero() && total.amount().is_sign_positive())
        .map(|total| {
            t_with(
                "bills.index.attention_overdue_total",
                &[(
                    "amount",
                    &ui::helpers::format_money(Some(total)).unwrap_or_default(),
                )],
            )
        });
    let overdue: Vec<&Row> = overview.overdue.iter().collect();
    let month: Vec<&Row> = overview.month_rows.iter().collect();
    let later: Vec<&Row> = overview.later.iter().collect();
    let dormant: Vec<&Row> = overview.dormant.iter().collect();

    let no_markers = std::collections::HashMap::new();
    // Markers divide the month by paycheck; they count the paid and open rows, as Sure's
    // `pay_period_occurrences` does.
    let counted: Vec<Row> = overview
        .paid_this_month
        .iter()
        .chain(overview.open_upcoming.iter())
        .cloned()
        .collect();
    let month_markers = pay_period_marker::markers_for(
        &overview.month_rows,
        &overview.month_pay_periods,
        &counted,
        &overview.currency,
    );
    let mut out = String::from("<div class=\"rounded-xl bg-surface-inset space-y-1 p-1\">");
    out.push_str(&partials::occurrence_section(
        &t("bills.index.needs_attention"),
        &overdue,
        &suggestions,
        ctx,
        overdue_meta,
        &no_markers,
    ));
    out.push_str(&partials::occurrence_section(
        &t("bills.index.this_month"),
        &month,
        &suggestions,
        ctx,
        None,
        &month_markers,
    ));
    out.push_str(&partials::occurrence_section(
        &t("bills.index.later"),
        &later,
        &suggestions,
        ctx,
        None,
        &no_markers,
    ));
    out.push_str(&partials::occurrence_section(
        &t("bills.index.dormant"),
        &dormant,
        &suggestions,
        ctx,
        None,
        &no_markers,
    ));
    out.push_str("</div>");
    out
}

fn review_queue(overview: &Overview, ctx: Ctx) -> String {
    if overview.suggestions.is_empty() {
        return String::new();
    }
    let mut rows = String::new();
    for (suggestion, row) in &overview.suggestions {
        let allocation = &suggestion.allocation;
        let confirm = Link::new()
            .text(&t("recurring_occurrences.show.link_payment"))
            .variant("primary")
            .href(&format!("/recurring_allocations/{}/confirm", allocation.id))
            .method("post")
            .render();
        let reject = Link::new()
            .text(&t("recurring_occurrences.show.not_this_one"))
            .variant("ghost")
            .href(&format!("/recurring_allocations/{}/reject", allocation.id))
            .method("post")
            .render();
        let entry = suggestion
            .entry_name
            .clone()
            .unwrap_or_else(|| t("bills.index.suggestion_unknown_entry"));
        let reasons = helper::match_reasons(
            &allocation.match_signals,
            &row.occurrence.currency,
            Some(row.expected),
            suggestion.entry_amount,
            Some(row.effective_due_on()),
            allocation.paid_on,
        );
        let reasons_tail = if reasons.is_empty() {
            String::new()
        } else {
            format!(" · {}", escape(&reasons.join(" · ")))
        };
        let paid_on = allocation
            .paid_on
            .map(|date| l_date(date, "short_with_year"))
            .unwrap_or_default();
        let money = |amount: Decimal| {
            ui::helpers::format_money(Some(&Money::new(amount, &allocation.currency)))
                .unwrap_or_default()
        };
        let line = t_with(
            "bills.index.suggestion_line",
            &[("entry", &entry), ("bill", &row.display_name())],
        );
        let _ = ctx;
        rows.push_str(&ReviewRow::new()
            .actions(Html(format!("{}{}", confirm.0, reject.0)))
            .content(Html(format!(
                "<p class=\"text-sm text-primary @md:truncate\">{line}</p>\
                 <p class=\"text-xs text-secondary privacy-sensitive\">{amount} &middot; {paid_on}{reasons_tail}</p>",
                line = escape(&line),
                amount = escape(&money(allocation.allocated_amount)),
                paid_on = escape(&paid_on),
            )))
            .render()
            .0);
    }
    Section::new(&t("bills.index.needs_review"), overview.suggestions.len())
        .content(Html(rows))
        .render()
        .0
}

fn notices(overview: &Overview) -> String {
    let (urgent, routine): (Vec<&Notice>, Vec<&Notice>) =
        overview.notices.iter().partition(|notice| notice.urgent());
    let mut body = String::new();
    for notice in &urgent {
        body.push_str(&partials::notice_row(notice, true, &notice.series_name).0);
    }
    if !routine.is_empty() && !urgent.is_empty() {
        let summary = format!(
            "<div class=\"flex items-center gap-2 px-4 py-2.5 text-sm text-secondary\">{chevron}<span>{text}</span></div>",
            chevron = ui::ds::disclosure::disclosure_chevron().0,
            text = escape(&t_with(
                "bills.index.notices_routine",
                &[("count", &routine.len())]
            )),
        );
        let mut rows =
            String::from("<div class=\"divide-y divide-subdued border-t border-subdued\">");
        for notice in &routine {
            rows.push_str(&partials::notice_row(notice, false, &notice.series_name).0);
        }
        rows.push_str("</div>");
        body.push_str(
            &Disclosure::new()
                .variant("inline")
                .body_class(None)
                .summary_content(Html(summary))
                .content(Html(rows))
                .render()
                .0,
        );
    } else {
        for notice in &routine {
            body.push_str(&partials::notice_row(notice, false, &notice.series_name).0);
        }
    }
    Section::new(&t("bills.index.notices_heading"), overview.notices.len())
        .content(Html(body))
        .render()
        .0
}
