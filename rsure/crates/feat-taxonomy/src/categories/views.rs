//! Markup of the categories pages: Sure's `categories/_category`, `_category_list_group`, `_form`,
//! the dialogs, the index page, `category/deletions/new` and the transaction category dropdown
//! (`category/dropdowns`). Classes, ids, data attributes and translation keys are Sure's.

use std::collections::HashSet;

use kernel::models::Category;
use ui::{
    ds::{
        alert::Alert,
        button::Button,
        disclosure::Disclosure,
        link::Link,
        overlays::{Dialog, DialogHeader, Menu, MenuItem},
        select::SelectItem,
        simple::ActionRow,
    },
    forms::{Field, FormBuilder},
    helpers::CustomConfirm,
    html::{Attrs, Html, bool_str, button_to, class_names, content_tag, escape, to_query},
    i18n::{t, t_with},
    icons::{Icon, icon},
    partials::form_errors,
    shared::ruler,
};
use uuid::Uuid;

use crate::{
    badges,
    models::category::{COLORS, CategoryNode, display_name_with_parent, group, icon_codes},
    pickers::IconPicker,
};

/// `categories/_category`: one row of the list, with its actions unless the viewer is a guest.
pub(super) fn category_row(category: &Category, has_transactions: bool, guest: bool) -> Html {
    let id = category.id;
    let mut row = format!(
        "<div id=\"category_{id}\" class=\"flex items-center gap-3 px-4 pb-4 {} bg-container\">",
        if category.parent_id.is_some() {
            ""
        } else {
            "pt-4"
        }
    );
    row.push_str(
        "<div class=\"flex min-w-0 flex-1 items-center gap-2.5\" data-testid=\"category-content\">",
    );
    if category.parent_id.is_some() {
        row.push_str(&format!(
            "<span style=\"color: {}\">{}</span>",
            escape(&category.color),
            Icon::new("corner-down-right")
                .size("sm")
                .color("current")
                .class("ml-2")
                .render()
                .0
        ));
    }
    row.push_str(&badges::category_badge(category).0);
    row.push_str("</div>");
    if !guest {
        let edit = MenuItem::new("link")
            .text(&t("categories.category.edit"))
            .icon("pencil")
            .href(&format!("/categories/{id}/edit"))
            .frame("modal");
        let delete = if has_transactions {
            MenuItem::new("link")
                .text(&t("categories.category.delete"))
                .icon("trash-2")
                .href(&format!("/categories/{id}/deletions/new"))
                .destructive()
                .frame("modal")
        } else {
            MenuItem::new("button")
                .text(&t("categories.category.delete"))
                .icon("trash-2")
                .href(&format!("/categories/{id}"))
                .method("delete")
        };
        row.push_str(&format!(
            "<div class=\"shrink-0\" data-testid=\"category-actions\">{}</div>",
            Menu::new().item(edit).item(delete).render().0
        ));
    }
    row.push_str("</div>");
    Html(row)
}

/// `categories/_category_list_group`: a titled group of root categories, each followed by its
/// subcategories. `count` is the number the title shows.
pub(super) fn category_list_group(
    title: &str,
    count: usize,
    groups: &[CategoryNode],
    with_transactions: &HashSet<Uuid>,
    guest: bool,
) -> Html {
    let mut rows = String::new();
    for (idx, node) in groups.iter().enumerate() {
        rows.push_str(
            &category_row(
                &node.category,
                with_transactions.contains(&node.category.id),
                guest,
            )
            .0,
        );
        for subcategory in &node.subcategories {
            rows.push_str(
                &category_row(
                    subcategory,
                    with_transactions.contains(&subcategory.id),
                    guest,
                )
                .0,
            );
        }
        if idx + 1 != groups.len() {
            rows.push_str(&ruler(None).0);
        }
    }
    Html(format!(
        "<div class=\"rounded-xl bg-container-inset space-y-1 p-1\">\
         <div class=\"flex items-center gap-1.5 px-4 py-2 text-xs font-medium text-secondary uppercase\">\
         <p>{}</p><span class=\"text-subdued\">&middot;</span><p>{count}</p></div>\
         <div class=\"shadow-border-xs rounded-lg bg-container\"><div class=\"overflow-hidden rounded-lg\">{rows}</div></div>\
         </div>",
        escape(title)
    ))
}

/// `categories/locked`: the dialog that explains a locked taxonomy, in place of the new form.
pub(super) fn locked_dialog(message: &str) -> Html {
    dialog(&t("categories.new.new_category"), None, info_alert(message))
}

