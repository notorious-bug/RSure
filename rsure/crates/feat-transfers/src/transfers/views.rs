//! The transfers views, ported from `app/views/transfers/`: the new-transfer dialog and its form
//! (`new`, `_form`), the transfer drawer (`show`) and the account links partial (`_account_links`).
//! Markup, ids and `data-*` attributes follow the ERB so the copied Stimulus controllers and CSS
//! apply unchanged.

use kernel::models::{Account, Category, Tag};
use kernel::money::Money;
use rust_decimal::Decimal;
use ui::ds::button::Button;
use ui::ds::disclosure::Disclosure;
use ui::ds::overlays::{Dialog, DialogHeader};
use ui::ds::select::{SelectItem, SelectObject};
use ui::ds::simple::DetailRow;
use ui::forms::{Field, FormBuilder};
use ui::helpers::{CustomConfirm, format_date, format_money};
use ui::html::{Attrs, Html, escape, hidden_field_tag, link_to};
use ui::i18n::t;
use ui::icons::icon;
use ui::partials::{ExchangeRateTabs, form_errors, transaction_type_tabs};
use ui::shared::ruler;
use uuid::Uuid;

use crate::model::TransferView;
use feat_taxonomy::pickers::TagSelect;

/// The route the form's exchange-rate lookups call (`exchange_rate_path`).
pub const EXCHANGE_RATE_PATH: &str = "/exchange_rate";

/// What the new-transfer form shows: the submitted values, kept as typed so a 422 re-renders them.
pub struct NewForm {
    /// The family's active accounts, alphabetically (`@accounts`).
    pub accounts: Vec<Account>,
    /// Every account of the family, id to currency (`account_currencies`).
    pub account_currencies: Vec<(Uuid, String)>,
    pub from_account_id: Option<Uuid>,
    pub to_account_id: Option<Uuid>,
    pub date: String,
    pub amount: String,
    pub exchange_rate: String,
    pub source_fee: String,
    pub destination_fee: String,
    pub tags: Vec<Tag>,
    pub tag_ids: Vec<Uuid>,
    pub idempotency_key: String,
    /// The messages of a failed submit (`@transfer.errors.full_messages`).
    pub errors: Vec<String>,
}

/// `new.html.erb`: the dialog around the form.
pub fn new_dialog(form: &NewForm) -> Html {
    Dialog::new()
        .scrollable(false)
        .header(DialogHeader::new().title(&t("transfers.new.title")))
        .body(new_form(form))
        .render()
}

