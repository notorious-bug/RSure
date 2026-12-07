//! `DS::Select`: the listbox that replaces `<select>`.

use askama::Template;

use crate::{
    html::{Attrs, Html, escape},
    i18n::t,
    icons::Icon,
};

/// The record behind an item, as far as the select reads it (`color`, `lucide_icon`, `logo_url`,
/// `parent_id` on Sure's models).
#[derive(Clone, Debug, Default)]
pub struct SelectObject {
    pub color: Option<String>,
    pub lucide_icon: Option<String>,
    pub logo_url: Option<String>,
    pub parent_id: Option<String>,
}

#[derive(Clone, Debug)]
pub struct SelectItem {
    pub value: Option<String>,
    pub label: String,
    pub object: Option<SelectObject>,
}

impl SelectItem {
    pub fn new(value: impl std::fmt::Display, label: &str) -> Self {
        SelectItem {
            value: Some(value.to_string()),
            label: label.into(),
            object: None,
        }
    }

    pub fn with_object(mut self, object: SelectObject) -> Self {
        self.object = Some(object);
        self
    }
}

const DEFAULT_COLOR: &str = "#737373";

#[derive(Template, Clone, Debug)]
#[template(path = "ds/select.html")]
pub struct Select {
    /// The form's object name (`category` for `category[parent_id]`); `None` for a bare field.
    object_name: Option<String>,
    method: String,
    items: Vec<SelectItem>,
    selected_value: Option<String>,
    placeholder: String,
    variant: String,
    searchable: bool,
    menu_placement: String,
    scoped_ids: bool,
    label: Option<String>,
    container_class: Option<String>,
    disabled: bool,
    hidden_data: Attrs,
}

impl Select {
    pub fn new(object_name: Option<&str>, method: &str, items: Vec<SelectItem>) -> Self {
        Select {
            object_name: object_name.map(str::to_string),
            method: method.into(),
            items,
            selected_value: None,
            placeholder: t("helpers.select.default_label"),
            variant: "simple".into(),
            searchable: false,
            menu_placement: "auto".into(),
            scoped_ids: false,
            label: None,
            container_class: None,
            disabled: false,
            hidden_data: Attrs::new(),
        }
    }

    pub fn selected(mut self, value: impl std::fmt::Display) -> Self {
        self.selected_value = Some(value.to_string());
        self
    }

    pub fn placeholder(mut self, placeholder: &str) -> Self {
        self.placeholder = placeholder.into();
        self
    }

    /// `simple`, `logo` or `badge`.
    pub fn variant(mut self, variant: &str) -> Self {
        self.variant = variant.into();
        self
    }

    /// Adds a first item with no value and this label.
    pub fn include_blank(mut self, label: &str) -> Self {
        self.items.insert(
            0,
            SelectItem {
                value: None,
                label: label.into(),
                object: None,
            },
        );
        self
    }

    pub fn searchable(mut self) -> Self {
        self.searchable = true;
        self
    }

    /// `auto`, `down` or `up`; anything else is `auto`.
    pub fn menu_placement(mut self, placement: &str) -> Self {
        let placement = placement.to_lowercase();
        self.menu_placement = if ["auto", "down", "up"].contains(&placement.as_str()) {
            placement
        } else {
            "auto".into()
        };
        self
    }

    pub fn scoped_ids(mut self) -> Self {
        self.scoped_ids = true;
        self
    }

    pub fn label(mut self, label: &str) -> Self {
        self.label = Some(label.into());
        self
    }

    pub fn container_class(mut self, class: &str) -> Self {
        self.container_class = Some(class.into());
        self
    }

    pub fn disabled(mut self) -> Self {
        self.disabled = true;
        self
    }

    /// Extra `data-*` attributes for the hidden field (`html_options: { data: ... }`).
    pub fn hidden_data(mut self, data: Attrs) -> Self {
        self.hidden_data = data;
        self
    }

    pub fn items(&self) -> &[SelectItem] {
        &self.items
    }

    pub fn render(&self) -> Html {
        Html(Template::render(self).expect("select template"))
    }

    /// Whether the item is a child (its object has a `parent_id`).
    pub fn is_child(&self, item: &SelectItem) -> bool {
        item.object
            .as_ref()
            .and_then(|o| o.parent_id.as_deref())
            .is_some_and(|p| !p.is_empty())
    }

    fn field_id(&self) -> String {
        match &self.object_name {
            Some(object) => format!("{object}_{}", self.method),
            None => self.method.clone(),
        }
    }

    fn field_name(&self) -> String {
        match &self.object_name {
            Some(object) => format!("{object}[{}]", self.method),
            None => self.method.clone(),
        }
    }

