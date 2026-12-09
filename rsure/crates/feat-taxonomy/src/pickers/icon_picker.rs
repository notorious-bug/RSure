//! `DS::IconPicker`: a searchable grid of Lucide icons, one radio per icon, which the
//! `color-icon-picker` controller tints.

use ui::{
    ds::simple::SearchInput,
    forms::{Field, FormBuilder},
    html::{Attrs, Html, content_tag},
    i18n::t,
    icons::Icon,
};

#[derive(Clone, Debug)]
pub struct IconPicker {
    form: FormBuilder,
    method: String,
    icons: Vec<String>,
    placeholder: Option<String>,
    selected: Option<String>,
}

impl IconPicker {
    /// `method` is the column the chosen icon is written to (`lucide_icon`); `icons` are the names
    /// offered, in order.
    pub fn new(form: &FormBuilder, method: &str, icons: Vec<String>) -> Self {
        IconPicker {
            form: form.clone(),
            method: method.into(),
            icons,
            placeholder: None,
            selected: None,
        }
    }

    /// The search field's placeholder (`placeholder:`, default "Search icons...").
    pub fn placeholder(mut self, placeholder: &str) -> Self {
        self.placeholder = Some(placeholder.into());
        self
    }

    /// The icon that is checked (the form's current value).
    pub fn selected(mut self, icon: &str) -> Self {
        self.selected = Some(icon.into());
        self
    }

    pub fn render(&self) -> Html {
        let placeholder = self
            .placeholder
            .clone()
            .unwrap_or_else(|| t("ds.icon_picker.search_placeholder"));
        let search = SearchInput::new()
            .variant("standalone")
            .placeholder(&placeholder)
            .data("list_filter_target", "input")
            .data(
                "action",
                "input->list-filter#filter keydown.enter->list-filter#filter:prevent",
            )
            .render();

        let empty = content_tag(
            "p",
            &Attrs::new()
                .set("class", "hidden px-1 py-2 text-sm text-secondary")
                .set("data-list-filter-target", "emptyMessage"),
            &Html::text(t("ds.icon_picker.no_matching_icons")),
        );
        let icons: String = self.icons.iter().map(|name| self.option(name).0).collect();
        let list = content_tag(
            "div",
            &Attrs::new()
                .set(
                    "class",
                    "flex flex-wrap gap-0.5 max-h-52 overflow-y-auto scrollbar",
                )
                .set("data-list-filter-target", "list"),
            &Html(format!("{empty}{icons}")),
        );

        content_tag(
            "div",
            &Attrs::new()
                .set("class", "flex flex-col gap-2")
                .set("data-controller", "list-filter"),
            &Html(format!("{search}{list}")),
        )
    }

    /// One icon's label, which wraps the radio and the icon so the controller can clone the svg.
    fn option(&self, name: &str) -> Html {
        let mut field = Field::new()
            .class("sr-only peer")
            .attr(
                "data-action",
                "change->color-icon-picker#handleIconChange change->color-icon-picker#handleIconColorChange",
            )
            .data("color_icon_picker_target", "icon");
        if self.selected.as_deref() == Some(name) {
            field = field.flag("checked");
        }
        let radio = self.form.radio_button(&self.method, name, &field);
        let glyph = content_tag(
            "div",
            &Attrs::new().set(
                "class",
                "text-secondary w-7 h-7 flex m-0.5 items-center justify-center rounded-full cursor-pointer hover:bg-container-inset-hover peer-checked:bg-container-inset border border-transparent",
            ),
            &Icon::new(name).size("sm").color("current").render(),
        );
        content_tag(
            "label",
            &Attrs::new()
                .set("class", "filterable-item relative")
                .set("data-filter-name", name),
            &Html(format!("{radio}{glyph}")),
        )
    }
}