/// `_form.html.erb`.
fn new_form(form: &NewForm) -> Html {
    let fields = FormBuilder::new("transfer");
    let selected: Vec<&Account> = form
        .accounts
        .iter()
        .filter(|account| {
            Some(account.id) == form.from_account_id || Some(account.id) == form.to_account_id
        })
        .collect();
    let investment_or_crypto = selected.iter().any(|account| {
        matches!(
            account.accountable_type.as_deref(),
            Some("Investment" | "Crypto")
        )
    });

    let mut body = String::new();
    if !form.errors.is_empty() {
        body.push_str(&form_errors(&form.errors).0);
    }
    body.push_str(&hidden_field_tag("transfer[idempotency_key]", &form.idempotency_key).0);
    if !investment_or_crypto {
        let active = form.from_account_id.map(|id| id.to_string());
        body.push_str(&format!(
            "<section>{}</section>",
            transaction_type_tabs("transfer", active.as_deref()).0
        ));
    }

    let items: Vec<SelectItem> = form
        .accounts
        .iter()
        .map(|account| SelectItem::new(account.id, account.name.as_deref().unwrap_or("")))
        .collect();
    let mut from = fields
        .collection_select("from_account_id", items.clone())
        .label(&t("transfers.form.from"))
        .placeholder(&t("transfers.form.select_account"))
        .variant("logo")
        .searchable()
        .hidden_data(
            Attrs::new()
                .data("transfer_form_target", "fromAccount")
                .data("action", "change->transfer-form#checkCurrencyDifference"),
        );
    if let Some(id) = form.from_account_id {
        from = from.selected(id);
    }
    let mut to = fields
        .collection_select("to_account_id", items)
        .label(&t("transfers.form.to"))
        .placeholder(&t("transfers.form.select_account"))
        .variant("logo")
        .searchable()
        .hidden_data(
            Attrs::new()
                .data("transfer_form_target", "toAccount")
                .data("action", "change->transfer-form#checkCurrencyDifference"),
        );
    if let Some(id) = form.to_account_id {
        to = to.selected(id);
    }

    let date = fields.date_field(
        "date",
        &Field::new()
            .label(&t("transfers.form.date"))
            .required()
            .value(&form.date)
            .data("transfer_form_target", "date")
            .data("action", "change->transfer-form#checkCurrencyDifference"),
    );
    let amount = fields.number_field(
        "amount",
        &Field::new()
            .label(&t("transfers.form.source_amount"))
            .required()
            .attr("min", 0)
            .placeholder("100")
            .attr("step", 0.00000001)
            .value(&form.amount)
            .data("transfer_form_target", "amount")
            .data("action", "input->transfer-form#onSourceAmountChange"),
    );
    let tags = TagSelect::new(&fields, form.tags.clone(), form.tag_ids.clone()).render();

    let convert_input = fields.number_field(
        "exchange_rate",
        &Field::new()
            .label(&t("shared.exchange_rate_tabs.exchange_rate"))
            .attr("min", "0.00000000000001")
            .attr("step", "0.00000000000001")
            .placeholder("1.0")
            .class("form-field__input")
            .value(&form.exchange_rate)
            .data("transfer_form_target", "exchangeRateField")
            .data("action", "input->transfer-form#onConvertExchangeRateChange"),
    );
    let destination_input = Html(format!(
        "<input{} />",
        Attrs::new()
            .set("type", "number")
            .set("id", "transfer_form_destination_amount")
            .set("class", "form-field__input")
            .set("min", "0")
            .set("step", "0.00000001")
            .set("placeholder", "92")
            .data("transfer_form_target", "destinationAmount")
            .data(
                "action",
                "input->transfer-form#onCalculateRateDestinationAmountChange"
            )
    ));
    let rate_tabs = ExchangeRateTabs {
        controller_id: "transfer-form".into(),
        controller_key: "transfer_form".into(),
        help_text: t("shared.exchange_rate_tabs.exchange_rate_help"),
        convert_tab_label: t("shared.exchange_rate_tabs.convert_tab"),
        calculate_rate_tab_label: t("shared.exchange_rate_tabs.calculate_rate_tab"),
        destination_amount_label: t("shared.exchange_rate_tabs.destination_amount"),
        exchange_rate_label: t("shared.exchange_rate_tabs.exchange_rate"),
        convert_input,
        destination_input,
    }
    .render();

    let source_fee = fields.number_field(
        "source_fee_amount",
        &Field::new()
            .label(&t("transfers.form.outgoing_fee"))
            .attr("min", 0)
            .placeholder("0.00")
            .attr("step", "any")
            .value(&form.source_fee)
            .data("transfer_form_target", "sourceFee"),
    );
    let destination_fee = fields.number_field(
        "destination_fee_amount",
        &Field::new()
            .label(&t("transfers.form.incoming_fee"))
            .attr("min", 0)
            .placeholder("0.00")
            .attr("step", "any")
            .value(&form.destination_fee)
            .data("transfer_form_target", "destinationFee"),
    );
    let bank_charges = Disclosure::new()
        .title(&t("transfers.form.bank_charges"))
        .open(false)
        .variant("inline")
        .content(Html(format!(
            "<div class=\"space-y-2 pt-2\">{}{}</div>",
            source_fee.0, destination_fee.0
        )))
        .render();

    body.push_str(&format!(
        "<section class=\"space-y-2\">{}{}{}{}{}{}</section>",
        from.render().0,
        to.render().0,
        date.0,
        amount.0,
        tags.0,
        rate_tabs.0
    ));
    body.push_str(&format!("<section>{}</section>", bank_charges.0));
    body.push_str(&format!(
        "<section>{}</section>",
        fields.submit(&t("transfers.form.submit")).0
    ));

    let accounts_json: serde_json::Map<String, serde_json::Value> = form
        .account_currencies
        .iter()
        .map(|(id, currency)| (id.to_string(), serde_json::Value::String(currency.clone())))
        .collect();
    let attrs = Attrs::new()
        .set("class", "space-y-4")
        .data("turbo_frame", "_top")
        .data("controller", "transfer-form")
        .data("transfer_form_exchange_rate_url_value", EXCHANGE_RATE_PATH)
        .data(
            "transfer_form_account_currencies_value",
            serde_json::Value::Object(accounts_json),
        );
    fields.form_with("/transfers", "post", &attrs, |_| Html(body))
}