/// A `DS::Dialog` with an optional subtitle.
fn dialog(title: &str, subtitle: Option<&str>, body: Html) -> Html {
    let mut header = DialogHeader::new().title(title);
    if let Some(subtitle) = subtitle {
        header = header.subtitle(subtitle);
    }
    Dialog::new().header(header).body(body).render()
}

/// A `DS::Alert` with the info variant.
fn info_alert(message: &str) -> Html {
    Alert::new().message(message).variant("info").render()
}

/// The page actions of the categories index (`content_for :page_actions`).
pub(super) fn index_actions(locked: bool, admin: bool) -> Html {
    let mut menu = Menu::new();
    if admin {
        menu = menu.item(
            MenuItem::new("button")
                .text(&t(if locked {
                    "categories.index.unlock_categories"
                } else {
                    "categories.index.lock_categories"
                }))
                .href(&format!("/categories/toggle_lock?locked={}", !locked))
                .method("patch")
                .icon(if locked { "lock-open" } else { "lock" }),
        );
    }
    let delete_all_confirm = CustomConfirm::for_resource_deletion("all categories", true)
        .to_data_attribute()
        .to_string();
    menu = menu
        .item(
            MenuItem::new("link")
                .text(&t("categories.index.merge"))
                .href("/categories/merge")
                .frame("modal")
                .icon("combine"),
        )
        .item(
            MenuItem::new("button")
                .text(&t("categories.index.delete_all"))
                .href("/categories/destroy_all")
                .method("delete")
                .icon("trash-2")
                .confirm(&delete_all_confirm),
        );
    let mut out = menu.render().0;
    if !locked {
        out.push_str(
            &Link::new()
                .text(&t("categories.index.new"))
                .variant("primary")
                .icon("plus")
                .href("/categories/new")
                .frame("modal")
                .render()
                .0,
        );
    }
    Html(out)
}

/// The body of the categories index inside the settings layout.
pub(super) fn index_body(
    locked: bool,
    guest: bool,
    groups: &[CategoryNode],
    total: usize,
    with_transactions: &HashSet<Uuid>,
) -> Html {
    let mut out = String::from("<div class=\"bg-container rounded-xl shadow-border-xs p-4\">");
    if locked {
        out.push_str(&format!(
            "<div class=\"mb-4\">{}</div>",
            info_alert(&t("categories.index.locked_message")).0
        ));
    }
    if total > 0 {
        out.push_str(&format!(
            "<div class=\"space-y-4\">{}</div>",
            category_list_group(
                &t("categories.index.categories"),
                total,
                groups,
                with_transactions,
                guest
            )
            .0
        ));
    } else {
        out.push_str(
            "<div class=\"flex justify-center items-center py-20\">\
             <div class=\"text-center flex flex-col items-center max-w-[500px]\">",
        );
        out.push_str(&format!(
            "<p class=\"text-sm text-secondary mb-4\">{}</p>",
            escape(&t("categories.index.empty"))
        ));
        if !locked && !guest {
            out.push_str("<div class=\"flex items-center gap-2\">");
            out.push_str(
                &Button::new()
                    .text(&t("categories.index.bootstrap"))
                    .href("/categories/bootstrap")
                    .render()
                    .0,
            );
            out.push_str(
                &Link::new()
                    .text(&t("categories.index.new"))
                    .variant("outline")
                    .icon("plus")
                    .href("/categories/new")
                    .frame("modal")
                    .render()
                    .0,
            );
            out.push_str("</div>");
        }
        out.push_str("</div></div>");
    }
    out.push_str("</div>");
    Html(out)
}

/// What the category form shows and submits to.
pub(super) struct CategoryForm<'a> {
    pub category: &'a Category,
    /// `category.persisted?`: the form PATCHes the category instead of POSTing a new one.
    pub persisted: bool,
    /// `category.parent?`: a category with subcategories cannot get a parent.
    pub has_children: bool,
    /// The top-level categories a subcategory can be added to, as `(name, id)`.
    pub parents: Vec<(String, String)>,
    pub transaction_id: Option<&'a str>,
    pub url: &'a str,
    pub errors: &'a [String],
}

