//! The drawer's history tab (`bills/history.html.erb`): the bill's settled cycles and what paid each
//! one, its twelve-month shape and yearly totals, its upcoming dates, its price changes and notes.
//! The frame is `history_<series>`, loaded lazily by the drawer. The body is `bills/_detail`.

use chrono::{Datelike, Duration, NaiveDate};
use kernel::AppError;
use kernel::auth::CurrentUser;
use kernel::db::Db;
use kernel::i18n::{current_locale, l_date, t, t_with};
use kernel::models::{
    RecurrenceRule, RecurringOccurrence, RecurringPriceChange, RecurringTransaction,
};
use kernel::money::Money;
use rust_decimal::Decimal;
use ui::ds::disclosure::Disclosure;
use ui::ds::pill::Pill;
use ui::ds::sparkline::Sparkline;
use ui::html::{Html, escape};
use uuid::Uuid;

use super::controller::{internal, load_rules};
use super::helper;
use crate::engine::frequency_preset::{self, Cadence};
use crate::engine::occurrence_generator::Clock;
use crate::engine::schedule::Schedule;
use crate::engine::series;

/// How many settled cycles the history lists.
const HISTORY_LIMIT: i64 = 12;
/// How many dates the coming-up list shows.
const UPCOMING_LIMIT: usize = 3;
/// How many price changes the detail lists.
const PRICE_CHANGE_LIMIT: i64 = 5;
/// How many yearly totals the detail lists.
const YEARS_LIMIT: usize = 4;

/// One settled cycle and the confirmed payments that paid it.
struct Cycle {
    occurrence: RecurringOccurrence,
    payments: Vec<Option<String>>,
    confirmed: Decimal,
}

/// What a settled bill has cost (`paid_analytics`).
struct Analytics {
    average: Decimal,
    lowest: Decimal,
    highest: Decimal,
    annualized: Decimal,
    ytd: Decimal,
}

/// The total and average paid in one year (`yearly_metrics`).
struct Yearly {
    year: i32,
    total: Decimal,
    average: Decimal,
}

/// `GET /bills/:id?display=history`: the detail frame of one bill.
pub async fn page(
    db: &Db,
    _current: &CurrentUser,
    series: &RecurringTransaction,
    clock: Clock,
) -> Result<Html, AppError> {
    let rules = load_rules(db, series.id).await?;
    let currency = series.currency.clone();
    let today = clock.today;
    let merchant_name: Option<String> = match series.merchant_id {
        Some(id) => sqlx::query_scalar("SELECT name FROM merchants WHERE id = $1")
            .bind(id)
            .fetch_optional(db)
            .await
            .map_err(internal)?,
        None => None,
    };
    let account_name: Option<String> = match series.account_id {
        Some(id) => sqlx::query_scalar("SELECT name FROM accounts WHERE id = $1")
            .bind(id)
            .fetch_optional(db)
            .await
            .map_err(internal)?,
        None => None,
    };
    let history = cycles(db, series.id).await?;
    let upcoming = upcoming_dates(series, &rules, today)?;
    let analytics = analytics(db, series, &rules, today).await?;
    let payment_history = payment_history(db, series.id, today).await?;
    let yearly = yearly(db, series.id).await?;
    let last_account = last_account(db, series.id).await?;
    let changes: Vec<RecurringPriceChange> = sqlx::query_as(
        "SELECT * FROM recurring_price_changes WHERE recurring_transaction_id = $1 \
         ORDER BY effective_on DESC LIMIT $2",
    )
    .bind(series.id)
    .bind(PRICE_CHANGE_LIMIT)
    .fetch_all(db)
    .await
    .map_err(internal)?;

    let facts = Detail {
        series,
        rules: &rules,
        merchant_name: merchant_name.as_deref(),
        account_name: account_name.as_deref(),
        currency: &currency,
        history: &history,
        upcoming: &upcoming,
        analytics: analytics.as_ref(),
        payment_history: &payment_history,
        yearly: &yearly,
        last_account: last_account.as_deref(),
        changes: &changes,
    };
    Ok(Html(format!(
        "<turbo-frame id=\"history_recurring_transaction_{}\">{}</turbo-frame>",
        series.id,
        facts.render()
    )))
}

