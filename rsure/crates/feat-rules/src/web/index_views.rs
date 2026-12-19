//! `rules/index`, `rules/_group`, `rules/_list_rule`, `rules/_rule`, `rules/_drag_handle` and
//! `rules/_filters`: the rules page. Sure's AI cost warning is left out with the AI actions.

use std::collections::HashMap;

use ui::{
    ds::{
        button::Button,
        controls::{Tabs, Toggle},
        disclosure::Disclosure,
        link::Link,
        overlays::{Menu, MenuItem, Popover, Trigger},
        pill::Pill,
        simple::SearchInput,
    },
    html::{Html, escape},
    i18n::{t, t_with},
    icons::Icon,
    pagination::Pagination,
};
use uuid::Uuid;

use super::lookups::{
    ListFilter, Lookups, action_label, action_value_display, condition_label,
    condition_value_display, primary_condition_title,
};
use crate::layout::Item;
use crate::model::{RuleDef, RuleRun};

/// `CustomConfirm` as the `data-turbo-confirm` JSON.
pub(super) fn confirm_json(confirm: &ui::helpers::CustomConfirm) -> String {
    serde_json::to_string(&confirm.to_data_attribute()).unwrap_or_default()
}

fn noun_deletion(noun: &str, high_severity: bool) -> String {
    confirm_json(&ui::helpers::CustomConfirm::for_resource_deletion(
        noun,
        high_severity,
    ))
}

/// `dom_id(rule)`.
pub(super) fn rule_dom_id(id: Uuid) -> String {
    format!("rule_{id}")
}

/// A filter of the filter popover: one tab with its choices.
struct Filter {
    name: &'static str,
    label: String,
    icon: &'static str,
    items: Vec<(String, String)>,
    selected: String,
}

/// `rule_filters(list_filter, groups)`: the tabs of the filter popover. Filters with nothing to
/// choose from are left out, and a value from the URL that is not offered selects "all".
fn rule_filters(
    list_filter: &ListFilter<'_>,
    groups: &[(Uuid, String)],
    params: &HashMap<String, String>,
) -> Vec<Filter> {
    type FilterSet = (&'static str, &'static str, Vec<(String, String)>);
    let mut sets: Vec<FilterSet> = vec![
        (
            "status",
            "toggle-right",
            vec![
                (t("rules.filters.status.active"), "active".to_string()),
                (t("rules.filters.status.inactive"), "inactive".to_string()),
            ],
        ),
        ("action_type", "zap", list_filter.action_type_options()),
        (
            "condition_type",
            "filter",
            list_filter.condition_type_options(),
        ),
        ("account", "layers", list_filter.account_options()),
    ];
    let group_options = if groups.is_empty() {
        Vec::new()
    } else {
        let mut options = vec![(t("rules.filters.group.none"), "none".to_string())];
        options.extend(
            groups
                .iter()
                .map(|(id, name)| (name.clone(), id.to_string())),
        );
        options
    };
    sets.push(("group", "folder", group_options));

    sets.into_iter()
        .filter(|(_, _, options)| !options.is_empty())
        .map(|(name, icon, options)| {
            let mut items = vec![(t(&format!("rules.filters.{name}.all")), String::new())];
            items.extend(options);
            let selected = params.get(name).cloned().unwrap_or_default();
            let selected = if items.iter().any(|(_, value)| *value == selected) {
                selected
            } else {
                String::new()
            };
            Filter {
                name,
                label: t(&format!("rules.filters.{name}.label")),
                icon,
                items,
                selected,
            }
        })
        .collect()
}

