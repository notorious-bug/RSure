//! `DS::CategorySelect`: the category dropdown of the transaction forms, with inline
//! "create category" and "add as a subcategory" rows.

use kernel::models::Category;
use ui::{
    ds::simple::{ActionRow, SearchInput},
    forms::FormBuilder,
    html::{Attrs, Html, bool_str, class_names, content_tag, escape},
    i18n::{t, t_with},
    icons::{Icon, icon},
};
use uuid::Uuid;

use super::field_label;
use crate::badges;

/// `Category::COLORS.first`, the color a category created inline starts with.
const DEFAULT_COLOR: &str = "#e99537";
/// The placeholder in the create-category copy; the controller swaps in the typed name.
const NAME_PLACEHOLDER: &str = "__CATEGORY_NAME__";

#[derive(Clone, Debug)]
pub struct CategorySelect {
    form: FormBuilder,
    categories: Vec<Category>,
    selected_id: Option<Uuid>,
    selected_category: Option<Category>,
    disabled: bool,
    auto_submit: bool,
    blank_label: Option<String>,
    locked: bool,
}

impl CategorySelect {
    /// `form` names the field (`transaction[category_id]`); `categories` are the family's.
    pub fn new(form: &FormBuilder, categories: Vec<Category>) -> Self {
        CategorySelect {
            form: form.clone(),
            categories,
            selected_id: None,
            selected_category: None,
            disabled: false,
            auto_submit: false,
            blank_label: None,
            locked: false,
        }
    }

    /// The selected category's id (`selected_id:`).
    pub fn selected_id(mut self, id: Option<Uuid>) -> Self {
        self.selected_id = id;
        self
    }

