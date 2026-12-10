//! The occurrence drawer, ported from `app/views/recurring_occurrences/show.html.erb` and
//! `_candidate.html.erb`. Markup, ids, `data-*` attributes and translation keys follow the ERB so the
//! copied Stimulus controllers and CSS apply unchanged.

use std::collections::HashMap;

use chrono::NaiveDate;
use kernel::i18n::{l_date, t, t_with};
use kernel::models::{
    Entry, OccurrenceStatus, RecurringAllocation, RecurringOccurrence, RecurringStatus,
    RecurringTransaction,
};
use kernel::money::{self, Money};
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use ui::ds::button::Button;
use ui::ds::disclosure::Disclosure;
use ui::ds::link::Link;
use ui::ds::overlays::{Dialog, DialogHeader, Menu, MenuItem};
use ui::ds::pill::Pill;
use ui::ds::progress_ring::ProgressRing;
use ui::ds::simple::SearchInput;
use ui::forms::{Field, FormBuilder};
use ui::html::{Html, escape, hidden_field_tag, random_hex8};
use ui::icons::Icon;
use ui::money_field::MoneyField;

use super::labels;
use super::picker::Candidate;
use crate::engine::matcher::Explanation;
use crate::engine::occurrence;
use crate::engine::series;

/// An allocation of the occurrence and the entry it links, if any.
pub struct Payment {
    pub allocation: RecurringAllocation,
    pub entry: Option<Entry>,
}

/// Everything the drawer shows, computed by the controller.
pub struct Drawer {
    pub occurrence: RecurringOccurrence,
    pub series: RecurringTransaction,
    pub today: NaiveDate,
    /// `resolved_expected_amount`.
    pub expected: Decimal,
    /// `confirmed_allocated`.
    pub confirmed: Decimal,
    pub overdue: bool,
    pub overpaid: bool,
    /// Every allocation of the occurrence, by `paid_on`.
    pub payments: Vec<Payment>,
    /// The suggestion waiting for review, if the matcher made one.
    pub suggestion: Option<Payment>,
    /// `@candidate_query`, the search text.
    pub query: String,
    pub ranked: Vec<(Candidate, Explanation)>,
    pub other: Vec<Candidate>,
    /// `Allocator.remaining_by_entry`, keyed by entry id.
    pub remaining_by_entry: HashMap<uuid::Uuid, Decimal>,
}

impl Drawer {
    fn remaining(&self) -> Decimal {
        occurrence::remaining_amount(self.expected, self.confirmed)
    }

    fn scheduled(&self) -> bool {
        self.occurrence.status == OccurrenceStatus::Scheduled
    }

    fn currency(&self) -> &str {
        &self.occurrence.currency
    }

    fn due_on(&self) -> NaiveDate {
        occurrence::effective_due_on(self.occurrence.due_on, self.occurrence.snoozed_until)
    }
}

fn money(amount: Decimal, currency: &str) -> String {
    Money::new(amount, currency).format()
}

/// The member route prefix of the occurrence (`recurring_occurrence_path`).
pub fn occurrence_path(id: uuid::Uuid) -> String {
    format!("/recurring_occurrences/{id}")
}

/// The CSRF field a form written by hand carries, as `form_with` and `button_to` add it.
fn csrf_field() -> String {
    hidden_field_tag(
        "authenticity_token",
        &ui::context::csrf_token().unwrap_or_default(),
    )
    .0
}

/// The reasons a payment matched, as the drawer words them.
fn reasons_for(
    drawer: &Drawer,
    explanation: &Explanation,
    actual: Decimal,
    paid_on: Option<NaiveDate>,
) -> Vec<String> {
    labels::match_reasons(
        &explanation.signals.to_json(),
        drawer.currency(),
        Some(drawer.expected),
        Some(actual),
        Some(drawer.due_on()),
        paid_on,
    )
}

/// The reasons a stored suggestion matched (`bills_match_reasons(@pending_suggestion.match_signals)`).
fn reasons_for_payment(drawer: &Drawer, payment: &Payment) -> Vec<String> {
    let actual = payment
        .entry
        .as_ref()
        .map(|entry| entry.amount.abs())
        .unwrap_or_default();
    labels::match_reasons(
        &payment.allocation.match_signals,
        drawer.currency(),
        Some(drawer.expected),
        Some(actual),
        Some(drawer.due_on()),
        payment.allocation.paid_on,
    )
}