fn filters_bar(
    list_filter: &ListFilter<'_>,
    groups: &[(Uuid, String)],
    params: &HashMap<String, String>,
) -> Html {
    let filters = rule_filters(list_filter, groups, params);
    let active: Vec<&Filter> = filters.iter().filter(|f| !f.selected.is_empty()).collect();
    let first = active.first().copied().or(filters.first());
    let first_name = first.map_or("", |filter| filter.name);

    let search = SearchInput::new()
        .name("q")
        .value(params.get("q").map_or("", String::as_str))
        .aria_label(&t("rules.filters.search_label"))
        .placeholder(&t("rules.filters.search_placeholder"))
        .data("rules_filter_target", "input")
        .data("filter_param", "q")
        .data("action", "input->rules-filter#filter")
        .render();

    let mut nav = String::new();
    for (index, filter) in filters.iter().enumerate() {
        let current = filter.name == first_name;
        nav.push_str(&format!(
            "<button id=\"{name}\" type=\"button\" class=\"focus-ring w-full px-3 py-2 flex gap-2 items-center rounded-md whitespace-nowrap {state}\" role=\"tab\" aria-selected=\"{current}\" tabindex=\"{tab}\" data-id=\"{name}\" data-action=\"click->DS--tabs#show keydown->DS--tabs#handleKeydown\" data-DS--tabs-target=\"navBtn\">{icon}<span class=\"text-sm font-medium\">{label}</span></button>",
            name = filter.name,
            state = if current { "bg-surface text-primary" } else { "text-secondary hover:bg-container-inset" },
            tab = if current || index == 0 && first_name.is_empty() { "0" } else { "-1" },
            icon = Icon::new(filter.icon).render().0,
            label = escape(&filter.label),
        ));
    }
    let mut panels = String::new();
    for filter in &filters {
        let mut options = String::new();
        for (label, value) in &filter.items {
            let id = format!(
                "rule_filter_{}_{}",
                filter.name,
                if value.is_empty() { "all" } else { value }
            );
            options.push_str(&format!(
                "<div class=\"flex items-center gap-3\"><input type=\"radio\" value=\"{value}\" name=\"{name}\" id=\"{id}\"{checked} data-rules-filter-target=\"option\" data-filter-param=\"{name}\" data-filter-label=\"{label}\" data-action=\"change-&gt;rules-filter#filter keydown.enter-&gt;rules-filter#ignoreEnter\"><label for=\"{id}\" class=\"text-sm text-primary\">{label}</label></div>",
                value = escape(value),
                name = filter.name,
                id = escape(&id),
                checked = if *value == filter.selected { " checked=\"checked\"" } else { "" },
                label = escape(label),
            ));
        }
        let current = filter.name == first_name;
        panels.push_str(&format!(
            "<div class=\"{hidden}\" role=\"tabpanel\" id=\"rule-filter-panel-{name}\" aria-labelledby=\"{name}\" tabindex=\"0\" data-id=\"{name}\" data-DS--tabs-target=\"panel\"><fieldset class=\"p-2 space-y-3\"><legend class=\"sr-only\">{label}</legend>{options}</fieldset></div>",
            hidden = if current { "" } else { "hidden" },
            name = filter.name,
            label = escape(&filter.label),
        ));
    }
    let reset = Link::new()
        .text(&t("rules.filters.reset"))
        .variant("ghost")
        .href("/rules")
        .class("hidden")
        .data("rules_filter_target", "reset")
        .render();
    let done = Button::new()
        .text(&t("rules.filters.done"))
        .attr("type", "button")
        .data("action", "DS--popover#close rules-filter#focusFilterButton")
        .render();
    let tabs_content = format!(
        "<div id=\"rule-filters-menu\" class=\"flex flex-col md:flex-row h-[50vh] md:h-80 w-full md:w-135 overflow-hidden\"><div class=\"shrink-0 flex w-full md:w-44 flex-row md:flex-col items-start p-3 text-sm font-medium text-secondary border-b md:border-b-0 md:border-r border-secondary overflow-x-auto md:overflow-x-visible md:overflow-y-auto\" role=\"tablist\" aria-orientation=\"horizontal\">{nav}</div><div class=\"flex flex-col grow overflow-y-auto\"><div class=\"grow p-3 border-b border-secondary overflow-y-auto\">{panels}</div><div class=\"flex justify-between items-center gap-2 bg-container p-3 shrink-0\"><div>{reset}</div>{done}</div></div></div>",
        reset = reset.0,
        done = done.0,
    );
    let tabs = Tabs::new(first_name)
        .unstyled(
            "bg-surface text-primary",
            "text-secondary hover:bg-container-inset",
        )
        .content(Html(tabs_content))
        .render();
    let popover = Popover::new()
        .variant("button")
        .no_padding()
        .button(Trigger::Button(
            Button::new()
                .attr("id", "rule-filters-button")
                .attr("type", "button")
                .text(&t("rules.filters.button"))
                .variant("outline")
                .icon("list-filter")
                .data("rules_filter_target", "filterButton"),
        ))
        .custom_content(tabs)
        .render();

    let mut badges = String::new();
    for filter in &filters {
        let chosen = (!filter.selected.is_empty())
            .then(|| {
                filter
                    .items
                    .iter()
                    .find(|(_, value)| *value == filter.selected)
            })
            .flatten();
        let remove = Button::new()
            .variant("icon")
            .icon("x")
            .size("sm")
            .attr("type", "button")
            .attr(
                "aria-label",
                t_with("rules.filters.remove", &[("filter", &filter.label)]),
            )
            .data("action", "rules-filter#clearFilter")
            .data("rules_filter_name_param", filter.name)
            .render();
        badges.push_str(&format!(
            "<li{hidden} data-rules-filter-target=\"badge\" data-filter-param=\"{name}\"><div class=\"flex items-center gap-1 text-sm border border-secondary rounded-3xl py-1 pl-3 pr-1\"><span class=\"text-secondary\">{label}:</span><span class=\"text-primary\" data-badge-value>{value}</span>{remove}</div></li>",
            hidden = if chosen.is_some() { "" } else { " class=\"hidden\"" },
            name = filter.name,
            label = escape(&filter.label),
            value = escape(chosen.map_or("", |(label, _)| label.as_str())),
            remove = remove.0,
        ));
    }
    Html(format!(
        "<form action=\"/rules\" accept-charset=\"UTF-8\" method=\"get\" class=\"flex flex-col gap-2 mb-4\" role=\"search\"><div class=\"flex gap-2\"><div class=\"grow min-w-0\">{search}</div>{popover}</div><ul class=\"flex items-center flex-wrap gap-2{hidden}\" aria-label=\"{aria}\" data-rules-filter-target=\"badges\">{badges}</ul></form>",
        search = search.0,
        popover = popover.0,
        hidden = if active.is_empty() { " hidden" } else { "" },
        aria = escape(&t("rules.filters.active_label")),
    ))
}

