//! The `hotwire_combobox` field (`form.combobox :method, src`) for an async-loaded option list:
//! the fieldset, hidden field, input, listbox shell and the dialog used on small viewports. The
//! options arrive as a Turbo Stream from `src` (`for_id` and `format=turbo_stream` are added).
//! Markup matches hotwire_combobox 0.4.0.

use crate::{
    forms::FormBuilder,
    html::{Attrs, Html, escape},
};

#[derive(Clone, Debug)]
pub struct Combobox {
    id: String,
    name: String,
    async_src: String,
    label: Option<String>,
    placeholder: Option<String>,
    required: bool,
    name_when_new: Option<String>,
    nonce: Option<String>,
}

impl Combobox {
    pub fn new(form: &FormBuilder, method: &str, async_src: &str) -> Self {
        Combobox {
            id: form.field_id(method),
            name: form.field_name(method),
            async_src: async_src.into(),
            label: None,
            placeholder: None,
            required: false,
            name_when_new: None,
            nonce: None,
        }
    }

    pub fn label(mut self, label: &str) -> Self {
        self.label = Some(label.into());
        self
    }

    pub fn placeholder(mut self, placeholder: &str) -> Self {
        self.placeholder = Some(placeholder.into());
        self
    }

    pub fn required(mut self) -> Self {
        self.required = true;
        self
    }

    /// The name submitted when the typed text is not one of the options (free text).
    pub fn name_when_new(mut self, name: &str) -> Self {
        self.name_when_new = Some(name.into());
        self
    }

    /// The request's CSP nonce for the inline `<style>`.
    pub fn nonce(mut self, nonce: &str) -> Self {
        self.nonce = Some(nonce.into());
        self
    }

    /// `src` with `for_id` and `format=turbo_stream` added to its query.
    fn src_with_params(&self) -> String {
        let (path, query) = match self.async_src.split_once('?') {
            Some((path, query)) => (path, query),
            None => (self.async_src.as_str(), ""),
        };
        let mut params: Vec<(String, String)> = query
            .split('&')
            .filter(|p| !p.is_empty())
            .map(|p| {
                let (k, v) = p.split_once('=').unwrap_or((p, ""));
                (k.to_string(), v.to_string())
            })
            .collect();
        params.push(("for_id".into(), self.id.clone()));
        params.push(("format".into(), "turbo_stream".into()));
        // Existing values are already escaped, so only sort and join them.
        params.sort();
        let joined = params
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("&");
        format!("{path}?{joined}")
    }