/// The settled cycles of a bill, newest first, with the confirmed payments of each.
async fn cycles(db: &Db, series: Uuid) -> Result<Vec<Cycle>, AppError> {
    let occurrences: Vec<RecurringOccurrence> = sqlx::query_as(
        "SELECT * FROM recurring_occurrences \
         WHERE recurring_transaction_id = $1 AND status <> 'scheduled' \
         ORDER BY due_on DESC LIMIT $2",
    )
    .bind(series)
    .bind(HISTORY_LIMIT)
    .fetch_all(db)
    .await
    .map_err(internal)?;
    let ids: Vec<Uuid> = occurrences.iter().map(|row| row.id).collect();
    let payments: Vec<(Uuid, Decimal, Option<String>)> = sqlx::query_as(
        "SELECT a.recurring_occurrence_id, a.allocated_amount, e.name \
         FROM recurring_allocations a LEFT JOIN entries e ON e.id = a.entry_id \
         WHERE a.recurring_occurrence_id = ANY($1) AND a.state = 'confirmed' \
         ORDER BY a.created_at, a.id",
    )
    .bind(&ids)
    .fetch_all(db)
    .await
    .map_err(internal)?;

    Ok(occurrences
        .into_iter()
        .map(|occurrence| {
            let mine: Vec<&(Uuid, Decimal, Option<String>)> = payments
                .iter()
                .filter(|(id, _, _)| *id == occurrence.id)
                .collect();
            Cycle {
                confirmed: mine.iter().map(|(_, amount, _)| *amount).sum(),
                payments: mine.iter().map(|(_, _, name)| name.clone()).collect(),
                occurrence,
            }
        })
        .collect())
}

/// The next dates the bill falls due (`schedule.occurrences_between(...).first(3)`).
fn upcoming_dates(
    series: &RecurringTransaction,
    rules: &[RecurrenceRule],
    today: NaiveDate,
) -> Result<Vec<NaiveDate>, AppError> {
    let schedule = Schedule::from_row(series, rules).map_err(internal)?;
    let dates = schedule
        .occurrences_between(today + Duration::days(1), today + Duration::days(400))
        .map_err(internal)?;
    Ok(dates.into_iter().take(UPCOMING_LIMIT).collect())
}

/// What the settled cycles really cost, from the confirmed payments (`paid_analytics`). `None`
/// when no cycle has settled.
async fn analytics(
    db: &Db,
    series: &RecurringTransaction,
    rules: &[RecurrenceRule],
    today: NaiveDate,
) -> Result<Option<Analytics>, AppError> {
    let paid: Vec<Decimal> = sqlx::query_scalar(
        "SELECT SUM(a.allocated_amount) FROM recurring_allocations a \
         JOIN recurring_occurrences o ON o.id = a.recurring_occurrence_id \
         WHERE o.recurring_transaction_id = $1 AND o.status = 'paid' AND a.state = 'confirmed' \
         GROUP BY o.id",
    )
    .bind(series.id)
    .fetch_all(db)
    .await
    .map_err(internal)?;
    if paid.is_empty() {
        return Ok(None);
    }
    let total: Decimal = paid.iter().copied().sum();
    let count = Decimal::from(paid.len() as u64);
    let ytd: Option<Decimal> = sqlx::query_scalar(
        "SELECT SUM(a.allocated_amount) FROM recurring_allocations a \
         JOIN recurring_occurrences o ON o.id = a.recurring_occurrence_id \
         WHERE o.recurring_transaction_id = $1 AND a.state = 'confirmed' AND a.paid_on >= $2",
    )
    .bind(series.id)
    .bind(NaiveDate::from_ymd_opt(today.year(), 1, 1).unwrap_or(today))
    .fetch_one(db)
    .await
    .map_err(internal)?;
    let schedule = Schedule::from_row(series, rules).map_err(internal)?;
    let one_off = series::one_off(series, rules);
    let monthly = series::monthly_equivalent_amount(series.amount, one_off, &schedule);
    Ok(Some(Analytics {
        average: total / count,
        lowest: paid.iter().copied().min().unwrap_or_default(),
        highest: paid.iter().copied().max().unwrap_or_default(),
        annualized: monthly * Decimal::from(12),
        ytd: ytd.unwrap_or_default(),
    }))
}

