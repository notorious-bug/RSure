//! `DS::MerchantSelect`: the family-merchant dropdown of the transaction forms, with inline
//! "create merchant". Provider logos are out of scope, so every merchant shows its initial.

use kernel::models::Merchant;
use ui::{
    ds::simple::{FilledIcon, SearchInput},
    forms::FormBuilder,
    html::{Attrs, Html, bool_str, class_names, content_tag, escape},
    i18n::t,
    icons::icon,
};
use uuid::Uuid;

use super::{field_label, menu_id, next_instance};

const MENU_PLACEMENTS: [&str; 3] = ["auto", "down", "up"];

#[derive(Clone, Debug)]
pub struct MerchantSelect {
    form: FormBuilder,
    method: String,
    merchants: Vec<Merchant>,
    selected_id: Option<Uuid>,
    disabled: bool,
    auto_submit: bool,
    menu_placement: String,
    label: Option<String>,
    include_blank: Option<String>,
    /// Makes this picker's menu id unique (see `menu_id`).
    instance: u64,
}

impl MerchantSelect {
    /// `method` is the field's attribute (`merchant_id`); `merchants` are the family's merchants.
    pub fn new(
        form: &FormBuilder,
        method: &str,
        merchants: Vec<Merchant>,
        selected_id: Option<Uuid>,
    ) -> Self {
        MerchantSelect {
            form: form.clone(),
            method: method.into(),
            merchants,
            selected_id,
            disabled: false,
            auto_submit: false,
            menu_placement: "auto".into(),
            label: None,
            include_blank: None,
            instance: next_instance(),
        }
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn auto_submit(mut self, auto_submit: bool) -> Self {
        self.auto_submit = auto_submit;
        self
    }

    /// `auto`, `down` or `up`; anything else (in any case) is `auto`.
    pub fn menu_placement(mut self, placement: &str) -> Self {
        let normalized = placement.to_lowercase();
        self.menu_placement = if MENU_PLACEMENTS.contains(&normalized.as_str()) {
            normalized
        } else {
            "auto".into()
        };
        self
    }

    /// A visible label above the trigger (`label:`).
    pub fn label(mut self, label: &str) -> Self {
        self.label = Some(label.into());
        self
    }

    /// The text of the empty first option and of the empty trigger (`include_blank:`).
    pub fn include_blank(mut self, text: &str) -> Self {
        self.include_blank = Some(text.into());
        self
    }

    fn selected(&self) -> Option<&Merchant> {
        self.selected_id
            .and_then(|id| self.merchants.iter().find(|merchant| merchant.id == id))
    }

    pub fn render(&self) -> Html {
        let field_name = self.form.field_name(&self.method);
        let field_id = self.form.field_id(&self.method);
        let menu_id = menu_id("merchant_select_", &field_name, self.instance);
        let selected_id = self
            .selected_id
            .map(|id| id.to_string())
            .unwrap_or_default();

        let root = Attrs::new()
            .set("class", "relative")
            .set("data-controller", "merchant-select")
            .set(
                "data-merchant-select-create-url-value",
                "/family_merchants.json",
            )
            .set("data-merchant-select-field-name-value", &field_name)
            .set("data-merchant-select-disabled-value", bool_str(self.disabled))
            .set(
                "data-merchant-select-auto-submit-value",
                bool_str(self.auto_submit),
            )
            .set(
                "data-merchant-select-menu-placement-value",
                &self.menu_placement,
            )
            .set(
                "data-merchant-select-error-message-value",
                t("transactions.form.create_merchant_error"),
            )
            .set(
                "data-action",
                "click@window->merchant-select#handleOutsideClick keydown->merchant-select#handleKeydown",
            );

        let label = match &self.label {
            Some(text) => field_label(&self.form, &self.method, text).0,
            None => String::new(),
        };
        let trigger = self.trigger(&field_id, &menu_id);
        let hidden = format!(
            "<input{} />",
            Attrs::new()
                .set("type", "hidden")
                .set("name", &field_name)
                .set("value", &selected_id)
                .set("data-merchant-select-target", "hiddenInput")
                .set("data-action", "change->transaction-name-preview#update")
                .flag("disabled", self.disabled)
        );
        let menu = if self.disabled {
            String::new()
        } else {
            self.menu(&menu_id, &selected_id).0
        };

        content_tag(
            "div",
            &root,
            &Html(format!(
                "<div class=\"form-field\"><div class=\"form-field__body\">{label}{trigger}</div></div>{hidden}{menu}"
            )),
        )
    }

    fn trigger(&self, field_id: &str, menu_id: &str) -> Html {
        let content = match self.selected() {
            Some(merchant) => Html(format!(
                "{}<span class=\"truncate\">{}</span>",
                avatar(&merchant.name).0,
                escape(&merchant.name)
            )),
            None => content_tag(
                "span",
                &Attrs::new().set("class", "text-secondary"),
                &Html::text(self.include_blank.as_deref().unwrap_or("")),
            ),
        };
        let container = content_tag(
            "span",
            &Attrs::new()
                .set("class", "flex items-center gap-2 truncate")
                .set("data-merchant-select-target", "selectionContainer"),
            &content,
        );
        content_tag(
            "button",
            &Attrs::new()
                .set("type", "button")
                .set(
                    "class",
                    class_names([
                        "form-field__input w-full flex items-center gap-2",
                        if self.disabled {
                            "cursor-not-allowed text-subdued"
                        } else {
                            ""
                        },
                    ]),
                )
                .set("data-merchant-select-target", "button")
                .set("data-action", "click->merchant-select#toggle")
                .set("id", field_id)
                .set("aria-haspopup", "listbox")
                .set("aria-expanded", "false")
                .set("aria-controls", menu_id)
                .flag("disabled", self.disabled),
            &container,
        )
    }

    fn menu(&self, menu_id: &str, selected_id: &str) -> Html {
        let search = SearchInput::new()
            .variant("embedded")
            .class("flex-1 min-w-0")
            .placeholder(&t("transactions.form.merchant_search_placeholder"))
            .data("merchant_select_target", "search")
            .data(
                "action",
                "input->merchant-select#filter keydown->merchant-select#handleSearchKeydown",
            )
            .render();

        let mut options = String::new();
        if let Some(text) = self
            .include_blank
            .as_deref()
            .filter(|text| !text.is_empty())
        {
            options.push_str(&blank_option(text, selected_id.is_empty()).0);
        }
        for merchant in &self.merchants {
            let selected = merchant.id.to_string() == selected_id;
            options.push_str(&option(merchant, selected).0);
        }
        let list = content_tag(
            "div",
            &Attrs::new()
                .set("class", "flex flex-col gap-0.5 max-h-64 overflow-auto")
                .set("id", menu_id)
                .set("role", "listbox")
                .set("tabindex", "-1")
                .set("data-merchant-select-target", "listbox"),
            &Html(options),
        );
        let create = format!(
            "<button type=\"button\" class=\"hidden text-primary text-sm cursor-pointer items-center gap-2 px-3 py-1.5 rounded-lg hover:bg-container-inset-hover\" data-merchant-select-target=\"createForm\" data-action=\"click->merchant-select#createMerchant\">{}<span>{} \"<span data-merchant-select-create-name></span>\"</span></button>",
            icon("plus"),
            escape(&t("transactions.form.create_merchant"))
        );
        let create_error = "<p class=\"hidden px-3 py-1 text-xs text-destructive\" data-merchant-select-target=\"createError\" aria-live=\"assertive\" aria-atomic=\"true\"></p>";
        let search_row = content_tag(
            "div",
            &Attrs::new().set(
                "class",
                "flex items-center bg-container border border-secondary rounded-lg mb-1 focus-ring-within transition-shadow",
            ),
            &search,
        );

        content_tag(
            "div",
            &Attrs::new()
                .set(
                    "class",
                    "absolute z-50 p-1.5 w-full min-w-32 rounded-lg shadow-lg shadow-border-xs bg-container mt-1.5 transition duration-150 ease-out -translate-y-1 opacity-0 hidden",
                )
                .set("data-merchant-select-target", "menu"),
            &Html(format!("{search_row}{list}{create}{create_error}")),
        )
    }
}

/// The first option, which clears the selection. It has no merchant id.
fn blank_option(text: &str, selected: bool) -> Html {
    let class = class_names([
        "filterable-item text-primary text-sm cursor-pointer flex items-center gap-2 px-3 py-2 rounded-lg hover:bg-container-inset-hover",
        if selected { "bg-container-inset" } else { "" },
    ]);
    let check = check_mark(selected);
    content_tag(
        "button",
        &Attrs::new()
            .set("type", "button")
            .set("class", class)
            .set("role", "option")
            .set("aria-selected", bool_str(selected))
            .set("tabindex", "-1")
            .set("data-action", "click->merchant-select#selectOption")
            .set("data-merchant-select-target", "option")
            .set("data-merchant-id", "")
            .set("data-merchant-name", "")
            .set("data-filter-name", text),
        &Html(format!(
            "{check}<span class=\"text-secondary\">{}</span>",
            escape(text)
        )),
    )
}

/// One merchant in the list (`DS::MerchantSelect`'s option).
pub fn option(merchant: &Merchant, selected: bool) -> Html {
    let class = class_names([
        "filterable-item text-primary text-sm cursor-pointer flex items-center gap-2 px-3 py-2 rounded-lg hover:bg-container-inset-hover",
        if selected { "bg-container-inset" } else { "" },
    ]);
    content_tag(
        "button",
        &Attrs::new()
            .set("type", "button")
            .set("class", class)
            .set("role", "option")
            .set("aria-selected", bool_str(selected))
            .set("tabindex", "-1")
            .set("data-action", "click->merchant-select#selectOption")
            .set("data-merchant-select-target", "option")
            .set("data-merchant-id", merchant.id)
            .set("data-merchant-name", &merchant.name)
            .set("data-filter-name", &merchant.name),
        &Html(format!(
            "{}<span data-merchant-select-avatar class=\"shrink-0\">{}</span><span data-merchant-select-name class=\"truncate\">{}</span>",
            check_mark(selected),
            avatar(&merchant.name).0,
            escape(&merchant.name)
        )),
    )
}

/// The check mark, shown only on the selected option.
fn check_mark(selected: bool) -> Html {
    content_tag(
        "span",
        &Attrs::new().set(
            "class",
            class_names([
                "check-icon w-5 shrink-0",
                if selected { "" } else { "hidden" },
            ]),
        ),
        &icon("check"),
    )
}

/// The merchant's initial on a round filled background (no provider logos).
fn avatar(name: &str) -> Html {
    FilledIcon::new()
        .variant("text")
        .text(name)
        .size("sm")
        .rounded()
        .render()
}
