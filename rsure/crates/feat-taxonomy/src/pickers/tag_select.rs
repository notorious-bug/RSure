//! `DS::TagSelect`: the multi-select of tags in the transaction forms and rows, with inline
//! "create tag" and an optional save-error line for auto-submitting pages.

use kernel::models::Tag;
use ui::{
    ds::{pill::Pill, simple::SearchInput},
    forms::FormBuilder,
    html::{Attrs, Html, bool_str, class_names, content_tag, escape},
    i18n::t,
    icons::icon,
};
use uuid::Uuid;

use super::{field_label, menu_id, next_instance};

/// `Tag::COLORS.first`, the color a tag created inline starts with.
const DEFAULT_COLOR: &str = "#e99537";
const MENU_PLACEMENTS: [&str; 3] = ["auto", "down", "up"];

#[derive(Clone, Debug)]
pub struct TagSelect {
    form: FormBuilder,
    tags: Vec<Tag>,
    selected_ids: Vec<Uuid>,
    attribute: String,
    label: Option<String>,
    show_label: bool,
    disabled: bool,
    auto_submit: bool,
    update_url: Option<String>,
    menu_placement: String,
    offset: i32,
    compact: bool,
    /// Makes this picker's menu id unique (see `menu_id`).
    instance: u64,
}

impl TagSelect {
    /// `form` scopes the field; `tags` are the family's tags and `selected_ids` the ones applied.
    pub fn new(form: &FormBuilder, tags: Vec<Tag>, selected_ids: Vec<Uuid>) -> Self {
        TagSelect {
            form: form.clone(),
            tags,
            selected_ids,
            attribute: "tag_ids".into(),
            label: None,
            show_label: true,
            disabled: false,
            auto_submit: false,
            update_url: None,
            menu_placement: "auto".into(),
            offset: 6,
            compact: false,
            instance: next_instance(),
        }
    }

    /// The attribute the field submits (`attribute:`, default `tag_ids`).
    pub fn attribute(mut self, attribute: &str) -> Self {
        self.attribute = attribute.into();
        self
    }

