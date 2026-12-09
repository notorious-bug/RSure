//! Port of Sure's picker components (`DS::CategorySelect`, `DS::TagSelect`, `DS::MerchantSelect`,
//! `DS::IconPicker`) and the taxonomy badges (`categories/_badge`, `tags/_badge`, `tags/_summary`).
//! Expected markup is taken from the ERB templates; ids, data attributes and copy are Sure's.

use chrono::NaiveDate;
use feat_taxonomy::{
    badges::{self, SummaryVariant},
    pickers::{CategorySelect, IconPicker, MerchantSelect, TagSelect},
};
use kernel::models::{Category, Merchant, MerchantType, Tag};
use scraper::{ElementRef, Html as Dom, Selector};
use ui::{forms::FormBuilder, html::Html};
use uuid::Uuid;

// ---------------------------------------------------------------- fixtures and DOM helpers

fn stamp() -> chrono::NaiveDateTime {
    NaiveDate::from_ymd_opt(2025, 6, 15)
        .unwrap()
        .and_hms_opt(12, 0, 0)
        .unwrap()
}

fn family() -> Uuid {
    Uuid::from_u128(0xf00d)
}

fn uuid_str(n: u128) -> String {
    Uuid::from_u128(n).to_string()
}

/// The markup with the instance number of every tag or merchant menu id replaced by `N`. Each picker
/// takes the next number of the process, so the number depends on the tests that ran before.
fn mask_menu_instances(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(pos) = ["tag_select_", "merchant_select_"]
        .iter()
        .filter_map(|prefix| rest.find(prefix))
        .min()
    {
        let (head, tail) = rest.split_at(pos);
        out.push_str(head);
        let end = tail.find('"').unwrap_or(tail.len());
        let id = &tail[..end];
        out.push_str(id.trim_end_matches(|c: char| c.is_ascii_digit()));
        out.push('N');
        rest = &tail[end..];
    }
    out.push_str(rest);
    out
}

fn category(n: u128, name: &str, parent: Option<Uuid>, color: &str, icon: &str) -> Category {
    Category {
        id: Uuid::from_u128(n),
        classification_unused: String::new(),
        color: color.into(),
        created_at: stamp(),
        family_id: family(),
        last_used_at: None,
        lucide_icon: icon.into(),
        name: name.into(),
        parent_id: parent,
        updated_at: stamp(),
    }
}

fn tag(n: u128, name: &str, color: &str) -> Tag {
    Tag {
        id: Uuid::from_u128(n),
        color: color.into(),
        created_at: stamp(),
        family_id: family(),
        name: Some(name.into()),
        updated_at: stamp(),
    }
}

fn merchant(n: u128, name: &str) -> Merchant {
    Merchant {
        id: Uuid::from_u128(n),
        color: None,
        created_at: stamp(),
        family_id: Some(family()),
        logo_url: None,
        name: name.into(),
        provider_merchant_id: None,
        source: None,
        merchant_type: MerchantType::FamilyMerchant,
        updated_at: stamp(),
        website_url: None,
    }
}

fn form() -> FormBuilder {
    FormBuilder::new("transaction")
}

fn dom(html: &Html) -> Dom {
    Dom::parse_fragment(html.as_str())
}

fn sel(selector: &str) -> Selector {
    Selector::parse(selector).unwrap()
}

fn count(html: &Html, selector: &str) -> usize {
    dom(html).select(&sel(selector)).count()
}

#[track_caller]
fn one<'a>(dom: &'a Dom, selector: &str) -> ElementRef<'a> {
    let parsed = sel(selector);
    let mut found = dom.select(&parsed);
    let first = found.next().unwrap_or_else(|| panic!("no `{selector}`"));
    assert!(found.next().is_none(), "more than one `{selector}`");
    first
}

fn text_of(el: ElementRef<'_>) -> String {
    el.text().collect::<String>().trim().to_string()
}

#[track_caller]
fn attr<'a>(el: ElementRef<'a>, name: &str) -> &'a str {
    el.value()
        .attr(name)
        .unwrap_or_else(|| panic!("no attribute {name}"))
}

fn has_attr(el: ElementRef<'_>, name: &str) -> bool {
    el.value().attr(name).is_some()
}

fn has_class(el: ElementRef<'_>, class: &str) -> bool {
    class_of(el).split_whitespace().any(|token| token == class)
}

fn class_of<'a>(el: ElementRef<'a>) -> &'a str {
    el.value().attr("class").unwrap_or("")
}

// ---------------------------------------------------------------- CategorySelect