/// Twelve months of what was paid, oldest first (`payment_history`).
async fn payment_history(
    db: &Db,
    series: Uuid,
    today: NaiveDate,
) -> Result<Vec<(NaiveDate, Decimal)>, AppError> {
    let window_start = first_of_month(today)
        .checked_sub_months(chrono::Months::new(11))
        .unwrap_or(today);
    let by_month: Vec<(NaiveDate, Decimal)> = sqlx::query_as(
        "SELECT date_trunc('month', o.due_on)::date, SUM(a.allocated_amount) \
         FROM recurring_allocations a \
         JOIN recurring_occurrences o ON o.id = a.recurring_occurrence_id \
         WHERE o.recurring_transaction_id = $1 AND a.state = 'confirmed' AND o.due_on >= $2 \
         GROUP BY 1",
    )
    .bind(series)
    .bind(window_start)
    .fetch_all(db)
    .await
    .map_err(internal)?;
    Ok((0..12)
        .map(|offset| {
            let month = window_start
                .checked_add_months(chrono::Months::new(offset))
                .unwrap_or(window_start);
            let amount = by_month
                .iter()
                .find(|(key, _)| *key == month)
                .map(|(_, amount)| *amount)
                .unwrap_or_default();
            (month, amount)
        })
        .collect())
}

/// The totals per year, the newest first (`yearly_metrics`).
async fn yearly(db: &Db, series: Uuid) -> Result<Vec<Yearly>, AppError> {
    let rows: Vec<(NaiveDate, Decimal, i64)> = sqlx::query_as(
        "SELECT date_trunc('year', o.due_on)::date, SUM(a.allocated_amount), COUNT(*) \
         FROM recurring_allocations a \
         JOIN recurring_occurrences o ON o.id = a.recurring_occurrence_id \
         WHERE o.recurring_transaction_id = $1 AND a.state = 'confirmed' \
         GROUP BY 1",
    )
    .bind(series)
    .fetch_all(db)
    .await
    .map_err(internal)?;
    let mut yearly: Vec<Yearly> = rows
        .into_iter()
        .map(|(year, total, count)| Yearly {
            year: year.year(),
            total,
            average: total / Decimal::from(count.max(1)),
        })
        .collect();
    yearly.sort_by_key(|row| std::cmp::Reverse(row.year));
    yearly.truncate(YEARS_LIMIT);
    Ok(yearly)
}

/// The account of the latest confirmed payment that has an entry (`last_account`).
async fn last_account(db: &Db, series: Uuid) -> Result<Option<String>, AppError> {
    sqlx::query_scalar(
        "SELECT acc.name FROM recurring_allocations a \
         JOIN recurring_occurrences o ON o.id = a.recurring_occurrence_id \
         JOIN entries e ON e.id = a.entry_id \
         JOIN accounts acc ON acc.id = e.account_id \
         WHERE o.recurring_transaction_id = $1 AND a.state = 'confirmed' AND a.entry_id IS NOT NULL \
         ORDER BY a.paid_on DESC, a.created_at DESC LIMIT 1",
    )
    .bind(series)
    .fetch_optional(db)
    .await
    .map_err(internal)
}

fn first_of_month(date: NaiveDate) -> NaiveDate {
    date.with_day(1).unwrap_or(date)
}

/// Everything the detail shows, for one bill.
struct Detail<'a> {
    series: &'a RecurringTransaction,
    rules: &'a [RecurrenceRule],
    merchant_name: Option<&'a str>,
    account_name: Option<&'a str>,
    currency: &'a str,
    history: &'a [Cycle],
    upcoming: &'a [NaiveDate],
    analytics: Option<&'a Analytics>,
    payment_history: &'a [(NaiveDate, Decimal)],
    yearly: &'a [Yearly],
    last_account: Option<&'a str>,
    changes: &'a [RecurringPriceChange],
}