/// `categories/_form`: the color and icon picker, the name and the parent of a category.
pub(super) fn category_form(view: &CategoryForm<'_>) -> Html {
    let category = view.category;
    let form = FormBuilder::new("category");
    let colors = serde_json::to_string(&COLORS).unwrap_or_else(|_| "[]".into());
    let swatches: String = COLORS
        .iter()
        .map(|color| {
            format!(
                "<label class=\"relative\">{}<div class=\"w-6 h-6 rounded-full cursor-pointer peer-checked:ring-2 peer-checked:ring-offset-2 peer-checked:ring-gray-500\" style=\"background-color: {}\"></div></label>",
                form.radio_button(
                    "color",
                    color,
                    &Field::new()
                        .class("sr-only peer")
                        .attr("data-action", "change->color-icon-picker#handleColorChange"),
                )
                .0,
                escape(color)
            )
        })
        .collect();
    let custom_radio = form.radio_button(
        "color",
        "custom-color",
        &Field::new()
            .class("sr-only peer")
            .attr("data-color-icon-picker-target", "colorPickerRadioBtn"),
    );
    let color_input = form.text_field(
        "color",
        &Field::new()
            .inline()
            .attr("data-color-icon-picker-target", "colorInput")
            .attr("pattern", "^#[0-9A-Fa-f]{6}$"),
    );
    let icons = IconPicker::new(
        &form,
        "lucide_icon",
        icon_codes().iter().map(|code| code.to_string()).collect(),
    )
    .render();
    let popup = format!(
        "<div class=\"fixed right-0 sm:right-auto mx-2 sm:ml-8 sm:mr-0 mt-2 z-50 bg-container p-4 border border-alpha-black-25 rounded-2xl shadow-xs h-fit\" data-color-icon-picker-target=\"popup\">\
         <div class=\"flex gap-2 flex-col mb-4\" data-color-icon-picker-target=\"selection\"{}>\
         <div data-color-icon-picker-target=\"pickerSection\"></div>\
         <h4 class=\"text-secondary text-sm\">{}</h4>\
         <div class=\"flex flex-wrap md:flex-nowrap gap-2 items-center\" data-color-icon-picker-target=\"colorsSection\">{swatches}\
         <label class=\"relative\">{}<div class=\"w-6 h-6 rounded-full cursor-pointer peer-checked:ring-2 peer-checked:ring-offset-2 peer-checked:ring-blue-500\" data-color-icon-picker-target=\"pickerBtn\" style=\"background: conic-gradient(red,orange,yellow,lime,green,teal,cyan,blue,indigo,purple,magenta,pink,red)\"></div></label>\
         </div>\
         <div class=\"hidden flex-col gap-2\" data-color-icon-picker-target=\"paletteSection\">\
         <div class=\"flex gap-2 items-center w-full\">\
         <div class=\"w-6 h-6 p-4 rounded-full cursor-pointer\" style=\"background-color: {}\" data-color-icon-picker-target=\"colorPreview\"></div>\
         {}\
         <span data-action=\"click->color-icon-picker#toggleSections\">{}</span>\
         </div>\
         <div data-color-icon-picker-target=\"validationMessage\" class=\"hidden self-start gap-1 items-center text-xs text-destructive\">\
         <span>{}</span><button type=\"button\" class=\"underline cursor-pointer\" data-action=\"color-icon-picker#autoAdjust\">{}</button>\
         </div></div></div>\
         <div class=\"flex flex-wrap gap-2 justify-center flex-col w-auto md:w-87\">\
         <h4 class=\"text-secondary text-sm\">{}</h4>{}</div></div>",
        if category.parent_id.is_some() {
            " style=\"display:none;\""
        } else {
            ""
        },
        escape(&t("categories.form.color")),
        custom_radio.0,
        escape(&category.color),
        color_input.0,
        icon("palette").0,
        escape(&t("categories.form.poor_contrast")),
        escape(&t("categories.form.auto_adjust")),
        escape(&t("categories.form.icon")),
        icons.0,
    );
    let disclosure = Disclosure::new()
        .variant("bare")
        .summary_aria_label(&t("categories.form.trigger_label"))
        .summary_class("cursor-pointer absolute -bottom-2 -right-2 flex justify-center items-center bg-surface-inset hover:bg-surface-inset-hover border-2 w-7 h-7 border-subdued rounded-full text-secondary")
        .attr("data-color-icon-picker-target", "details")
        .attr("data-action", "mousedown->color-icon-picker#handleOutsideClick")
        .summary_content(Icon::new("pen").size("sm").render())
        .content(Html(popup))
        .render();
    let errors = if view.errors.is_empty() {
        Html::default()
    } else {
        form_errors(view.errors)
    };
    let name = form.text_field(
        "name",
        &Field::new()
            .placeholder(&t("categories.form.placeholder"))
            .required()
            .flag("autofocus")
            .label(&t("categories.form.name_label"))
            .attr("data-color-avatar-target", "name"),
    );
    let parent = if view.has_children {
        Html::default()
    } else {
        let choices: Vec<(&str, &str)> = view
            .parents
            .iter()
            .map(|(name, id)| (name.as_str(), id.as_str()))
            .collect();
        let mut field = Field::new()
            .label(&t("categories.form.parent_category_label"))
            .include_blank_text(&t("categories.form.unassigned"))
            .attr(
                "data-action",
                "change->color-icon-picker#handleParentChange",
            );
        if let Some(parent_id) = category.parent_id {
            field = field.selected(parent_id);
        }
        form.select("parent_id", &choices, &field)
    };
    let inner = format!(
        "<section class=\"space-y-4\"><div class=\"w-fit mx-auto relative\">{}{disclosure}</div>\
         {}<div class=\"space-y-2\">{}{parent}</div></section>\
         <section><input type=\"hidden\" name=\"transaction_id\" value=\"{}\" autocomplete=\"off\" />{}</section>",
        badges::category_color_avatar(category).0,
        errors.0,
        name.0,
        escape(view.transaction_id.unwrap_or("")),
        form.submit(if view.persisted {
            "Update Category"
        } else {
            "Create Category"
        })
        .0,
    );
    let method = if view.persisted { "patch" } else { "post" };
    Html(format!(
        "<div data-controller=\"color-icon-picker\" data-color-icon-picker-preset-colors-value=\"{}\">{}</div>",
        escape(&colors),
        form.form_with(
            view.url,
            method,
            &Attrs::new().set("class", "space-y-4"),
            |_| Html(inner),
        )
        .0
    ))
}