/// `show.html.erb`: the transfer drawer.
pub struct Show<'a> {
    pub view: &'a TransferView,
    /// The family's categories, for the category select.
    pub categories: &'a [Category],
    /// The family's tags, for the tag picker.
    pub tags: &'a [Tag],
    /// The tags applied to the outflow leg, which the picker shows as selected.
    pub tag_ids: Vec<Uuid>,
    /// `@can_switch_investment_contribution`.
    pub can_switch_investment_contribution: bool,
    /// The family's date format, when it sets one.
    pub family_date_format: Option<&'a str>,
}

/// Formats an amount in a currency as the drawer shows money (`format_money`).
fn money(amount: Decimal, currency: &str) -> String {
    Money::try_new(amount, currency)
        .ok()
        .and_then(|money| format_money(Some(&money)))
        .unwrap_or_default()
}

/// The transfer drawer.
pub fn show_drawer(show: &Show) -> Html {
    let view = show.view;
    let id = view.transfer.id;
    let path = format!("/transfers/{id}");
    let fields = FormBuilder::new("transfer");
    let dialog = Dialog::new().frame("drawer").responsive();
    let close = dialog.close_button();

    let amount_abs = view.amount_abs();
    let currency = amount_abs.currency().iso_code.clone();
    let header = Html(format!(
        "<div class=\"flex items-start justify-between gap-4\"><div>\
         <h3 class=\"font-medium flex items-center gap-2\">\
         <span class=\"text-2xl text-primary privacy-sensitive\">{}</span>\
         <span class=\"text-lg text-secondary\">{}</span>{}</h3>\
         <span class=\"text-sm text-secondary\">{}</span></div>{}</div>",
        escape(&format_money(Some(&amount_abs)).unwrap_or_default()),
        escape(&currency),
        icon("arrow-left-right").0,
        escape(&view.name()),
        close.0,
    ));

    dialog
        .header(DialogHeader::new().custom_header().content(header))
        .body(Html::default())
        .section(&t("transfers.show.overview"), overview(show))
        .section(&t("transfers.show.details"), details(show, &fields, &path))
        .section(&t("transfers.show.settings"), settings(&path))
        .render()
}