fn category_fixture() -> Vec<Category> {
    vec![
        category(1, "Shopping", None, "#4da568", "shopping-cart"),
        category(2, "food", None, "#db5a54", "utensils"),
        category(3, "Zebra", None, "#6471eb", "shopping-bag"),
        category(
            4,
            "Groceries",
            Some(Uuid::from_u128(2)),
            "#db5a54",
            "shopping-bag",
        ),
        category(5, "Coffee", Some(Uuid::from_u128(2)), "#db5a54", "coffee"),
        category(6, "Clothes", Some(Uuid::from_u128(1)), "#4da568", "shirt"),
    ]
}

#[test]
fn category_select_trigger_is_labelled_and_controls_the_menu() {
    let html = CategorySelect::new(&form(), category_fixture()).render();
    let dom = dom(&html);
    let trigger = one(&dom, "button#category_id_trigger");

    assert_eq!(attr(trigger, "data-category-select-target"), "button");
    assert_eq!(
        attr(trigger, "data-action"),
        "click->category-select#toggle"
    );
    assert_eq!(attr(trigger, "aria-haspopup"), "listbox");
    assert_eq!(attr(trigger, "aria-expanded"), "false");
    assert_eq!(
        attr(trigger, "aria-controls"),
        "transaction_category_id_menu"
    );
    assert!(!has_attr(trigger, "disabled"));

    let menu = one(&dom, "div#transaction_category_id_menu");
    assert_eq!(attr(menu, "role"), "listbox");
    assert_eq!(attr(menu, "data-category-select-target"), "list");
    assert_eq!(
        text_of(one(&dom, "label[for=transaction_category_id]")),
        "Category"
    );
}

#[test]
fn category_select_root_carries_the_controller_urls_and_flags() {
    let html = CategorySelect::new(&form(), category_fixture())
        .auto_submit(true)
        .locked(true)
        .render();
    let dom = dom(&html);
    let root = one(&dom, "div[data-controller=category-select]");

    assert_eq!(
        attr(root, "data-category-select-create-url-value"),
        "/categories.json"
    );
    assert_eq!(
        attr(root, "data-category-select-default-color-value"),
        "#e99537"
    );
    assert_eq!(attr(root, "data-category-select-disabled-value"), "false");
    assert_eq!(attr(root, "data-category-select-auto-submit-value"), "true");
    assert_eq!(attr(root, "data-category-select-locked-value"), "true");
    assert_eq!(
        attr(root, "data-category-select-create-label-value"),
        "Create \"__CATEGORY_NAME__\""
    );
    assert_eq!(
        attr(root, "data-category-select-create-error-message-value"),
        "Could not create category"
    );
    assert_eq!(
        attr(root, "data-category-select-parent-picker-label-value"),
        "Create \"__CATEGORY_NAME__\" under:"
    );
    assert_eq!(
        attr(root, "data-action"),
        "click@window->category-select#handleOutsideClick"
    );
}

#[test]
fn category_select_hidden_input_carries_the_selected_id() {
    let html = CategorySelect::new(&form(), category_fixture())
        .selected_id(Some(Uuid::from_u128(4)))
        .render();
    let dom = dom(&html);
    let input = one(
        &dom,
        "input[type=hidden][data-category-select-target=hiddenInput]",
    );

    assert_eq!(attr(input, "name"), "transaction[category_id]");
    assert_eq!(attr(input, "value"), uuid_str(4));
    assert_eq!(
        attr(input, "data-action"),
        "change->transaction-name-preview#update"
    );
}

#[test]
fn category_select_unselected_trigger_shows_the_prompt() {
    let html = CategorySelect::new(&form(), category_fixture()).render();
    let dom = dom(&html);
    let container = one(&dom, "span[data-category-select-target=selectionContainer]");

    assert_eq!(text_of(container), "Select a Category");
    assert_eq!(
        count(
            &html,
            "span[data-category-select-target=selectionContainer] [data-testid=category-name]"
        ),
        0
    );
}

#[test]
fn category_select_shows_the_selected_category_badge_in_the_trigger() {
    let html = CategorySelect::new(&form(), category_fixture())
        .selected_id(Some(Uuid::from_u128(5)))
        .render();
    let dom = dom(&html);

    let name = one(
        &dom,
        "span[data-category-select-target=selectionContainer] [data-testid=category-name]",
    );
    assert_eq!(text_of(name), "Coffee");
}

