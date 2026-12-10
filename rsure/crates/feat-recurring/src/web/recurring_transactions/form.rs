//! `_form.html.erb`, `new.html.erb`, `edit.html.erb` and `_covered_warning.html.erb`: the add and
//! edit dialogs for a declared bill or income, and the warning when a transaction is already covered.
//! Field names, ids and `data-*` attributes follow the ERB so the frequency and category controllers
//! apply unchanged.

use chrono::NaiveDate;
use kernel::models::{Account, RecurringStatus};
use rust_decimal::Decimal;
use ui::ds::alert::Alert;
use ui::ds::disclosure::Disclosure;
use ui::ds::link::Link;
use ui::ds::overlays::{Dialog, DialogHeader};
use ui::ds::select::SelectItem;
use ui::forms::{Field, FormBuilder};
use ui::html::{Attrs, Html, escape};
use ui::i18n::{t, t_with};
use ui::money_field::MoneyField;
use ui::partials::form_errors;
use uuid::Uuid;

use super::helper::frequency_preset_options;
use crate::engine::frequency_preset::MAX_INTERVAL;
use crate::engine::frequency_preset::PresetKey;
use crate::engine::recurrence_rule::LAST;
use kernel::i18n::l_date_in;
use ui::helpers::localized_ordinal;

/// The series the dialog edits or the new bill it starts from, as the form shows it.
#[derive(Debug, Clone, Default)]
pub struct FormBill {
    /// `Some` for a persisted series (edit), `None` for a new one.
    pub id: Option<Uuid>,
    pub is_income: bool,
    pub bill_type: String,
    pub name: String,
    /// The magnitude the field shows (income is stored negative).
    pub amount: Option<Decimal>,
    pub currency: String,
    pub account_id: Option<Uuid>,
    pub category_id: Option<Uuid>,
    pub first_due_on: Option<NaiveDate>,
    pub frequency_preset: String,
    pub frequency_interval: Option<i32>,
    pub frequency_interval_unit: String,
    pub frequency_day_of_month: Option<i32>,
    pub frequency_second_day_of_month: Option<i32>,
    pub frequency_weekday: Option<i32>,
    pub frequency_month_of_year: Option<i32>,
    pub frequency_once_on: Option<NaiveDate>,
    pub end_after_count: Option<i32>,
    pub renews_on: Option<NaiveDate>,
    pub trial_ends_on: Option<NaiveDate>,
    pub cancelled_on: Option<NaiveDate>,
    pub payment_url: String,
    pub bank_reference: String,
    pub reference_only: bool,
    pub autopay: bool,
    pub notes: String,
    /// The error messages of a failed save (`@recurring_transaction.errors.full_messages`).
    pub errors: Vec<String>,
}

impl FormBill {
    /// `typed_income?`.
    pub fn typed_income(&self) -> bool {
        self.is_income || self.bill_type == "income"
    }

    /// `new_record?`.
    pub fn new_record(&self) -> bool {
        self.id.is_none()
    }
}

/// A category as the picker lists it, already ordered parents before their children.
#[derive(Debug, Clone)]
pub struct CategoryOption {
    pub id: Uuid,
    pub name: String,
    pub subcategory: bool,
}

/// What the form renders around the bill.
pub struct FormContext<'a> {
    pub bill: &'a FormBill,
    pub accounts: &'a [Account],
    pub categories: &'a [CategoryOption],
    pub categories_locked: bool,
    pub family_currency: &'a str,
    pub sibling_count: i64,
    pub source_entry_id: Option<Uuid>,
    pub allow_duplicate: bool,
    pub form_frame: Option<&'a str>,
}

/// `RecurringTransaction.amount_step`: one unit in the currency's finest shown decimal place.
pub fn amount_step(currency: &str) -> Decimal {
    let precision = kernel::money::Currency::all()
        .find(|candidate| candidate.iso_code == currency)
        .map(|candidate| candidate.default_precision)
        .unwrap_or(2);
    Decimal::new(1, precision)
}

/// `new.html.erb` and `edit.html.erb`: the dialog around the form.
pub fn dialog(title: &str, form: Html) -> Html {
    Dialog::new()
        .header(DialogHeader::new().title(title))
        .body(form)
        .render()
}

