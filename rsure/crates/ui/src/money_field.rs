//! `shared/_money_field`: the amount input with its currency select and calculator row, driven by
//! `money_field_controller`. Markup and data attributes match Sure's partial.

use kernel::money::Currency;
use rust_decimal::Decimal;

use crate::{
    ds::button::Button,
    forms::{Field, FormBuilder},
    html::{Attrs, Html, class_names, escape},
    i18n::{t, t_with},
    icons::Icon,
};

/// Ruby's `Float#to_s` for a step such as `0.01` or `1` (`1.0`).
fn ruby_float(step: Decimal) -> String {
    let text = step.normalize().to_string();
    if text.contains('.') {
        text
    } else {
        format!("{text}.0")
    }
}

#[derive(Clone, Debug)]
pub struct MoneyField {
    form: FormBuilder,
    amount_method: String,
    currency_method: String,
    currency_value_override: Option<String>,
    default_currency: Option<String>,
    min: Option<String>,
    max: Option<String>,
    placeholder: Option<String>,
    precision: Option<u32>,
    step: Option<String>,
    currency_source: Option<String>,
    container_class: Option<String>,
    label: Option<String>,
    label_class: Option<String>,
    label_tooltip: Option<String>,
    required: bool,
    value: Option<f64>,
    decimal_value: Option<Decimal>,
    input_class: Option<String>,
    disabled: bool,
    autofocus: bool,
    amount_data: Attrs,
    auto_submit: bool,
    aria: Attrs,
    name: Option<String>,
    hide_currency: bool,
    disable_currency: bool,
    currency_data: Attrs,
    currency_options: Option<Vec<String>>,
}

impl MoneyField {
    pub fn new(form: &FormBuilder, amount_method: &str) -> Self {
        MoneyField {
            form: form.clone(),
            amount_method: amount_method.into(),
            currency_method: "currency".into(),
            currency_value_override: None,
            default_currency: None,
            min: None,
            max: None,
            placeholder: None,
            precision: None,
            step: None,
            currency_source: None,
            container_class: None,
            label: None,
            label_class: None,
            label_tooltip: None,
            required: false,
            value: None,
            decimal_value: None,
            input_class: None,
            disabled: false,
            autofocus: false,
            amount_data: Attrs::new(),
            auto_submit: false,
            aria: Attrs::new(),
            name: None,
            hide_currency: false,
            disable_currency: false,
            currency_data: Attrs::new(),
            currency_options: None,
        }
    }

    pub fn currency_method(mut self, method: &str) -> Self {
        self.currency_method = method.into();
        self
    }

    /// The model's currency (`form.object.currency`).
    pub fn currency_value(mut self, iso: &str) -> Self {
        self.currency_value_override = Some(iso.into());
        self
    }

    pub fn default_currency(mut self, iso: &str) -> Self {
        self.default_currency = Some(iso.into());
        self
    }

    pub fn min(mut self, min: impl std::fmt::Display) -> Self {
        self.min = Some(min.to_string());
        self
    }

    pub fn max(mut self, max: impl std::fmt::Display) -> Self {
        self.max = Some(max.to_string());
        self
    }

    pub fn placeholder(mut self, placeholder: &str) -> Self {
        self.placeholder = Some(placeholder.into());
        self
    }

    pub fn precision(mut self, precision: u32) -> Self {
        self.precision = Some(precision);
        self
    }

    pub fn step(mut self, step: impl std::fmt::Display) -> Self {
        self.step = Some(step.to_string());
        self
    }

    pub fn currency_source(mut self, selector: &str) -> Self {
        self.currency_source = Some(selector.into());
        self
    }

    pub fn container_class(mut self, class: &str) -> Self {
        self.container_class = Some(class.into());
        self
    }

    pub fn label(mut self, label: &str) -> Self {
        self.label = Some(label.into());
        self
    }

    pub fn label_class(mut self, class: &str) -> Self {
        self.label_class = Some(class.into());
        self
    }

    pub fn label_tooltip(mut self, text: &str) -> Self {
        self.label_tooltip = Some(text.into());
        self
    }

    pub fn required(mut self) -> Self {
        self.required = true;
        self
    }

    /// The amount to show, formatted to the precision.
    /// Sets the value from a decimal amount, rounded to the field's precision the way money is
    /// rounded elsewhere (`kernel::money::round`). Prefer this to `value` for money.
    pub fn value_decimal(mut self, value: Decimal) -> Self {
        self.decimal_value = Some(value);
        self
    }

