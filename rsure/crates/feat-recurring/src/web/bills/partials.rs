//! The partials the bills pages share (Sure's `app/views/bills/_*.html.erb` that the overview, the
//! All bills list and the drawer all render): the view switcher, the occurrence sections and rows,
//! the row's verb, the series avatar and menu, the state chips, the cancellation notice and the
//! review notices. Markup, ids, classes and `data-*` attributes follow the ERB.

use std::collections::HashMap;

use kernel::i18n::{l_date, t, t_with};
use ui::ds::controls::{Segment, SegmentedControl};
use ui::ds::disclosure::Section;
use ui::ds::link::Link;
use ui::ds::overlays::{Menu, MenuItem};
use ui::ds::pill::Pill;
use ui::html::{Html, escape};
use uuid::Uuid;

use super::data::Suggestion;
use super::helper::{self, Ctx, Verb, drawer_verb, rail_date, row_date, row_subline, row_verb};
use super::row::Row;
use crate::engine::series;
use crate::web::bills::BILLS_PATH;

/// `bills_path(view: ...)`.
pub fn bills_path_for(view: Option<&str>) -> String {
    match view {
        None | Some("overview") => BILLS_PATH.to_string(),
        Some(view) => format!("{BILLS_PATH}?view={view}"),
    }
}

/// `recurring_occurrence_path` and `bill_path(series, display: "drawer", occurrence:)` helpers.
pub fn bill_drawer_path(series: Uuid, occurrence: Option<Uuid>) -> String {
    match occurrence {
        Some(id) => format!("{BILLS_PATH}/{series}?display=drawer&occurrence={id}"),
        None => format!("{BILLS_PATH}/{series}?display=drawer"),
    }
}

/// `bills/_view_switcher`: the page title, the add actions and the view segments.
pub fn view_switcher(active: &str) -> String {
    let income_first = active == "paycheck";
    let add_text = if income_first {
        t("bills.index.add_income")
    } else {
        t("bills.index.add_bill")
    };
    let add_href = if income_first {
        "/recurring_transactions/new?income=true".to_string()
    } else {
        "/recurring_transactions/new".to_string()
    };
    let menu = Menu::new()
        .item(
            MenuItem::new("link")
                .text(&if income_first {
                    t("bills.index.add_bill")
                } else {
                    t("bills.index.add_income")
                })
                .icon("plus")
                .href(if income_first {
                    "/recurring_transactions/new"
                } else {
                    "/recurring_transactions/new?income=true"
                })
                .frame("modal"),
        )
        .render();
    let primary = Link::new()
        .text(&add_text)
        .icon("plus")
        .variant("primary")
        .href(&add_href)
        .frame("modal")
        .class("hidden md:inline-flex")
        .render();
    let round = Link::new()
        .icon("plus")
        .variant("icon-inverse")
        .href(&add_href)
        .frame("modal")
        .class("rounded-full md:hidden")
        .aria("label", &add_text)
        .render();
    let segment = |label: String, view: &str, href: String| {
        let segment = Segment::new(&label).href(&href);
        if active == view {
            segment.active()
        } else {
            segment
        }
    };
    let segments = SegmentedControl::new()
        .aria_label(&t("bills.views.aria_label"))
        .segment(segment(
            t("bills.views.overview"),
            "overview",
            bills_path_for(None),
        ))
        .segment(segment(
            t("bills.views.calendar"),
            "calendar",
            bills_path_for(Some("calendar")),
        ))
        .segment(segment(
            t("bills.views.paycheck"),
            "paycheck",
            bills_path_for(Some("paycheck")),
        ))
        .segment(segment(
            t("bills.views.all"),
            "all",
            bills_path_for(Some("all")),
        ))
        .render();
    format!(
        "<header class=\"flex justify-between items-center gap-2 text-primary font-medium\">\
           <h1 class=\"text-xl\">{title}</h1>\
           <div class=\"flex items-center gap-2 shrink-0\">{menu}{primary}{round}</div>\
         </header>\
         <div class=\"bg-surface-inset rounded-lg\">{segments}</div>",
        title = escape(&t("bills.index.title")),
        menu = menu.0,
        primary = primary.0,
        round = round.0,
        segments = segments.0,
    )
}