/// `_form.html.erb`.
pub fn form(ctx: &FormContext<'_>) -> Html {
    let bill = ctx.bill;
    let income = bill.typed_income();
    let fields = FormBuilder::new("recurring_transaction");
    let action = match bill.id {
        Some(id) => (format!("/recurring_transactions/{id}"), "patch"),
        None => ("/recurring_transactions".to_string(), "post"),
    };

    let mut body = String::new();
    body.push_str("<section class=\"space-y-4\">");
    if !bill.errors.is_empty() {
        body.push_str(&form_errors(&bill.errors).0);
    }

    body.push_str(
        &fields
            .text_field(
                "name",
                &Field::new()
                    .label(&t(if income {
                        "recurring_transactions.form.income_name_label"
                    } else {
                        "recurring_transactions.form.name_label"
                    }))
                    .placeholder(&t(if income {
                        "recurring_transactions.form.income_name_placeholder"
                    } else {
                        "recurring_transactions.form.name_placeholder"
                    }))
                    .value(&bill.name)
                    .flag("autofocus")
                    .required(),
            )
            .0,
    );

    if bill.new_record() {
        body.push_str(
            &MoneyField::new(&fields, "amount")
                .label(&t(if income {
                    "recurring_transactions.form.income_amount_label"
                } else {
                    "recurring_transactions.form.amount_label"
                }))
                .input_class("privacy-sensitive privacy-sensitive-interactive")
                .maybe_value(bill.amount)
                .default_currency(ctx.family_currency)
                .currency_value(if bill.currency.is_empty() {
                    ctx.family_currency
                } else {
                    &bill.currency
                })
                .step(amount_step(if bill.currency.is_empty() {
                    ctx.family_currency
                } else {
                    &bill.currency
                }))
                .min(0)
                .required()
                .render()
                .0,
        );
        body.push_str(
            &fields
                .date_field(
                    "first_due_on",
                    &Field::new()
                        .label(&t(if income {
                            "recurring_transactions.form.income_due_on_label"
                        } else {
                            "recurring_transactions.form.first_due_on_label"
                        }))
                        .value(bill.first_due_on.map(|d| d.to_string()).unwrap_or_default())
                        .required(),
                )
                .0,
        );
    } else {
        body.push_str("<div class=\"space-y-2\">");
        body.push_str(
            &MoneyField::new(&fields, "amount")
                .label(&t(if income {
                    "recurring_transactions.form.income_amount_label"
                } else {
                    "recurring_transactions.form.amount_label"
                }))
                .input_class("privacy-sensitive privacy-sensitive-interactive")
                .maybe_value(bill.amount)
                .disable_currency()
                .step(amount_step(&bill.currency))
                .min(0)
                .required()
                .render()
                .0,
        );
        body.push_str(&format!(
            "<p class=\"text-xs text-secondary\">{}</p></div>",
            escape(&t(if income {
                "recurring_transactions.form.income_amount_edit_hint"
            } else {
                "recurring_transactions.form.amount_edit_hint"
            }))
        ));
    }

    let items: Vec<SelectItem> = ctx
        .accounts
        .iter()
        .map(|account| SelectItem::new(account.id, account.name.as_deref().unwrap_or("")))
        .collect();
    let mut account_select = fields
        .collection_select("account_id", items)
        .label(&t(if income {
            "recurring_transactions.form.income_account_label"
        } else {
            "recurring_transactions.form.account_label"
        }))
        .placeholder(&t("recurring_transactions.form.account_blank"))
        .variant("logo")
        .searchable();
    if let Some(id) = bill.account_id {
        account_select = account_select.selected(id);
    }
    body.push_str(&account_select.render().0);

    if bill.new_record() && income {
        body.push_str("<input type=\"hidden\" name=\"recurring_transaction[is_income]\" value=\"1\" autocomplete=\"off\" />");
    }
    if bill.new_record()
        && let Some(entry) = ctx.source_entry_id
    {
        body.push_str(&format!(
            "<input type=\"hidden\" name=\"entry_id\" value=\"{entry}\" autocomplete=\"off\" />"
        ));
        if ctx.allow_duplicate {
            body.push_str("<input type=\"hidden\" name=\"allow_duplicate\" value=\"1\" autocomplete=\"off\" />");
        }
    }

    body.push_str(&frequency_group(ctx, &fields).0);

    if !bill.new_record()
        && ["bill", "subscription", "installment", "other"].contains(&bill.bill_type.as_str())
    {
        body.push_str(&format!(
            "<div class=\"space-y-3\" data-controller=\"frequency-fields\">{}{}<div data-frequency-fields-target=\"group\" data-presets=\"installment\" class=\"hidden\">{}<p class=\"text-xs text-secondary mt-1\">{}</p></div></div>",
            bill_type_select(&fields, bill).0,
            category_select(ctx).0,
            fields.number_field(
                "end_after_count",
                &Field::new()
                    .label(&t("recurring_transactions.form.installment_count_label"))
                    .attr("min", 2)
                    .attr("step", 1)
                    .value(bill.end_after_count.map(|n| n.to_string()).unwrap_or_default()),
            )
            .0,
            escape(&t("recurring_transactions.form.installment_count_hint")),
        ));
        if bill.bill_type == "subscription" {
            body.push_str(&format!(
                "<div class=\"space-y-2\"><div class=\"grid grid-cols-3 gap-3\">{}{}{}</div><p class=\"text-xs text-secondary\">{}</p></div>",
                fields.date_field(
                    "renews_on",
                    &Field::new()
                        .label(&t("recurring_transactions.form.renews_on_label"))
                        .value(bill.renews_on.map(|d| d.to_string()).unwrap_or_default()),
                )
                .0,
                fields.date_field(
                    "trial_ends_on",
                    &Field::new()
                        .label(&t("recurring_transactions.form.trial_ends_on_label"))
                        .value(bill.trial_ends_on.map(|d| d.to_string()).unwrap_or_default()),
                )
                .0,
                fields.date_field(
                    "cancelled_on",
                    &Field::new()
                        .label(&t("recurring_transactions.form.cancelled_on_label"))
                        .value(bill.cancelled_on.map(|d| d.to_string()).unwrap_or_default()),
                )
                .0,
                escape(&t("recurring_transactions.form.cancelled_on_hint")),
            ));
        }
    }

    if bill.new_record() && !income {
        body.push_str(&category_select(ctx).0);
    }

    body.push_str(&more_options(ctx, &fields).0);

    if ctx.sibling_count > 0 {
        body.push_str(&format!(
            "<label class=\"flex items-start gap-2 cursor-pointer\"><input type=\"checkbox\" name=\"apply_to_siblings\" id=\"apply_to_siblings\" value=\"1\" class=\"checkbox checkbox--light mt-0.5\" autocomplete=\"off\" /><span class=\"text-sm text-primary\">{}</span></label>",
            escape(&t_with(
                "recurring_transactions.form.apply_to_siblings",
                &[
                    ("count", &ctx.sibling_count),
                    ("name", &bill.name as &dyn std::fmt::Display),
                ],
            ))
        ));
    }
    body.push_str("</section>");

    let submit = fields.submit(&t(if income {
        "recurring_transactions.form.submit_income"
    } else {
        "recurring_transactions.form.submit"
    }));
    body.push_str(&format!("<section>{}</section>", submit.0));

    let mut form_attrs = Attrs::new().set("class", "space-y-4");
    if let Some(frame) = ctx.form_frame {
        form_attrs = form_attrs.data("turbo_frame", frame);
    }
    fields.form_with(&action.0, action.1, &form_attrs, |_| Html(body))
}