    pub fn value(mut self, value: f64) -> Self {
        self.value = Some(value);
        self
    }

    pub fn input_class(mut self, class: &str) -> Self {
        self.input_class = Some(class.into());
        self
    }

    pub fn disabled(mut self) -> Self {
        self.disabled = true;
        self
    }

    pub fn autofocus(mut self) -> Self {
        self.autofocus = true;
        self
    }

    /// Extra `data-*` on the amount input; an `action` is kept ahead of the controller's own.
    pub fn amount_data(mut self, key: &str, value: impl std::fmt::Display) -> Self {
        self.amount_data = self.amount_data.data(key, value);
        self
    }

    pub fn auto_submit(mut self) -> Self {
        self.auto_submit = true;
        self
    }

    pub fn aria(mut self, key: &str, value: impl std::fmt::Display) -> Self {
        self.aria = self.aria.aria(key, value);
        self
    }

    /// Overrides the amount input's `name`.
    pub fn name(mut self, name: &str) -> Self {
        self.name = Some(name.into());
        self
    }

    pub fn hide_currency(mut self) -> Self {
        self.hide_currency = true;
        self
    }

    pub fn disable_currency(mut self) -> Self {
        self.disable_currency = true;
        self
    }

    pub fn currency_data(mut self, key: &str, value: impl std::fmt::Display) -> Self {
        self.currency_data = self.currency_data.data(key, value);
        self
    }

    /// The currency codes offered (`currency_picker_options_for_family`); every currency by default.
    pub fn currency_options(mut self, codes: Vec<String>) -> Self {
        self.currency_options = Some(codes);
        self
    }

    fn label_html(&self) -> String {
        let text = self
            .label
            .clone()
            .unwrap_or_else(|| t("shared.money_field.label"));
        let star = if self.required {
            "<span class=\"text-destructive ml-0.5\">*</span>"
        } else {
            ""
        };
        format!(
            "<label class=\"{}\" for=\"{}\">{}{star}</label>",
            escape(&class_names([
                "form-field__label",
                self.label_class.as_deref().unwrap_or("")
            ])),
            escape(&self.form.field_id(&self.amount_method)),
            escape(&text)
        )
    }

    fn amount_input(&self, currency: &Currency, placeholder: &str) -> String {
        let precision = self.precision.unwrap_or(currency.default_precision) as usize;
        let own_action = self.amount_data.get("data-action").map(str::to_string);
        let action = own_action
            .into_iter()
            .chain(
                [
                    "paste->money-field#pasteAmount",
                    "blur->money-field#normalizeAmount",
                    "input->money-field#updatePreview",
                    "input->money-field#updateOverflow",
                    "scroll->money-field#updateOverflow",
                    "keyup->money-field#updateOverflow",
                    "click->money-field#updateOverflow",
                ]
                .map(String::from),
            )
            .collect::<Vec<_>>()
            .join(" ");
        let step = self
            .step
            .clone()
            .unwrap_or_else(|| ruby_float(currency.step()));
        let mut field = Field::new()
            .inline()
            .class(&class_names([
                "form-field__input min-w-0 data-[clipped]:[mask-image:linear-gradient(to_right,transparent,black_calc(var(--spacing)*7))]",
                self.input_class.as_deref().unwrap_or(""),
            ]))
            .placeholder(placeholder)
            .attr("inputmode", "decimal")
            .attr("step", step);
        if let Some(value) = self.decimal_value {
            let rounded = kernel::money::round(value, precision as u32);
            field = field.value(format!("{rounded:.precision$}"));
        } else if let Some(value) = self.value {
            field = field.value(format!("{value:.precision$}"));
        }
        if self.disabled {
            field = field.flag("disabled");
        }
        if self.autofocus {
            field = field.flag("autofocus");
        }
        if self.required {
            field = field.flag("required");
        }
        field = field.data("money-field-target", "amount");
        if self.auto_submit {
            field = field.data("auto-submit-form-target", "auto");
        }
        for name in self
            .amount_data
            .names()
            .map(str::to_string)
            .collect::<Vec<_>>()
        {
            if name != "data-action"
                && let Some(value) = self.amount_data.get(&name)
            {
                field = field.attr(&name, value);
            }
        }
        field = field.attr("data-action", action);
        for name in self.aria.names().map(str::to_string).collect::<Vec<_>>() {
            if let Some(value) = self.aria.get(&name) {
                field = field.attr(&name, value);
            }
        }
        let html = self.form.text_field(&self.amount_method, &field).0;
        match &self.name {
            Some(name) => html.replacen(
                &format!(
                    "name=\"{}\"",
                    escape(&self.form.field_name(&self.amount_method))
                ),
                &format!("name=\"{}\"", escape(name)),
                1,
            ),
            None => html,
        }
    }