fn pills(reasons: &[String]) -> String {
    reasons
        .iter()
        .map(|reason| {
            Pill::new()
                .label(reason)
                .tone("neutral")
                .marker(false)
                .render()
                .0
        })
        .collect()
}

/// `show.html.erb`: the dialog in the drawer frame.
pub fn show(drawer: &Drawer) -> Html {
    let occurrence = &drawer.occurrence;
    let series = &drawer.series;
    let currency = drawer.currency();
    let title_id = format!("title-{}", random_hex8());
    let paid_status = occurrence.status == OccurrenceStatus::Paid;
    let percent = if drawer.expected > Decimal::ZERO {
        money::round(drawer.confirmed / drawer.expected * Decimal::from(100), 0)
            .to_i64()
            .unwrap_or(0)
            .clamp(0, 100)
    } else {
        0
    };
    let tone = if paid_status {
        "success"
    } else if drawer.overdue {
        "destructive"
    } else {
        "neutral"
    };
    let due_class = if drawer.overdue {
        "text-destructive"
    } else {
        "text-secondary"
    };

    let dialog = Dialog::new().frame("drawer").responsive();
    let header = DialogHeader::new()
        .custom_header()
        .content(Html::raw(format!(
            "<div class=\"flex items-start justify-between gap-3\">\
           <div class=\"min-w-0\">\
             <h2 id=\"{title_id}\" class=\"text-lg font-medium text-primary truncate\">{name}</h2>\
             <p class=\"text-sm {due_class}\">{due}</p>\
           </div>\
           {close}\
         </div>",
            name = escape(series::display_name(series, None).unwrap_or_default()),
            due = escape(&labels::due_label(
                occurrence,
                series,
                drawer.today,
                drawer.overdue
            )),
            close = dialog.close_button().0,
        )));

    let status_line = match occurrence.status {
        OccurrenceStatus::Paid => t_with(
            "recurring_occurrences.show.paid_headline",
            &[("amount", &money(drawer.confirmed, currency))],
        ),
        OccurrenceStatus::Skipped => t("recurring_occurrences.show.skipped"),
        OccurrenceStatus::Missed => t("recurring_occurrences.show.missed"),
        _ => t_with(
            "recurring_occurrences.show.remaining",
            &[("amount", &money(drawer.remaining(), currency))],
        ),
    };
    let overpaid = if drawer.overpaid {
        format!(
            " &middot; {}",
            escape(&t("recurring_occurrences.show.overpaid"))
        )
    } else {
        String::new()
    };
    let paid_of = t_with(
        "recurring_occurrences.show.paid_of",
        &[
            ("paid", &money(drawer.confirmed, currency)),
            ("expected", &money(drawer.expected, currency)),
        ],
    );
    let ring = ProgressRing::new(percent).size(56).tone(tone).render();

    let mut body = format!(
        "<div class=\"space-y-4\">\
           <div class=\"flex items-center gap-4\">\
             <div class=\"min-w-0 space-y-0.5\">\
               <p class=\"text-2xl font-medium text-primary privacy-sensitive\">{status_line}</p>\
               <p class=\"text-sm text-secondary privacy-sensitive\">{paid_of}{overpaid}</p>\
             </div>\
             <div class=\"ml-auto shrink-0\">{ring}</div>\
           </div>",
        status_line = escape(&status_line),
        paid_of = escape(&paid_of),
        ring = ring.0,
    );

    if !drawer.payments.is_empty() {
        body.push_str(&format!(
            "<div class=\"space-y-1\">\
               <p class=\"text-xs font-medium text-secondary uppercase\">{payments}</p>\
               <div class=\"bg-container-inset rounded-lg divide-y divide-subdued\">",
            payments = escape(&t("recurring_occurrences.show.payments")),
        ));
        for payment in &drawer.payments {
            body.push_str(&payment_row(payment, currency));
        }
        body.push_str("</div></div>");
    }

    if let Some(suggestion) = &drawer.suggestion {
        body.push_str(&review_block(drawer, suggestion));
    }

    if drawer.scheduled() {
        body.push_str(&finder(drawer));
    }

    body.push_str(&actions(drawer));
    body.push_str("</div>");

    dialog.header(header).body(Html::raw(body)).render()
}

fn payment_name(entry: Option<&Entry>) -> String {
    entry
        .map(|entry| entry.name.trim())
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| t("recurring_occurrences.show.manual_payment"))
}