/// The frequency picker: the preset select, the interval, and the day details each preset shows
/// (`data-frequency-fields-target="group"`). Sure's `data-controller="frequency-fields"` wraps it.
fn frequency_group(ctx: &FormContext<'_>, fields: &FormBuilder) -> Html {
    let bill = ctx.bill;
    let income = bill.typed_income();
    let detected = PresetKey::parse(&bill.frequency_preset).unwrap_or(PresetKey::Monthly);
    let preset_choices = frequency_preset_options(detected);
    let preset_refs: Vec<(&str, &str)> = preset_choices
        .iter()
        .map(|(label, value)| (label.as_str(), *value))
        .collect();
    let preset = fields.select(
        "frequency_preset",
        &preset_refs,
        &Field::new()
            .label(&t(if income {
                "recurring_transactions.form.income_frequency_label"
            } else {
                "recurring_transactions.form.frequency_label"
            }))
            .selected(&bill.frequency_preset)
            .data("frequency_fields_target", "preset")
            .data("action", "change->frequency-fields#update"),
    );

    let unit_choices: Vec<(String, String)> = ["weekly", "monthly", "yearly"]
        .iter()
        .map(|unit| {
            (
                t(&format!(
                    "recurring_transactions.frequency_interval_units.{unit}"
                )),
                unit.to_string(),
            )
        })
        .collect();
    let unit_selected = if bill.frequency_interval_unit.is_empty() {
        "monthly".to_string()
    } else {
        bill.frequency_interval_unit.clone()
    };
    let unit = select_owned(
        fields,
        "frequency_interval_unit",
        &unit_choices,
        &Field::new()
            .label(&t(
                "recurring_transactions.form.frequency_interval_unit_label",
            ))
            .selected(unit_selected)
            .data("frequency_fields_target", "unit")
            .data("action", "change->frequency-fields#update"),
    );
    let interval = fields.number_field(
        "frequency_interval",
        &Field::new()
            .label(&t("recurring_transactions.form.frequency_interval_label"))
            .value(bill.frequency_interval.unwrap_or(2))
            .attr("min", 1)
            .attr("max", MAX_INTERVAL)
            .attr("step", 1),
    );

    let mut html = format!(
        "<div class=\"space-y-2\" data-controller=\"frequency-fields\">{}<div data-frequency-fields-target=\"group\" data-presets=\"interval\" class=\"hidden\"><div class=\"grid grid-cols-2 gap-3\">{}{}</div></div>",
        preset.0, interval.0, unit.0
    );

    if bill.new_record() {
        html.push_str(&format!(
            "<div data-frequency-fields-target=\"group\" data-presets=\"monthly,weekly,biweekly,semimonthly,quarterly,semiannual,annual,interval,custom\" class=\"hidden\"><p class=\"text-xs text-secondary\">{}</p></div>",
            escape(&t(if income {
                "recurring_transactions.form.income_frequency_new_hint"
            } else {
                "recurring_transactions.form.frequency_new_hint"
            }))
        ));
        html.push_str(&format!(
            "<div data-frequency-fields-target=\"group\" data-presets=\"once\" class=\"hidden\"><p class=\"text-xs text-secondary\">{}</p></div>",
            escape(&t(if income {
                "recurring_transactions.form.income_once_new_hint"
            } else {
                "recurring_transactions.form.once_new_hint"
            }))
        ));
    } else {
        let day = select_owned(
            fields,
            "frequency_day_of_month",
            &day_choices(),
            &Field::new()
                .label(&t("recurring_transactions.form.frequency_day_label"))
                .selected(bill.frequency_day_of_month.unwrap_or(1)),
        );
        let second_day = select_owned(
            fields,
            "frequency_second_day_of_month",
            &day_choices(),
            &Field::new()
                .label(&t("recurring_transactions.form.frequency_second_day_label"))
                .selected(bill.frequency_second_day_of_month.unwrap_or(15)),
        );
        let weekday = select_owned(
            fields,
            "frequency_weekday",
            &weekday_choices(&kernel::i18n::current_locale()),
            &Field::new()
                .label(&t("recurring_transactions.form.frequency_weekday_label"))
                .selected(bill.frequency_weekday.unwrap_or(0)),
        );
        let month = select_owned(
            fields,
            "frequency_month_of_year",
            &month_choices(&kernel::i18n::current_locale()),
            &Field::new()
                .label(&t("recurring_transactions.form.frequency_month_label"))
                .selected(bill.frequency_month_of_year.unwrap_or(1)),
        );
        html.push_str(&format!(
            "<div class=\"grid grid-cols-2 gap-3\"><div data-frequency-fields-target=\"group\" data-presets=\"monthly,semimonthly,quarterly,semiannual,annual\" data-units=\"monthly,yearly\" class=\"hidden\">{}</div><div data-frequency-fields-target=\"group\" data-presets=\"semimonthly\" class=\"hidden\">{}</div><div data-frequency-fields-target=\"group\" data-presets=\"weekly,biweekly\" data-units=\"weekly\" class=\"hidden\">{}</div><div data-frequency-fields-target=\"group\" data-presets=\"annual\" data-units=\"yearly\" class=\"hidden\">{}</div></div>",
            day.0, second_day.0, weekday.0, month.0
        ));
        html.push_str(&format!(
            "<div data-frequency-fields-target=\"group\" data-presets=\"once\" class=\"hidden\">{}<p class=\"text-xs text-secondary mt-1\">{}</p></div>",
            fields
                .date_field(
                    "frequency_once_on",
                    &Field::new()
                        .label(&t(if income {
                            "recurring_transactions.form.income_once_on_label"
                        } else {
                            "recurring_transactions.form.once_on_label"
                        }))
                        .value(bill.frequency_once_on.map(|d| d.to_string()).unwrap_or_default())
                        .required(),
                )
                .0,
            escape(&t(if income {
                "recurring_transactions.form.income_once_hint"
            } else {
                "recurring_transactions.form.once_hint"
            }))
        ));
        html.push_str(&format!(
            "<div data-frequency-fields-target=\"group\" data-presets=\"monthly,weekly,biweekly,semimonthly,quarterly,semiannual,annual,interval,custom\" class=\"hidden\"><p class=\"text-xs text-secondary\">{}</p></div>",
            escape(&t(if income {
                "recurring_transactions.form.income_frequency_hint"
            } else {
                "recurring_transactions.form.frequency_hint"
            }))
        ));
    }
    html.push_str("</div>");
    Html(html)
}

