//! The form builder, money field and combobox: Sure's `StyledFormBuilderTest` and the
//! form-related `ApplicationHelperTest`, with every field type also compared with the HTML
//! Sure's `StyledFormBuilder` renders.

mod common;

use common::*;
use ui::{
    combobox::Combobox,
    ds::select::SelectItem,
    forms::{Field, FormBuilder},
    html::{Attrs, Html},
    money_field::MoneyField,
};

fn builder() -> FormBuilder {
    FormBuilder::new("account_statement")
}

// ---- styled_form_builder_test.rb

#[test]
fn a_labelled_file_field_sits_in_a_form_field_with_its_label() {
    let html = builder().file_field("files", &Field::new().label("Statement files"));

    assert_selector(&html, ".form-field");
    assert_selector(
        &html,
        ".form-field label.form-field__label[for='account_statement_files']",
    );
    assert_selector(
        &html,
        ".form-field input[type=file].file\\:bg-container-inset",
    );
    assert_golden("form_file_label", &html);
}

// text-destructive inverts in dark mode; a raw palette class does not.
#[test]
fn a_required_field_marks_its_label_with_the_destructive_token() {
    let html = builder().text_field("name", &Field::new().label("Name").required());

    assert_selector_text(&html, "label.form-field__label span.text-destructive", "*");
}

// The dropzones pass `hidden` and draw their own target: no wrapper, and their classes merged in.
#[test]
fn an_unlabelled_file_field_comes_back_bare_and_keeps_the_callers_classes() {
    let html = builder().file_field("files", &Field::new().class("hidden").flag("multiple"));

    assert_no_selector(&html, ".form-field");
    assert_selector(&html, "input[type=file].hidden");
    assert_golden("form_file_bare", &html);
}

// ---- application_helper_test.rb: styled_form_with

#[test]
fn styled_form_with_keeps_a_fields_help_text_when_the_field_has_no_label() {
    let form = FormBuilder::new("account");
    let html = form.form_with("/", "post", &Attrs::new(), |f| {
        f.text_field(
            "name",
            &Field::new()
                .no_label()
                .help_text("Shown to everyone in the family"),
        )
    });

    assert_selector_text(
        &html,
        "p#account_name_help_text",
        "Shown to everyone in the family",
    );
    assert_eq!(
        attr(&html, "input[name='account[name]']", "aria-describedby").as_deref(),
        Some("account_name_help_text")
    );
}

#[test]
fn form_with_adds_the_method_override_and_csrf_token() {
    let html = ui::context::sync_scope(
        ui::context::RenderContext {
            csrf_token: Some("tok".into()),
            turbo_frame_request_id: None,
        },
        || FormBuilder::bare().form_with("/things/1", "patch", &Attrs::new(), |_| Html::default()),
    );

    assert_selector(
        &html,
        "form[action='/things/1'][method='post'][accept-charset='UTF-8']",
    );
    assert_selector(&html, "input[type=hidden][name=_method][value=patch]");
    assert_selector(
        &html,
        "input[type=hidden][name=authenticity_token][value=tok]",
    );

    let get = FormBuilder::bare().form_with("/search", "get", &Attrs::new(), |_| Html::default());
    assert_selector(&get, "form[method='get']");
    assert_no_selector(&get, "input[name=_method]");
}

// ---- text-like fields, compared with Sure

#[test]
fn text_fields_render_like_sure() {
    let f = builder();
    assert_golden(
        "form_text_label",
        &f.text_field("name", &Field::new().label("Name")),
    );
    assert_golden(
        "form_text_required_placeholder",
        &f.text_field(
            "name",
            &Field::new()
                .label("Name")
                .required()
                .placeholder("Acme")
                .container_class("w-full")
                .data("x", "y")
                .flag("autofocus"),
        ),
    );
    assert_golden(
        "form_text_label_true",
        &f.text_field("first_name", &Field::new().label_auto()),
    );
    assert_golden(
        "form_text_help",
        &f.text_field(
            "name",
            &Field::new().label("Name").help_text("Shown to all"),
        ),
    );
    assert_golden(
        "form_text_nolabel_help",
        &f.text_field(
            "name",
            &Field::new()
                .no_label()
                .help_text("Shown to everyone in the family"),
        ),
    );
    assert_golden("form_text_nolabel", &f.text_field("name", &Field::new()));
    assert_golden(
        "form_text_inline",
        &f.text_field("name", &Field::new().inline().class("extra")),
    );
    assert_golden(
        "form_text_tooltip",
        &f.text_field("name", &Field::new().label("Name").label_tooltip("Tip")),
    );
}