/// `bills/_occurrence_section`: a titled group of rows with the pay-period markers between them.
/// `rows` are listed in order; `markers_for` gives the marker markup keyed by row id.
pub fn occurrence_section(
    title: &str,
    rows: &[&Row],
    suggestions: &HashMap<Uuid, Suggestion>,
    ctx: Ctx,
    meta: Option<String>,
    markers: &HashMap<Uuid, String>,
) -> String {
    if rows.is_empty() {
        return String::new();
    }
    let mut section = Section::new(title, rows.len()).inset(false).divided(false);
    if let Some(meta) = meta {
        section = section.aside(Html(format!(
            "<p class=\"text-xs text-secondary privacy-sensitive shrink-0\">{}</p>",
            escape(&meta)
        )));
    }
    let mut body = String::new();
    for row in rows {
        if let Some(marker) = markers.get(&row.occurrence.id) {
            body.push_str(marker);
        }
        body.push_str(&occurrence_row(row, suggestions.get(&row.occurrence.id), ctx).0);
    }
    section.content(Html(body)).render().0
}

/// `bills/_occurrence`: one row of a bills list. The whole row opens the drawer; the verb sits
/// outside the inspect link, so there are no anchors inside anchors.
pub fn occurrence_row(row: &Row, suggestion: Option<&Suggestion>, ctx: Ctx) -> Html {
    let series = &row.series;
    let lead_tone = if series.autopay {
        "text-secondary"
    } else {
        "text-primary"
    };
    let suggested = suggestion.is_some();
    let today = ctx.today;
    let estimated = helper::occurrence_amount_estimated(row);
    let overdue = row.overdue(today);
    let rail_class = if overdue {
        "text-destructive font-medium"
    } else {
        "text-secondary"
    };
    let amount = if row.paid() {
        money(row.confirmed, &row.occurrence.currency)
    } else if row.partially_paid() {
        money(row.remaining(), &row.occurrence.currency)
    } else {
        format!(
            "{}{}",
            if estimated { "~" } else { "" },
            money(row.expected, &row.occurrence.currency)
        )
    };
    let amount_note = if row.paid() {
        let key = if row.occurrence.status == kernel::models::OccurrenceStatus::Paid
            && row.confirmed > row.expected
        {
            "bills.paid_over_short"
        } else {
            "bills.paid_label"
        };
        Some(format!(
            "<p class=\"text-xs text-success\">{}</p>",
            escape(&t(key))
        ))
    } else if row.partially_paid() {
        Some(format!(
            "<p class=\"text-xs text-secondary\">{}</p>",
            escape(&t("bills.remaining_label"))
        ))
    } else if estimated && series::has_amount_variance(&row.series) {
        Some(format!(
            "<p class=\"hidden @lg:block text-xs text-secondary privacy-sensitive\">{}</p>",
            escape(&t_with(
                "bills.amount_range",
                &[
                    (
                        "min",
                        &money(
                            row.series.expected_amount_min.unwrap_or_default(),
                            &row.occurrence.currency
                        )
                    ),
                    (
                        "max",
                        &money(
                            row.series.expected_amount_max.unwrap_or_default(),
                            &row.occurrence.currency
                        )
                    ),
                ]
            ))
        ))
    } else {
        None
    };
    let subline_date = row_date(row, today);
    let subline_class = if overdue { "text-destructive" } else { "" };
    let link = format!(
        "<a href=\"{href}\" data-turbo-frame=\"drawer\" data-turbo-prefetch=\"false\" \
            data-clickable-row-target=\"link\" \
            class=\"flex items-center gap-3 @lg:gap-4 min-w-0 flex-1 rounded-lg focus-ring outline-offset-4\">\
           <div class=\"hidden @lg:block w-14 shrink-0 text-xs {rail_class}\">{rail}</div>\
           {avatar}\
           <div class=\"min-w-0 flex-1\">\
             <p class=\"{lead_tone} text-sm font-medium truncate hover:underline\">{name}</p>\
             <p class=\"text-xs text-secondary truncate\">\
               <span class=\"@lg:hidden {subline_class}\">{subline_date} &middot;</span>\
               {subline}\
             </p>\
             {notes}\
           </div>\
           <div class=\"shrink-0 text-right min-w-0\">\
             <p class=\"text-sm font-medium {lead_tone} privacy-sensitive whitespace-nowrap\">{amount}</p>\
             {amount_note}\
           </div>\
         </a>",
        href = escape(&bill_drawer_path(series.id, Some(row.occurrence.id))),
        rail = rail_date(row, today),
        avatar = series_avatar(row),
        name = escape(&row.display_name()),
        subline = row_subline(row, suggested, ctx),
        notes = series
            .notes
            .as_deref()
            .filter(|notes| !notes.is_empty())
            .map(|notes| format!(
                "<p class=\"text-xs text-secondary truncate\">{}</p>",
                escape(notes)
            ))
            .unwrap_or_default(),
        amount = escape(&amount),
        amount_note = amount_note.unwrap_or_default(),
        subline_date = escape(&subline_date),
    );
    Html(format!(
        "<div class=\"flex items-center gap-3 @lg:gap-4 p-3 @lg:p-4\" \
            data-controller=\"clickable-row\" data-action=\"click->clickable-row#open\">\
           {link}\
           <div class=\"hidden @lg:flex shrink-0 min-w-36 justify-end\">{action}</div>\
         </div>",
        action = row_action(row, suggestion, false, ctx.today).unwrap_or_default(),
    ))
}