/// A select whose options are built at run time (localised labels), as `FormBuilder::select` takes
/// borrowed pairs.
fn select_owned(
    fields: &FormBuilder,
    method: &str,
    choices: &[(String, String)],
    field: &Field,
) -> Html {
    let refs: Vec<(&str, &str)> = choices
        .iter()
        .map(|(label, value)| (label.as_str(), value.as_str()))
        .collect();
    fields.select(method, &refs, field)
}

/// `frequency_day_options`: the days of the month, then the last day.
fn day_choices() -> Vec<(String, String)> {
    let mut choices: Vec<(String, String)> = (1..=31)
        .map(|day| (localized_ordinal(day), day.to_string()))
        .collect();
    choices.push((
        t("recurring_transactions.frequency.last_day"),
        LAST.to_string(),
    ));
    choices
}

/// `frequency_weekday_options`: Sunday is 0, as the rules store it.
fn weekday_choices(locale: &str) -> Vec<(String, String)> {
    // 2026-01-04 is a Sunday.
    let sunday = NaiveDate::from_ymd_opt(2026, 1, 4).unwrap_or(NaiveDate::MIN);
    (0..7)
        .map(|index| {
            let day = sunday + chrono::Duration::days(index);
            (l_date_in(locale, day, "%A"), index.to_string())
        })
        .collect()
}