    fn label_id(&self) -> String {
        if self.scoped_ids {
            format!("{}_label", self.field_id())
        } else {
            format!("{}_label", self.method)
        }
    }

    fn trigger_id(&self) -> String {
        if self.scoped_ids {
            format!("{}_trigger", self.field_id())
        } else {
            format!("{}_trigger", self.method)
        }
    }

    fn selected_item(&self) -> Option<&SelectItem> {
        self.items
            .iter()
            .find(|i| i.value.is_some() && i.value == self.selected_value)
    }

    fn trigger_logo(&self) -> bool {
        self.variant == "logo" && self.selected_item().is_some_and(|i| i.value.is_some())
    }

    fn trigger_label(&self) -> String {
        self.selected_item()
            .map(|i| i.label.clone())
            .unwrap_or_else(|| self.placeholder.clone())
    }

    fn selected_label(&self) -> String {
        self.selected_item()
            .map(|i| i.label.clone())
            .unwrap_or_default()
    }

    fn form_field_class(&self) -> String {
        crate::html::class_names(["form-field", self.container_class.as_deref().unwrap_or("")])
    }

    fn is_selected(&self, item: &SelectItem) -> bool {
        item.value == self.selected_value
    }

    fn value_text(item: &SelectItem) -> &str {
        item.value.as_deref().unwrap_or("")
    }

    fn label_html(&self) -> Option<Html> {
        let label = self.label.as_deref().filter(|l| !l.is_empty())?;
        Some(Html(format!(
            "<label class=\"form-field__label\" id=\"{}\" for=\"{}\">{}</label>",
            escape(&self.label_id()),
            escape(&self.field_id()),
            escape(label)
        )))
    }

    fn hidden_field(&self) -> Html {
        let attrs = Attrs::new()
            .set("type", "hidden")
            .set("name", self.field_name())
            .set("id", self.field_id())
            .set_opt("value", self.selected_value.as_ref())
            .data("form-dropdown-target", "input")
            .data("auto-submit-target", "auto")
            .merge(self.hidden_data.clone());
        Html(format!("<input{attrs}>"))
    }

    fn labelledby(&self) -> Option<Attrs> {
        self.label.as_deref().filter(|l| !l.is_empty()).map(|_| {
            Attrs::new().aria(
                "labelledby",
                format!("{} {}", self.label_id(), self.trigger_id()),
            )
        })
    }

    fn logo_markup(&self, item: &SelectItem) -> Html {
        let logo = item
            .object
            .as_ref()
            .and_then(|o| o.logo_url.as_deref())
            .filter(|u| !u.is_empty());
        let inner = match logo {
            Some(url) => format!(
                "<img class=\"w-6 h-6 rounded-full border border-secondary\" loading=\"lazy\" src=\"{}\" />",
                escape(url)
            ),
            None => {
                super::simple::FilledIcon::new()
                    .variant("text")
                    .text(&item.label)
                    .size("sm")
                    .rounded()
                    .render()
                    .0
            }
        };
        Html(format!(
            "<span class=\"shrink-0\" data-select-logo=\"true\">{inner}</span>"
        ))
    }

    fn color_for(&self, item: &SelectItem) -> String {
        let color = item
            .object
            .as_ref()
            .and_then(|o| o.color.clone())
            .unwrap_or_else(|| DEFAULT_COLOR.into());
        let hex = color
            .strip_prefix('#')
            .is_some_and(|h| matches!(h.len(), 3 | 6) && h.chars().all(|c| c.is_ascii_hexdigit()));
        let rgb = color
            .strip_prefix("rgb(")
            .and_then(|r| r.strip_suffix(')'))
            .is_some_and(|inner| {
                let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
                parts.len() == 3
                    && parts.iter().all(|p| {
                        (1..=3).contains(&p.len()) && p.chars().all(|c| c.is_ascii_digit())
                    })
            });
        if hex || rgb {
            color
        } else {
            DEFAULT_COLOR.into()
        }
    }

    fn icon_for(&self, item: &SelectItem) -> Option<Html> {
        item.object
            .as_ref()
            .and_then(|o| o.lucide_icon.as_deref())
            .map(|i| Icon::new(i).size("sm").color("current").render())
    }

    fn check_icon(&self) -> Html {
        Icon::new("check").render()
    }

    fn child_icon(&self) -> Html {
        Icon::new("corner-down-right").size("sm").render()
    }

    fn search_input(&self) -> Html {
        super::simple::SearchInput::new()
            .variant("embedded")
            .placeholder(&t("helpers.select.search_placeholder"))
            .data("list_filter_target", "input")
            .data(
                "action",
                "input->list-filter#filter input->select#syncTabindex",
            )
            .render()
    }
}
