//! `StyledFormBuilder`: Sure's form builder as a plain value. Every field helper answers the same
//! markup Rails renders: a `.form-field` wrapper, a label (with a destructive `*` when required),
//! and the control with the `form-field__input` class.
//!
//! There is no model object: pass values explicitly (`Field::value`, `Field::selected`,
//! `Toggle::checked`). With no object name the id and name are just the method.

use crate::{
    ds::{
        button::Button,
        controls::Toggle,
        select::{Select, SelectItem},
    },
    html::{Attrs, Html, class_names, content_tag, escape},
    icons::Icon,
};

/// The `label:` option: absent, `false`, `true` (the humanized method name) or text.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Label {
    #[default]
    Unset,
    Hidden,
    Auto,
    Text(String),
}

/// A field's options. The builder's own (`label`, `label_tooltip`, `inline`, `container_class`,
/// `help_text`) are handled by the wrapper; everything else (`attr`, `data`, `aria`, `class`,
/// `flag`, `value`, `placeholder`) lands on the control, and `required` does both.
#[derive(Clone, Debug, Default)]
pub struct Field {
    label: Label,
    label_tooltip: Option<String>,
    inline: bool,
    container_class: Option<String>,
    help_text: Option<String>,
    required: bool,
    attrs: Attrs,
    // select only
    selected: Option<String>,
    include_blank: Option<String>,
    prompt: Option<String>,
    disabled_values: Vec<String>,
}

impl Field {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn label(mut self, text: &str) -> Self {
        self.label = Label::Text(text.into());
        self
    }

    /// `label: true`.
    pub fn label_auto(mut self) -> Self {
        self.label = Label::Auto;
        self
    }

    /// `label: false`: a bare control with no wrapper.
    pub fn no_label(mut self) -> Self {
        self.label = Label::Hidden;
        self
    }

    pub fn label_tooltip(mut self, text: &str) -> Self {
        self.label_tooltip = Some(text.into());
        self
    }

    pub fn inline(mut self) -> Self {
        self.inline = true;
        self
    }

    pub fn container_class(mut self, class: &str) -> Self {
        self.container_class = Some(class.into());
        self
    }

    pub fn help_text(mut self, text: &str) -> Self {
        self.help_text = Some(text.into());
        self
    }

    /// Marks the label with `*` and keeps the `required` attribute on the control.
    pub fn required(mut self) -> Self {
        self.required = true;
        self.attrs = self.attrs.flag("required", true);
        self
    }

    /// Replaces the default `form-field__input` class, as Rails' `class:` does.
    pub fn class(mut self, class: &str) -> Self {
        self.attrs = self.attrs.set("class", class);
        self
    }

    pub fn attr(mut self, name: &str, value: impl std::fmt::Display) -> Self {
        self.attrs = self.attrs.set(name, value);
        self
    }

    /// A boolean attribute such as `autofocus`, `disabled`, `multiple`, `checked`.
    pub fn flag(mut self, name: &str) -> Self {
        self.attrs = self.attrs.flag(name, true);
        self
    }

    pub fn data(mut self, key: &str, value: impl std::fmt::Display) -> Self {
        self.attrs = self.attrs.data(key, value);
        self
    }

    pub fn aria(mut self, key: &str, value: impl std::fmt::Display) -> Self {
        self.attrs = self.attrs.aria(key, value);
        self
    }

    pub fn value(self, value: impl std::fmt::Display) -> Self {
        self.attr("value", value)
    }

    pub fn placeholder(self, text: &str) -> Self {
        self.attr("placeholder", text)
    }

    /// Select: the selected value.
    pub fn selected(mut self, value: impl std::fmt::Display) -> Self {
        self.selected = Some(value.to_string());
        self
    }

    /// Select: an empty first option (`include_blank: true`).
    pub fn include_blank(mut self) -> Self {
        self.include_blank = Some(String::new());
        self
    }

    /// Select: an empty first option with this text (`include_blank: "None"`).
    pub fn include_blank_text(mut self, text: &str) -> Self {
        self.include_blank = Some(text.into());
        self
    }

    /// Select: a first option shown while nothing is selected.
    pub fn prompt(mut self, text: &str) -> Self {
        self.prompt = Some(text.into());
        self
    }