/// `frequency_month_options`: January is 1.
fn month_choices(locale: &str) -> Vec<(String, String)> {
    (1..=12u32)
        .map(|month| {
            let first = NaiveDate::from_ymd_opt(2026, month, 1).unwrap_or(NaiveDate::MIN);
            (l_date_in(locale, first, "%B"), month.to_string())
        })
        .collect()
}

fn bill_type_select(fields: &FormBuilder, bill: &FormBill) -> Html {
    let choices: Vec<(String, &str)> = ["bill", "subscription", "installment", "other"]
        .iter()
        .map(|kind| (t(&format!("bills.all.types.{kind}")), *kind))
        .collect();
    let refs: Vec<(&str, &str)> = choices
        .iter()
        .map(|(label, value)| (label.as_str(), *value))
        .collect();
    fields.select(
        "bill_type",
        &refs,
        &Field::new()
            .label(&t("recurring_transactions.form.bill_type_label"))
            .selected(&bill.bill_type)
            .data("frequency_fields_target", "preset")
            .data("action", "change->frequency-fields#update"),
    )
}

/// `DS::CategorySelect` as the bill form uses it: a trigger, a search field and the category rows,
/// subcategories under their parent. The shared taxonomy picker is not a dependency of this crate,
/// so this is the local port of the parts the tests read.
fn category_select(ctx: &FormContext<'_>) -> Html {
    let selected = ctx.bill.category_id;
    let selected_name = selected
        .and_then(|id| ctx.categories.iter().find(|category| category.id == id))
        .map(|category| category.name.clone())
        .unwrap_or_else(|| t("recurring_transactions.form.category_blank"));
    let options: String = ctx
        .categories
        .iter()
        .map(|category| {
            let indicator = if category.subcategory {
                format!(
                    "<span data-testid=\"category-select-subcategory-indicator\" class=\"text-xs text-subdued\">{}</span>",
                    escape(&t("recurring_transactions.form.subcategory_indicator"))
                )
            } else {
                String::new()
            };
            format!(
                "<li data-category-select-target=\"option\" data-category-name=\"{name}\" data-category-id=\"{id}\" class=\"flex items-center justify-between\"><span>{name}</span>{indicator}</li>",
                name = escape(&category.name),
                id = category.id,
            )
        })
        .collect();
    let locked = if ctx.categories_locked {
        "true"
    } else {
        "false"
    };
    Html(format!(
        "<div class=\"space-y-2\" data-controller=\"category-select\" data-category-select-locked-value=\"{locked}\"><label class=\"form-field__label\" for=\"category_id\">{label}</label><button type=\"button\" id=\"category_id_trigger\" class=\"form-field__input text-left\" data-category-select-target=\"trigger\">{selected_name}</button><input type=\"hidden\" name=\"recurring_transaction[category_id]\" id=\"category_id\" value=\"{value}\" autocomplete=\"off\" data-category-select-target=\"input\" /><input type=\"search\" data-category-select-target=\"search\" class=\"form-field__input\" placeholder=\"{search}\" autocomplete=\"off\" /><ul data-category-select-target=\"list\" class=\"max-h-60 overflow-y-auto\">{options}</ul></div>",
        label = escape(&t("recurring_transactions.form.category_label")),
        selected_name = escape(&selected_name),
        value = selected.map(|id| id.to_string()).unwrap_or_default(),
        search = escape(&t(
            "recurring_transactions.form.category_search_placeholder"
        )),
    ))
}