    /// A category shown as the selection without being one of `categories`, such as a virtual or
    /// read-only category on a disabled select (`selected_category:`).
    pub fn selected_category(mut self, category: Category) -> Self {
        self.selected_category = Some(category);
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

    /// An empty first option with this label (`blank_label:`), for an "uncategorized" choice.
    pub fn blank_label(mut self, label: &str) -> Self {
        self.blank_label = Some(label.into());
        self
    }

    pub fn locked(mut self, locked: bool) -> Self {
        self.locked = locked;
        self
    }

    fn selected(&self) -> Option<&Category> {
        self.selected_category.as_ref().or_else(|| {
            self.selected_id
                .and_then(|id| self.categories.iter().find(|category| category.id == id))
        })
    }

    /// Only top-level categories can be parents: categories are two levels deep.
    fn parent_options(&self) -> Vec<&Category> {
        let mut roots: Vec<&Category> = self
            .categories
            .iter()
            .filter(|category| category.parent_id.is_none())
            .collect();
        roots.sort_by_key(|category| category.name.to_lowercase());
        roots
    }

    /// `Category::Group.for`: every top-level category followed by its subcategories, both sorted
    /// by name.
    fn groups(&self) -> Vec<(&Category, Vec<&Category>)> {
        self.parent_options()
            .into_iter()
            .map(|parent| {
                let mut children: Vec<&Category> = self
                    .categories
                    .iter()
                    .filter(|category| category.parent_id == Some(parent.id))
                    .collect();
                children.sort_by_key(|category| category.name.to_lowercase());
                (parent, children)
            })
            .collect()
    }

    pub fn render(&self) -> Html {
        let field_id = self.form.field_id("category_id");
        let menu_id = format!("{field_id}_menu");
        let parent_label_id = format!("{menu_id}_parent_label");
        let selected_id = self
            .selected_id
            .map(|id| id.to_string())
            .unwrap_or_default();

        let root = Attrs::new()
            .set("class", "relative")
            .set("data-controller", "category-select")
            .set("data-category-select-create-url-value", "/categories.json")
            .set("data-category-select-default-color-value", DEFAULT_COLOR)
            .set(
                "data-category-select-disabled-value",
                bool_str(self.disabled),
            )
            .set(
                "data-category-select-auto-submit-value",
                bool_str(self.auto_submit),
            )
            .set("data-category-select-locked-value", bool_str(self.locked))
            .set(
                "data-category-select-create-label-value",
                t_with(
                    "transactions.form.create_category",
                    &[("name", &NAME_PLACEHOLDER)],
                ),
            )
            .set(
                "data-category-select-create-error-message-value",
                t("transactions.form.create_category_error"),
            )
            .set(
                "data-category-select-parent-picker-label-value",
                t_with(
                    "transactions.form.choose_parent",
                    &[("name", &NAME_PLACEHOLDER)],
                ),
            )
            .set(
                "data-action",
                "click@window->category-select#handleOutsideClick",
            );

        let label = field_label(&self.form, "category_id", &t("transactions.form.category"));
        let field = format!(
            "<div class=\"form-field\"><div class=\"form-field__body\">{label}{}</div></div>",
            self.trigger(&menu_id)
        );
        let hidden = format!(
            "<input{} />",
            Attrs::new()
                .set("type", "hidden")
                .set("name", self.form.field_name("category_id"))
                .set("value", &selected_id)
                .set("data-category-select-target", "hiddenInput")
                .set("data-action", "change->transaction-name-preview#update")
                .flag("disabled", self.disabled)
        );
        let menu = if self.disabled {
            String::new()
        } else {
            self.menu(&menu_id, &parent_label_id, &selected_id).0
        };

        content_tag("div", &root, &Html(format!("{field}{hidden}{menu}")))
    }

    fn trigger(&self, menu_id: &str) -> Html {
        let content = match self.selected() {
            Some(category) => badges::category_badge(category),
            None => Html::text(t("transactions.form.category_prompt")),
        };
        let container = content_tag(
            "span",
            &Attrs::new()
                .set("class", "text-secondary")
                .set("data-category-select-target", "selectionContainer"),
            &content,
        );
        content_tag(
            "button",
            &Attrs::new()
                .set("type", "button")
                .set("id", "category_id_trigger")
                .set(
                    "class",
                    "form-field__input min-h-7 flex items-center gap-2 pr-8",
                )
                .set("data-category-select-target", "button")
                .set("data-action", "click->category-select#toggle")
                .set("aria-haspopup", "listbox")
                .set("aria-expanded", "false")
                .set("aria-controls", menu_id)
                .flag("disabled", self.disabled),
            &container,
        )
    }

    fn menu(&self, menu_id: &str, parent_label_id: &str, selected_id: &str) -> Html {
        let search = SearchInput::new()
            .variant("embedded")
            .placeholder(&t("transactions.form.category_search_placeholder"))
            .data("category_select_target", "search")
            .data(
                "action",
                "input->category-select#filter keydown->category-select#handleSearchKeydown",
            )
            .render();

        let mut rows = String::new();
        if let Some(label) = self.blank_label.as_deref().filter(|l| !l.is_empty()) {
            rows.push_str(&blank_option(label, selected_id.is_empty()).0);
        }
        for (parent, children) in self.groups() {
            rows.push_str(&option(parent, parent.id.to_string() == selected_id).0);
            for child in children {
                rows.push_str(&option(child, child.id.to_string() == selected_id).0);
            }
        }
        rows.push_str(
            &ActionRow::new()
                .icon("plus")
                .hidden()
                .data("category_select_target", "createForm")
                .data("action", "click->category-select#createCategory")
                .content(Html::raw(
                    "<span data-category-select-target=\"createLabel\"></span>",
                ))
                .render()
                .0,
        );
        rows.push_str(
            &ActionRow::new()
                .text(&t("transactions.form.create_as_subcategory"))
                .icon("corner-down-right")
                .tone("secondary")
                .hidden()
                .data("category_select_target", "createAsSubcategory")
                .data("action", "click->category-select#showParentPicker")
                .render()
                .0,
        );
        rows.push_str(
            "<p class=\"hidden px-3 py-1 text-xs text-destructive\" role=\"alert\" data-category-select-target=\"createError\"></p>",
        );
        rows.push_str(&format!(
            "<p class=\"hidden px-3 py-1 text-xs text-secondary\" data-category-select-target=\"emptyMessage\">{}</p>",
            escape(&t("transactions.form.no_matching_categories"))
        ));

        let list = content_tag(
            "div",
            &Attrs::new()
                .set("class", "flex flex-col gap-1 max-h-64 overflow-auto mt-1")
                .set("id", menu_id)
                .set("role", "listbox")
                .set("data-category-select-target", "list"),
            &Html(rows),
        );

        content_tag(
            "div",
            &Attrs::new()
                .set(
                    "class",
                    "absolute z-50 p-1.5 w-full min-w-48 rounded-lg shadow-lg bg-container mt-1.5 hidden",
                )
                .set("data-category-select-target", "menu")
                .set("data-action", "keydown.esc->category-select#escape"),
            &Html(format!(
                "{search}{list}{}",
                self.parent_picker(parent_label_id)
            )),
        )
    }

    /// The "Add as a subcategory" step: pick the top-level parent to nest a new category under.
    fn parent_picker(&self, parent_label_id: &str) -> Html {
        let back = ActionRow::new()
            .text(&t("transactions.form.back_to_categories"))
            .icon("arrow-left")
            .tone("secondary")
            .data("action", "click->category-select#hideParentPicker")
            .render();
        let label = content_tag(
            "p",
            &Attrs::new()
                .set("id", parent_label_id)
                .set("class", "px-3 py-1 text-xs text-secondary")
                .set("data-category-select-target", "parentPickerLabel"),
            &Html::default(),
        );

        let mut parents = String::new();
        for parent in self.parent_options() {
            parents.push_str(
                &ActionRow::new()
                    .tone("secondary")
                    .data("category_select_target", "parentOption")
                    .data("parent_id", parent.id)
                    .data("parent_name", &parent.name)
                    .data("action", "click->category-select#createUnderParent")
                    .content(badges::category_badge(parent))
                    .render()
                    .0,
            );
        }
        // Cloned for a top-level category created inline, so it can be a parent straight away.
        let template = format!(
            "<template data-category-select-target=\"parentOptionTemplate\">{}</template>",
            ActionRow::new()
                .tone("secondary")
                .data("category_select_target", "parentOption")
                .data("action", "click->category-select#createUnderParent")
                .content(Html::raw("<span data-category-select-parent-badge></span>",))
                .render()
        );

        let rows = content_tag(
            "div",
            &Attrs::new()
                .set("class", "flex flex-col gap-1 max-h-64 overflow-auto")
                .set("data-category-select-target", "parentRows"),
            &Html(format!("{parents}{template}")),
        );
        let header = content_tag(
            "div",
            &Attrs::new().set("class", "flex flex-col"),
            &Html(format!("{back}{label}")),
        );

        content_tag(
            "div",
            &Attrs::new()
                .set("class", "hidden flex-col gap-1 mt-1")
                .set("data-category-select-target", "parentPicker")
                .set("role", "group")
                .set("aria-labelledby", parent_label_id),
            &Html(format!("{header}{rows}")),
        )
    }
}

/// The empty first option, shown with the uncategorized badge.
fn blank_option(label: &str, selected: bool) -> Html {
    content_tag(
        "button",
        &Attrs::new()
            .set("type", "button")
            .set("role", "option")
            .set("aria-selected", bool_str(selected))
            .set("data-category-select-target", "option")
            .set("data-category-id", "")
            .set("data-category-name", label)
            .set("data-category-display-label", label)
            .set("data-action", "click->category-select#selectCategory")
            .set("class", option_class(selected)),
        &Html(format!(
            "{}{}",
            check_gutter(selected),
            badges::category_badge(&badges::uncategorized())
        )),
    )
}

/// One category row in the list. Subcategories carry the corner arrow in their parent's color. The
/// quick create returns the selected row as its `html`, so the pages reuse this markup.
pub fn option(category: &Category, selected: bool) -> Html {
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
    } else {
        Html::default()
    };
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
            .set("aria-selected", bool_str(selected))
            .set("data-category-select-target", "option")
            .set("data-value", &id)
            .set("data-category-id", &id)
            .set("data-category-name", &category.name)
            .set("data-category-display-label", &category.name)
            .set("data-action", "click->category-select#selectCategory")
            .set("class", option_class(selected)),
        &Html(format!("{}{indicator}{badge}", check_gutter(selected))),
    )
}

fn option_class(selected: bool) -> String {
    class_names([
        "flex items-center gap-2 w-full px-3 py-1.5 text-sm rounded-lg hover:bg-container-inset-hover",
        if selected { "bg-container-inset" } else { "" },
    ])
}

/// The check mark gutter every option keeps, so labels line up whether or not they are selected.
fn check_gutter(selected: bool) -> Html {
    content_tag(
        "span",
        &Attrs::new().set(
            "class",
            class_names(["check-icon w-4", if selected { "" } else { "invisible" }]),
        ),
        &icon("check"),
    )
}