    pub fn render(&self) -> Html {
        let id = &self.id;
        let src = self.src_with_params();
        let label = escape(self.label.as_deref().unwrap_or(""));
        let fieldset = Attrs::new()
            .set("class", "hw-combobox")
            .set("data-async-id", id)
            .data("controller", "hw-combobox")
            .data("hw-combobox-expanded-value", "false")
            .set_opt(
                "data-hw-combobox-name-when-new-value",
                self.name_when_new.as_ref(),
            )
            .data("hw-combobox-original-name-value", &self.name)
            .data("hw-combobox-autocomplete-value", "both")
            .data("hw-combobox-small-viewport-max-width-value", "640px")
            .data("hw-combobox-async-src-value", &src)
            .data(
                "hw-combobox-filterable-attribute-value",
                "data-filterable-as",
            )
            .data(
                "hw-combobox-autocompletable-attribute-value",
                "data-autocompletable-as",
            )
            .data(
                "hw-combobox-selected-class",
                "hw-combobox__option--selected",
            )
            .data("hw-combobox-invalid-class", "hw-combobox__input--invalid");
        let input = Attrs::new()
            .set("id", id)
            .set("role", "combobox")
            .set("type", "text")
            .set("class", "hw-combobox__input")
            .set("autocomplete", "off")
            .data(
                "action",
                "click->hw-combobox#toggle keydown->hw-combobox#prepareToFilter input->hw-combobox#filterAndSelect keydown->hw-combobox#navigate click@window->hw-combobox#closeOnClickOutside focusin@window->hw-combobox#closeOnFocusOutside turbo:before-stream-render@document->hw-combobox#rerouteListboxStreamToDialog turbo:before-cache@document->hw-combobox#hideChipsForCache turbo:morph-element->hw-combobox#idempotentConnect",
            )
            .data("hw-combobox-target", "combobox")
            .set("data-async-id", id)
            .set("aria-controls", format!("{id}-hw-listbox"))
            .set("aria-owns", format!("{id}-hw-listbox"))
            .set("aria-haspopup", "listbox")
            .set("aria-autocomplete", "both")
            .set("aria-activedescendant", "")
            .set_opt("placeholder", self.placeholder.as_ref())
            .flag("required", self.required);
        let nonce = self
            .nonce
            .as_ref()
            .map(|n| format!(" nonce=\"{}\"", escape(n)))
            .unwrap_or_default();
        let dialog_input = Attrs::new()
            .set("id", format!("{id}-hw-dialog-combobox"))
            .set("role", "combobox")
            .flag("autofocus", true)
            .set("type", "text")
            .set("class", "hw-combobox__dialog__input")
            .data(
                "action",
                "keydown->hw-combobox#prepareToFilter input->hw-combobox#filterAndSelect keydown->hw-combobox#navigate click@window->hw-combobox#closeOnClickOutside",
            )
            .data("hw-combobox-target", "dialogCombobox")
            .set("aria-controls", format!("{id}-hw-dialog-listbox"))
            .set("aria-owns", format!("{id}-hw-dialog-listbox"))
            .set("aria-autocomplete", "both")
            .set("aria-activedescendant", "");
        Html(format!(
            "<fieldset{fieldset}><label class=\"hw-combobox__label\" for=\"{id}\">{label}</label><input type=\"hidden\" name=\"{name}\" id=\"{id}-hw-hidden-field\" data-hw-combobox-target=\"hiddenField\" /><div class=\"hw-combobox__main__wrapper\" data-hw-combobox-target=\"mainWrapper\"><style{nonce}>
.hw-combobox__announcer {{
position: absolute;
width: 1px;
height: 1px;
margin: -1px;
padding: 0;
overflow: hidden;
clip: rect(0, 0, 0, 0);
border: 0;
}}
.hw_combobox__pagination__wrapper {{
height: 1px;
}}
</style><div class=\"hw-combobox__announcer\" data-hw-combobox-target=\"announcer\" aria-live=\"polite\" aria-atomic=\"true\"></div><input{input}><span class=\"hw-combobox__handle\" data-action=\"click->hw-combobox#clearOrToggleOnHandleClick\" data-hw-combobox-target=\"handle\"></span><ul id=\"{id}-hw-listbox\" role=\"listbox\" hidden=\"hidden\" class=\"hw-combobox__listbox\" data-hw-combobox-target=\"listbox\" aria-multiselectable=\"false\"><li id=\"{id}__hw_combobox_pagination__wrapper\" class=\"hw_combobox__pagination__wrapper\" data-hw-combobox-target=\"endOfOptionsStream\" aria-hidden=\"true\"><turbo-frame loading=\"lazy\" id=\"{id}__hw_combobox_pagination\" src=\"{src}\"></turbo-frame></li></ul><div tabindex=\"-1\" data-hw-combobox-target=\"dialogFocusTrap\"></div><div class=\"hw-combobox__dialog__wrapper\"><dialog class=\"hw-combobox__dialog\" role=\"dialog\" data-action=\"keydown->hw-combobox#navigate\" data-hw-combobox-target=\"dialog\"><label class=\"hw-combobox__dialog__label\" for=\"{id}-hw-dialog-combobox\">{label}</label><input{dialog_input}><ul id=\"{id}-hw-dialog-listbox\" role=\"listbox\" class=\"hw-combobox__dialog__listbox\" data-hw-combobox-target=\"dialogListbox\" aria-multiselectable=\"false\"></ul></dialog></div></div></fieldset>",
            id = escape(id),
            name = escape(&self.name),
            src = escape(&src),
        ))
    }
}