#[test]
fn category_select_groups_each_parent_before_its_subcategories_sorted_by_name() {
    let html = CategorySelect::new(&form(), category_fixture()).render();
    let dom = dom(&html);
    let names: Vec<String> = dom
        .select(&sel(
            "div[data-category-select-target=list] > button[data-category-select-target=option]",
        ))
        .map(|option| attr(option, "data-category-name").to_string())
        .collect();

    // Parents sorted case-insensitively (food, Shopping, Zebra); children follow their parent.
    assert_eq!(
        names,
        vec![
            "food",
            "Coffee",
            "Groceries",
            "Shopping",
            "Clothes",
            "Zebra"
        ]
    );
}

#[test]
fn category_select_marks_subcategories_and_the_selected_option() {
    let html = CategorySelect::new(&form(), category_fixture())
        .selected_id(Some(Uuid::from_u128(4)))
        .render();
    let dom = dom(&html);

    let groceries = one(&dom, &format!("button[data-category-id='{}']", uuid_str(4)));
    assert_eq!(attr(groceries, "role"), "option");
    assert_eq!(attr(groceries, "aria-selected"), "true");
    assert_eq!(attr(groceries, "data-value"), uuid_str(4));
    assert!(has_class(groceries, "bg-container-inset"));
    assert_eq!(
        count(&html, "[data-testid=category-select-subcategory-indicator]"),
        3
    );

    let food = one(&dom, &format!("button[data-category-id='{}']", uuid_str(2)));
    assert_eq!(attr(food, "aria-selected"), "false");
    assert!(!has_class(food, "bg-container-inset"));
}

#[test]
fn category_select_blank_label_adds_an_empty_first_option() {
    let html = CategorySelect::new(&form(), category_fixture())
        .blank_label("Uncategorized picker")
        .render();
    let dom = dom(&html);
    let blank = one(&dom, "button[data-category-id='']");

    assert_eq!(attr(blank, "data-category-name"), "Uncategorized picker");
    assert_eq!(attr(blank, "aria-selected"), "true");
    assert_eq!(
        text_of(one(
            &dom,
            "button[data-category-id=''] [data-testid=category-name]"
        )),
        "Uncategorized"
    );
}

#[test]
fn category_select_without_blank_label_has_no_empty_option() {
    let html = CategorySelect::new(&form(), category_fixture()).render();
    assert_eq!(count(&html, "button[data-category-id='']"), 0);
}

#[test]
fn category_select_disabled_renders_disabled_controls_and_no_menu() {
    let html = CategorySelect::new(&form(), category_fixture())
        .disabled(true)
        .render();
    let dom = dom(&html);

    assert!(has_attr(
        one(&dom, "button#category_id_trigger"),
        "disabled"
    ));
    assert!(has_attr(
        one(
            &dom,
            "input[type=hidden][data-category-select-target=hiddenInput]"
        ),
        "disabled"
    ));
    assert_eq!(
        attr(
            one(&dom, "div[data-controller=category-select]"),
            "data-category-select-disabled-value"
        ),
        "true"
    );
    assert_eq!(count(&html, "[data-category-select-target=menu]"), 0);
}

#[test]
fn category_select_escapes_names_in_attributes_and_text() {
    let categories = vec![category(9, "Fun <b>&\"x\"", None, "#4da568", "tag")];
    let html = CategorySelect::new(&form(), categories)
        .selected_id(Some(Uuid::from_u128(9)))
        .render();
    let dom = dom(&html);

    let option = one(&dom, "button[data-category-select-target=option]");
    assert_eq!(attr(option, "data-category-name"), "Fun <b>&\"x\"");
    assert_eq!(count(&html, "b"), 0);
    assert!(html.as_str().contains("Fun &lt;b&gt;&amp;&quot;x&quot;"));
}

#[test]
fn category_select_parent_picker_lists_only_top_level_categories() {
    let html = CategorySelect::new(&form(), category_fixture()).render();
    let dom = dom(&html);

    let parents: Vec<String> = dom
        .select(&sel(
            "div[data-category-select-target=parentRows] > button[data-parent-name]",
        ))
        .map(|el| attr(el, "data-parent-name").to_string())
        .collect();
    assert_eq!(parents, vec!["food", "Shopping", "Zebra"]);
    assert_eq!(
        count(
            &html,
            "template[data-category-select-target=parentOptionTemplate]"
        ),
        1
    );
}

#[test]
fn category_select_renders_a_snapshot() {
    let html = CategorySelect::new(&form(), category_fixture())
        .selected_id(Some(Uuid::from_u128(4)))
        .blank_label("None")
        .render();
    insta::assert_snapshot!("category_select", html.as_str());
}

// ---------------------------------------------------------------- TagSelect

fn tag_fixture() -> Vec<Tag> {
    vec![
        tag(1, "Vacation", "#e99537"),
        tag(2, "Business", "#4da568"),
        tag(3, "Groceries", "#6471eb"),
    ]
}