/// `categories/new` and `categories/edit`: the category form in a dialog.
pub(super) fn category_dialog(title: &str, view: &CategoryForm<'_>) -> Html {
    dialog(title, None, category_form(view))
}

/// `categories/merge`: the merge dialog, its target select and its source checkboxes.
pub(super) fn merge_dialog(categories: &[Category]) -> Html {
    let by_id: Vec<(Uuid, String)> = categories
        .iter()
        .map(|category| (category.id, parent_label(category, categories)))
        .collect();
    let items: Vec<SelectItem> = by_id
        .iter()
        .map(|(id, label)| SelectItem::new(id, label))
        .collect();
    let form = FormBuilder::bare();
    let body = form.form_with(
        "/categories/perform_merge",
        "post",
        &Attrs::new().set("class", "space-y-4"),
        |f| {
            let target = f.collection_select("target_id", items.clone())
            .placeholder(&t("categories.merge.select_target"))
            .label(&t("categories.merge.target_label"))
            .render();
            let sources: String = by_id
                .iter()
                .map(|(id, label)| {
                    format!(
                        "<label class=\"flex items-center gap-2 p-2 hover:bg-surface-hover rounded cursor-pointer\">\
                         <input type=\"checkbox\" name=\"source_ids[]\" value=\"{id}\" class=\"rounded border-secondary\" />\
                         <span class=\"text-sm text-primary\">{}</span></label>",
                        escape(label)
                    )
                })
                .collect();
            let submit = Button::new()
                .text(&t("categories.merge.submit"))
                .attr("type", "submit")
                .full_width()
                .render();
            Html(format!(
                "{}<div class=\"space-y-2\"><p class=\"text-sm font-medium text-primary\">{}</p>\
                 <div class=\"space-y-1 border border-secondary rounded-lg p-2\">{sources}</div>\
                 <p class=\"text-xs text-subdued\">{}</p></div>{}",
                target.0,
                escape(&t("categories.merge.sources_label")),
                escape(&t("categories.merge.sources_hint")),
                submit.0,
            ))
        },
    );
    dialog(
        &t("categories.merge.title"),
        Some(&t("categories.merge.description")),
        body,
    )
}

/// `Category#display_name_with_parent` over the family's categories.
fn parent_label(category: &Category, categories: &[Category]) -> String {
    let parent = category.parent_id.and_then(|parent_id| {
        categories
            .iter()
            .find(|candidate| candidate.id == parent_id)
            .map(|parent| parent.name.as_str())
    });
    display_name_with_parent(&category.name, parent)
}