/// The overview section: both sides, their dates and amounts, and the fees.
fn overview(show: &Show) -> Html {
    let view = show.view;
    let (Some(outflow), Some(inflow)) = (view.outflow.as_ref(), view.inflow.as_ref()) else {
        return Html::default();
    };
    let from = view.from_account();
    let to = view.to_account();
    let from_currency = from
        .and_then(|account| account.currency.clone())
        .unwrap_or_else(|| "USD".to_string());
    let to_currency = to
        .and_then(|account| account.currency.clone())
        .unwrap_or_else(|| "USD".to_string());
    let date_of = |date: Option<chrono::NaiveDate>| {
        date.map(|date| format_date(date, "long", show.family_date_format))
            .unwrap_or_default()
    };
    let outflow_amount = outflow.entry.amount;
    let inflow_amount = inflow.entry.amount;
    let source_fee = view.derived_source_fee_amount();
    let destination_fee = view.derived_destination_fee_amount();

    let mut html = String::new();
    html.push_str(
        "<div class=\"pb-4 px-3 pt-2 text-sm space-y-3 text-primary\"><div class=\"space-y-3\">",
    );
    html.push_str(&side_row(
        &t("transfers.show.from"),
        from.map(|account| (account.id, account.name.clone().unwrap_or_default())),
    ));
    html.push_str(&date_row(
        &t("transfers.show.date"),
        &date_of(outflow.entry.date),
    ));
    html.push_str(&format!(
        "<dl>{}</dl>",
        DetailRow::new(&t("transfers.show.transaction"))
            .value(&outflow.entry.name)
            .value_class("font-medium")
            .render()
            .0
    ));
    html.push_str(&amount_row(
        &t("transfers.show.transfer_amount"),
        "font-medium text-destructive privacy-sensitive",
        &money(-outflow_amount, &from_currency),
    ));
    if view.has_source_fee() {
        html.push_str(&amount_row(
            &t("transfers.show.source_fee"),
            "font-medium text-destructive privacy-sensitive",
            &money(-source_fee, &from_currency),
        ));
        html.push_str(&total_row(
            &t("transfers.show.total"),
            "font-medium text-destructive privacy-sensitive",
            &money(-(outflow_amount + source_fee), &from_currency),
        ));
    }
    html.push_str("</div>");
    html.push_str(&ruler(Some("my-2")).0);
    html.push_str("<div class=\"space-y-3\">");
    html.push_str(&side_row(
        &t("transfers.show.to"),
        to.map(|account| (account.id, account.name.clone().unwrap_or_default())),
    ));
    html.push_str(&date_row(
        &t("transfers.show.date"),
        &date_of(inflow.entry.date),
    ));
    html.push_str(&format!(
        "<dl>{}</dl>",
        DetailRow::new(&t("transfers.show.transaction"))
            .value(&inflow.entry.name)
            .value_class("font-medium")
            .render()
            .0
    ));
    html.push_str(&amount_row(
        &t("transfers.show.transfer_amount"),
        "font-medium text-success privacy-sensitive",
        &format!("+{}", money(-inflow_amount, &to_currency)),
    ));
    if view.has_destination_fee() {
        html.push_str(&amount_row(
            &t("transfers.show.destination_fee"),
            "font-medium text-destructive privacy-sensitive",
            &money(-destination_fee, &to_currency),
        ));
        html.push_str(&total_row(
            &t("transfers.show.total"),
            "font-medium text-success privacy-sensitive",
            &format!("+{}", money(-inflow_amount - destination_fee, &to_currency)),
        ));
    }
    html.push_str("</div></div>");
    Html(html)
}

fn side_row(label: &str, account: Option<(Uuid, String)>) -> String {
    let link = match account {
        Some((id, name)) => {
            link_to(
                &format!("/accounts/{id}"),
                &Attrs::new().set("data-turbo-frame", "_top"),
                &Html::text(name),
            )
            .0
        }
        None => String::new(),
    };
    format!(
        "<dl class=\"flex items-center gap-2 justify-between\"><dt class=\"text-secondary\">{}</dt>\
         <dd class=\"flex items-center gap-2 font-medium\">{link}</dd></dl>",
        escape(label)
    )
}

fn date_row(label: &str, date: &str) -> String {
    format!(
        "<dl class=\"flex items-center gap-2 justify-between\"><dt class=\"text-secondary\">{}</dt>\
         <dd class=\"font-medium\">{}</dd></dl>",
        escape(label),
        escape(date)
    )
}

fn amount_row(label: &str, class: &str, value: &str) -> String {
    format!(
        "<dl class=\"flex items-center gap-2 justify-between\"><dt class=\"text-secondary\">{}</dt>\
         <dd class=\"{class}\">{}</dd></dl>",
        escape(label),
        escape(value)
    )
}

fn total_row(label: &str, class: &str, value: &str) -> String {
    format!(
        "<dl class=\"flex items-center gap-2 justify-between pt-1 border-t border-alpha-black-50\">\
         <dt class=\"text-secondary font-medium\">{}</dt><dd class=\"{class}\">{}</dd></dl>",
        escape(label),
        escape(value)
    )
}

