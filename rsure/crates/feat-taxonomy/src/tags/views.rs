//! Markup of the tags pages: `tags/index`, `tags/_tag`, `tags/_form` and the dialogs of `tags/new`
//! and `tags/edit`.

use kernel::models::Tag;
use ui::{
    ds::overlays::{Dialog, DialogHeader, Menu, MenuItem},
    forms::{Field, FormBuilder},
    html::{Attrs, Html, content_tag},
    i18n::{t, t_with},
    partials::{color_badge, form_errors},
    shared::ruler,
};
use uuid::Uuid;

use crate::models::tag::COLORS;

/// `CustomConfirm.for_resource_deletion(name, high_severity:)` as the `data-turbo-confirm` JSON.
pub fn confirm_for_deletion(name: &str, high_severity: bool) -> String {
    serde_json::to_string(
        &ui::helpers::CustomConfirm::for_resource_deletion(name, high_severity).to_data_attribute(),
    )
    .unwrap_or_default()
}

/// The tag's name, which Sure keeps as a string (`Tag#name`).
pub fn name_of(tag: &Tag) -> String {
    tag.name.clone().unwrap_or_default()
}

/// `dom_id(tag)`.
pub fn dom_id(tag: &Tag) -> String {
    format!("tag_{}", tag.id)
}

/// `tags/index.html.erb`: the page actions and the list of tags.
pub fn index_body(tags: &[Tag], with_transactions: &[Uuid]) -> Html {
    let mut body = String::new();
    if tags.is_empty() {
        body.push_str(&format!(
            "<div class=\"flex justify-center items-center py-20\"><div class=\"text-center flex flex-col items-center max-w-[300px]\"><p class=\"text-primary mb-1 font-medium text-sm\">{}</p>{}</div></div>",
            ui::html::escape(&t("tags.index.empty")),
            new_link().0,
        ));
    } else {
        let rows: Vec<Html> = tags
            .iter()
            .map(|tag| tag_row(tag, with_transactions.contains(&tag.id)))
            .collect();
        let mut list = String::new();
        for (index, row) in rows.iter().enumerate() {
            if index > 0 {
                list.push_str(&ruler(None).0);
            }
            list.push_str(&row.0);
        }
        body.push_str(&format!(
            "<div class=\"rounded-xl bg-container-inset space-y-1 p-1\"><div class=\"flex items-center gap-1.5 px-4 py-2 text-xs font-medium text-secondary uppercase\"><p>{}</p><span class=\"text-subdued\">&middot;</span><p>{}</p></div><div class=\"bg-container rounded-lg shadow-border-xs\"><div class=\"overflow-hidden rounded-lg\">{list}</div></div></div>",
            ui::html::escape(&t("tags.index.tags")),
            tags.len(),
        ));
    }
    Html::raw(format!(
        "<div class=\"bg-container rounded-xl shadow-border-xs p-4\">{body}</div>"
    ))
}

/// The "New tag" link of the page actions and the empty state.
pub fn new_link() -> Html {
    ui::ds::link::Link::new()
        .text(&t("tags.index.new"))
        .variant("primary")
        .href("/tags/new")
        .icon("plus")
        .frame("modal")
        .render()
}

/// The page actions of `tags/index`: "Delete all" and "New tag".
pub fn index_actions() -> Html {
    let menu = Menu::new()
        .item(
            MenuItem::new("button")
                .text(&t("tags.index.delete_all"))
                .href("/tags/destroy_all")
                .method("delete")
                .icon("trash-2")
                .confirm(&confirm_for_deletion("all tags", true)),
        )
        .render();
    Html(format!("{}{}", menu.0, new_link().0))
}