/// `category/deletions/new`: the delete dialog with its replacement select.
pub(super) fn deletion_dialog(
    category: &Category,
    replacements: &[Category],
    categories: &[Category],
) -> Html {
    let name = badges::display_name(category);
    let leave = t_with(
        "category.deletions.new.delete_and_leave_uncategorized",
        &[("category_name", &name)],
    );
    let recategorize = t_with(
        "category.deletions.new.delete_and_recategorize",
        &[("category_name", &name)],
    );
    let items: Vec<SelectItem> = replacements
        .iter()
        .map(|candidate| SelectItem::new(candidate.id, &parent_label(candidate, categories)))
        .collect();
    let form = FormBuilder::bare();
    let body = form.form_with(
        &format!("/categories/{}/deletions", category.id),
        "post",
        &Attrs::new()
            .set("data-turbo", "false")
            .set("data-controller", "deletion")
            .set("data-deletion-submit-text-when-not-replacing-value", &leave)
            .set(
                "data-deletion-submit-text-when-replacing-value",
                &recategorize,
            ),
        |f| {
            let select = f
                .collection_select("replacement_category_id", items.clone())
                .placeholder(&t("category.deletions.new.replacement_category_prompt"))
                .label(&t("category.deletions.new.category"))
                .container_class("mb-4")
                .render();
            let destructive = Button::new()
                .variant("destructive")
                .text(&leave)
                .attr("type", "submit")
                .full_width()
                .attr("data-deletion-target", "destructiveSubmitButton")
                .render();
            let safe = Button::new()
                .text(&recategorize)
                .attr("type", "submit")
                .attr("data-deletion-target", "safeSubmitButton")
                .flag("hidden")
                .full_width()
                .render();
            Html(format!("{}{}{}", select.0, destructive.0, safe.0))
        },
    );
    dialog(
        &t("category.deletions.new.delete_category"),
        Some(&t_with(
            "category.deletions.new.explanation",
            &[("category_name", &name)],
        )),
        body,
    )
}

/// The transaction a dropdown assigns categories to, with what its rows link to.
#[derive(Clone, Debug)]
pub(super) struct DropdownTransaction {
    pub transaction_id: Uuid,
    pub entry_id: Uuid,
    /// The `grouped` query parameter of the dropdown, passed on to the links it renders.
    pub grouped: Option<String>,
    /// `entry.amount.negative?`: the one-time label reads income.
    pub income: bool,
    pub excluded: bool,
    pub has_category: bool,
    pub is_transfer: bool,
}

impl DropdownTransaction {
    /// `transaction_category_path(entry, grouped:, entry: {...})` with the category (or none).
    fn assign_path(&self, category: Option<Uuid>) -> String {
        let mut query = self.grouped_query();
        query.push(("entry[entryable_type]".into(), "Transaction".into()));
        query.push((
            "entry[entryable_attributes][id]".into(),
            self.transaction_id.to_string(),
        ));
        query.push((
            "entry[entryable_attributes][category_id]".into(),
            category.map(|id| id.to_string()).unwrap_or_default(),
        ));
        format!(
            "/transactions/{}/category?{}",
            self.entry_id,
            to_query(&query)
        )
    }

    fn grouped_query(&self) -> Vec<(String, String)> {
        self.grouped
            .iter()
            .map(|grouped| ("grouped".to_string(), grouped.clone()))
            .collect()
    }
}

/// What `category/dropdowns/show` renders.
pub(super) struct DropdownView<'a> {
    /// `@selected_category`, listed first.
    pub selected: Option<&'a Category>,
    /// `@categories`: the family's categories, selected first.
    pub categories: &'a [Category],
    pub recent: &'a [Category],
    pub transaction: &'a DropdownTransaction,
    /// Creating is offered only when the category can then be assigned.
    pub can_create: bool,
    pub locked: bool,
    pub guest: bool,
}