impl Detail<'_> {
    fn money(&self, amount: Decimal) -> String {
        money(amount, self.currency)
    }

    /// `bills/_detail`.
    fn render(&self) -> String {
        let series = self.series;
        let one_off = series::one_off(series, self.rules);
        let display = self
            .merchant_name
            .filter(|name| !name.is_empty())
            .or(series.name.as_deref())
            .unwrap_or_default()
            .to_string();
        let hints = helper::matcher_hints(series);
        let frequency =
            frequency_preset::label(&Cadence::from_row(series, self.rules), &current_locale());

        let mut rules = String::new();
        if !hints.reference_only {
            rules.push_str(&pill(&t_with(
                "bills.detail.rule_named",
                &[("name", &display)],
            )));
        }
        let amount_label = if series::has_amount_variance(series) {
            t_with(
                "bills.detail.rule_amount_range",
                &[
                    (
                        "min",
                        &self.money(series.expected_amount_min.unwrap_or_default()),
                    ),
                    (
                        "max",
                        &self.money(series.expected_amount_max.unwrap_or_default()),
                    ),
                ],
            )
        } else {
            self.money(series.amount.abs())
        };
        rules.push_str(&format!(
            "<span class=\"privacy-sensitive\">{}</span>",
            pill(&amount_label)
        ));
        rules.push_str(&pill(&frequency));
        if let Some(account) = self.account_name {
            rules.push_str(&pill(account));
        }

        let mut notes_hint = String::new();
        if let Some(reference) = hints.reference.as_deref() {
            let key = if hints.reference_only {
                "bills.detail.rule_reference_only"
            } else {
                "bills.detail.rule_reference"
            };
            notes_hint.push_str(&hint(&t_with(key, &[("reference", &reference)])));
        }
        if !hints.reference_only && !hints.aliases.is_empty() {
            notes_hint.push_str(&hint(&t_with(
                "bills.detail.rule_aliases",
                &[("names", &sentence(&hints.aliases))],
            )));
        }
        if let Some(detected) = hints
            .detected_name
            .as_deref()
            .filter(|detected| !hints.reference_only && *detected != display)
        {
            notes_hint.push_str(&hint(&t_with(
                "bills.detail.rule_detected",
                &[("name", &detected)],
            )));
        }
        if hints.learned_pct > Decimal::ZERO {
            notes_hint.push_str(&hint(&t_with(
                "bills.detail.rule_learned_tolerance",
                &[(
                    "percent",
                    &format!("{:.1}%", kernel::money::round(hints.learned_pct, 1)),
                )],
            )));
        }
        if one_off {
            notes_hint.push_str(&hint(&t("bills.detail.once_kind_hint")));
        }

        let sparkline = Sparkline::new(
            self.payment_history
                .iter()
                .map(|(date, amount)| (*date, amount.to_string().parse::<f64>().unwrap_or(0.0)))
                .collect(),
            &t("bills.detail.history_aria"),
        )
        .render()
        .0;

        let figures = match self.analytics {
            Some(analytics) => {
                let columns = if one_off {
                    "grid-cols-2"
                } else {
                    "grid-cols-3"
                };
                let average = format!(
                    "<div><p class=\"text-xs text-secondary\">{}</p>\
                       <p class=\"text-sm font-medium text-primary privacy-sensitive\">{}</p>\
                       <p class=\"text-xs text-subdued privacy-sensitive\">{}</p></div>",
                    escape(&t("bills.detail.average")),
                    escape(&self.money(analytics.average)),
                    escape(&t_with(
                        "bills.detail.range",
                        &[
                            ("min", &self.money(analytics.lowest)),
                            ("max", &self.money(analytics.highest)),
                        ]
                    )),
                );
                let annualized = if one_off {
                    String::new()
                } else {
                    format!(
                        "<div><p class=\"text-xs text-secondary\">{}</p>\
                           <p class=\"text-sm font-medium text-primary privacy-sensitive\">{}</p></div>",
                        escape(&t("bills.detail.annualized")),
                        escape(&self.money(analytics.annualized)),
                    )
                };
                let ytd = format!(
                    "<div><p class=\"text-xs text-secondary\">{}</p>\
                       <p class=\"text-sm font-medium text-primary privacy-sensitive\">{}</p></div>",
                    escape(&t("bills.detail.ytd")),
                    escape(&self.money(analytics.ytd)),
                );
                format!("<div class=\"grid {columns} gap-2\">{average}{annualized}{ytd}</div>")
            }
            None => String::new(),
        };

        let yearly = if self.yearly.is_empty() {
            String::new()
        } else {
            let rows: String = self
                .yearly
                .iter()
                .map(|row| {
                    format!(
                        "<div class=\"grid grid-cols-3 py-1.5 text-sm\">\
                           <p class=\"text-secondary\">{year}</p>\
                           <p class=\"text-right text-primary privacy-sensitive\">{total}</p>\
                           <p class=\"text-right text-primary privacy-sensitive\">{average}</p>\
                         </div>",
                        year = row.year,
                        total = escape(&self.money(row.total)),
                        average = escape(&self.money(row.average)),
                    )
                })
                .collect();
            let content = format!(
                "<div class=\"divide-y divide-subdued pt-1\">\
                   <div class=\"grid grid-cols-3 text-xs text-secondary pb-1\">\
                     <p>{year}</p><p class=\"text-right\">{spent}</p><p class=\"text-right\">{avg}</p>\
                   </div>{rows}\
                 </div>",
                year = escape(&t("bills.detail.year")),
                spent = escape(&t("bills.detail.spent_per_year")),
                avg = escape(&t("bills.detail.avg_payment")),
            );
            Disclosure::new()
                .title(&t("bills.detail.key_metrics"))
                .align("left")
                .content(Html(content))
                .render()
                .0
        };

        let last_account = match self.last_account {
            Some(name) => format!(
                "<div class=\"flex items-center justify-between gap-3\">\
                   <p class=\"text-xs text-secondary\">{}</p>\
                   <p class=\"text-sm text-primary truncate\">{}</p>\
                 </div>",
                escape(&t("bills.detail.last_account")),
                escape(name),
            ),
            None => String::new(),
        };

        let overview = Disclosure::new()
            .title(&t("bills.detail.overview"))
            .open(true)
            .content(Html(format!(
                "<div class=\"space-y-4\">\
                   <div class=\"space-y-1.5\">\
                     <p class=\"text-xs font-medium text-secondary uppercase\">{rules_title}</p>\
                     <div class=\"flex flex-wrap gap-1.5\">{rules}</div>\
                     {notes_hint}\
                   </div>\
                   <div class=\"border border-subdued rounded-lg divide-y divide-subdued\">\
                     <div class=\"px-3 py-3 flex flex-col justify-center\">\
                       <p class=\"text-xs font-medium text-secondary uppercase pb-1\">{history_title}</p>\
                       {sparkline}\
                     </div>\
                     <div class=\"px-3 py-3 space-y-2\">{figures}{yearly}{last_account}</div>\
                   </div>\
                   {changes}\
                 </div>",
                rules_title = escape(&t("bills.detail.rules")),
                history_title = escape(&t("bills.detail.history_title")),
                changes = self.price_changes(),
            )))
            .render()
            .0;

        let upcoming = if self.upcoming.is_empty() {
            String::new()
        } else {
            let rows: String = self
                .upcoming
                .iter()
                .map(|date| {
                    format!(
                        "<div class=\"flex items-center justify-between px-3 py-2\">\
                           <p class=\"text-sm text-primary\">{}</p>\
                           <p class=\"text-sm text-secondary privacy-sensitive\">~{}</p>\
                         </div>",
                        escape(&l_date(*date, "long")),
                        escape(&self.money(series.amount.abs())),
                    )
                })
                .collect();
            Disclosure::new()
                .title(&t("bills.detail.upcoming"))
                .content(Html(format!(
                    "<div class=\"bg-container-inset rounded-lg divide-y divide-subdued\">{rows}</div>"
                )))
                .render()
                .0
        };

        let history = if self.history.is_empty() {
            String::new()
        } else {
            let rows: String = self.history.iter().map(|cycle| self.cycle(cycle)).collect();
            Disclosure::new()
                .title(&t("bills.detail.history"))
                .content(Html(format!(
                    "<div class=\"bg-container-inset rounded-lg divide-y divide-subdued\">{rows}</div>"
                )))
                .render()
                .0
        };

        let notes = match series.notes.as_deref().filter(|notes| !notes.is_empty()) {
            Some(notes) => {
                Disclosure::new()
                    .title(&t("bills.detail.notes"))
                    .content(Html(format!(
                        "<p class=\"text-sm text-primary px-3\">{}</p>",
                        escape(notes)
                    )))
                    .render()
                    .0
            }
            None => String::new(),
        };

        format!("<div class=\"space-y-4\">{overview}{upcoming}{history}{notes}</div>")
    }

    /// The price changes of the bill, newest first.
    fn price_changes(&self) -> String {
        if self.changes.is_empty() {
            return String::new();
        }
        let rows: String = self
            .changes
            .iter()
            .map(|change| {
                let up = change.new_amount > change.previous_amount;
                let line = t_with(
                    "bills.detail.price_change_line",
                    &[
                        ("from", &money(change.previous_amount, &change.currency)),
                        ("to", &money(change.new_amount, &change.currency)),
                    ],
                );
                format!(
                    "<div class=\"flex items-center justify-between gap-3 px-3 py-2\">\
                       <p class=\"text-sm text-primary\">{}</p>\
                       <p class=\"text-sm privacy-sensitive {}\">{}</p>\
                     </div>",
                    escape(&l_date(change.effective_on, "long")),
                    if up { "text-warning" } else { "text-success" },
                    escape(&line),
                )
            })
            .collect();
        format!(
            "<div class=\"space-y-1\">\
               <p class=\"text-xs font-medium text-secondary uppercase\">{}</p>\
               <div class=\"bg-container-inset rounded-lg divide-y divide-subdued\">{rows}</div>\
             </div>",
            escape(&t("bills.detail.price_changes"))
        )
    }

    /// One settled cycle of the history list, opening its own cycle's drawer.
    fn cycle(&self, cycle: &Cycle) -> String {
        let occurrence = &cycle.occurrence;
        let status = t(&format!(
            "recurring_occurrences.history_status.{}",
            occurrence.status.as_str()
        ));
        let payments = match cycle.payments.as_slice() {
            [] => String::new(),
            [only] => format!(
                " &middot; {}",
                escape(
                    only.as_deref()
                        .filter(|name| !name.is_empty())
                        .map(str::to_string)
                        .unwrap_or_else(|| t("bills.detail.manual_payment"))
                        .as_str()
                )
            ),
            many => format!(
                " &middot; {}",
                escape(&t_with(
                    "bills.detail.payment_count",
                    &[("count", &many.len())]
                ))
            ),
        };
        format!(
            "<a href=\"/recurring_occurrences/{id}\" data-turbo-frame=\"drawer\" data-turbo-prefetch=\"false\" \
                class=\"flex items-center justify-between gap-3 px-3 py-2 hover:bg-surface-hover focus-ring -outline-offset-2\">\
               <div class=\"min-w-0\">\
                 <p class=\"text-sm text-primary\">{date}</p>\
                 <p class=\"text-xs text-secondary truncate\">{status}{payments}</p>\
               </div>\
               <span class=\"flex items-center gap-1.5 shrink-0\">\
                 <span class=\"text-sm text-primary privacy-sensitive\">{confirmed}</span>\
                 {chevron}\
               </span>\
             </a>",
            id = occurrence.id,
            date = escape(&l_date(occurrence.due_on, "long")),
            status = escape(&status),
            confirmed = escape(&money(cycle.confirmed, &occurrence.currency)),
            chevron = ui::icons::Icon::new("chevron-right")
                .size("sm")
                .class("text-subdued")
                .render()
                .0,
        )
    }
}

/// A neutral pill with no marker, as the detail's rule chips.
fn pill(label: &str) -> String {
    Pill::new()
        .label(label)
        .tone("neutral")
        .marker(false)
        .render()
        .0
}

fn hint(text: &str) -> String {
    format!("<p class=\"text-xs text-secondary\">{}</p>", escape(text))
}

/// Rails' `to_sentence` in English: "a", "a and b", "a, b, and c".
fn sentence(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [only] => only.clone(),
        [first, last] => format!("{first} and {last}"),
        [init @ .., last] => format!("{}, and {last}", init.join(", ")),
    }
}

fn money(amount: Decimal, currency: &str) -> String {
    ui::helpers::format_money(Some(&Money::new(amount, currency))).unwrap_or_default()
}