fn paid_on_line(paid_on: Option<NaiveDate>) -> String {
    paid_on
        .map(|date| {
            format!(
                "<p class=\"text-xs text-secondary\">{}</p>",
                escape(&l_date(date, "short_with_year"))
            )
        })
        .unwrap_or_default()
}

fn payment_row(payment: &Payment, currency: &str) -> String {
    let unlink = Link::new()
        .text(&t("recurring_occurrences.show.unlink"))
        .variant("ghost")
        .size("sm")
        .href(&format!("/recurring_allocations/{}", payment.allocation.id))
        .method("delete")
        .render();
    format!(
        "<div class=\"flex items-center justify-between gap-3 px-3 py-2\">\
           <div class=\"min-w-0\">\
             <p class=\"text-sm text-primary truncate\">{name}</p>{date}\
           </div>\
           <div class=\"flex items-center gap-2 shrink-0\">\
             <span class=\"text-sm text-primary privacy-sensitive\">{amount}</span>{unlink}\
           </div>\
         </div>",
        name = escape(&payment_name(payment.entry.as_ref())),
        date = paid_on_line(payment.allocation.paid_on),
        amount = escape(&money(payment.allocation.allocated_amount, currency)),
        unlink = unlink.0,
    )
}

/// The suggestion a person reviews: confirm it, or reject it.
fn review_block(drawer: &Drawer, suggestion: &Payment) -> String {
    let reasons = reasons_for_payment(drawer, suggestion);
    let id = suggestion.allocation.id;
    let link = Link::new()
        .text(&t("recurring_occurrences.show.link_payment"))
        .variant("primary")
        .href(&format!("/recurring_allocations/{id}/confirm"))
        .method("post")
        .render();
    let reject = Link::new()
        .text(&t("recurring_occurrences.show.not_this_one"))
        .variant("ghost")
        .href(&format!("/recurring_allocations/{id}/reject"))
        .method("post")
        .render();
    let reason_row = if reasons.is_empty() {
        String::new()
    } else {
        format!(
            "<div class=\"flex flex-wrap gap-1.5\">{}</div>",
            pills(&reasons)
        )
    };
    format!(
        "<div class=\"space-y-2\">\
           <p class=\"text-xs font-medium text-secondary uppercase\">{heading}</p>\
           <div class=\"bg-container-inset rounded-lg p-3 space-y-3\">\
             <div class=\"flex items-start justify-between gap-3\">\
               <div class=\"min-w-0 space-y-0.5\">\
                 <p class=\"text-sm font-medium text-primary truncate\">{name}</p>{date}\
               </div>\
               <p class=\"text-sm font-medium text-primary privacy-sensitive shrink-0\">{amount}</p>\
             </div>\
             {reason_row}\
             <div class=\"flex items-center gap-2\">{link}{reject}</div>\
           </div>\
         </div>",
        heading = escape(&t("recurring_occurrences.show.review_heading")),
        name = escape(&payment_name(suggestion.entry.as_ref())),
        date = paid_on_line(suggestion.allocation.paid_on),
        amount = escape(&money(
            suggestion.allocation.allocated_amount,
            drawer.currency()
        )),
        link = link.0,
        reject = reject.0,
    )
}