    /// The visible label (`label:`), which defaults to "Tags".
    pub fn label(mut self, label: &str) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Without the visible label, the trigger gets an `aria-label` instead (`show_label: false`).
    pub fn show_label(mut self, show_label: bool) -> Self {
        self.show_label = show_label;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn auto_submit(mut self, auto_submit: bool) -> Self {
        self.auto_submit = auto_submit;
        self
    }

    pub fn update_url(mut self, url: &str) -> Self {
        self.update_url = Some(url.into());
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

    pub fn offset(mut self, offset: i32) -> Self {
        self.offset = offset;
        self
    }

    /// The dense variant for split rows: the trigger keeps a plain input's height.
    pub fn compact(mut self, compact: bool) -> Self {
        self.compact = compact;
        self
    }

    pub fn render(&self) -> Html {
        let field_name = format!("{}[]", self.form.field_name(&self.attribute));
        let field_id = self.form.field_id(&self.attribute);
        let menu_id = menu_id("tag_select_", &field_name, self.instance);
        let label = self
            .label
            .clone()
            .unwrap_or_else(|| t("transactions.form.tags_label"));

        let root = Attrs::new()
            .set("data-controller", "tag-select")
            .set("data-tag-select-create-url-value", "/tags.json")
            .set("data-tag-select-field-name-value", &field_name)
            .set("data-tag-select-default-color-value", DEFAULT_COLOR)
            .set("data-tag-select-disabled-value", bool_str(self.disabled))
            .set(
                "data-tag-select-auto-submit-value",
                bool_str(self.auto_submit),
            )
            .set(
                "data-tag-select-update-url-value",
                self.update_url.as_deref().unwrap_or(""),
            )
            .set("data-tag-select-menu-placement-value", &self.menu_placement)
            .set("data-tag-select-offset-value", self.offset)
            .set(
                "data-action",
                "click@window->tag-select#handleOutsideClick keydown->tag-select#handleKeydown",
            );

        let label_html = if self.show_label {
            field_label(&self.form, &self.attribute, &label)
        } else {
            Html::default()
        };
        let trigger = self.trigger(&field_id, &menu_id, &label);
        let hidden = format!(
            "<div data-tag-select-hidden-inputs><input{} /></div>",
            Attrs::new()
                .set("type", "hidden")
                .set("name", &field_name)
                .set("value", "")
                .flag("disabled", self.disabled)
        );
        let menu = if self.disabled {
            String::new()
        } else {
            self.menu(&menu_id).0
        };
        let save_error = if self.auto_submit {
            format!(
                "<p class=\"hidden mt-1 text-xs text-destructive\" data-tag-select-target=\"saveError\" role=\"alert\">{}</p>",
                escape(&t("transactions.form.tags_save_error"))
            )
        } else {
            String::new()
        };

        let body = format!(
            "<div class=\"relative\"><div class=\"form-field\"><div class=\"form-field__body\">{label_html}{trigger}</div></div>{hidden}{menu}</div>"
        );
        content_tag("div", &root, &Html(format!("{body}{save_error}")))
    }

    fn trigger(&self, field_id: &str, menu_id: &str, label: &str) -> Html {
        let height = if self.compact { "min-h-5" } else { "min-h-7" };
        let selection = if self.compact { "-my-0.5" } else { "" };
        let none = t("transactions.form.none");
        let class = class_names([
            "form-field__input form-field__input--multiselect-trigger",
            height,
            "flex items-center gap-2 pr-8",
            if self.disabled {
                "cursor-not-allowed text-subdued"
            } else {
                ""
            },
        ]);
        let attrs = Attrs::new()
            .set("type", "button")
            .set("class", class)
            .set("data-tag-select-target", "button")
            .set("data-action", "click->tag-select#toggle")
            .set("id", field_id)
            .set("aria-haspopup", "listbox")
            .set("aria-expanded", "false")
            .set("aria-controls", menu_id)
            .set_opt("aria-label", (!self.show_label).then_some(label))
            .flag("disabled", self.disabled);
        let selection_attrs = Attrs::new()
            .set("class", class_names(["flex flex-wrap gap-1", selection]))
            .set("data-tag-select-target", "selectionContainer")
            .set("data-placeholder", &none);
        let placeholder = content_tag(
            "span",
            &Attrs::new().set("class", "text-secondary"),
            &Html::text(&none),
        );
        let selection = content_tag("span", &selection_attrs, &placeholder);
        content_tag("button", &attrs, &selection)
    }

    fn menu(&self, menu_id: &str) -> Html {
        let search = SearchInput::new()
            .variant("embedded")
            .class("flex-1 min-w-0")
            .placeholder(&t("transactions.form.tag_search_placeholder"))
            .data("tag_select_target", "search")
            .data(
                "action",
                "input->tag-select#filter keydown->tag-select#handleSearchKeydown",
            )
            .render();

        let options: String = self
            .tags
            .iter()
            .map(|tag| option(tag, self.selected_ids.contains(&tag.id)).0)
            .collect();
        let create_name = format!(
            "<span>{} \"<span data-tag-select-create-name></span>\"</span>",
            escape(&t("transactions.form.create_tag"))
        );
        let create = format!(
            "<button type=\"button\" class=\"hidden text-primary text-sm cursor-pointer items-center gap-2 px-3 py-1.5 rounded-lg hover:bg-container-inset-hover\" data-tag-select-target=\"createForm\" data-action=\"click->tag-select#createTag\">{}{create_name}</button>",
            icon("plus")
        );
        let create_error = "<p class=\"hidden px-3 py-1 text-xs text-destructive\" data-tag-select-target=\"createError\" aria-live=\"assertive\" aria-atomic=\"true\"></p>";

        let list = content_tag(
            "div",
            &Attrs::new()
                .set("class", "flex flex-col gap-1 max-h-64 overflow-auto")
                .set("id", menu_id)
                .set("role", "listbox")
                .set("aria-multiselectable", "true")
                .set("tabindex", "-1"),
            &Html(format!("{options}{create}{create_error}")),
        );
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
                .set("data-tag-select-target", "menu"),
            &Html(format!("{search_row}{list}")),
        )
    }
}

/// One tag in the list, with the check mark and the tag's pill (`DS::TagSelect`'s option).
pub fn option(tag: &Tag, selected: bool) -> Html {
    let name = tag.name.clone().unwrap_or_default();
    let class = class_names([
        "filterable-item text-primary text-sm cursor-pointer flex items-center gap-2 px-3 py-2 rounded-lg hover:bg-container-inset-hover",
        if selected { "bg-container-inset" } else { "" },
    ]);
    let check = content_tag(
        "span",
        &Attrs::new().set(
            "class",
            class_names([
                "check-icon w-5 shrink-0",
                if selected { "" } else { "hidden" },
            ]),
        ),
        &icon("check"),
    );
    let pill = Pill::new()
        .label(&name)
        .marker(false)
        .size("md")
        .custom_color(&tag.color)
        .render();
    let badge = content_tag(
        "span",
        &Attrs::new().set("data-tag-select-badge", ""),
        &pill,
    );
    content_tag(
        "button",
        &Attrs::new()
            .set("type", "button")
            .set("class", class)
            .set("role", "option")
            .set("aria-selected", bool_str(selected))
            .set("tabindex", "-1")
            .set("data-action", "click->tag-select#toggleTag")
            .set("data-tag-select-target", "option")
            .set("data-tag-id", tag.id)
            .set("data-tag-name", &name)
            .set("data-tag-color", &tag.color)
            .set("data-filter-name", &name),
        &Html(format!("{check}{badge}")),
    )
}