    /// Select: options that cannot be chosen.
    pub fn disabled_value(mut self, value: &str) -> Self {
        self.disabled_values.push(value.into());
        self
    }
}

#[derive(Clone, Debug, Default)]
pub struct FormBuilder {
    object_name: Option<String>,
}

const FILE_FIELD_CLASSES: &str = "w-full text-sm text-primary cursor-pointer file:mr-2 file:px-2 file:rounded-md file:border-0 file:bg-container-inset file:font-medium file:cursor-pointer hover:file:bg-container-inset-hover";

/// `String#humanize` for a method name.
fn humanize(method: &str) -> String {
    let mut text = method.trim_end_matches("_id").replace('_', " ");
    if let Some(first) = text.get(..1) {
        text = format!("{}{}", first.to_uppercase(), &text[1..]);
    }
    text
}

impl FormBuilder {
    /// A builder scoped to `object_name` (`account_statement` gives `account_statement[name]`).
    pub fn new(object_name: &str) -> Self {
        FormBuilder {
            object_name: Some(object_name.into()),
        }
    }

    /// A builder with no scope: names and ids are the bare method.
    pub fn bare() -> Self {
        Self::default()
    }

    pub fn object_name(&self) -> Option<&str> {
        self.object_name.as_deref()
    }

    pub fn field_id(&self, method: &str) -> String {
        match &self.object_name {
            Some(object) => format!("{object}_{method}"),
            None => method.to_string(),
        }
    }

    /// `field_id(method, :help_text)`.
    pub fn field_id_with(&self, method: &str, suffix: &str) -> String {
        format!("{}_{suffix}", self.field_id(method))
    }

    pub fn field_name(&self, method: &str) -> String {
        match &self.object_name {
            Some(object) => format!("{object}[{method}]"),
            None => method.to_string(),
        }
    }

    /// `styled_form_with`: the `<form>` with its method override and CSRF token, around the fields
    /// `build` renders with this builder. `attrs` land on the form (`class`, `data-*`, `id`).
    pub fn form_with(
        &self,
        url: &str,
        method: &str,
        attrs: &Attrs,
        build: impl FnOnce(&Self) -> Html,
    ) -> Html {
        let method = method.to_ascii_lowercase();
        let form_method = if method == "get" { "get" } else { "post" };
        let tag = Attrs::new()
            .set("action", url)
            .set("accept-charset", "UTF-8")
            .set("method", form_method)
            .merge(attrs.clone());
        let mut hidden = String::new();
        if !matches!(method.as_str(), "get" | "post") {
            hidden.push_str(&format!(
                "<input type=\"hidden\" name=\"_method\" value=\"{}\" autocomplete=\"off\" />",
                escape(&method)
            ));
        }
        if method != "get"
            && let Some(token) = crate::context::csrf_token()
        {
            hidden.push_str(&format!(
                "<input type=\"hidden\" name=\"authenticity_token\" value=\"{}\" autocomplete=\"off\" />",
                escape(&token)
            ));
        }
        Html(format!("<form{tag}>{hidden}{}</form>", build(self)))
    }

    /// `label(method, text)`, unstyled.
    pub fn label(&self, method: &str, text: Option<&str>) -> Html {
        let text = text.map(str::to_string).unwrap_or_else(|| humanize(method));
        content_tag(
            "label",
            &Attrs::new().set("for", self.field_id(method)),
            &Html::text(text),
        )
    }

    fn input_tag(&self, kind: &str, method: &str, attrs: &Attrs) -> String {
        let tag = Attrs::new()
            .set("type", kind)
            .set("name", self.field_name(method))
            .set("id", self.field_id(method))
            .merge(attrs.clone());
        format!("<input{tag} />")
    }

    /// A file input; `multiple` submits `name[]` with an empty hidden twin, as Rails does.
    fn file_input(&self, method: &str, attrs: &Attrs) -> String {
        if !attrs.has("multiple") {
            return self.input_tag("file", method, attrs);
        }
        let name = format!("{}[]", self.field_name(method));
        let tag = Attrs::new()
            .set("type", "file")
            .set("name", &name)
            .set("id", self.field_id(method))
            .merge(attrs.clone());
        format!(
            "<input name=\"{}\" type=\"hidden\" value=\"\" /><input{tag} />",
            escape(&name)
        )
    }