/// `category/dropdowns/show.html.erb`: the `category_dropdown` frame with the picker.
pub(super) fn dropdown(view: &DropdownView<'_>) -> Html {
    let selected_id = view.selected.map(|category| category.id);
    let mut parents: Vec<&Category> = view
        .categories
        .iter()
        .filter(|category| category.parent_id.is_none())
        .collect();
    parents.sort_by_key(|category| category.name.to_lowercase());
    let parent_options: Vec<&Category> = if view.can_create { parents } else { Vec::new() };
    let existing_names = serde_json::to_string(
        &view
            .categories
            .iter()
            .map(|category| category.name.clone())
            .collect::<Vec<_>>(),
    )
    .unwrap_or_else(|_| "[]".into());

    let mut list = format!(
        "<div class=\"pb-2 pl-4 mr-2 text-secondary hidden\" data-list-filter-target=\"emptyMessage\">{}</div>",
        escape(&t("category.dropdowns.show.no_categories"))
    );
    if view.can_create {
        list.push_str(&create_form(view.transaction));
        list.push_str(
            &ActionRow::new()
                .icon("plus")
                .hidden()
                .attr("data-category-quick-create-target", "createButton")
                .attr("data-action", "category-quick-create#create")
                .content(Html::raw(
                    "<span data-category-quick-create-target=\"createLabel\"></span>",
                ))
                .render()
                .0,
        );
        if !parent_options.is_empty() {
            list.push_str(
                &ActionRow::new()
                    .text(&t("category.dropdowns.show.create_as_subcategory"))
                    .icon("corner-down-right")
                    .tone("secondary")
                    .hidden()
                    .attr("data-category-quick-create-target", "createAsSubcategory")
                    .attr("data-action", "category-quick-create#showParentPicker")
                    .render()
                    .0,
            );
        }
        list.push_str(
            "<p class=\"hidden px-2 pb-1 text-xs text-destructive\" role=\"alert\" data-category-quick-create-target=\"error\"></p>",
        );
    }
    if !view.recent.is_empty() {
        list.push_str(&format!(
            "<div data-list-filter-target=\"recentSection\"><p class=\"pl-2 pb-1 text-xs font-medium text-secondary uppercase tracking-wide\">{}</p>",
            escape(&t("category.dropdowns.show.recent"))
        ));
        for category in view.recent {
            list.push_str(&dropdown_row(category, selected_id, "recent_category_option", view).0);
        }
        list.push_str(&ruler(Some("my-2")).0);
        list.push_str("</div>");
    }
    if view.categories.is_empty() {
        list.push_str(&empty_state(view));
    } else {
        for node in group(view.categories) {
            list.push_str(&dropdown_row(&node.category, selected_id, "category_option", view).0);
            for subcategory in &node.subcategories {
                list.push_str(&dropdown_row(subcategory, selected_id, "category_option", view).0);
            }
        }
    }

    let parent_picker = if parent_options.is_empty() {
        String::new()
    } else {
        let mut rows = String::new();
        for parent in &parent_options {
            rows.push_str(
                &ActionRow::new()
                    .tone("secondary")
                    .attr("data-parent-id", parent.id)
                    .attr("data-action", "category-quick-create#createUnderParent")
                    .content(badges::category_badge(parent))
                    .render()
                    .0,
            );
        }
        rows.push_str(
            &ActionRow::new()
                .text(&t("category.dropdowns.show.back"))
                .icon("arrow-left")
                .tone("secondary")
                .attr("data-action", "category-quick-create#hideParentPicker")
                .render()
                .0,
        );
        format!(
            "<div class=\"hidden flex-col gap-0.5 p-1.5 mt-0.5 mr-2 max-h-64 overflow-y-scroll scrollbar\" data-category-quick-create-target=\"parentPicker\">\
             <p class=\"px-2 pb-1 text-xs text-secondary\" data-category-quick-create-target=\"parentPickerLabel\"></p>{rows}</div>"
        )
    };

    let create_label = t_with("category.dropdowns.show.create", &[("name", &"__NAME__")]);
    let parent_label = t_with(
        "category.dropdowns.show.choose_parent",
        &[("name", &"__NAME__")],
    );
    let search = t("category.dropdowns.show.search_placeholder");
    Html(format!(
        "<turbo-frame id=\"category_dropdown\"><div class=\"flex flex-col relative\" data-controller=\"list-filter category-quick-create\" \
         data-category-quick-create-create-url-value=\"/categories.json\" \
         data-category-quick-create-color-value=\"{}\" \
         data-category-quick-create-label-template-value=\"{}\" \
         data-category-quick-create-error-message-value=\"{}\" \
         data-category-quick-create-assign-error-message-value=\"{}\" \
         data-category-quick-create-parent-picker-label-value=\"{}\" \
         data-category-quick-create-existing-names-value=\"{}\">\
         <div class=\"grow p-1.5\"><div class=\"relative flex items-center bg-container border border-secondary rounded-lg\">\
         <input placeholder=\"{}\" autocomplete=\"nope\" type=\"search\" role=\"combobox\" aria-label=\"{}\" aria-expanded=\"false\" aria-autocomplete=\"list\" \
         class=\"bg-container placeholder:text-sm placeholder:text-secondary font-normal h-10 relative pl-10 w-full border-none rounded-lg focus:outline-hidden focus:ring-0\" \
         data-list-filter-target=\"input\" data-category-quick-create-target=\"input\" \
         data-action=\"list-filter#filter category-quick-create#update keydown->list-filter#handleKeydown keydown.enter->category-quick-create#createOnEnter\">\
         {}</div></div>\
         <div data-list-filter-target=\"list\" data-category-quick-create-target=\"list\" role=\"listbox\" class=\"flex flex-col gap-0.5 p-1.5 mt-0.5 mr-2 max-h-64 overflow-y-scroll scrollbar\">{list}</div>\
         {parent_picker}{}{}</div></turbo-frame>",
        escape(COLORS[0]),
        escape(&create_label),
        escape(&t("category.dropdowns.show.create_error")),
        escape(&t("category.dropdowns.show.assign_error")),
        escape(&parent_label),
        escape(&existing_names),
        escape(&search),
        escape(&search),
        icon("search").0,
        ruler(Some("my-2")).0,
        dropdown_actions(view),
    ))
}

