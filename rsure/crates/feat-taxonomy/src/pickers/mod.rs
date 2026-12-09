//! The DS pickers: CategorySelect, TagSelect, MerchantSelect and IconPicker. Each one is a builder
//! over the row structs and renders the markup and Stimulus targets of Sure's `DS::*` component.
//! The option markup of the category, tag and merchant pickers is public, so the pages that list
//! one option (a quick create, a tag or merchant row) render it the same way.

pub mod category_select;
mod icon_picker;
pub mod merchant_select;
pub mod tag_select;

pub use category_select::CategorySelect;
pub use icon_picker::IconPicker;
pub use merchant_select::MerchantSelect;
pub use tag_select::TagSelect;

use std::sync::atomic::{AtomicU64, Ordering};

use ui::{
    forms::FormBuilder,
    html::{Attrs, Html, content_tag},
};

/// The source of [`next_instance`]: the first picker of the process gets 1.
static INSTANCES: AtomicU64 = AtomicU64::new(1);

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

/// A number no other picker built in this process has, in place of Ruby's `object_id` in a menu
/// id: two pickers of one field name (two rows of a list, say) must not share a menu.
fn next_instance() -> u64 {
    INSTANCES.fetch_add(1, Ordering::Relaxed)
}

/// The id Rails gives a component's menu (`"#{prefix}#{field_name.gsub(/\W+/, "_")}_#{object_id}"`):
/// the field name with every run of non-word characters replaced by one underscore, then the
/// picker's `instance`.
fn menu_id(prefix: &str, field_name: &str, instance: u64) -> String {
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
    id.push('_');
    id.push_str(&instance.to_string());
    id
}