#[test]
fn typed_fields_render_like_sure() {
    let f = builder();
    assert_golden(
        "form_number",
        &f.number_field(
            "amount",
            &Field::new()
                .label("Amount")
                .attr("step", "0.01")
                .attr("min", 0),
        ),
    );
    let both = Html(format!(
        "{}{}",
        f.email_field("email", &Field::new().label("Email")),
        f.password_field(
            "password",
            &Field::new()
                .label("Password")
                .attr("autocomplete", "new-password")
        )
    ));
    assert_golden("form_email_password", &both);
    assert_golden(
        "form_date",
        &f.date_field("start_on", &Field::new().label("Start").required()),
    );
    assert_golden(
        "form_textarea",
        &f.textarea("notes", &Field::new().label("Notes").attr("rows", 4)),
    );
    let more = Html(format!(
        "{}{}{}",
        f.search_field("q", &Field::new().placeholder("Search")),
        f.url_field("site", &Field::new().label("Site")),
        f.telephone_field("phone", &Field::new().label("Phone"))
    ));
    assert_golden("form_search_url_tel", &more);
    assert_golden(
        "form_color",
        &f.color_field("color", &Field::new().label("Color")),
    );
}

#[test]
fn radio_buttons_and_labels_render_like_sure() {
    let f = builder();
    let radios = Html(format!(
        "{}{}",
        f.radio_button("kind", "a", &Field::new()),
        f.radio_button("kind", "b", &Field::new().class("x"))
    ));
    assert_golden("form_radio", &radios);
    assert_golden("form_label_plain", &f.label("name", Some("Name")));
}

#[test]
fn file_fields_that_are_required_render_like_sure() {
    let html = builder().file_field(
        "files",
        &Field::new()
            .label("Files")
            .required()
            .attr("accept", ".csv"),
    );
    assert_golden("form_file_required", &html);
}

#[test]
fn selects_render_like_sure() {
    let f = builder();
    let kinds = [("One", "1"), ("Two", "2")];
    assert_golden(
        "form_select_basic",
        &f.select(
            "kind",
            &kinds,
            &Field::new().label("Kind").selected("2").class("w-fit"),
        ),
    );
    assert_golden(
        "form_select_blank_required",
        &f.select(
            "kind",
            &kinds,
            &Field::new().label("Kind").include_blank().required(),
        ),
    );
    assert_golden(
        "form_select_inline",
        &f.select(
            "currency",
            &[("USD", "USD"), ("EUR", "EUR")],
            &Field::new()
                .inline()
                .selected("EUR")
                .class("w-fit pr-5")
                .flag("disabled")
                .data("x", "y"),
        ),
    );
    assert_golden(
        "form_select_prompt",
        &f.select(
            "kind",
            &[("One", "1")],
            &Field::new().label("Kind").prompt("Pick one"),
        ),
    );
    assert_golden(
        "form_select_grouped_disabled",
        &f.select(
            "kind",
            &kinds,
            &Field::new().label("Kind").disabled_value("2"),
        ),
    );
    assert_golden(
        "form_select_help",
        &f.select(
            "kind",
            &[("A & B", "a&b")],
            &Field::new().label("Kind").help_text("Help"),
        ),
    );
}