/// `rules/_drag_handle`.
fn drag_handle(label: &str, list: &str) -> Html {
    let action = [
        "touchstart->touchStart",
        "touchmove->touchMove",
        "touchend->touchEnd",
        "touchcancel->touchCancel",
        "contextmenu->suppressContextMenu",
        "keydown->handleKeyDown",
    ]
    .iter()
    .map(|binding| binding.replacen("->", &format!("->{list}#"), 1))
    .collect::<Vec<_>>()
    .join(" ");
    Button::new()
        .variant("icon")
        .icon("grip-vertical")
        .size("sm")
        .class("ml-2 shrink-0 cursor-grab active:cursor-grabbing")
        .attr("aria-label", label)
        .data("rules_filter_target", "handle")
        .data("action", action)
        .render()
}

/// Everything the page rows read from.
pub(super) struct RowContext<'a> {
    pub defs: &'a HashMap<Uuid, RuleDef>,
    pub lookups: &'a Lookups,
    pub list_filter: &'a ListFilter<'a>,
    pub guest: bool,
}

/// `rules/_rule`.
fn rule_row(def: &RuleDef, ctx: &RowContext<'_>) -> Html {
    let rule = &def.rule;
    let name = rule.name.as_deref().filter(|name| !name.is_empty());
    let has_title = name.is_some() || rule.stop_processing || rule.apply_immediately;
    let mut title = String::new();
    if has_title {
        title.push_str("<div class=\"col-start-1 row-start-1 flex min-w-0 flex-wrap items-center gap-2 self-center\">");
        if let Some(name) = name {
            title.push_str(&format!(
                "<h3 class=\"min-w-0 break-words font-medium text-md\">{}</h3>",
                escape(name)
            ));
        }
        if rule.stop_processing {
            title.push_str(
                &Pill::new()
                    .label(&t("rules.rule.stop_processing"))
                    .tone("neutral")
                    .marker(false)
                    .title(&t("rules.rule.stop_processing_hint"))
                    .render()
                    .0,
            );
        }
        if rule.apply_immediately {
            title.push_str(
                &Pill::new()
                    .label(&t("rules.rule.apply_immediately"))
                    .tone("info")
                    .marker(false)
                    .title(&t("rules.rule.apply_immediately_hint"))
                    .render()
                    .0,
            );
        }
        title.push_str("</div>");
    }

    let mut details = String::new();
    if !def.conditions.is_empty() {
        let displayable = def.displayable_conditions();
        let shown = displayable.first();
        let more = displayable.len().saturating_sub(1);
        let text = match shown {
            Some(condition) => format!(
                "{} {} {}",
                condition_label(condition),
                condition.operator,
                condition_value_display(ctx.lookups, condition)
            ),
            None => t("rules.no_condition"),
        };
        let more_text = if more > 0 {
            t_with("rules.rule.and_more_conditions", &[("count", &more)])
        } else {
            String::new()
        };
        details.push_str(&format!(
            "<div class=\"flex items-center gap-2 mt-1\"{detail}><div class=\"flex items-center gap-1 text-secondary w-16 shrink-0\"><span class=\"font-mono text-xs\">IF</span></div><p class=\"flex min-w-0 items-center flex-wrap gap-x-1.5 gap-y-1 m-0\"><span class=\"max-w-full truncate px-2 py-1 border border-secondary rounded-full\">{text}</span>{more}</p></div>",
            detail = if name.is_some() { " data-rule-details=\"true\"" } else { "" },
            text = escape(&text),
            more = escape(&more_text),
        ));
    }

    let action_text = match def.displayed_action() {
        None => t("rules.no_action"),
        Some(action) => {
            let label = action_label(&action.action_type);
            let has_options = ctx.lookups.action_options(action).is_some();
            if action.value.is_some() && has_options {
                t_with(
                    "rules.rule.action_label_to",
                    &[
                        ("label", &label),
                        ("value", &action_value_display(ctx.lookups, action)),
                    ],
                )
            } else {
                label
            }
        }
    };
    let more_actions = if def.actions.len() > 1 {
        t_with(
            "rules.rule.and_more_actions",
            &[("count", &(def.actions.len() - 1))],
        )
    } else {
        String::new()
    };
    let for_text = match rule.effective_date {
        None => t_with(
            "rules.rule.all_past_and_future",
            &[("resource", &pluralize(&rule.resource_type))],
        ),
        Some(date) => t_with(
            "rules.rule.on_or_after",
            &[
                ("resource", &pluralize(&rule.resource_type)),
                ("date", &date.format("%b %-d, %Y").to_string()),
            ],
        ),
    };
    let details_id = format!("{}_details", rule_dom_id(rule.id));
    let lower = format!(
        "<div id=\"{details_id}\" class=\"space-y-1.5\" data-rule-details><div class=\"flex items-center gap-2 mt-1\"><div class=\"flex items-center gap-1 text-secondary w-16 shrink-0\"><span class=\"font-mono text-xs\">{then}</span></div><p class=\"flex min-w-0 items-center flex-wrap gap-x-1.5 gap-y-1 m-0\"><span class=\"max-w-full truncate px-2 py-1 border border-secondary rounded-full\">{action}</span>{more_actions}</p></div><div class=\"flex items-center gap-2 mt-1\"><div class=\"flex items-center gap-1 text-secondary w-16 shrink-0\"><span class=\"font-mono text-xs\">FOR</span></div><p class=\"flex min-w-0 items-center flex-wrap gap-x-1.5 gap-y-1 m-0\"><span class=\"max-w-full truncate px-2 py-1 border border-secondary rounded-full\">{for_text}</span></p></div></div>",
        then = escape(&t("rules.rule.then")),
        action = escape(&action_text),
        more_actions = escape(&more_actions),
        for_text = escape(&for_text),
    );

    let toggle = Toggle::new(&format!("rule_{}_rule_active", rule.id))
        .name("rule[active]")
        .checked(rule.active)
        .disabled(ctx.guest)
        .data("auto_submit_form_target", "auto")
        .render();
    let token = ui::context::csrf_token()
        .map(|token| {
            format!(
                "<input type=\"hidden\" name=\"authenticity_token\" value=\"{}\" autocomplete=\"off\" />",
                escape(&token)
            )
        })
        .unwrap_or_default();
    let toggle_form = format!(
        "<form data-controller=\"auto-submit-form\" action=\"/rules/{id}\" accept-charset=\"UTF-8\" method=\"post\"><input type=\"hidden\" name=\"_method\" value=\"patch\" autocomplete=\"off\" />{token}{toggle}</form>",
        id = rule.id,
        toggle = toggle.0,
    );
    let menu = if ctx.guest {
        String::new()
    } else {
        Menu::new()
            .item(
                MenuItem::new("link")
                    .text(&t("rules.rule.edit"))
                    .href(&format!("/rules/{}/edit", rule.id))
                    .icon("pencil")
                    .frame("modal"),
            )
            .item(
                MenuItem::new("link")
                    .text(&t("rules.rule.re_apply_rule"))
                    .href(&format!("/rules/{}/confirm", rule.id))
                    .icon("refresh-cw")
                    .frame("modal"),
            )
            .item(
                MenuItem::new("button")
                    .text(&t("rules.rule.delete"))
                    .href(&format!("/rules/{}", rule.id))
                    .icon("trash-2")
                    .method("delete")
                    .confirm(&noun_deletion("rule", false)),
            )
            .render()
            .0
    };
    Html(format!(
        "<div id=\"{dom}\" class=\"grid grid-cols-[minmax(0,1fr)_auto] items-start gap-x-3 gap-y-0.5 p-3 text-sm sm:items-center sm:p-4 {tone}\">{title}<div class=\"col-span-2 row-start-2 min-w-0 space-y-1.5 sm:col-span-1 sm:col-start-1 {row}\">{details}{lower}</div><div class=\"col-start-2 row-start-1 flex items-center gap-4 self-start sm:self-center {span}\">{toggle_form}{menu}</div></div>",
        dom = rule_dom_id(rule.id),
        tone = if rule.active {
            "text-primary"
        } else {
            "text-secondary"
        },
        row = if has_title { "" } else { "sm:row-start-1" },
        span = if has_title { "sm:row-span-2" } else { "" },
    ))
}