    fn currency_select(&self, currency: &Currency) -> String {
        let action = [
            Some("change->money-field#handleCurrencyChange".to_string()),
            self.currency_data.get("data-action").map(str::to_string),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ");
        let mut field = Field::new()
            .inline()
            .selected(&currency.iso_code)
            .class("w-fit pr-5 disabled:text-subdued form-field__input")
            .data("money-field-target", "currency");
        if self.disable_currency {
            field = field.flag("disabled");
        }
        if self.auto_submit {
            field = field.data("auto-submit-form-target", "auto");
        }
        for name in self
            .currency_data
            .names()
            .map(str::to_string)
            .collect::<Vec<_>>()
        {
            if name != "data-action"
                && let Some(value) = self.currency_data.get(&name)
            {
                field = field.attr(&name, value);
            }
        }
        field = field.attr("data-action", action);
        let codes: Vec<String> = match &self.currency_options {
            Some(codes) => codes.clone(),
            None => Currency::as_options()
                .iter()
                .map(|c| c.iso_code.clone())
                .collect(),
        };
        let choices: Vec<(&str, &str)> = codes.iter().map(|c| (c.as_str(), c.as_str())).collect();
        format!(
            "<div>{}</div>",
            self.form.select(&self.currency_method, &choices, &field).0
        )
    }

    fn operator_buttons(&self) -> String {
        let operators = [
            ("+", "+", t("shared.money_field.operator_add")),
            ("−", "-", t("shared.money_field.operator_subtract")),
            ("×", "*", t("shared.money_field.operator_multiply")),
            ("÷", "/", t("shared.money_field.operator_divide")),
        ];
        let mut out = String::new();
        for (label, operator, aria) in operators {
            let mut button = Button::new()
                .text(label)
                .variant("secondary")
                .size("sm")
                .class("grow justify-center pointer-coarse:min-h-11")
                .data(
                    "action",
                    "mousedown->money-field#insertOperator touchstart->money-field#insertOperator keydown.enter->money-field#insertOperator keydown.space->money-field#insertOperator click->money-field#insertOperator",
                )
                .data("money-field-operator-param", operator)
                .aria("label", aria);
            if self.disabled {
                button = button.flag("disabled");
            }
            out.push_str(&button.render().0);
        }
        let mut equals = Button::new()
            .text("=")
            .variant("secondary")
            .size("sm")
            .class("grow justify-center pointer-coarse:min-h-11")
            .data(
                "action",
                "mousedown->money-field#evaluateNow touchstart->money-field#evaluateNow keydown.enter->money-field#evaluateNow keydown.space->money-field#evaluateNow click->money-field#evaluateNow",
            )
            .aria("label", t("shared.money_field.operator_equals"));
        if self.disabled {
            equals = equals.flag("disabled");
        }
        out.push_str(&equals.render().0);
        out
    }

    pub fn render(&self) -> Html {
        let currency_code = self
            .currency_value_override
            .as_deref()
            .filter(|c| !c.is_empty())
            .or(self.default_currency.as_deref())
            .unwrap_or("USD");
        let currency = Currency::find(currency_code)
            .unwrap_or_else(|| panic!("unknown currency {currency_code}"));
        let min = self.min.clone().unwrap_or_else(|| "-99999999999999".into());
        let max = self.max.clone().unwrap_or_else(|| "99999999999999".into());
        let placeholder = self.placeholder.clone().unwrap_or_else(|| "100".into());
        let mut actions = vec![
            "focusin->money-field#handleFocusIn",
            "focusout->money-field#handleFocusOut",
            "pointerdown@document->money-field#pointerPressed:capture",
            "pointerup@document->money-field#pointerReleased:capture",
            "pointercancel@document->money-field#pointerReleased:capture",
            "blur@window->money-field#resetPointer",
            "turbo:morph-element->money-field#refresh",
        ];
        if self
            .currency_source
            .as_deref()
            .is_some_and(|s| !s.is_empty())
        {
            actions.push("change@document->money-field#followCurrencySource");
        }
        let mut root = Attrs::new()
            .set(
                "class",
                class_names([
                    "form-field @container",
                    self.container_class.as_deref().unwrap_or(""),
                ]),
            )
            .data("controller", "money-field")
            .data("money-field-separator-value", &currency.separator)
            .data("money-field-delimiter-value", &currency.delimiter)
            .data("money-field-separator-currency-value", &currency.iso_code);
        if let Some(precision) = self.precision {
            root = root.data("money-field-precision-value", precision);
        }
        if let Some(step) = &self.step {
            root = root.data("money-field-step-value", step);
        }
        if let Some(source) = self.currency_source.as_deref().filter(|s| !s.is_empty()) {
            root = root.data("money-field-currency-source-value", source);
        }
        root = root
            .data("action", actions.join(" "))
            .data("money-field-min-value", &min)
            .data("money-field-max-value", &max)
            .data("money-field-placeholder-value", &placeholder);
        if self.placeholder.is_none() {
            root = root.data(
                "money-field-example-placeholder-value",
                t_with(
                    "shared.money_field.expression_placeholder",
                    &[("example", &"%{example}")],
                ),
            );
        }
        root = root
            .data(
                "money-field-show-label-value",
                t("shared.money_field.calculator_show"),
            )
            .data(
                "money-field-hide-label-value",
                t("shared.money_field.calculator_hide"),
            )
            .data(
                "money-field-invalid-message-value",
                t("shared.money_field.invalid_amount"),
            )
            .data(
                "money-field-min-message-value",
                t_with("shared.money_field.below_min", &[("min", &min)]),
            )
            .data(
                "money-field-max-message-value",
                t_with("shared.money_field.above_max", &[("max", &max)]),
            );

        let header = match &self.label_tooltip {
            Some(tooltip) => format!(
                "<div class=\"form-field__header\">{}<div class=\"form-field__actions\"><div data-controller=\"tooltip\">{}<div role=\"tooltip\" data-tooltip-target=\"tooltip\" class=\"tooltip bg-inverse text-inverse text-sm p-2 rounded-md w-64\">{}</div></div></div></div>",
                self.label_html(),
                Icon::new("help-circle")
                    .size("sm")
                    .color("default")
                    .class("cursor-help")
                    .render(),
                escape(tooltip)
            ),
            None => String::new(),
        };
        let body_label = if self.label_tooltip.is_none() {
            self.label_html()
        } else {
            String::new()
        };

        let mut toggle = Button::new()
            .variant("icon")
            .icon("calculator")
            .size("sm")
            .class("-my-1 pointer-coarse:-my-3")
            .data("money-field-target", "toggle")
            .data(
                "action",
                "mousedown->money-field#keepFocus click->money-field#toggleCalculator",
            )
            .aria("label", t("shared.money_field.calculator_show"))
            .aria("expanded", "false");
        if self.disabled {
            toggle = toggle.flag("disabled");
        }
        let currency_html = if self.hide_currency {
            String::new()
        } else {
            self.currency_select(currency)
        };

        Html(format!(
            "<div{root}>{header}<div class=\"form-field__body\">{body_label}<div class=\"flex flex-wrap items-center gap-1\"><div class=\"flex items-center flex-1 gap-1 min-w-0\"><span class=\"text-subdued text-sm\" data-money-field-target=\"symbol\">{symbol}</span>{input}</div><span class=\"min-w-20 text-right text-sm text-success tabular-nums privacy-sensitive @max-sm:order-last @max-sm:basis-full @max-sm:empty:hidden\" data-money-field-target=\"preview\"></span>{toggle}{currency_html}</div><div class=\"-mt-1 grid grid-rows-[0fr] transition-[grid-template-rows] duration-200 motion-reduce:transition-none data-[expanded]:grid-rows-[1fr]\" data-money-field-target=\"operators\" inert><div class=\"overflow-hidden\"><div class=\"flex items-center gap-1 pt-3\">{operators}</div></div></div></div></div>",
            symbol = escape(&currency.symbol),
            input = self.amount_input(currency, &placeholder),
            toggle = toggle.render(),
            operators = self.operator_buttons(),
        ))
    }
}