#[test]
fn tag_select_root_carries_the_controller_urls_and_defaults() {
    let html = TagSelect::new(&form(), tag_fixture(), vec![]).render();
    let dom = dom(&html);
    let root = one(&dom, "div[data-controller=tag-select]");

    assert_eq!(attr(root, "data-tag-select-create-url-value"), "/tags.json");
    assert_eq!(
        attr(root, "data-tag-select-field-name-value"),
        "transaction[tag_ids][]"
    );
    assert_eq!(attr(root, "data-tag-select-default-color-value"), "#e99537");
    assert_eq!(attr(root, "data-tag-select-disabled-value"), "false");
    assert_eq!(attr(root, "data-tag-select-auto-submit-value"), "false");
    assert_eq!(attr(root, "data-tag-select-update-url-value"), "");
    assert_eq!(attr(root, "data-tag-select-menu-placement-value"), "auto");
    assert_eq!(attr(root, "data-tag-select-offset-value"), "6");
    assert_eq!(
        attr(root, "data-action"),
        "click@window->tag-select#handleOutsideClick keydown->tag-select#handleKeydown"
    );
}

#[test]
fn tag_select_trigger_is_the_field_and_shows_the_placeholder() {
    let html = TagSelect::new(&form(), tag_fixture(), vec![]).render();
    let dom = dom(&html);
    let trigger = one(&dom, "button#transaction_tag_ids");

    assert_eq!(attr(trigger, "data-tag-select-target"), "button");
    assert!(class_of(trigger).contains("min-h-7"));
    assert_eq!(
        text_of(one(
            &dom,
            "label.form-field__label[for=transaction_tag_ids]"
        )),
        "Tags"
    );

    // The menu is the listbox the trigger controls.
    let menu_id = attr(trigger, "aria-controls");
    assert!(menu_id.starts_with("tag_select_transaction_tag_ids_"));
    assert_eq!(
        attr(one(&dom, &format!("[id='{menu_id}']")), "role"),
        "listbox"
    );

    let container = one(&dom, "span[data-tag-select-target=selectionContainer]");
    assert_eq!(attr(container, "data-placeholder"), "(none)");
    assert_eq!(text_of(container), "(none)");
}

#[test]
fn tag_select_keeps_a_blank_hidden_input_for_an_empty_submit() {
    let html = TagSelect::new(&form(), tag_fixture(), vec![]).render();
    let dom = dom(&html);
    let hidden = one(
        &dom,
        "div[data-tag-select-hidden-inputs] > input[type=hidden]",
    );

    assert_eq!(attr(hidden, "name"), "transaction[tag_ids][]");
    assert_eq!(attr(hidden, "value"), "");
}

#[test]
fn tag_select_options_mark_the_selected_tags() {
    let html = TagSelect::new(&form(), tag_fixture(), vec![Uuid::from_u128(2)]).render();
    let dom = dom(&html);

    let business = one(&dom, &format!("button[data-tag-id='{}']", uuid_str(2)));
    assert_eq!(attr(business, "role"), "option");
    assert_eq!(attr(business, "aria-selected"), "true");
    assert_eq!(attr(business, "data-tag-name"), "Business");
    assert_eq!(attr(business, "data-tag-color"), "#4da568");
    assert_eq!(attr(business, "data-filter-name"), "Business");
    assert_eq!(attr(business, "data-action"), "click->tag-select#toggleTag");
    assert!(has_class(business, "bg-container-inset"));

    let vacation = one(&dom, &format!("button[data-tag-id='{}']", uuid_str(1)));
    assert_eq!(attr(vacation, "aria-selected"), "false");
    let check = one(
        &dom,
        &format!("button[data-tag-id='{}'] .check-icon", uuid_str(1)),
    );
    assert!(class_of(check).contains("hidden"));
}

#[test]
fn tag_select_has_a_create_row_hidden_until_a_search_matches_nothing() {
    let html = TagSelect::new(&form(), tag_fixture(), vec![]).render();
    let dom = dom(&html);
    let create = one(&dom, "button[data-tag-select-target=createForm]");

    assert!(class_of(create).contains("hidden"));
    assert_eq!(attr(create, "data-action"), "click->tag-select#createTag");
    assert!(text_of(create).starts_with("Create \""));
    assert_eq!(count(&html, "[data-tag-select-create-name]"), 1);
    assert_eq!(
        count(&html, "p[data-tag-select-target=createError][role=alert]"),
        0
    );
}