/// `String#pluralize` for a resource type.
fn pluralize(word: &str) -> String {
    format!("{word}s")
}

/// `rules/_list_rule`.
fn list_rule(
    def: &RuleDef,
    sortable_id: &str,
    list: &str,
    foldable: bool,
    ctx: &RowContext<'_>,
) -> Html {
    let rule = &def.rule;
    let label = rule
        .name
        .clone()
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| primary_condition_title(ctx.lookups, def));
    let fold = if foldable {
        Button::new()
            .variant("icon")
            .size("sm")
            .icon("chevron-down")
            .attr(
                "title",
                t_with("rules.index.fold_rule", &[("name", &label)]),
            )
            .attr(
                "aria-label",
                t_with("rules.index.fold_rule", &[("name", &label)]),
            )
            .class("shrink-0 motion-safe:transition-transform")
            .aria("expanded", "true")
            .aria("controls", format!("{}_details", rule_dom_id(rule.id)))
            .data("rules_filter_target", "ruleToggle")
            .data("action", "rules-filter#toggleRule")
            .render()
            .0
    } else {
        String::new()
    };
    Html(format!(
        "<div class=\"flex items-center\" data-{list}-target=\"item\" data-sortable-list-id=\"{sortable}\" draggable=\"true\" role=\"listitem\" aria-grabbed=\"false\" data-action=\"dragstart-&gt;{list}#dragStart dragend-&gt;{list}#dragEnd\" data-rules-filter-target=\"rule\" data-rule-id=\"{id}\" data-rule-search=\"{search}\" data-rule-active=\"{active}\" data-rule-actions=\"{actions}\" data-rule-conditions=\"{conditions}\" data-rule-accounts=\"{accounts}\" data-rule-group=\"{group}\">{handle}{fold}<div class=\"grow min-w-0\">{row}</div></div>",
        sortable = escape(sortable_id),
        id = rule.id,
        search = escape(&ctx.list_filter.search_text(def)),
        active = rule.active,
        actions = escape(&ListFilter::action_types(def).join(" ")),
        conditions = escape(&ListFilter::condition_types(def).join(" ")),
        accounts = escape(&ctx.list_filter.account_ids(def).join(" ")),
        group = rule
            .rule_group_id
            .map_or_else(|| "none".to_string(), |id| id.to_string()),
        handle = drag_handle(
            &t_with("rules.index.reorder_rule", &[("name", &label)]),
            list
        )
        .0,
        row = rule_row(def, ctx).0,
    ))
}