/// The picker: the ranked list, the search with the fallback list, and the manual payment form.
fn finder(drawer: &Drawer) -> String {
    let partially = occurrence::partially_paid(true, drawer.confirmed, drawer.expected);
    let heading = if partially {
        t("recurring_occurrences.show.add_heading")
    } else {
        t("recurring_occurrences.show.find_heading")
    };

    let ranked = match drawer.ranked.split_first() {
        Some(((best, best_explanation), rest)) => {
            let mut html = candidate(
                drawer,
                best,
                true,
                &reasons_for(
                    drawer,
                    best_explanation,
                    best.entry.amount.abs(),
                    best.entry.date,
                ),
                drawer.remaining_by_entry.get(&best.entry.id).copied(),
            );
            if !rest.is_empty() {
                let mut rows = String::new();
                for (entry, explanation) in rest {
                    rows.push_str(&candidate(
                        drawer,
                        entry,
                        false,
                        &reasons_for(
                            drawer,
                            explanation,
                            entry.entry.amount.abs(),
                            entry.entry.date,
                        ),
                        drawer.remaining_by_entry.get(&entry.entry.id).copied(),
                    ));
                }
                html.push_str(&format!(
                    "<p class=\"text-xs font-medium text-secondary uppercase pt-1\">{other}</p>\
                     <div class=\"divide-y divide-subdued\">{rows}</div>",
                    other = escape(&t("recurring_occurrences.show.other_matches")),
                ));
            }
            html
        }
        None => format!(
            "<p class=\"text-sm text-secondary px-1\">{}</p>",
            escape(&t("recurring_occurrences.show.no_ranked_candidates"))
        ),
    };

    let placeholder = t("recurring_occurrences.show.search_placeholder");
    let search = SearchInput::new()
        .name("q")
        .value(&drawer.query)
        .placeholder(&placeholder)
        .aria_label(&placeholder)
        .render();
    let fallback = if drawer.other.is_empty() {
        let message = if drawer.query.is_empty() {
            t("recurring_occurrences.show.no_candidates")
        } else {
            t_with(
                "recurring_occurrences.show.no_search_results",
                &[("query", &drawer.query)],
            )
        };
        format!(
            "<p class=\"text-sm text-secondary px-1\">{}</p>",
            escape(&message)
        )
    } else {
        let rows: String = drawer
            .other
            .iter()
            .map(|entry| {
                candidate(
                    drawer,
                    entry,
                    false,
                    &[],
                    drawer.remaining_by_entry.get(&entry.entry.id).copied(),
                )
            })
            .collect();
        format!("<div class=\"divide-y divide-subdued\">{rows}</div>")
    };
    let search_form = format!(
        "<form action=\"{action}\" method=\"get\" data-turbo-frame=\"drawer\">{search}</form>",
        action = escape(&occurrence_path(drawer.occurrence.id)),
        search = search.0,
    );
    let search_disclosure = Disclosure::new()
        .title(&t("recurring_occurrences.show.search_all"))
        .align("left")
        .open(!drawer.query.is_empty() || drawer.ranked.is_empty())
        .content(Html::raw(format!(
            "<div class=\"space-y-2 pt-1\">{search_form}{fallback}</div>"
        )))
        .render();

    let manual_disclosure = Disclosure::new()
        .title(&t("recurring_occurrences.show.cant_find"))
        .align("left")
        .content(Html::raw(format!(
            "<div class=\"space-y-2 pt-1\">\
               <p class=\"text-xs text-secondary\">{explainer}</p>{manual}\
             </div>",
            explainer = escape(&t("recurring_occurrences.show.manual_explainer")),
            manual = manual_form(drawer),
        )))
        .render();

    format!(
        "<div class=\"space-y-2\">\
           <p class=\"text-xs font-medium text-secondary uppercase\">{heading}</p>\
           <div class=\"space-y-2\">{ranked}</div>{search}{manual}\
         </div>",
        heading = escape(&heading),
        ranked = ranked,
        search = search_disclosure.0,
        manual = manual_disclosure.0,
    )
}

/// Ruby's `Float#to_s` for a step such as `0.01` or `1` (`1.0`), as the money field writes it.
fn ruby_float(step: Decimal) -> String {
    let text = step.normalize().to_string();
    if text.contains('.') {
        text
    } else {
        format!("{text}.0")
    }
}

/// The boxed amount and date fields of the manual payment, which submit to the allocations route.
fn manual_form(drawer: &Drawer) -> String {
    let currency = drawer.currency();
    let remaining = drawer.remaining();
    let step = ruby_float(Money::new(Decimal::ZERO, currency).currency().step());
    let fields = FormBuilder::bare();
    let mut amount = MoneyField::new(&fields, "amount")
        .label(&t("recurring_occurrences.show.manual_amount_label"))
        .input_class("privacy-sensitive privacy-sensitive-interactive")
        .currency_value(currency)
        .disable_currency()
        .step(step.clone())
        .min(step);
    if remaining > Decimal::ZERO {
        amount = amount.value_decimal(remaining);
    }
    let date = fields.date_field(
        "paid_on",
        &Field::new()
            .label(&t("recurring_occurrences.show.manual_date_label"))
            .value(drawer.today),
    );
    let submit = Button::new()
        .text(&t("recurring_occurrences.show.record_payment"))
        .variant("secondary")
        .full_width()
        .attr("type", "submit")
        .render();
    format!(
        "<form action=\"{action}/allocations\" method=\"post\" class=\"space-y-2\">{csrf}\
           <div class=\"grid grid-cols-2 gap-2\">{amount}{date}</div>{submit}\
         </form>",
        action = escape(&occurrence_path(drawer.occurrence.id)),
        csrf = csrf_field(),
        amount = amount.render().0,
        date = date.0,
        submit = submit.0,
    )
}