#[test]
fn tag_select_without_label_uses_aria_label_on_the_trigger() {
    let html = TagSelect::new(&form(), tag_fixture(), vec![])
        .show_label(false)
        .render();
    let dom = dom(&html);

    assert_eq!(count(&html, "label.form-field__label"), 0);
    assert_eq!(
        attr(one(&dom, "button#transaction_tag_ids"), "aria-label"),
        "Tags"
    );
}

#[test]
fn tag_select_auto_submit_renders_the_save_error() {
    let html = TagSelect::new(&form(), tag_fixture(), vec![])
        .auto_submit(true)
        .render();
    let dom = dom(&html);
    let error = one(&dom, "p[data-tag-select-target=saveError][role=alert]");

    assert!(class_of(error).contains("hidden"));
    assert_eq!(
        text_of(error),
        "Tags couldn't be saved. Change them again to retry, or reload the page."
    );
}

#[test]
fn tag_select_disabled_has_no_menu_and_locked_styling() {
    let html = TagSelect::new(&form(), tag_fixture(), vec![])
        .disabled(true)
        .render();
    let dom = dom(&html);
    let trigger = one(&dom, "button#transaction_tag_ids");

    assert!(has_attr(trigger, "disabled"));
    assert!(class_of(trigger).contains("cursor-not-allowed"));
    assert_eq!(count(&html, "[data-tag-select-target=menu]"), 0);
    assert!(has_attr(
        one(&dom, "div[data-tag-select-hidden-inputs] input"),
        "disabled"
    ));
}

#[test]
fn tag_select_compact_uses_the_dense_trigger_height() {
    let html = TagSelect::new(&form(), tag_fixture(), vec![])
        .compact(true)
        .render();
    let dom = dom(&html);

    assert!(class_of(one(&dom, "button#transaction_tag_ids")).contains("min-h-5"));
    assert!(
        class_of(one(&dom, "span[data-tag-select-target=selectionContainer]")).contains("-my-0.5")
    );
}

#[test]
fn tag_select_normalizes_the_menu_placement() {
    let up = TagSelect::new(&form(), tag_fixture(), vec![])
        .menu_placement("UP")
        .render();
    assert_eq!(
        attr(
            one(&dom(&up), "div[data-controller=tag-select]"),
            "data-tag-select-menu-placement-value"
        ),
        "up"
    );

    let bogus = TagSelect::new(&form(), tag_fixture(), vec![])
        .menu_placement("sideways")
        .render();
    assert_eq!(
        attr(
            one(&dom(&bogus), "div[data-controller=tag-select]"),
            "data-tag-select-menu-placement-value"
        ),
        "auto"
    );
}

#[test]
fn tag_select_renders_a_snapshot() {
    let html = TagSelect::new(&form(), tag_fixture(), vec![Uuid::from_u128(3)])
        .auto_submit(true)
        .render();
    insta::assert_snapshot!("tag_select", mask_menu_instances(html.as_str()));
}

// ---------------------------------------------------------------- MerchantSelect

fn merchant_fixture() -> Vec<Merchant> {
    vec![merchant(1, "Coffee Shop"), merchant(2, "Bookstore <3")]
}

#[test]
fn merchant_select_root_carries_the_controller_urls() {
    let html = MerchantSelect::new(&form(), "merchant_id", merchant_fixture(), None).render();
    let dom = dom(&html);
    let root = one(&dom, "div[data-controller=merchant-select]");

    assert_eq!(
        attr(root, "data-merchant-select-create-url-value"),
        "/family_merchants.json"
    );
    assert_eq!(
        attr(root, "data-merchant-select-field-name-value"),
        "transaction[merchant_id]"
    );
    assert_eq!(attr(root, "data-merchant-select-disabled-value"), "false");
    assert_eq!(
        attr(root, "data-merchant-select-auto-submit-value"),
        "false"
    );
    assert_eq!(
        attr(root, "data-merchant-select-menu-placement-value"),
        "auto"
    );
    assert_eq!(
        attr(root, "data-merchant-select-error-message-value"),
        "Could not create merchant"
    );
}

#[test]
fn merchant_select_trigger_shows_the_selected_merchant_or_the_blank_label() {
    let html = MerchantSelect::new(
        &form(),
        "merchant_id",
        merchant_fixture(),
        Some(Uuid::from_u128(2)),
    )
    .render();
    let dom = dom(&html);
    let trigger = one(&dom, "button#transaction_merchant_id");
    assert_eq!(attr(trigger, "data-merchant-select-target"), "button");
    let menu_id = attr(trigger, "aria-controls");
    assert_eq!(
        attr(one(&dom, &format!("[id='{menu_id}']")), "role"),
        "listbox"
    );
    assert_eq!(
        text_of(one(
            &dom,
            "span[data-merchant-select-target=selectionContainer] > span.truncate"
        )),
        "Bookstore <3"
    );

    let blank = MerchantSelect::new(&form(), "merchant_id", merchant_fixture(), None)
        .include_blank("No merchant")
        .render();
    let blank_dom = self::dom(&blank);
    assert_eq!(
        text_of(one(
            &blank_dom,
            "span[data-merchant-select-target=selectionContainer] span.text-secondary"
        )),
        "No merchant"
    );
}