/// `rules/_group`.
fn group_row(
    group: &crate::model::RuleGroup,
    rules: &[crate::model::Rule],
    ctx: &RowContext<'_>,
) -> Html {
    let inactive = rules.iter().filter(|rule| !rule.active).count();
    let mut count_text = escape(&t_with(
        "rules.group.rules_count",
        &[("count", &rules.len())],
    ));
    if inactive > 0 {
        count_text.push_str(" &middot; ");
        count_text.push_str(&escape(&t_with(
            "rules.group.inactive_count",
            &[("count", &inactive)],
        )));
    }
    let menu = if ctx.guest {
        String::new()
    } else {
        let mut menu = Menu::new();
        if !rules.is_empty() {
            menu = menu
                .item(
                    MenuItem::new("button")
                        .text(&t("rules.group.activate_all"))
                        .href(&format!("/rule_groups/{}/activation?active=true", group.id))
                        .method("patch")
                        .icon("toggle-right"),
                )
                .item(
                    MenuItem::new("button")
                        .text(&t("rules.group.deactivate_all"))
                        .href(&format!(
                            "/rule_groups/{}/activation?active=false",
                            group.id
                        ))
                        .method("patch")
                        .icon("toggle-left"),
                );
        }
        menu.item(
            MenuItem::new("link")
                .text(&t("rules.group.rename"))
                .href(&format!("/rule_groups/{}/edit", group.id))
                .icon("pencil")
                .frame("modal"),
        )
        .item(
            MenuItem::new("button")
                .text(&t("rules.group.delete"))
                .href(&format!("/rule_groups/{}", group.id))
                .icon("trash-2")
                .method("delete")
                .confirm(&confirm_json(
                    &ui::helpers::CustomConfirm::new()
                        .destructive(false)
                        .title(&t_with(
                            "rules.group.delete_confirm_title",
                            &[("name", &group.name)],
                        ))
                        .body(&t("rules.group.delete_confirm_body"))
                        .btn_text(&t("rules.group.delete")),
                )),
        )
        .render()
        .0
    };
    let summary = format!(
        "{handle}<div class=\"flex items-center gap-2 grow min-w-0 py-3\" data-rules-group-header>{chevron}{folder}<span class=\"text-sm font-medium text-primary truncate\">{name}</span><span class=\"text-xs text-secondary whitespace-nowrap\">{count}</span></div>{menu}",
        handle = drag_handle(
            &t_with("rules.index.reorder_group", &[("name", &group.name)]),
            "sortable-list"
        )
        .0,
        chevron = Icon::new("chevron-right")
            .size("sm")
            .class("shrink-0 [details[open]>summary_&]:rotate-90 motion-safe:transition-transform motion-safe:duration-150")
            .render()
            .0,
        folder = Icon::new("folder").size("sm").class("shrink-0").render().0,
        name = escape(&group.name),
        count = count_text,
    );
    let mut rows = String::new();
    if rules.is_empty() {
        rows.push_str(&format!(
            "<p class=\"px-4 py-3 text-sm text-secondary\">{}</p>",
            escape(&t("rules.group.empty"))
        ));
    }
    for rule in rules {
        if let Some(def) = ctx.defs.get(&rule.id) {
            rows.push_str(&list_rule(def, &rule.id.to_string(), "sortable-sublist", false, ctx).0);
        }
    }
    let body = format!(
        "<div id=\"rules_rule_group_{id}\" class=\"flex flex-col divide-y divide-subdued border-t border-subdued pl-6\" data-controller=\"sortable-sublist\" data-sortable-sublist-url-value=\"/rule_groups/{id}/reorder\" data-sortable-sublist-param-value=\"rule_ids\" data-action=\"dragover-&gt;sortable-sublist#dragOver drop-&gt;sortable-sublist#drop\" role=\"list\" aria-label=\"{name}\">{rows}</div>",
        id = group.id,
        name = escape(&group.name),
    );
    let disclosure = Disclosure::new()
        .open(true)
        .summary_class(
            "list-none flex items-center gap-2 bg-surface pr-4 cursor-pointer focus-ring",
        )
        .body_class(None)
        .data("rules_filter_target", "disclosure")
        .data("action", "toggle->rules-filter#groupToggled")
        .summary_content(Html(summary))
        .content(Html(body))
        .render();
    Html(format!(
        "<div data-sortable-list-target=\"item\" data-sortable-list-id=\"group:{id}\" draggable=\"true\" role=\"listitem\" aria-grabbed=\"false\" data-action=\"dragstart-&gt;sortable-list#dragStart dragend-&gt;sortable-list#dragEnd\" data-rules-filter-target=\"group\" data-group-id=\"{id}\">{disclosure}</div>",
        id = group.id,
        disclosure = disclosure.0,
    ))
}