fn money(amount: rust_decimal::Decimal, currency: &str) -> String {
    ui::helpers::format_money(Some(&kernel::money::Money::new(amount, currency)))
        .unwrap_or_default()
}

/// `bills/_row_action`: the row's one verb (`drawer` renders the drawer's full-size verb).
pub fn row_action(
    row: &Row,
    suggestion: Option<&Suggestion>,
    drawer: bool,
    today: chrono::NaiveDate,
) -> Option<String> {
    let suggested = suggestion.is_some();
    let verb = if drawer {
        Some(drawer_verb(row, suggested))
    } else {
        row_verb(row, suggested, today)
    }?;
    if verb == Verb::Pay {
        return Some(pay_link(row).0);
    }
    let key = match verb {
        Verb::ReviewMatch => "bills.review_match",
        Verb::AddPayment => "bills.add_payment",
        Verb::FindPayment => "bills.find_payment",
        Verb::ManagePayments => "bills.manage_payments",
        Verb::Pay => "bills.pay",
    };
    let link = Link::new()
        .text(&t(key))
        .icon(verb.icon())
        .variant(if drawer { "primary" } else { "outline" })
        .size(if drawer { "md" } else { "sm" })
        .href(&bill_occurrence_path(row))
        .frame("drawer");
    Some(link.render().0)
}

/// `recurring_occurrence_path(occurrence)`.
pub fn bill_occurrence_path(row: &Row) -> String {
    format!("/recurring_occurrences/{}", row.occurrence.id)
}

/// `recurring_transactions/_pay_link`: the portal as a call to action.
pub fn pay_link(row: &Row) -> Html {
    let url = row.series.payment_url.clone().unwrap_or_default();
    Link::new()
        .text(&t("recurring_transactions.pay_action.pay"))
        .href(&url)
        .icon("external-link")
        .variant("accent")
        .size("sm")
        .attr("target", "_blank")
        .aria(
            "label",
            t_with(
                "recurring_transactions.pay_action.pay_aria",
                &[("name", &row.display_name())],
            ),
        )
        .render()
}

/// `bills/_series_avatar`: the bill's initial in a round badge (no merchant logo is stored here).
pub fn series_avatar(row: &Row) -> String {
    let initial = row
        .display_name()
        .chars()
        .next()
        .map(|c| c.to_uppercase().collect::<String>())
        .unwrap_or_default();
    format!(
        "<span class=\"w-9 h-9 rounded-full shrink-0 flex items-center justify-center bg-surface-inset text-sm font-medium text-primary\" aria-hidden=\"true\">{}</span>",
        escape(&initial)
    )
}

/// `bills/_series_menu`: edit, pause or resume, and delete a bill.
pub fn series_menu(row: &Row) -> Html {
    let active = row.series_active();
    let confirm_key = if row.typed_income() {
        "recurring_transactions.confirm_delete_income"
    } else {
        "recurring_transactions.confirm_delete"
    };
    Menu::new()
        .item(
            MenuItem::new("link")
                .text(&t("recurring_transactions.edit.trigger_label"))
                .icon("pencil")
                .href(&format!("/recurring_transactions/{}/edit", row.series.id))
                .frame("modal"),
        )
        .item(
            MenuItem::new("button")
                .text(&if active {
                    t("recurring_transactions.actions.pause")
                } else {
                    t("recurring_transactions.actions.resume")
                })
                .icon(if active { "pause" } else { "play" })
                .href(&format!(
                    "/recurring_transactions/{}/toggle_status",
                    row.series.id
                ))
                .method("post"),
        )
        .item(
            MenuItem::new("button")
                .text(&t("recurring_transactions.actions.delete"))
                .icon("trash-2")
                .href(&format!("/recurring_transactions/{}", row.series.id))
                .method("delete")
                .destructive()
                .confirm(&t_with(confirm_key, &[("name", &row.display_name())])),
        )
        .render()
}