/// The hidden form the quick create submits to assign the new category to the transaction.
fn create_form(transaction: &DropdownTransaction) -> String {
    let mut query = transaction.grouped_query();
    let action = if query.is_empty() {
        format!("/transactions/{}/category", transaction.entry_id)
    } else {
        format!(
            "/transactions/{}/category?{}",
            transaction.entry_id,
            to_query(&query)
        )
    };
    query.clear();
    FormBuilder::bare()
        .form_with(
            &action,
            "patch",
            &Attrs::new()
                .set("data-turbo-frame", "category_dropdown")
                .set("data-category-quick-create-target", "assignForm"),
            |_| {
                Html(format!(
                    "<input type=\"hidden\" name=\"entry[entryable_type]\" value=\"Transaction\" autocomplete=\"off\" />\
                     <input type=\"hidden\" name=\"entry[entryable_attributes][id]\" value=\"{}\" autocomplete=\"off\" />\
                     <input type=\"hidden\" name=\"entry[entryable_attributes][category_id]\" data-category-quick-create-target=\"categoryIdField\" autocomplete=\"off\" />",
                    transaction.transaction_id
                ))
            },
        )
        .0
}

/// `category/dropdowns/_row`: one category of the dropdown, with its edit and delete menu for
/// everyone but guests.
fn dropdown_row(
    category: &Category,
    selected: Option<Uuid>,
    id_prefix: &str,
    view: &DropdownView<'_>,
) -> Html {
    let is_selected = selected == Some(category.id);
    let class = class_names([
        "filterable-item flex justify-between items-center border-none rounded-lg px-2 py-1 group w-full hover:bg-container-inset-hover",
        if is_selected {
            "bg-container-inset"
        } else {
            ""
        },
    ]);
    let mut inner = format!(
        "<span class=\"flex items-center justify-center w-5 h-5 shrink-0\">{}</span>",
        if is_selected {
            icon("check").0
        } else {
            String::new()
        }
    );
    if category.parent_id.is_some() {
        inner.push_str(&Icon::new("corner-down-right").size("sm").render().0);
    }
    inner.push_str(&badges::category_badge(category).0);
    let assign = button_to(
        &view.transaction.assign_path(Some(category.id)),
        "patch",
        &Attrs::new()
            .set("data-turbo-frame", "category_dropdown")
            .set("class", "flex w-full items-center gap-1.5 cursor-pointer"),
        &Html(inner),
    );
    let menu = if view.guest {
        Html::default()
    } else {
        Menu::new()
            .variant("icon_sm")
            .item(
                MenuItem::new("link")
                    .text(&t("category.dropdowns.row.edit"))
                    .icon("pencil-line")
                    .href(&format!("/categories/{}/edit", category.id))
                    .frame("modal"),
            )
            .item(
                MenuItem::new("link")
                    .text(&t("category.dropdowns.row.delete"))
                    .icon("trash-2")
                    .href(&format!("/categories/{}/deletions/new", category.id))
                    .frame("modal")
                    .destructive(),
            )
            .render()
    };
    let row_attrs = Attrs::new()
        .set("id", format!("{id_prefix}_category_{}", category.id))
        .set("role", "option")
        .set("aria-selected", bool_str(is_selected))
        .set("class", class)
        .set("data-filter-name", badges::display_name(category));
    content_tag("div", &row_attrs, &Html(format!("{}{}", assign.0, menu.0)))
}

/// The rows under the list when there are no categories: the bootstrap button where it is offered.
fn empty_state(view: &DropdownView<'_>) -> String {
    let mut out = format!(
        "<div class=\"flex justify-center items-center py-12\"><div class=\"text-center flex flex-col items-center max-w-[500px]\">\
         <p class=\"text-sm text-secondary font-normal mb-4\">{}</p>",
        escape(&t("category.dropdowns.show.empty"))
    );
    if !view.locked && !view.guest {
        out.push_str(
            &Button::new()
                .text(&t("category.dropdowns.show.bootstrap"))
                .variant("outline")
                .href("/categories/bootstrap")
                .method("post")
                .attr("data-turbo-frame", "_top")
                .render()
                .0,
        );
    }
    out.push_str("</div></div>");
    out
}