/// The "more options" disclosure: payment link, bank reference, reference-only, autopay and notes.
fn more_options(ctx: &FormContext<'_>, fields: &FormBuilder) -> Html {
    let bill = ctx.bill;
    let income = bill.typed_income();
    let mut inner = String::from("<div class=\"space-y-4 pt-2\">");
    if !income {
        inner.push_str(&format!(
            "<div class=\"space-y-2\">{}<p class=\"text-xs text-secondary\">{}</p></div>",
            fields
                .text_field(
                    "payment_url",
                    &Field::new()
                        .label(&t("recurring_transactions.form.payment_url_label"))
                        .placeholder(&t("recurring_transactions.form.payment_url_placeholder"))
                        .value(&bill.payment_url)
                        .attr("inputmode", "url"),
                )
                .0,
            escape(&t("recurring_transactions.form.payment_url_hint")),
        ));
        inner.push_str(&format!(
            "<div class=\"space-y-2\">{}<p class=\"text-xs text-secondary\">{}</p></div>",
            fields
                .text_field(
                    "bank_reference",
                    &Field::new()
                        .label(&t("recurring_transactions.form.bank_reference_label"))
                        .placeholder(&t("recurring_transactions.form.bank_reference_placeholder"))
                        .value(&bill.bank_reference),
                )
                .0,
            escape(&t("recurring_transactions.form.bank_reference_hint")),
        ));
        inner.push_str(&format!(
            "<div class=\"flex items-start justify-between gap-4\"><div><p class=\"text-sm font-medium text-primary\">{}</p><p class=\"text-xs text-secondary\">{}</p></div>{}</div>",
            escape(&t("recurring_transactions.form.reference_only_label")),
            escape(&t("recurring_transactions.form.reference_only_hint")),
            fields.toggle("reference_only", bill.reference_only).render().0,
        ));
        inner.push_str(&format!(
            "<div class=\"flex items-start justify-between gap-4\"><div><p class=\"text-sm font-medium text-primary\">{}</p><p class=\"text-xs text-secondary\">{}</p></div>{}</div>",
            escape(&t("recurring_transactions.form.autopay_label")),
            escape(&t("recurring_transactions.form.autopay_hint")),
            fields.toggle("autopay", bill.autopay).render().0,
        ));
    }
    inner.push_str(&format!(
        "<div class=\"space-y-2\">{}<p class=\"text-xs text-secondary\">{}</p></div></div>",
        fields
            .textarea(
                "notes",
                &Field::new()
                    .label(&t("recurring_transactions.form.notes_label"))
                    .placeholder(&t(if income {
                        "recurring_transactions.form.income_notes_placeholder"
                    } else {
                        "recurring_transactions.form.notes_placeholder"
                    }))
                    .attr("rows", 2)
                    .value(&bill.notes),
            )
            .0,
        escape(&t(if income {
            "recurring_transactions.form.income_notes_hint"
        } else {
            "recurring_transactions.form.notes_hint"
        })),
    ));
    Disclosure::new()
        .title(&t("recurring_transactions.form.more_options"))
        .content(Html(inner))
        .render()
}