/// `bills/_state_chips`: trial, renewal and cancellation state (nothing when none applies).
pub fn state_chips(row: &Row, today: chrono::NaiveDate) -> Html {
    let trial = row.series.trial_ends_on.filter(|date| *date >= today);
    let renews = row.series.renews_on.filter(|date| *date >= today);
    let cancelled = row.series.cancelled_on;
    if trial.is_none() && renews.is_none() && cancelled.is_none() {
        return Html(String::new());
    }
    let mut chips = String::new();
    if let Some(date) = trial {
        chips.push_str(&pill(
            &t_with(
                "bills.detail.trial_chip",
                &[("date", &l_date(date, "short"))],
            ),
            "warning",
        ));
    }
    if let Some(date) = renews {
        chips.push_str(&pill(
            &t_with(
                "bills.detail.renews_chip",
                &[("date", &l_date(date, "short"))],
            ),
            "neutral",
        ));
    }
    if let Some(date) = cancelled {
        chips.push_str(&pill(
            &t_with(
                "bills.detail.cancelled_chip",
                &[("date", &l_date(date, "short"))],
            ),
            "neutral",
        ));
    }
    Html(format!(
        "<div class=\"flex flex-wrap items-center gap-2\">{chips}</div>"
    ))
}

fn pill(label: &str, tone: &str) -> String {
    Pill::new().label(label).tone(tone).marker(false).render().0
}

/// `bills/_cancelled_notice`: a cancelled subscription whose schedule still runs, and the action
/// that stops it.
pub fn cancelled_notice(row: &Row) -> Html {
    let Some(date) = row.series.cancelled_on else {
        return Html(String::new());
    };
    if !row.series_active() {
        return Html(String::new());
    }
    let action = Link::new()
        .text(&t("recurring_transactions.actions.pause"))
        .variant("outline")
        .href(&format!(
            "/recurring_transactions/{}/toggle_status",
            row.series.id
        ))
        .method("post")
        .data("turbo_frame", "_top")
        .render();
    Html(format!(
        "<div class=\"flex items-center justify-between gap-3 bg-container-inset rounded-lg p-3\">\
           <p class=\"text-xs text-secondary\">{text}</p>{action}\
         </div>",
        text = escape(&t_with(
            "bills.cancelled_still_scheduled",
            &[("date", &l_date(date, "short"))]
        )),
        action = action.0,
    ))
}

/// `bills/_notice`: one review notice (trial, renewal or price change).
pub fn notice_row(notice: &super::overview::Notice, urgent: bool, series_name: &str) -> Html {
    let text = match &notice.kind {
        super::overview::NoticeKind::Trial => t_with(
            "bills.index.notice_trial",
            &[
                ("name", &series_name),
                ("date", &l_date(notice.date, "long")),
            ],
        ),
        super::overview::NoticeKind::Renewal => t_with(
            "bills.index.notice_renewal",
            &[
                ("name", &series_name),
                ("date", &l_date(notice.date, "long")),
            ],
        ),
        super::overview::NoticeKind::Price {
            previous,
            new,
            currency,
            percent,
            ..
        } => {
            let sign = if *percent > 0 { "+" } else { "" };
            format!(
                "<span class=\"privacy-sensitive\">{}</span>",
                escape(&t_with(
                    "bills.index.notice_price",
                    &[
                        ("name", &series_name),
                        ("from", &money(*previous, currency)),
                        ("to", &money(*new, currency)),
                        ("percent", &format!("{sign}{percent}%")),
                    ],
                ))
            )
        }
    };
    let class = if urgent {
        "text-sm text-primary font-medium"
    } else {
        "text-sm text-secondary"
    };
    let manage = Link::new()
        .text(&t("bills.manage"))
        .variant("default")
        .href(&format!("/bills/{}", notice.series_id))
        .frame("drawer")
        .data("turbo_prefetch", "false")
        .class("text-xs shrink-0")
        .render();
    Html(format!(
        "<div class=\"flex items-center justify-between gap-3 px-4 py-2.5\">\
           <p class=\"{class}\">{text}</p>{manage}\
         </div>",
        manage = manage.0,
    ))
}
