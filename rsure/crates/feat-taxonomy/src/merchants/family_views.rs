//! Markup of the family merchant pages: `family_merchants/index`, `_family_merchant`, `_form`,
//! `new`, `edit` and `merge`.

use kernel::models::{MERCHANT_COLORS, Merchant};
use ui::ds::{
    button::Button,
    overlays::{Menu, MenuItem},
    select::{Select, SelectItem},
    simple::{FilledIcon, SearchInput},
};
use ui::forms::{Field, FormBuilder};
use ui::helpers::{family_moniker, family_moniker_downcase};
use ui::html::{Attrs, Html, content_tag, escape, hidden_field_tag};
use ui::i18n::{t, t_with};
use ui::partials::{color_avatar, form_errors};
use uuid::Uuid;

use crate::views_support::{confirm_for_deletion, dialog};

/// The values the family merchant form shows: the record (for its URL), what was submitted, and
/// the `return_to` the form carries.
pub struct MerchantFormValues {
    pub id: Option<Uuid>,
    pub name: String,
    pub color: String,
    pub website_url: String,
    pub return_to: Option<String>,
    pub errors: Vec<String>,
}

impl MerchantFormValues {
    /// The values of a stored merchant, for its edit dialog.
    pub fn of(merchant: &Merchant, return_to: Option<String>) -> Self {
        MerchantFormValues {
            id: Some(merchant.id),
            name: merchant.name.clone(),
            color: merchant.color.clone().unwrap_or_default(),
            website_url: merchant.website_url.clone().unwrap_or_default(),
            return_to,
            errors: Vec::new(),
        }
    }

    /// `family_merchants/_form.html.erb`.
    fn form(&self) -> Html {
        let form = FormBuilder::new("family_merchant");
        let (url, method) = match self.id {
            Some(id) => (format!("/family_merchants/{id}"), "patch"),
            None => ("/family_merchants".to_string(), "post"),
        };
        let attrs = Attrs::new().set("class", "space-y-4");
        let return_to = match &self.return_to {
            Some(path) => hidden_field_tag("return_to", path).0,
            None => String::new(),
        };
        let errors = if self.errors.is_empty() {
            String::new()
        } else {
            form_errors(&self.errors).0
        };
        let swatches: String = MERCHANT_COLORS
            .iter()
            .map(|color| {
                let mut radio = Field::new()
                    .class("sr-only peer")
                    .data("action", "change->color-avatar#handleColorChange");
                if *color == self.color {
                    radio = radio.flag("checked");
                }
                format!(
                    "<label class=\"relative\">{}<div class=\"w-6 h-6 rounded-full cursor-pointer peer-checked:ring-2 peer-checked:ring-offset-2 peer-checked:ring-blue-500\" style=\"background-color: {color}\"></div></label>",
                    form.radio_button("color", color, &radio).0
                )
            })
            .collect();
        let name = form
            .text_field(
                "name",
                &Field::new()
                    .no_label()
                    .placeholder(&t("family_merchants.form.name_placeholder"))
                    .flag("autofocus")
                    .required()
                    .data("color_avatar_target", "name")
                    .value(&self.name),
            )
            .0;
        let website = form
            .text_field(
                "website_url",
                &Field::new()
                    .no_label()
                    .placeholder(&t("family_merchants.form.website_placeholder"))
                    .value(&self.website_url),
            )
            .0;
        let submit_key = if self.id.is_some() {
            "helpers.submit.update"
        } else {
            "helpers.submit.create"
        };
        let submit = form.submit(&t_with(submit_key, &[("model", &"Family merchant")]));
        let fields = format!(
            "{return_to}<section class=\"space-y-4\">{errors}<div class=\"w-fit m-auto mb-4\">{avatar}</div><div class=\"flex gap-2 items-center justify-center\">{swatches}</div><div class=\"relative flex items-center border border-secondary rounded-lg text-subdued\">{name}</div><div class=\"relative flex items-center border border-secondary rounded-lg text-subdued\">{website}</div><p class=\"text-xs text-subdued\">{hint}</p></section><section>{submit}</section>",
            avatar = color_avatar(Some(&self.name), &self.color).0,
            hint = escape(&t("family_merchants.form.website_hint")),
            submit = submit.0,
        );
        let form_html = form.form_with(&url, method, &attrs, |_| Html(fields));
        Html(format!(
            "<div data-controller=\"color-avatar\">{form_html}</div>"
        ))
    }
}

/// `family_merchants/new.html.erb`.
pub fn new_dialog(values: &MerchantFormValues) -> Html {
    dialog(&t("family_merchants.new.title"), None, values.form())
}