/// `_candidate.html.erb`: the strongest candidate as a card, the others as rows that post on tap.
fn candidate(
    drawer: &Drawer,
    candidate: &Candidate,
    promoted: bool,
    reasons: &[String],
    remaining: Option<Decimal>,
) -> String {
    let entry = &candidate.entry;
    let currency = entry
        .currency
        .clone()
        .unwrap_or_else(|| drawer.occurrence.currency.clone());
    let amount = money(entry.amount.abs(), &currency);
    let used_up = remaining == Some(Decimal::ZERO);
    let usage = if used_up {
        Pill::new()
            .label(&t("recurring_occurrences.show.used_up"))
            .title(&t("recurring_occurrences.show.used_up_hint"))
            .tone("warning")
            .marker(false)
            .render()
            .0
    } else if let Some(remaining) = remaining {
        format!(
            "<span class=\"privacy-sensitive\">{}</span>",
            Pill::new()
                .label(&t_with(
                    "recurring_occurrences.show.amount_left",
                    &[("amount", &money(remaining, &currency))],
                ))
                .tone("neutral")
                .marker(false)
                .render()
                .0
        )
    } else {
        String::new()
    };
    let action = format!(
        "{}/allocations?entry_id={}",
        occurrence_path(drawer.occurrence.id),
        entry.id
    );
    let date = l_date(entry.date.unwrap_or(drawer.today), "short_with_year");
    let account = candidate
        .account_name
        .as_deref()
        .map(|name| format!(" &middot; {}", escape(name)))
        .unwrap_or_default();

    if promoted {
        let link = Button::new()
            .text(&t("recurring_occurrences.show.link_payment"))
            .variant("primary")
            .full_width()
            .href(&action)
            .method("post");
        let link = if used_up {
            link.attr("disabled", "disabled")
        } else {
            link
        };
        let pill_row = if reasons.is_empty() && usage.is_empty() {
            String::new()
        } else {
            format!(
                "<div class=\"flex flex-wrap gap-1.5\">{usage}{}</div>",
                pills(reasons)
            )
        };
        return format!(
            "<div class=\"bg-container-inset rounded-lg p-3 space-y-3\">\
               <div class=\"flex items-start justify-between gap-3\">\
                 <div class=\"min-w-0 space-y-0.5\">\
                   <p class=\"text-sm font-medium text-primary truncate\">{name}</p>\
                   <p class=\"text-xs text-secondary\">{date}{account}</p>\
                 </div>\
                 <p class=\"text-sm font-medium text-primary privacy-sensitive shrink-0\">{amount}</p>\
               </div>\
               {pill_row}\
               {link}\
             </div>",
            name = escape(&entry.name),
            date = escape(&date),
            amount = escape(&amount),
            link = link.render().0,
        );
    }

    let detail = if reasons.is_empty() {
        String::new()
    } else {
        format!(" &middot; {}", escape(&reasons.join(" · ")))
    };
    let disabled = if used_up { " disabled" } else { "" };
    format!(
        "<form action=\"{action}\" method=\"post\" class=\"w-full\">{csrf}\
           <button type=\"submit\"{disabled} class=\"w-full text-left flex items-center justify-between gap-3 px-3 py-3 rounded-lg hover:bg-container-inset disabled:opacity-60 disabled:cursor-not-allowed disabled:hover:bg-transparent\">\
             <span class=\"min-w-0\">\
               <span class=\"block text-sm text-primary truncate\">{name}</span>\
               <span class=\"block text-xs text-secondary truncate\">{date}{detail}</span>\
             </span>\
             <span class=\"flex items-center gap-2 shrink-0\">{usage}<span class=\"text-sm text-primary privacy-sensitive\">{amount}</span></span>\
           </button>\
         </form>",
        action = escape(&action),
        csrf = csrf_field(),
        name = escape(&entry.name),
        date = escape(&date),
        amount = escape(&amount),
    )
}