    fn build_label(&self, method: &str, field: &Field) -> String {
        let text = match &field.label {
            Label::Unset | Label::Hidden => return String::new(),
            Label::Auto => humanize(method),
            Label::Text(text) => text.clone(),
        };
        let marker = if field.required {
            "<span class=\"text-destructive ml-0.5\">*</span>"
        } else {
            ""
        };
        content_tag(
            "label",
            &Attrs::new()
                .set("class", "form-field__label")
                .set("for", self.field_id(method)),
            &Html(format!("{}{marker}", escape(&text))),
        )
        .0
    }

    fn build_tooltip(text: &str) -> String {
        format!(
            "<div data-controller=\"tooltip\">{}<div role=\"tooltip\" data-tooltip-target=\"tooltip\" class=\"tooltip bg-gray-700 text-sm p-2 rounded w-64 text-white\">{}</div></div>",
            Icon::new("help-circle")
                .size("sm")
                .color("default")
                .class("cursor-help")
                .render(),
            escape(text)
        )
    }

    /// `build_field`: wraps the control built by `control(attrs)` in the label and container.
    fn build_field(&self, method: &str, field: &Field, control: impl Fn(Attrs) -> String) -> Html {
        let mut html_attrs = field.attrs.clone();
        let mut help = String::new();
        if let Some(text) = field.help_text.as_deref().filter(|t| !t.is_empty()) {
            let help_id = self.field_id_with(method, "help_text");
            let describedby = [html_attrs.get("aria-describedby"), Some(help_id.as_str())]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" ");
            html_attrs = html_attrs.aria("describedby", describedby);
            help = format!(
                "<p id=\"{}\" class=\"text-xs text-secondary px-1\">{}</p>",
                escape(&help_id),
                escape(text)
            );
        }
        let with_default = |attrs: Attrs| {
            let base = Attrs::new().set("class", "form-field__input");
            control(base.merge(attrs))
        };
        // Bare fields keep their layout, so the hint follows the control unwrapped.
        if field.inline || field.label == Label::Hidden {
            return Html(format!("{}{help}", with_default(html_attrs)));
        }
        let label = self.build_label(method, field);
        let control_html = with_default(html_attrs);
        let container_class =
            class_names(["form-field", field.container_class.as_deref().unwrap_or("")]);
        let inner = match &field.label_tooltip {
            Some(tooltip) => format!(
                "<div class=\"form-field__header\">{label}<div class=\"form-field__actions\">{}</div></div><div class=\"form-field__body\">{control_html}</div>",
                Self::build_tooltip(tooltip)
            ),
            None => format!("<div class=\"form-field__body\">{label}{control_html}</div>"),
        };
        let container = format!("<div class=\"{}\">{inner}</div>", escape(&container_class));
        if help.is_empty() {
            Html(container)
        } else {
            Html(format!("<div class=\"space-y-1\">{container}{help}</div>"))
        }
    }

    /// Any `<input type=...>` text-like field.
    pub fn input_field(&self, kind: &str, method: &str, field: &Field) -> Html {
        let mut field = field.clone();
        if kind == "color" && !field.attrs.has("value") {
            field.attrs = field.attrs.set("value", "#000000");
        }
        self.build_field(method, &field, |attrs| self.input_tag(kind, method, &attrs))
    }

    pub fn text_field(&self, method: &str, field: &Field) -> Html {
        self.input_field("text", method, field)
    }

    pub fn number_field(&self, method: &str, field: &Field) -> Html {
        self.input_field("number", method, field)
    }

    pub fn email_field(&self, method: &str, field: &Field) -> Html {
        self.input_field("email", method, field)
    }

    pub fn password_field(&self, method: &str, field: &Field) -> Html {
        self.input_field("password", method, field)
    }

    pub fn date_field(&self, method: &str, field: &Field) -> Html {
        self.input_field("date", method, field)
    }

    pub fn search_field(&self, method: &str, field: &Field) -> Html {
        self.input_field("search", method, field)
    }

    pub fn url_field(&self, method: &str, field: &Field) -> Html {
        self.input_field("url", method, field)
    }

    pub fn telephone_field(&self, method: &str, field: &Field) -> Html {
        self.input_field("tel", method, field)
    }

    pub fn color_field(&self, method: &str, field: &Field) -> Html {
        self.input_field("color", method, field)
    }

    pub fn textarea(&self, method: &str, field: &Field) -> Html {
        let mut field = field.clone();
        let content = field.attrs.remove("value").unwrap_or_default();
        self.build_field(method, &field, |attrs| {
            let tag = Attrs::new()
                .set("name", self.field_name(method))
                .set("id", self.field_id(method))
                .merge(attrs);
            format!("<textarea{tag}>\n{}</textarea>", escape(&content))
        })
    }

    pub fn radio_button(&self, method: &str, tag_value: &str, field: &Field) -> Html {
        let id = format!(
            "{}_{}",
            self.field_id(method),
            tag_value
                .to_lowercase()
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
                .collect::<String>()
        );
        let tag = Attrs::new()
            .set("class", "form-field__radio")
            .set("type", "radio")
            .set("value", tag_value)
            .set("name", self.field_name(method))
            .set("id", id)
            .merge(field.attrs.clone());
        Html(format!("<input{tag} />"))
    }

    /// A styled file input. Without a label it comes back bare (the dropzones draw their own
    /// target); the classes merge with the caller's.
    pub fn file_field(&self, method: &str, field: &Field) -> Html {
        let mut field = field.clone();
        let own = field.attrs.get("class").unwrap_or("").to_string();
        field.attrs = field
            .attrs
            .set("class", class_names([FILE_FIELD_CLASSES, &own]));
        let has_label = matches!(field.label, Label::Text(_) | Label::Auto);
        if !has_label {
            return Html(self.file_input(method, &field.attrs));
        }
        field.inline = false;
        field.help_text = None;
        self.build_field(method, &field, |attrs| {
            // The file chip class replaces form-field__input rather than joining it.
            let attrs = attrs.set("class", field.attrs.get("class").unwrap_or(""));
            self.file_input(method, &attrs)
        })
    }

    /// `select(method, choices, options, html_options)` with `(text, value)` choices.
    pub fn select(&self, method: &str, choices: &[(&str, &str)], field: &Field) -> Html {
        self.build_field(method, field, |attrs| {
            let tag = Attrs::new()
                .set("name", self.field_name(method))
                .set("id", self.field_id(method))
                .merge(attrs);
            let selected = field.selected.as_deref();
            let mut options = String::new();
            if let Some(text) = &field.include_blank {
                if text.is_empty() {
                    options.push_str("<option value=\"\" label=\" \"></option>");
                } else {
                    options.push_str(&format!("<option value=\"\">{}</option>", escape(text)));
                }
            } else if let Some(prompt) = field.prompt.as_deref().filter(|_| selected.is_none()) {
                options.push_str(&format!("<option value=\"\">{}</option>", escape(prompt)));
            }
            for (text, value) in choices {
                let attrs = Attrs::new()
                    .flag("selected", selected == Some(*value))
                    .flag("disabled", field.disabled_values.iter().any(|d| d == value))
                    .set("value", value);
                options.push_str(&format!("<option{attrs}>{}</option>", escape(text)));
            }
            format!("<select{tag}>{options}</select>")
        })
    }

    /// The `DS::Select` listbox for `collection_select`. Set `selected`, `placeholder`,
    /// `searchable`, `include_blank` and the rest on the returned component.
    pub fn collection_select(&self, method: &str, items: Vec<SelectItem>) -> Select {
        Select::new(self.object_name.as_deref(), method, items)
    }

    /// A `DS::Toggle` named for the field. `checked` is the current value.
    pub fn toggle(&self, method: &str, checked: bool) -> Toggle {
        Toggle::new(&self.field_id(method))
            .name(&self.field_name(method))
            .checked(checked)
    }

    /// The full-width submit button.
    pub fn submit(&self, text: &str) -> Html {
        self.submit_with(text, Attrs::new())
    }

    /// `submit(text, data: {...})`: `data` is a set of already-dasherized `data-*` attributes.
    pub fn submit_with(&self, text: &str, data: Attrs) -> Html {
        let mut button = Button::new()
            .text(text)
            .attr("type", "submit")
            .data("turbo_submits_with", "Submitting...")
            .full_width();
        for name in data.names().map(str::to_string).collect::<Vec<_>>() {
            if let Some(value) = data.get(&name) {
                button = button.attr(&name, value);
            }
        }
        button.render()
    }
}