#[test]
fn merchant_select_hidden_input_carries_the_selected_id() {
    let html = MerchantSelect::new(
        &form(),
        "merchant_id",
        merchant_fixture(),
        Some(Uuid::from_u128(1)),
    )
    .render();
    let dom = dom(&html);
    let input = one(
        &dom,
        "input[type=hidden][data-merchant-select-target=hiddenInput]",
    );

    assert_eq!(attr(input, "name"), "transaction[merchant_id]");
    assert_eq!(attr(input, "value"), uuid_str(1));
    assert_eq!(
        attr(input, "data-action"),
        "change->transaction-name-preview#update"
    );
}

#[test]
fn merchant_select_renders_a_label_when_given() {
    let with = MerchantSelect::new(&form(), "merchant_id", merchant_fixture(), None)
        .label("Merchant")
        .render();
    assert_eq!(
        text_of(one(
            &dom(&with),
            "label.form-field__label[for=transaction_merchant_id]"
        )),
        "Merchant"
    );

    let without = MerchantSelect::new(&form(), "merchant_id", merchant_fixture(), None).render();
    assert_eq!(count(&without, "label.form-field__label"), 0);
}

#[test]
fn merchant_select_options_mark_the_selected_merchant_and_escape_names() {
    let html = MerchantSelect::new(
        &form(),
        "merchant_id",
        merchant_fixture(),
        Some(Uuid::from_u128(2)),
    )
    .include_blank("None")
    .render();
    let dom = dom(&html);

    let blank = one(&dom, "button[data-merchant-id='']");
    assert_eq!(attr(blank, "aria-selected"), "false");
    assert_eq!(
        attr(blank, "data-action"),
        "click->merchant-select#selectOption"
    );
    assert_eq!(attr(blank, "data-filter-name"), "None");

    let book = one(&dom, &format!("button[data-merchant-id='{}']", uuid_str(2)));
    assert_eq!(attr(book, "aria-selected"), "true");
    assert_eq!(attr(book, "data-merchant-name"), "Bookstore <3");
    assert_eq!(attr(book, "data-filter-name"), "Bookstore <3");
    assert_eq!(
        text_of(one(
            &dom,
            &format!(
                "button[data-merchant-id='{}'] [data-merchant-select-name]",
                uuid_str(1)
            )
        )),
        "Coffee Shop"
    );
    assert!(html.as_str().contains("Bookstore &lt;3"));
}

#[test]
fn merchant_select_disabled_has_no_menu() {
    let html = MerchantSelect::new(&form(), "merchant_id", merchant_fixture(), None)
        .disabled(true)
        .render();
    let dom = dom(&html);

    assert!(has_attr(
        one(&dom, "button#transaction_merchant_id"),
        "disabled"
    ));
    assert_eq!(count(&html, "[data-merchant-select-target=menu]"), 0);
}

#[test]
fn merchant_select_renders_a_snapshot() {
    let html = MerchantSelect::new(
        &form(),
        "merchant_id",
        merchant_fixture(),
        Some(Uuid::from_u128(1)),
    )
    .label("Merchant")
    .include_blank("None")
    .render();
    insta::assert_snapshot!("merchant_select", mask_menu_instances(html.as_str()));
}

// ---------------------------------------------------------------- IconPicker

const ICONS: [&str; 3] = ["circle-dollar-sign", "shopping-bag", "plane"];

fn icon_picker(selected: Option<&str>) -> Html {
    let icons = ICONS.iter().map(|s| s.to_string()).collect();
    let picker = IconPicker::new(&FormBuilder::new("category"), "lucide_icon", icons);
    match selected {
        Some(icon) => picker.selected(icon).render(),
        None => picker.render(),
    }
}

#[test]
fn icon_picker_renders_one_radio_per_icon_wired_to_the_color_picker() {
    let html = icon_picker(None);
    let dom = dom(&html);

    assert_eq!(
        count(&html, "input[type=radio][name='category[lucide_icon]']"),
        3
    );
    let radio = one(&dom, "input[type=radio][value=shopping-bag]");
    assert_eq!(attr(radio, "id"), "category_lucide_icon_shopping_bag");
    assert_eq!(attr(radio, "data-color-icon-picker-target"), "icon");
    assert_eq!(
        attr(radio, "data-action"),
        "change->color-icon-picker#handleIconChange change->color-icon-picker#handleIconColorChange"
    );
    assert!(class_of(radio).contains("sr-only peer"));
    assert!(!has_attr(radio, "checked"));
}