/// `_covered_warning.html.erb`: a transaction a bill already covers, with the way to that bill.
pub fn covered_warning(series: &CoveringSeries, ctx: &FormContext<'_>) -> Html {
    let prefix = "recurring_transactions.new";
    let suggested = series.status == RecurringStatus::Suggested;
    let covered = if series.income {
        format!("{prefix}.covered_income")
    } else {
        format!("{prefix}.covered")
    };
    let title = if suggested {
        t(&format!("{covered}_suggested_title"))
    } else {
        t(&format!("{covered}_title"))
    };
    let body = if suggested {
        t_with(
            &format!("{covered}_suggested_body"),
            &[("name", &series.display_name)],
        )
    } else {
        t_with(
            &format!("{covered}_body"),
            &[("name", &series.display_name)],
        )
    };
    let mut actions = String::new();
    if suggested {
        actions.push_str(
            &Link::new()
                .text(&t(&format!("{covered}_confirm")))
                .variant("primary")
                .href(&format!("/recurring_transactions/{}/confirm", series.id))
                .method("post")
                .frame("_top")
                .render()
                .0,
        );
    }
    actions.push_str(
        &Link::new()
            .text(&t(&format!("{covered}_open")))
            .variant("default")
            .href(&format!("/bills/{}", series.id))
            .frame("_top")
            .render()
            .0,
    );
    let alert = Alert::new()
        .title(&title)
        .variant("warning")
        .live("polite")
        .content(Html(format!(
            "<p>{}</p><div class=\"flex flex-wrap items-center gap-3\">{actions}</div>",
            escape(&body)
        )))
        .render();
    let create_anyway = t(&format!("{covered}_create_anyway"));
    let separate = Disclosure::new()
        .title(&create_anyway)
        .align("left")
        .content(Html(format!(
            "<div class=\"pt-2\">{}</div>",
            form(&FormContext {
                bill: ctx.bill,
                accounts: ctx.accounts,
                categories: ctx.categories,
                categories_locked: ctx.categories_locked,
                family_currency: ctx.family_currency,
                sibling_count: 0,
                source_entry_id: ctx.source_entry_id,
                allow_duplicate: true,
                form_frame: Some("modal"),
            })
            .0
        )))
        .render();
    Html(format!(
        "<div class=\"mb-5\">{}</div>{}",
        alert.0, separate.0
    ))
}

/// The series that covers a transaction the dialog started from.
#[derive(Debug, Clone)]
pub struct CoveringSeries {
    pub id: Uuid,
    pub display_name: String,
    pub status: RecurringStatus,
    pub income: bool,
}

/// MoneyField::value_decimal when there is an amount to show.
trait MaybeValue {
    fn maybe_value(self, amount: Option<Decimal>) -> Self;
}

impl MaybeValue for MoneyField {
    fn maybe_value(self, amount: Option<Decimal>) -> Self {
        match amount {
            Some(amount) => self.value_decimal(amount),
            None => self,
        }
    }
}