/// `family_merchants/edit.html.erb`.
pub fn edit_dialog(values: &MerchantFormValues) -> Html {
    dialog(&t("family_merchants.edit.title"), None, values.form())
}

/// `family_merchants/index.html.erb`: the page actions ("Merge" and "New merchant").
pub fn index_actions() -> Html {
    let menu = Menu::new()
        .item(
            MenuItem::new("link")
                .text(&t("family_merchants.index.merge"))
                .href("/family_merchants/merge")
                .frame("modal")
                .icon("combine"),
        )
        .render();
    Html(format!("{}{}", menu.0, new_link().0))
}

/// The "New merchant" link of the page actions and of the empty state.
fn new_link() -> Html {
    ui::ds::link::Link::new()
        .text(&t("family_merchants.index.new"))
        .variant("primary")
        .icon("plus")
        .href("/family_merchants/new")
        .frame("modal")
        .render()
}

/// `family_merchants/index.html.erb`: the family's merchants, with their search. Provider
/// merchants are out of scope, so the page has this one section.
pub fn index_body(
    family_moniker_label: &str,
    merchants: &[Merchant],
    total: usize,
    search: Option<&str>,
) -> Html {
    let moniker = family_moniker(Some(family_moniker_label));
    let heading = format!(
        "<div class=\"flex items-center gap-1.5 px-4 py-2 text-xs font-medium text-secondary uppercase\"><p>{}</p><span class=\"text-subdued\">&middot;</span><p>{total}</p></div>",
        escape(&t_with(
            "family_merchants.index.family_title",
            &[("moniker", &moniker)]
        )),
    );
    let section = if total == 0 {
        let moniker_downcase = family_moniker_downcase(Some(family_moniker_label));
        format!(
            "<div class=\"flex justify-center items-center py-12\"><div class=\"text-center flex flex-col items-center max-w-[300px]\"><p class=\"text-primary mb-1 font-medium text-sm\">{}</p>{}</div></div>",
            escape(&t_with(
                "family_merchants.index.family_empty",
                &[("moniker", &moniker_downcase)]
            )),
            new_link().0,
        )
    } else {
        let search_form = search_form(search);
        if merchants.is_empty() {
            let message = if search.is_some() {
                format!(
                    "<div class=\"flex justify-center items-center py-8\"><p class=\"text-secondary text-sm\">{}</p></div>",
                    escape(&t("family_merchants.index.no_family_merchants_found"))
                )
            } else {
                String::new()
            };
            format!("<div class=\"space-y-2\">{search_form}{message}</div>")
        } else {
            let rows: String = merchants.iter().map(row).map(|h| h.0).collect();
            let header = format!(
                "<tr class=\"text-xs uppercase font-medium text-secondary border-b border-divider\"><th scope=\"col\" class=\"text-left py-3 px-4\">{}</th><th scope=\"col\" class=\"text-right py-3 px-4\">{}</th></tr>",
                escape(&t("family_merchants.index.table.merchant")),
                escape(&t("family_merchants.index.table.actions")),
            );
            format!(
                "<div class=\"space-y-2\">{search_form}<div class=\"rounded-xl bg-container-inset space-y-1 p-1\"><div class=\"bg-container rounded-lg shadow-border-xs overflow-x-auto\"><table class=\"w-full\"><thead>{header}</thead><tbody>{rows}</tbody></table></div></div></div>"
            )
        }
    };
    Html(format!(
        "<div class=\"bg-container rounded-xl shadow-border-xs p-4 space-y-6\"><section class=\"space-y-3\">{heading}{section}</section></div>"
    ))
}

/// The family search: a GET form that submits as the user types.
fn search_form(search: Option<&str>) -> String {
    let input = SearchInput::new()
        .variant("standalone")
        .name("family_search")
        .placeholder(&t("family_merchants.index.search_family_merchants"))
        .data("auto_submit_form_target", "auto")
        .data("autosubmit_trigger_event", "input");
    let input = match search {
        Some(value) => input.value(value),
        None => input,
    };
    FormBuilder::bare()
        .form_with(
            "/family_merchants",
            "get",
            &Attrs::new().data("controller", "auto-submit-form"),
            |_| input.render(),
        )
        .0
}