#[test]
fn icon_picker_checks_the_selected_icon() {
    let html = icon_picker(Some("plane"));
    let dom = dom(&html);

    assert!(has_attr(one(&dom, "input[value=plane]"), "checked"));
    assert!(!has_attr(one(&dom, "input[value=shopping-bag]"), "checked"));
}

#[test]
fn icon_picker_labels_are_filterable_and_wrap_the_icon() {
    let html = icon_picker(None);
    let dom = dom(&html);

    let label = one(&dom, "label.filterable-item[data-filter-name='plane']");
    assert!(class_of(label).contains("relative"));
    assert!(
        label
            .select(&sel("input[type=radio] + div svg"))
            .next()
            .is_some()
    );
    assert_eq!(count(&html, "label[data-filter-name]"), 3);
}

#[test]
fn icon_picker_has_the_search_field_and_empty_message() {
    let picker = IconPicker::new(&FormBuilder::new("category"), "lucide_icon", vec![]);
    let html = picker.render();
    let dom = dom(&html);

    let root = one(&dom, "div[data-controller=list-filter]");
    assert!(class_of(root).contains("flex-col"));
    let input = one(&dom, "input[data-list-filter-target=input][type=search]");
    assert_eq!(attr(input, "placeholder"), "Search icons...");
    assert_eq!(
        attr(input, "data-action"),
        "input->list-filter#filter keydown.enter->list-filter#filter:prevent"
    );
    assert_eq!(
        text_of(one(&dom, "p[data-list-filter-target=emptyMessage]")),
        "No matching icons"
    );
}

#[test]
fn icon_picker_renders_a_snapshot() {
    insta::assert_snapshot!("icon_picker", icon_picker(Some("shopping-bag")).as_str());
}

// ---------------------------------------------------------------- badges

#[test]
fn category_badge_is_a_truncating_pill_with_the_category_color_and_icon() {
    let html = badges::category_badge(&category(1, "Coffee", None, "#db5a54", "coffee"));
    let dom = dom(&html);

    assert_eq!(count(&html, "div.min-w-0"), 1);
    assert_eq!(text_of(one(&dom, "[data-testid=category-name]")), "Coffee");
    assert!(html.as_str().contains("#db5a54"));
    assert_eq!(count(&html, "svg"), 1);
}

#[test]
fn category_badge_translates_the_default_category_names() {
    let groceries = category(1, "Groceries", None, "#407706", "shopping-bag");
    assert_eq!(badges::display_name(&groceries), "Groceries");
    assert_eq!(
        badges::display_name(&badges::uncategorized()),
        "Uncategorized"
    );
}

#[test]
fn category_badge_mobile_shows_the_icon_only_when_there_is_one() {
    let with = badges::category_badge_mobile(&category(1, "Coffee", None, "#db5a54", "coffee"));
    assert_eq!(count(&with, "span.lg\\:hidden svg"), 1);

    let without = badges::category_badge_mobile(&category(1, "Coffee", None, "#db5a54", ""));
    assert_eq!(count(&without, "span.lg\\:hidden svg"), 0);
    assert!(
        without
            .as_str()
            .contains("color-mix(in oklab, #db5a54 10%, transparent)")
    );
}

#[test]
fn category_color_avatar_is_the_color_picker_target() {
    let html = badges::category_color_avatar(&category(1, "Coffee", None, "#db5a54", "coffee"));
    let dom = dom(&html);
    let avatar = one(&dom, "span[data-color-icon-picker-target=avatar]");

    assert!(attr(avatar, "style").contains("--avatar-color: #db5a54"));
    assert_eq!(count(&html, "svg"), 1);
}

#[test]
fn tag_badge_is_a_tinted_pill_with_a_dot() {
    let html = badges::tag_badge(&tag(1, "Vacation", "#e99537"));
    let dom = dom(&html);
    let pill = one(&dom, "span.rounded-full.border");

    assert!(attr(pill, "style").contains("color: #e99537"));
    assert_eq!(text_of(pill), "Vacation");
    assert_eq!(count(&html, "span.size-1\\.5"), 1);
}