fn delimit(number: i32) -> String {
    let digits = number.unsigned_abs().to_string();
    let mut out = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    if number < 0 { format!("-{out}") } else { out }
}

/// A rule run with the name of its rule, for the recent runs table.
pub(super) struct RunRow {
    pub run: RuleRun,
    pub rule_name: Option<String>,
}

fn recent_runs(runs: &[RunRow], pagination: Option<Html>) -> Html {
    let head = |class: &str, text: String| {
        format!(
            "<th class=\"px-4 py-3 {class} text-xs font-medium text-secondary uppercase tracking-wider\">{}</th>",
            escape(&text)
        )
    };
    let counts = format!(
        "<div class=\"flex flex-col leading-tight\"><div>{}</div><div>{}</div><div>{}</div><div>{}</div></div>",
        escape(&t("rules.recent_runs.columns.transactions_counts.queued")),
        escape(&t(
            "rules.recent_runs.columns.transactions_counts.processed"
        )),
        escape(&t("rules.recent_runs.columns.transactions_counts.modified")),
        escape(&t("rules.recent_runs.columns.transactions_counts.blocked")),
    );
    let mut rows = String::new();
    for row in runs {
        let run = &row.run;
        let tone = if run.pending() {
            "warning"
        } else if run.success() {
            "success"
        } else {
            "error"
        };
        let status = Pill::new()
            .label(&t(&format!("rules.recent_runs.statuses.{}", run.status)))
            .tone(tone)
            .marker(false)
            .render()
            .0;
        let info = match run.error_message.as_deref().filter(|m| !m.is_empty()) {
            Some(message) if run.failed() => format!(
                "<div data-controller=\"tooltip\" data-tooltip-content-value=\"{}\">{}</div>",
                escape(message),
                Icon::new("info").size("sm").color("destructive").render().0
            ),
            _ => String::new(),
        };
        let name = run
            .rule_name
            .clone()
            .filter(|name| !name.is_empty())
            .or_else(|| row.rule_name.clone().filter(|name| !name.is_empty()))
            .unwrap_or_else(|| t("rules.recent_runs.unnamed_rule"));
        rows.push_str(&format!(
            "<tr class=\"{failed}\"><td class=\"px-4 py-3 text-sm text-primary whitespace-nowrap\">{at}</td><td class=\"px-4 py-3 text-sm text-primary text-center\">{kind}</td><td class=\"px-4 py-3 text-sm text-center\"><div class=\"flex items-center justify-center gap-2\">{status}{info}</div></td><td class=\"px-4 py-3 text-sm text-primary\">{name}</td><td class=\"px-4 py-3 text-sm text-primary text-center tabular-nums\">{queued} / {processed} / {modified} / {blocked}</td></tr>",
            failed = if run.failed() { "bg-red-tint-5 theme-dark:bg-red-tint-10" } else { "" },
            at = escape(&run.executed_at.format("%b %d, %Y %I:%M %p").to_string()),
            kind = Pill::new()
                .label(&t(&format!("rules.recent_runs.execution_types.{}", run.execution_type)))
                .tone(if run.execution_type == "manual" { "indigo" } else { "violet" })
                .marker(false)
                .render()
                .0,
            name = escape(&name),
            queued = delimit(run.transactions_queued),
            processed = delimit(run.transactions_processed),
            modified = delimit(run.transactions_modified),
            blocked = delimit(run.transactions_blocked()),
        ));
    }
    let pager = pagination
        .map(|bar| format!("<div class=\"mt-4\">{}</div>", bar.0))
        .unwrap_or_default();
    Html(format!(
        "<div class=\"mt-6 bg-container rounded-xl shadow-border-xs p-4\"><div class=\"mb-4\"><h2 class=\"text-primary text-lg font-medium mb-1\">{title}</h2><p class=\"text-sm text-secondary\">{description}</p></div><div class=\"overflow-x-auto\"><table class=\"w-full\"><thead class=\"bg-surface border-b border-primary\"><tr>{h1}{h2}{h3}{h4}<th class=\"px-4 py-3 text-center text-xs font-medium text-secondary uppercase tracking-wider\">{counts}</th></tr></thead><tbody class=\"divide-y divide-alpha-black-200 theme-dark:divide-alpha-white-200\">{rows}</tbody></table></div>{pager}</div>",
        title = escape(&t("rules.recent_runs.title")),
        description = escape(&t("rules.recent_runs.description")),
        h1 = head("text-left", t("rules.recent_runs.columns.date_time")),
        h2 = head("text-center", t("rules.recent_runs.columns.execution_type")),
        h3 = head("text-center", t("rules.recent_runs.columns.status")),
        h4 = head("text-left", t("rules.recent_runs.columns.rule_name")),
    ))
}

