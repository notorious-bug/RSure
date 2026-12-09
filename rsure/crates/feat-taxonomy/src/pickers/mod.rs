//! The DS pickers: CategorySelect, TagSelect, MerchantSelect and IconPicker. Each one is a builder
//! over the row structs and renders the markup and Stimulus targets of Sure's `DS::*` component.

mod category_select;
mod icon_picker;
mod merchant_select;
mod tag_select;

pub use category_select::CategorySelect;
pub use icon_picker::IconPicker;
pub use merchant_select::MerchantSelect;
pub use tag_select::TagSelect;

use ui::{
    forms::FormBuilder,
    html::{Attrs, Html, content_tag},
};

/// `form.label(method, text, class: "form-field__label")`.
fn field_label(form: &FormBuilder, method: &str, text: &str) -> Html {
    content_tag(
        "label",
        &Attrs::new()
            .set("class", "form-field__label")
            .set("for", form.field_id(method)),
        &Html::text(text),
    )
}

/// The id Rails gives a component's menu (`"tag_select_#{field_name.gsub(/\W+/, "_")}"`): the field
/// name with every run of non-word characters replaced by one underscore.
fn menu_id(prefix: &str, field_name: &str) -> String {
    let mut id = String::from(prefix);
    let mut in_gap = false;
    for c in field_name.chars() {
        if c.is_alphanumeric() || c == '_' {
            id.push(c);
            in_gap = false;
        } else if !in_gap {
            id.push('_');
            in_gap = true;
        }
    }
    id
}