#[test]
fn tag_initial_shows_the_first_letter_of_the_name() {
    let html = badges::tag_initial(&tag(1, "vacation", "#e99537"));
    let dom = dom(&html);
    let initial = one(&dom, "span[data-tag-initial]");

    assert_eq!(text_of(initial), "v");
    assert_eq!(attr(initial, "aria-hidden"), "true");
    assert!(class_of(initial).contains("uppercase"));
}

#[test]
fn tag_summary_is_empty_with_an_add_affordance_for_editable_desktop_rows() {
    let html = badges::tag_summary(&[], Uuid::from_u128(77), SummaryVariant::Desktop, true);
    let dom = dom(&html);
    let summary = one(
        &dom,
        &format!("span#tag_summary_desktop_transaction_{}", uuid_str(77)),
    );

    assert!(has_attr(summary, "data-tag-empty"));
    assert_eq!(text_of(one(&dom, "span.sr-only")), "Add tags");
    assert_eq!(count(&html, "[data-tag-fit-target]"), 0);
}

#[test]
fn tag_summary_has_no_add_affordance_when_read_only_or_mobile() {
    let read_only = badges::tag_summary(&[], Uuid::from_u128(77), SummaryVariant::Desktop, false);
    assert_eq!(count(&read_only, "span.sr-only"), 0);

    let mobile = badges::tag_summary(&[], Uuid::from_u128(77), SummaryVariant::Mobile, true);
    assert_eq!(count(&mobile, "span.sr-only"), 0);
    assert!(
        mobile
            .as_str()
            .contains(&format!("tag_summary_mobile_transaction_{}", uuid_str(77)))
    );
}

#[test]
fn tag_summary_with_one_tag_uses_the_summary_tooltip() {
    let html = badges::tag_summary(
        &[tag(1, "Vacation", "#e99537")],
        Uuid::from_u128(77),
        SummaryVariant::Desktop,
        true,
    );

    assert_eq!(count(&html, "[data-tag-fit-target]"), 0);
    assert_eq!(count(&html, "[data-tag-summary-tooltip]"), 1);
    assert!(html.as_str().contains("Vacation"));
    assert_eq!(count(&html, "span.sr-only"), 0);
    assert_eq!(count(&html, "[data-tag-initial]"), 0);
}

#[test]
fn tag_summary_with_several_tags_renders_full_pills_and_a_compact_fallback() {
    let tags = vec![tag(2, "Zed", "#4da568"), tag(1, "alpha", "#e99537")];
    let html = badges::tag_summary(&tags, Uuid::from_u128(77), SummaryVariant::Desktop, false);
    let dom = dom(&html);

    one(&dom, "span[data-controller=tag-fit]");
    assert!(has_attr(
        one(&dom, "span[data-tag-fit-target=full]"),
        "hidden"
    ));
    assert_eq!(
        count(
            &html,
            "span[data-tag-fit-target=compact] [data-tag-summary-tooltip]"
        ),
        1
    );

    // Pills sit directly under the wrapper, ordered by name (case-insensitive).
    let names: Vec<String> = dom
        .select(&sel("span[data-tag-fit-target=full] > span > span"))
        .map(text_of)
        .collect();
    assert_eq!(names, vec!["alpha", "Zed"]);
}

#[test]
fn tag_summary_tooltip_shows_letter_badges_and_overflow_count() {
    let tags = vec![
        tag(1, "Alpha", "#e99537"),
        tag(2, "Beta", "#4da568"),
        tag(3, "Gamma", "#6471eb"),
        tag(4, "Delta", "#db5a54"),
    ];
    let html = badges::tag_summary_tooltip(&tags, true);
    let dom = dom(&html);

    // Beyond three tags only the first two letters show, plus a "+2" count.
    let initials: Vec<String> = dom
        .select(&sel("span[data-tag-initial]"))
        .map(text_of)
        .collect();
    assert_eq!(initials, vec!["A", "B"]);
    assert_eq!(text_of(one(&dom, "span.text-xs.font-medium")), "+2");
    assert_eq!(
        text_of(one(&dom, "span.sr-only")),
        "Tags: Alpha, Beta, Gamma, Delta"
    );
    assert_eq!(count(&html, "ul[data-tag-summary-tooltip] > li"), 4);
}

#[test]
fn tag_summary_tooltip_gives_read_only_summaries_a_tab_stop() {
    let read_only = badges::tag_summary_tooltip(&[tag(1, "Alpha", "#e99537")], false);
    let dom_read_only = dom(&read_only);
    assert!(class_of(one(&dom_read_only, "span[tabindex='0']")).contains("rounded-full"));

    let editable = badges::tag_summary_tooltip(&[tag(1, "Alpha", "#e99537")], true);
    assert_eq!(count(&editable, "span[tabindex='0']"), 0);
}