/// The details section: category, investment contribution, tags and notes. Each control submits
/// on its own, as Sure's separate forms do.
fn details(show: &Show, fields: &FormBuilder, path: &str) -> Html {
    let view = show.view;
    let mut html = String::from("<div class=\"space-y-2\">");

    if view.categorizable() {
        let items: Vec<SelectItem> = show
            .categories
            .iter()
            .map(|category| {
                SelectItem::new(category.id, &category.name).with_object(SelectObject {
                    color: Some(category.color.clone()),
                    lucide_icon: Some(category.lucide_icon.clone()),
                    ..SelectObject::default()
                })
            })
            .collect();
        let selected = view
            .outflow
            .as_ref()
            .and_then(|leg| leg.transaction.category_id);
        let mut select = fields
            .collection_select("category_id", items)
            .label(&t("transfers.show.category"))
            .include_blank(&t("transfers.show.uncategorized"))
            .variant("badge")
            .searchable()
            .hidden_data(Attrs::new().data("auto_submit_form_target", "auto"));
        if let Some(selected) = selected {
            select = select.selected(selected);
        }
        let form = fields.form_with(
            path,
            "patch",
            &Attrs::new().data("controller", "auto-submit-form"),
            |_| select.render(),
        );
        html.push_str(&form.0);
    }

    if show.can_switch_investment_contribution {
        let switch = fields
            .toggle("investment_contribution", view.investment_contribution())
            .render()
            .0
            .replacen(
                "role=\"switch\"",
                "role=\"switch\" data-auto-submit-form-target=\"auto\"",
                1,
            );
        let form = fields.form_with(
            path,
            "patch",
            &Attrs::new()
                .set("class", "flex items-center justify-between gap-4 py-1")
                .data("controller", "auto-submit-form"),
            |_| {
                Html(format!(
                    "<div class=\"space-y-1\"><p class=\"text-sm text-primary\">{}</p>\
                     <p class=\"text-xs text-secondary\">{}</p></div>{}",
                    escape(&t("transfers.show.investment_contribution_title")),
                    escape(&t("transfers.show.investment_contribution_subtitle")),
                    switch
                ))
            },
        );
        html.push_str(&form.0);
    }

    let tags = TagSelect::new(fields, show.tags.to_vec(), show.tag_ids.clone())
        .auto_submit(true)
        .update_url(&format!("{path}/tags"))
        .render();
    let notes = fields.textarea(
        "notes",
        &Field::new()
            .label(&t("transfers.show.note_label"))
            .placeholder(&t("transfers.show.note_placeholder"))
            .attr("rows", 5)
            .value(view.transfer.notes.clone().unwrap_or_default())
            .data("auto_submit_form_target", "auto"),
    );
    let form = fields.form_with(
        path,
        "patch",
        &Attrs::new()
            .set("class", "space-y-2")
            .data("controller", "auto-submit-form"),
        |_| Html(format!("{}{}", tags.0, notes.0)),
    );
    html.push_str(&form.0);
    html.push_str("</div>");
    Html(html)
}

/// The settings section: removing the transfer.
fn settings(path: &str) -> Html {
    let confirm = CustomConfirm::new()
        .title(&t("transfers.show.delete_title"))
        .body(&t("transfers.show.delete_subtitle"))
        .destructive(true)
        .to_data_attribute()
        .to_string();
    let delete = Button::new()
        .text(&t("transfers.show.delete"))
        .variant("outline_destructive")
        .size("md")
        .href(path)
        .method("delete")
        .frame("_top")
        .confirm(&confirm)
        .render();
    Html(format!(
        "<div class=\"pb-4\"><div class=\"flex items-center justify-between gap-2 p-3\">\
         <div class=\"text-sm space-y-1\"><h4 class=\"text-primary\">{}</h4>\
         <p class=\"text-secondary\">{}</p></div>{}</div></div>",
        escape(&t("transfers.show.delete_title")),
        escape(&t("transfers.show.delete_subtitle")),
        delete.0
    ))
}