/// The actions at the foot of the drawer, ranked by importance.
fn actions(drawer: &Drawer) -> String {
    let id = drawer.occurrence.id;
    let series = &drawer.series;
    let primary = if drawer.scheduled() {
        let mark_paid = Link::new()
            .text(&t("recurring_occurrences.show.mark_paid"))
            .variant("secondary")
            .href(&format!("{}/mark_paid", occurrence_path(id)))
            .method("post")
            .render();
        let active = series.status == RecurringStatus::Active;
        let toggle = if active {
            t("recurring_transactions.actions.pause")
        } else {
            t("recurring_transactions.actions.resume")
        };
        let menu = Menu::new()
            .item(
                MenuItem::new("button")
                    .text(&t("recurring_occurrences.show.skip"))
                    .icon("skip-forward")
                    .href(&format!("{}/skip", occurrence_path(id)))
                    .method("post"),
            )
            .item(
                MenuItem::new("button")
                    .text(&t("recurring_occurrences.show.snooze_week"))
                    .icon("alarm-clock")
                    .href(&format!(
                        "{}/snooze?until={}",
                        occurrence_path(id),
                        drawer.today + chrono::Duration::days(7)
                    ))
                    .method("patch"),
            )
            .item(MenuItem::new("divider"))
            .item(
                MenuItem::new("link")
                    .text(&t("bills.show.edit"))
                    .icon("pencil")
                    .href(&format!("/recurring_transactions/{}/edit", series.id))
                    .frame("modal"),
            )
            .item(
                MenuItem::new("button")
                    .text(&toggle)
                    .icon(if active { "pause" } else { "play" })
                    .href(&format!(
                        "/recurring_transactions/{}/toggle_status",
                        series.id
                    ))
                    .method("post")
                    .frame("_top"),
            );
        format!(
            "<div class=\"flex items-start justify-between gap-3\">\
               <div class=\"min-w-0\">{mark_paid}<p class=\"text-xs text-secondary pt-1\">{hint}</p></div>{menu}\
             </div>",
            mark_paid = mark_paid.0,
            hint = escape(&t("recurring_occurrences.show.mark_paid_hint")),
            menu = menu.render().0,
        )
    } else {
        Link::new()
            .text(&t("recurring_occurrences.show.reopen"))
            .variant("outline")
            .href(&format!("{}/reopen", occurrence_path(id)))
            .method("post")
            .render()
            .0
    };

    let view_bill = Link::new()
        .text(&t("recurring_occurrences.show.view_bill"))
        .variant("default")
        .href(&format!("/bills/{}?occurrence={}", series.id, id))
        .frame("drawer")
        .data("turbo_prefetch", "false")
        .render();
    format!(
        "<div class=\"pt-2 border-t border-subdued space-y-3\">\
           {primary}\
           <div class=\"flex items-center justify-between gap-2\">{view_bill}{pay_action}</div>\
         </div>",
        view_bill = view_bill.0,
        pay_action = pay_action(drawer),
    )
}

/// `recurring_transactions/_pay_action` as the drawer renders it (`show_add: false`), beside "View
/// bill". Autopay is information, so its saved link is demoted to a quiet control; otherwise a saved
/// link is the way to pay. With no link the drawer offers nothing.
fn pay_action(drawer: &Drawer) -> String {
    let series = &drawer.series;
    let name = series::display_name(series, None).unwrap_or_default();
    let link = series
        .payment_url
        .as_deref()
        .filter(|url| series::valid_payment_url(url));
    match link {
        Some(href) if series.autopay => {
            Link::new()
                .text(&t("recurring_transactions.pay_action.autopay"))
                .icon("refresh-cw")
                .variant("ghost")
                .size("sm")
                .href(href)
                .attr("target", "_blank")
                .aria(
                    "label",
                    t_with(
                        "recurring_transactions.pay_action.autopay_aria",
                        &[("name", &name)],
                    ),
                )
                .render()
                .0
        }
        None if series.autopay => format!(
            "<span class=\"inline-flex items-center gap-1 px-2 py-1 text-sm text-secondary\">{icon}{text}</span>",
            icon = Icon::new("refresh-cw")
                .size("sm")
                .color("current")
                .render()
                .0,
            text = escape(&t("recurring_transactions.pay_action.autopay")),
        ),
        Some(href) => {
            Link::new()
                .text(&t("recurring_transactions.pay_action.pay"))
                .icon("external-link")
                .icon_right()
                .variant("accent")
                .size("sm")
                .href(href)
                .attr("target", "_blank")
                .aria(
                    "label",
                    t_with(
                        "recurring_transactions.pay_action.pay_aria",
                        &[("name", &name)],
                    ),
                )
                .render()
                .0
        }
        None => String::new(),
    }
}