#[test]
fn collection_select_toggle_and_submit_render_like_sure() {
    let f = builder();
    let select = f
        .collection_select(
            "kind",
            vec![SelectItem::new(1, "Groceries"), SelectItem::new(2, "Rent")],
        )
        .selected(2)
        .include_blank("None")
        .searchable()
        .label("Kind")
        .hidden_data(Attrs::new().data("x", "y"))
        .render();
    assert_golden("form_collection_select", &select);

    assert_golden("form_toggle", &f.toggle("active", true).render());
    assert_golden(
        "form_toggle_off_disabled",
        &f.toggle("active", false)
            .disabled(true)
            .checked_value("yes")
            .unchecked_value("no")
            .data("action", "x#y")
            .render(),
    );
    assert_golden("form_submit_default", &f.submit("Save"));
    assert_golden(
        "form_submit_data",
        &f.submit_with("Go", Attrs::new().data("x", "y")),
    );
}

// ---- money field

#[test]
fn money_fields_render_like_sure() {
    let f = builder();
    assert_golden(
        "money_field_default",
        &MoneyField::new(&f, "amount").label("Amount").render(),
    );
    assert_golden(
        "money_field_options",
        &MoneyField::new(&f, "amount")
            .label("Amount")
            .required()
            .default_currency("EUR")
            .precision(0)
            .step(1)
            .min(0)
            .max(100)
            .placeholder("10")
            .container_class("w-full")
            .input_class("x")
            .disabled()
            .auto_submit()
            .currency_source("#acct")
            .value(12.5)
            .label_class("lbl")
            .autofocus()
            .amount_data("action", "a#b")
            .amount_data("x", "y")
            .aria("describedby", "d")
            .name("n[amt]")
            .render(),
    );
    assert_golden(
        "money_field_tooltip_hide_currency",
        &MoneyField::new(&f, "amount")
            .label_tooltip("Tip")
            .hide_currency()
            .currency_value("JPY")
            .render(),
    );
    assert_golden(
        "money_field_currency_data",
        &MoneyField::new(&f, "amount")
            .currency_method("cur")
            .currency_data("action", "x#y")
            .currency_data("foo", "bar")
            .disable_currency()
            .render(),
    );
}

#[test]
fn a_money_field_renders_a_decimal_value_with_half_away_from_zero_rounding() {
    // 10.005 is 10.00499... as an f64, so rounding through f64 would show 10.00.
    let f = builder();
    let html = MoneyField::new(&f, "amount")
        .precision(2)
        .value_decimal(rust_decimal::Decimal::new(10005, 3))
        .render();
    assert!(
        html.as_str().contains(r#"value="10.01""#),
        "{}",
        html.as_str()
    );
}

#[test]
fn a_money_field_offers_the_given_currencies_and_selects_its_own() {
    let html = MoneyField::new(&builder(), "amount")
        .currency_value("EUR")
        .currency_options(vec!["EUR".into(), "USD".into()])
        .render();

    assert_eq!(count(&html, "select option"), 2);
    assert_selector_text(&html, "select option[selected]", "EUR");
    assert_selector_text(&html, "[data-money-field-target=symbol]", "€");
    assert_eq!(
        attr(
            &html,
            "[data-controller=money-field]",
            "data-money-field-separator-value"
        )
        .as_deref(),
        Some(",")
    );
}

// ---- combobox

#[test]
fn comboboxes_render_like_sure() {
    let f = builder();
    assert_golden(
        "combobox_basic",
        &Combobox::new(&f, "security_id", "/securities?country_code=US")
            .label("Search security")
            .placeholder("Search…")
            .required()
            .render(),
    );
    assert_golden(
        "combobox_name_when_new",
        &Combobox::new(&f, "ticker", "/securities?country_code=US")
            .name_when_new("model[manual_ticker]")
            .label("Holding")
            .placeholder("Ticker")
            .required()
            .render(),
    );
}

#[test]
fn the_combobox_style_takes_the_csp_nonce() {
    let html = Combobox::new(&builder(), "ticker", "/securities")
        .nonce("abc")
        .render();

    assert_selector(&html, "style[nonce='abc']");
}