fn new_rule_link() -> Html {
    Link::new()
        .text(&t("rules.index.new_rule"))
        .variant("primary")
        .href("/rules/new?resource_type=transaction")
        .icon("plus")
        .frame("modal")
        .render()
}

/// The page actions of `rules/index`.
pub(super) fn index_actions(has_rules: bool, guest: bool) -> Html {
    if guest {
        return Html::default();
    }
    let mut out = String::new();
    if has_rules {
        out.push_str(
            &Menu::new()
                .item(
                    MenuItem::new("button")
                        .text(&t("rules.index.delete_all_rules"))
                        .href("/rules/destroy_all")
                        .icon("trash-2")
                        .method("delete")
                        .confirm(&noun_deletion("all rules", true)),
                )
                .render()
                .0,
        );
        out.push_str(
            &Link::new()
                .text(&t("rules.apply_all.button"))
                .variant("secondary")
                .href("/rules/confirm_all")
                .icon("play")
                .frame("modal")
                .render()
                .0,
        );
    }
    out.push_str(&new_rule_link().0);
    Html(out)
}

/// What `rules/index` shows.
pub(super) struct IndexView<'a> {
    pub items: &'a [Item],
    pub defs: &'a HashMap<Uuid, RuleDef>,
    pub lookups: &'a Lookups,
    pub groups: &'a [(Uuid, String)],
    pub rules_count: usize,
    pub params: &'a HashMap<String, String>,
    pub runs: &'a [RunRow],
    pub pagination: Option<Pagination>,
    pub guest: bool,
}