/// `family_merchants/_family_merchant.html.erb`: a merchant's row, with its edit and delete.
fn row(merchant: &Merchant) -> Html {
    let color = merchant.color.clone().unwrap_or_default();
    let avatar = color_avatar(Some(&merchant.name), &color).0;
    let link = content_tag(
        "a",
        &Attrs::new()
            .set("href", format!("/merchants/{}", merchant.id))
            .set("class", "font-medium truncate hover:underline"),
        &Html::text(&merchant.name),
    );
    let name_cell = content_tag(
        "div",
        &Attrs::new().set("class", "flex w-full items-center gap-2.5"),
        &Html(format!("{avatar}{}", link.0)),
    );
    let td_name = content_tag(
        "td",
        &Attrs::new().set("class", "py-3 px-4 text-sm text-primary"),
        &name_cell,
    );
    let menu = Menu::new()
        .item(
            MenuItem::new("link")
                .text(&t("family_merchants.family_merchant.edit"))
                .href(&format!("/family_merchants/{}/edit", merchant.id))
                .icon("pencil")
                .frame("modal"),
        )
        .item(
            MenuItem::new("button")
                .text(&t("family_merchants.family_merchant.delete"))
                .href(&format!("/family_merchants/{}", merchant.id))
                .method("delete")
                .icon("trash-2")
                .confirm(&confirm_for_deletion(&merchant.name, false)),
        )
        .render();
    let td_actions = content_tag(
        "td",
        &Attrs::new().set("class", "py-3 px-4 text-sm text-right align-middle"),
        &menu,
    );
    content_tag(
        "tr",
        &Attrs::new().set(
            "class",
            "border-b border-subdued last:border-0 hover:bg-surface-hover",
        ),
        &Html(format!("{}{}", td_name.0, td_actions.0)),
    )
}

/// `family_merchants/merge.html.erb`: the target and the sources of a merge.
pub fn merge_dialog(merchants: &[Merchant]) -> Html {
    let items: Vec<SelectItem> = merchants
        .iter()
        .map(|merchant| SelectItem::new(merchant.id, &merchant.name))
        .collect();
    let target = Select::new(None, "target_id", items)
        .placeholder(&t("family_merchants.merge.select_target"))
        .label(&t("family_merchants.merge.target_label"))
        .searchable()
        .variant("logo")
        .render();
    let search = SearchInput::new()
        .variant("embedded")
        .placeholder(&t("family_merchants.merge.sources_search_placeholder"))
        .data("list_filter_target", "input")
        .data(
            "action",
            "input->list-filter#filter keydown->list-filter#handleKeydown",
        )
        .render();
    let sources: String = merchants.iter().map(source_option).map(|h| h.0).collect();
    let submit = Button::new()
        .text(&t("family_merchants.merge.submit"))
        .attr("type", "submit")
        .full_width()
        .render();
    let body = FormBuilder::bare().form_with(
        "/family_merchants/perform_merge",
        "post",
        &Attrs::new().set("class", "space-y-4"),
        |_| {
            Html(format!(
                "{target}<div class=\"space-y-2\" data-controller=\"list-filter\"><p class=\"text-sm font-medium text-primary\">{label}</p>{search}<div data-list-filter-target=\"list\" class=\"max-h-64 overflow-y-auto space-y-1 border border-secondary rounded-lg p-2\"><p class=\"hidden text-sm text-secondary px-2 py-1\" data-list-filter-target=\"emptyMessage\">{empty}</p>{sources}</div><p class=\"text-xs text-subdued\">{hint}</p></div>{submit}",
                target = target.0,
                label = escape(&t("family_merchants.merge.sources_label")),
                search = search.0,
                empty = escape(&t("family_merchants.merge.no_merchants_found")),
                sources = sources,
                hint = escape(&t("family_merchants.merge.sources_hint")),
                submit = submit.0,
            ))
        },
    );
    dialog(
        &t("family_merchants.merge.title"),
        Some(&t("family_merchants.merge.description")),
        body,
    )
}

/// One source checkbox of the merge dialog, labelled with the merchant's name.
fn source_option(merchant: &Merchant) -> Html {
    let color = merchant.color.clone().unwrap_or_default();
    let checkbox = source_checkbox(merchant.id);
    let icon = FilledIcon::new()
        .variant("text")
        .hex_color(&color)
        .text(&merchant.name)
        .size("sm")
        .rounded()
        .render();
    let icon_wrapper = content_tag("div", &Attrs::new().set("class", "hidden lg:flex"), &icon);
    let name = content_tag(
        "span",
        &Attrs::new().set("class", "text-sm text-primary"),
        &Html::text(&merchant.name),
    );
    content_tag(
        "label",
        &Attrs::new()
            .set(
                "class",
                "filterable-item flex items-center gap-2 p-2 hover:bg-surface-hover rounded cursor-pointer",
            )
            .data("filter_name", &merchant.name),
        &Html(format!("{checkbox}{}{}", icon_wrapper.0, name.0)),
    )
}

/// `check_box_tag "source_ids[]", id`.
fn source_checkbox(id: Uuid) -> String {
    format!(
        "<input type=\"checkbox\" name=\"source_ids[]\" id=\"source_ids_{id}\" value=\"{id}\" class=\"rounded border-secondary\">"
    )
}