/// `tags/_tag.html.erb`: one tag with its menu. A tag on transactions is deleted through the
/// replacement dialog; an unused one with a plain delete button.
fn tag_row(tag: &Tag, has_transactions: bool) -> Html {
    let name = name_of(tag);
    let delete = if has_transactions {
        MenuItem::new("link")
            .text(&t("tags.tag.delete"))
            .href(&format!("/tags/{}/deletions/new", tag.id))
            .icon("trash-2")
            .frame("modal")
    } else {
        MenuItem::new("button")
            .text(&t("tags.tag.delete"))
            .href(&format!("/tags/{}", tag.id))
            .method("delete")
            .icon("trash-2")
            .confirm(&confirm_for_deletion(&name, false))
    };
    let menu = Menu::new()
        .item(
            MenuItem::new("link")
                .text(&t("tags.tag.edit"))
                .href(&format!("/tags/{}/edit", tag.id))
                .icon("pencil")
                .frame("modal"),
        )
        .item(delete)
        .render();
    let badge = crate::badges::tag_badge(tag);
    let truncated = content_tag(
        "p",
        &Attrs::new().set("class", "text-primary text-sm truncate"),
        &badge,
    );
    let left = content_tag(
        "div",
        &Attrs::new().set("class", "flex w-full items-center gap-2.5"),
        &truncated,
    );
    let right = content_tag("div", &Attrs::new().set("class", "justify-self-end"), &menu);
    let inner = Html(format!("{}{}", left.0, right.0));
    content_tag(
        "div",
        &Attrs::new().set("id", dom_id(tag)).set(
            "class",
            "flex justify-between items-center p-4 bg-container hover:bg-surface-hover",
        ),
        &inner,
    )
}

/// The values the tag form shows: the record's id (for the URL), name and color.
pub struct TagFormValues {
    pub id: Option<Uuid>,
    pub name: String,
    pub color: String,
    pub errors: Vec<String>,
}

impl TagFormValues {
    /// `tags/_form.html.erb` for the tag as it is or as it was submitted.
    pub fn render(&self) -> Html {
        let form = FormBuilder::new("tag");
        let (url, method) = match self.id {
            Some(id) => (format!("/tags/{id}"), "patch"),
            None => ("/tags".to_string(), "post"),
        };
        let attrs = Attrs::new()
            .set("class", "space-y-4")
            .data("turbo_frame", "_top");
        let swatches: String = COLORS
            .iter()
            .map(|color| {
                let mut radio = Field::new()
                    .class("sr-only peer")
                    .data("action", "change->color-badge#handleColorChange");
                if *color == self.color {
                    radio = radio.flag("checked");
                }
                format!(
                    "<label class=\"relative\">{}<div class=\"w-6 h-6 rounded-full cursor-pointer peer-checked:ring-2 peer-checked:ring-offset-2 peer-checked:ring-blue-500\" style=\"background-color: {color}\"></div></label>",
                    form.radio_button("color", color, &radio).0
                )
            })
            .collect();
        let name_field = form
            .text_field(
                "name",
                &Field::new()
                    .no_label()
                    .placeholder(&t("tags.form.placeholder"))
                    .flag("autofocus")
                    .required()
                    .data("action", "input->color-badge#handleNameChange")
                    .value(&self.name),
            )
            .0;
        let errors = if self.errors.is_empty() {
            String::new()
        } else {
            form_errors(&self.errors).0
        };
        let submit_key = if self.id.is_some() {
            "helpers.submit.update"
        } else {
            "helpers.submit.create"
        };
        let submit = form.submit(&t_with(submit_key, &[("model", &"Tag")]));
        let hidden_tag_id = ui::html::hidden_field_tag("tag_id", "").0;
        let fields = format!(
            "<section class=\"space-y-4\">{errors}<div class=\"w-fit m-auto mb-4\">{badge}</div><div class=\"flex gap-2 items-center justify-center\">{swatches}</div><div class=\"relative flex items-center border border-secondary rounded-lg text-subdued\">{name_field}</div></section><section>{hidden_tag_id}{submit}</section>",
            badge = color_badge(Some(&self.name), &self.color).0,
            submit = submit.0,
        );
        let form_html = form.form_with(&url, method, &attrs, |_| Html(fields));
        Html(format!(
            "<div data-controller=\"color-badge\">{form_html}</div>"
        ))
    }
}

/// `tags/new.html.erb` and `tags/edit.html.erb`: the tag form in a dialog.
pub fn tag_dialog(title: &str, values: &TagFormValues) -> Html {
    dialog(title, None, values.render())
}

/// `DS::Dialog` with a header and a body.
pub fn dialog(title: &str, subtitle: Option<&str>, body: Html) -> Html {
    let mut header = DialogHeader::new().title(title);
    if let Some(subtitle) = subtitle {
        header = header.subtitle(subtitle);
    }
    Dialog::new().header(header).body(body).render()
}