/// `rules/index.html.erb`.
pub(super) fn index_body(view: &IndexView<'_>) -> Html {
    let defs_list: Vec<RuleDef> = view.defs.values().cloned().collect();
    let list_filter = ListFilter::new(&defs_list, view.lookups);
    let ctx = RowContext {
        defs: view.defs,
        lookups: view.lookups,
        list_filter: &list_filter,
        guest: view.guest,
    };
    let inner = if view.items.is_empty() {
        let create = if view.guest {
            String::new()
        } else {
            format!(
                "<div class=\"flex items-center gap-2\">{}</div>",
                new_rule_link().0
            )
        };
        format!(
            "<div class=\"flex justify-center items-center py-20\"><div class=\"text-center flex flex-col items-center max-w-[500px]\"><p class=\"text-sm text-primary font-medium mb-1\">{}</p><p class=\"text-sm text-secondary mb-4\">{}</p>{create}</div></div>",
            escape(&t("rules.index.no_rules_title")),
            escape(&t("rules.index.no_rules_description")),
        )
    } else {
        let mut rows = String::new();
        for item in view.items {
            match item {
                Item::Group { group, rules } => rows.push_str(&group_row(group, rules, &ctx).0),
                Item::Rule(rule) => {
                    if let Some(def) = view.defs.get(&rule.id) {
                        rows.push_str(&list_rule(def, &item.key(), "sortable-list", true, &ctx).0);
                    }
                }
            }
        }
        let new_group = if view.guest {
            String::new()
        } else {
            Link::new()
                .text(&t("rules.index.new_group"))
                .variant("ghost")
                .size("sm")
                .href("/rule_groups/new")
                .icon("folder-plus")
                .frame("modal")
                .render()
                .0
        };
        format!(
            "<div data-controller=\"rules-filter\" data-action=\"turbo:morph@window-&gt;rules-filter#filter\">{filters}<div class=\"bg-container-inset rounded-xl\"><div class=\"flex justify-between items-center px-4 py-2\"><div class=\"flex items-center gap-1.5 text-xs uppercase font-medium text-secondary\"><p>{heading}</p><span class=\"text-subdued\">&middot;</span><p>{count}</p></div>{new_group}</div><p class=\"px-4 pb-2 text-sm text-secondary\">{hint}</p><p class=\"hidden px-4 pb-2 text-sm text-secondary\" data-rules-filter-target=\"dragHint\">{drag}</p><div class=\"p-1\"><div class=\"flex flex-col bg-container rounded-lg shadow-border-xs divide-y divide-subdued\" data-controller=\"sortable-list\" data-sortable-list-url-value=\"/rules/reorder\" data-sortable-list-param-value=\"items\" data-action=\"dragover-&gt;sortable-list#dragOver drop-&gt;sortable-list#drop\" role=\"list\" aria-label=\"{heading}\">{rows}</div><p class=\"hidden px-4 py-6 text-sm text-center text-secondary\" data-rules-filter-target=\"empty\">{empty}</p></div></div></div>",
            filters = filters_bar(&list_filter, view.groups, view.params).0,
            heading = escape(&t("rules.index.rules_heading")),
            count = view.rules_count,
            hint = escape(&t("rules.index.order_hint")),
            drag = escape(&t("rules.index.filters.drag_disabled")),
            empty = escape(&t("rules.index.filters.no_matches")),
        )
    };
    let mut out =
        format!("<div class=\"bg-container rounded-xl shadow-border-xs p-4\">{inner}</div>");
    if !view.runs.is_empty() {
        out.push_str(&recent_runs(view.runs, view.pagination.as_ref().map(runs_pager)).0);
    }
    Html(out)
}

/// The pagination bar, with its page parameter named `runs_page` as `pagy(page_param: :runs_page)`.
fn runs_pager(bar: &Pagination) -> Html {
    Html(
        bar.render()
            .0
            .replace("?page=", "?runs_page=")
            .replace("&amp;page=", "&amp;runs_page="),
    )
}