/// The actions below the list: clear the category, match a transfer, and the one-time toggle.
fn dropdown_actions(view: &DropdownView<'_>) -> String {
    let transaction = view.transaction;
    let link_class = "flex text-sm font-medium items-center gap-2 text-secondary w-full rounded-lg p-2 hover:bg-container-inset-hover";
    let mut out = String::from("<div class=\"relative p-1.5 w-full\">");
    if transaction.has_category {
        out.push_str(
            &button_to(
                &transaction_path_with_category(transaction),
                "patch",
                &Attrs::new()
                    .set(
                        "data-turbo-frame",
                        format!("entry_{}", transaction.entry_id),
                    )
                    .set(
                        "class",
                        link_class.replace("text-secondary", "text-secondary w-full"),
                    ),
                &Html(format!(
                    "{}{}",
                    icon("minus").0,
                    escape(&t("category.dropdowns.show.clear"))
                )),
            )
            .0,
        );
    }
    if !transaction.is_transfer {
        out.push_str(&format!(
            "<a href=\"/transactions/{}/transfer_match/new\" class=\"{link_class}\" data-turbo-frame=\"modal\">{}<p>{}</p></a>",
            transaction.entry_id,
            icon("refresh-cw").0,
            escape(&t("category.dropdowns.show.match_transfer")),
        ));
    }
    let type_label = if transaction.income {
        t("category.dropdowns.show.income")
    } else {
        t("category.dropdowns.show.expense")
    };
    out.push_str(&format!(
        "<div class=\"flex text-sm font-medium items-center gap-2 text-secondary w-full rounded-lg p-2\">\
         <div class=\"flex items-center gap-2\">\
         <form action=\"/transactions/{}\" method=\"post\" data-controller=\"auto-submit-form\">\
         <input type=\"hidden\" name=\"_method\" value=\"patch\" autocomplete=\"off\" />\
         <input type=\"hidden\" name=\"authenticity_token\" value=\"{}\" autocomplete=\"off\" />\
         <input type=\"hidden\" name=\"entry[excluded]\" value=\"{}\" autocomplete=\"off\" />\
         <input type=\"checkbox\" name=\"entry[excluded]\" value=\"true\" class=\"checkbox checkbox--light\"{} data-auto-submit-form-target=\"auto\" data-autosubmit-trigger-event=\"change\" />\
         </form></div>\
         <p>{}</p><span class=\"text-orange-500 ml-auto\">{}</span></div></div>",
        transaction.entry_id,
        escape(&ui::context::csrf_token().unwrap_or_default()),
        bool_str(!transaction.excluded),
        if transaction.excluded { " checked" } else { "" },
        escape(&t_with("category.dropdowns.show.one_time", &[("type", &type_label)])),
        Icon::new("asterisk").color("current").render().0,
    ));
    out
}

/// `transaction_path(entry, entry: {... category_id: nil})`: the clear link's target.
fn transaction_path_with_category(transaction: &DropdownTransaction) -> String {
    let mut query = transaction.grouped_query();
    query.push(("entry[entryable_type]".into(), "Transaction".into()));
    query.push((
        "entry[entryable_attributes][id]".into(),
        transaction.transaction_id.to_string(),
    ));
    query.push((
        "entry[entryable_attributes][category_id]".into(),
        String::new(),
    ));
    format!(
        "/transactions/{}?{}",
        transaction.entry_id,
        to_query(&query)
    )
}

/// `DS/category_select/_option`, the option the quick create returns as `html`. The category
/// select renders the same markup for its own rows (`pickers::category_select`).
pub(super) fn select_option(category: &Category) -> Html {
    let id = category.id.to_string();
    let indicator = if category.parent_id.is_some() {
        content_tag(
            "span",
            &Attrs::new()
                .set("class", "ml-2 shrink-0")
                .set("data-testid", "category-select-subcategory-indicator")
                .set("style", format!("color: {}", category.color)),
            &Icon::new("corner-down-right")
                .size("sm")
                .color("current")
                .render(),
        )
        .0
    } else {
        String::new()
    };
    let gutter = content_tag(
        "span",
        &Attrs::new().set("class", "check-icon w-4"),
        &icon("check"),
    );
    let badge = content_tag(
        "span",
        &Attrs::new().set("data-category-select-badge", ""),
        &badges::category_badge(category),
    );
    content_tag(
        "button",
        &Attrs::new()
            .set("type", "button")
            .set("role", "option")
            .set("aria-selected", "true")
            .set("data-category-select-target", "option")
            .set("data-value", &id)
            .set("data-category-id", &id)
            .set("data-category-name", &category.name)
            .set("data-category-display-label", &category.name)
            .set("data-action", "click->category-select#selectCategory")
            .set(
                "class",
                "flex items-center gap-2 w-full px-3 py-1.5 text-sm rounded-lg hover:bg-container-inset-hover bg-container-inset",
            ),
        &Html(format!("{}{indicator}{}", gutter.0, badge.0)),
    )
}
