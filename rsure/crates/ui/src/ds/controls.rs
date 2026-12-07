//! `DS::SegmentedControl`, `DS::Toggle`, `DS::Tabs` and `DS::Tooltip`.

use askama::Template;

use super::simple::opts_setters;
use crate::{
    html::{Attrs, Html, class_names, content_tag, escape, link_to, random_hex8},
    icons::Icon,
};

fn extra_class(opts: &Attrs) -> &str {
    opts.get("class").unwrap_or("")
}

// ---------------------------------------------------------------- SegmentedControl

#[derive(Clone, Debug)]
pub struct Segment {
    label: String,
    label_html: Option<Html>,
    active: bool,
    href: Option<String>,
    opts: Attrs,
}

impl Segment {
    pub fn new(label: &str) -> Self {
        Segment {
            label: label.into(),
            label_html: None,
            active: false,
            href: None,
            opts: Attrs::new(),
        }
    }

    /// A segment whose label is markup (an icon beside text), already escaped.
    pub fn new_html(label: Html) -> Self {
        Segment {
            label_html: Some(label),
            ..Segment::new("")
        }
    }

    opts_setters!();

    pub fn active(mut self) -> Self {
        self.active = true;
        self
    }

    /// Renders the segment as a link instead of a button.
    pub fn href(mut self, href: &str) -> Self {
        self.href = Some(href.into());
        self
    }
}

#[derive(Clone, Debug, Default)]
pub struct SegmentedControl {
    full_width: bool,
    aria_label: Option<String>,
    opts: Attrs,
    segments: Vec<Segment>,
}

impl SegmentedControl {
    pub fn new() -> Self {
        Self::default()
    }

    opts_setters!();

    pub fn full_width(mut self) -> Self {
        self.full_width = true;
        self
    }

    pub fn aria_label(mut self, label: &str) -> Self {
        self.aria_label = Some(label.into());
        self
    }

    pub fn segment(mut self, segment: Segment) -> Self {
        self.segments.push(segment);
        self
    }

    pub fn render(&self) -> Html {
        let mut inner = String::new();
        for segment in &self.segments {
            let classes = class_names([
                "segmented-control__segment focus-ring",
                if self.full_width { "flex-1" } else { "" },
                if segment.active {
                    "segmented-control__segment--active"
                } else {
                    ""
                },
                extra_class(&segment.opts),
            ]);
            let label = segment
                .label_html
                .clone()
                .unwrap_or_else(|| Html::text(&segment.label));
            let attrs = Attrs::new().set("class", classes);
            let rest = segment.opts.except("class");
            inner.push_str(&match &segment.href {
                Some(href) => {
                    let attrs = attrs
                        .set_opt("aria-current", segment.active.then_some("true"))
                        .merge(rest);
                    link_to(href, &attrs, &label).0
                }
                None => {
                    let attrs = attrs
                        .set("type", "button")
                        .set("aria-pressed", segment.active)
                        .merge(rest);
                    content_tag("button", &attrs, &label).0
                }
            });
        }
        let attrs = Attrs::new()
            .set(
                "class",
                class_names([
                    "segmented-control",
                    if self.full_width { "w-full" } else { "" },
                    extra_class(&self.opts),
                ]),
            )
            .set("role", "group")
            .set_opt("aria-label", self.aria_label.as_ref())
            .merge(self.opts.except("class"));
        content_tag("div", &attrs, &Html(inner))
    }
}

// ---------------------------------------------------------------- Toggle

#[derive(Clone, Debug)]
pub struct Toggle {
    id: String,
    name: Option<String>,
    checked: bool,
    disabled: bool,
    checked_value: String,
    unchecked_value: String,
    opts: Attrs,
}

impl Toggle {
    pub fn new(id: &str) -> Self {
        Toggle {
            id: id.into(),
            name: None,
            checked: false,
            disabled: false,
            checked_value: "1".into(),
            unchecked_value: "0".into(),
            opts: Attrs::new(),
        }
    }

    opts_setters!();

    pub fn name(mut self, name: &str) -> Self {
        self.name = Some(name.into());
        self
    }

    pub fn checked(mut self, checked: bool) -> Self {
        self.checked = checked;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn checked_value(mut self, value: &str) -> Self {
        self.checked_value = value.into();
        self
    }

    pub fn unchecked_value(mut self, value: &str) -> Self {
        self.unchecked_value = value.into();
        self
    }

    pub fn render(&self) -> Html {
        let label_classes = class_names([
            "relative block w-9 h-5 cursor-pointer",
            "rounded-full bg-toggle-track",
            "motion-safe:transition-colors motion-safe:duration-300",
            "after:content-[''] after:block after:bg-white after:absolute after:rounded-full",
            "after:top-0.5 after:left-0.5 after:w-4 after:h-4 after:shadow-sm",
            "motion-safe:after:transition-transform motion-safe:after:duration-300 motion-safe:after:ease-in-out",
            "peer-checked:bg-success peer-checked:after:translate-x-4",
            "peer-focus-visible:outline-2 peer-focus-visible:outline-offset-2 peer-focus-visible:outline-focus-ring",
            "peer-disabled:opacity-70 peer-disabled:cursor-not-allowed",
        ]);
        let name = self.name.as_deref().unwrap_or("");
        let checkbox = Attrs::new()
            .set("type", "checkbox")
            .set("name", name)
            .set("id", &self.id)
            .set("value", &self.checked_value)
            .flag("checked", self.checked)
            .set("class", "sr-only peer")
            .flag("disabled", self.disabled)
            .set("role", "switch")
            .merge(self.opts.clone());
        let label = Attrs::new()
            .set("for", &self.id)
            .set("class", label_classes);
        let hidden = Attrs::new()
            .set("type", "hidden")
            .set("name", name)
            .set("value", &self.unchecked_value);
        Html(format!(
            "<div class=\"relative inline-block select-none\"><input{hidden}><input{checkbox}>{}</div>",
            content_tag("label", &label, &Html::raw("&nbsp;"))
        ))
    }
}

// ---------------------------------------------------------------- Tabs

#[derive(Clone, Debug)]
struct TabButton {
    id: String,
    label: String,
    classes: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Tabs {
    active_tab: String,
    url_param_key: Option<String>,
    session_key: Option<String>,
    unstyled: bool,
    active_btn_classes: String,
    inactive_btn_classes: String,
    testid: Option<String>,
    dom_prefix: String,
    nav_classes: Option<String>,
    buttons: Vec<TabButton>,
    panels: Vec<(String, Html)>,
    content: Html,
}

impl Tabs {
    pub fn new(active_tab: &str) -> Self {
        Tabs {
            active_tab: active_tab.into(),
            url_param_key: None,
            session_key: None,
            unstyled: false,
            active_btn_classes: String::new(),
            inactive_btn_classes: String::new(),
            testid: None,
            dom_prefix: format!(
                "tabs-{}",
                uuid::Uuid::new_v4().as_u128() % 1_000_000_000_000
            ),
            nav_classes: None,
            buttons: Vec::new(),
            panels: Vec::new(),
            content: Html::default(),
        }
    }

    pub fn url_param_key(mut self, key: &str) -> Self {
        self.url_param_key = Some(key.into());
        self
    }

    pub fn session_key(mut self, key: &str) -> Self {
        self.session_key = Some(key.into());
        self
    }

    pub fn testid(mut self, testid: &str) -> Self {
        self.testid = Some(testid.into());
        self
    }

    /// The unstyled variant renders only `content`, with the given button classes.
    pub fn unstyled(mut self, active_btn_classes: &str, inactive_btn_classes: &str) -> Self {
        self.unstyled = true;
        self.active_btn_classes = active_btn_classes.into();
        self.inactive_btn_classes = inactive_btn_classes.into();
        self
    }

    pub fn content(mut self, content: Html) -> Self {
        self.content = content;
        self
    }

    /// Extra classes for the nav (`with_nav(classes:)`).
    pub fn nav_classes(mut self, classes: &str) -> Self {
        self.nav_classes = Some(classes.into());
        self
    }

    /// A nav button (`nav.with_btn`).
    pub fn button(mut self, id: &str, label: &str) -> Self {
        self.buttons.push(TabButton {
            id: id.into(),
            label: label.into(),
            classes: None,
        });
        self
    }

    pub fn button_with_classes(mut self, id: &str, label: &str, classes: &str) -> Self {
        self.buttons.push(TabButton {
            id: id.into(),
            label: label.into(),
            classes: Some(classes.into()),
        });
        self
    }

    /// A panel (`tabs.with_panel(tab_id:)`).
    pub fn panel(mut self, tab_id: &str, content: Html) -> Self {
        self.panels.push((tab_id.into(), content));
        self
    }

    pub fn tab_dom_id(&self, tab_id: &str) -> String {
        format!("{}-tab-{tab_id}", self.dom_prefix)
    }

    pub fn panel_dom_id(&self, tab_id: &str) -> String {
        format!("{}-panel-{tab_id}", self.dom_prefix)
    }

    fn active_classes(&self) -> &str {
        if self.unstyled {
            &self.active_btn_classes
        } else {
            "tab-item-active text-primary shadow-sm"
        }
    }

    fn inactive_classes(&self) -> &str {
        if self.unstyled {
            &self.inactive_btn_classes
        } else {
            "text-secondary hover:bg-surface-inset-hover"
        }
    }

    pub fn render(&self) -> Html {
        let attrs = Attrs::new()
            .data("controller", "DS--tabs")
            .data_opt("testid", self.testid.as_ref())
            .data_opt("DS__tabs_session_key_value", self.session_key.as_ref())
            .data_opt("DS__tabs_url_param_key_value", self.url_param_key.as_ref())
            .data("DS__tabs_nav_btn_active_class", self.active_classes())
            .data("DS__tabs_nav_btn_inactive_class", self.inactive_classes());
        let inner = if self.unstyled {
            self.content.clone()
        } else {
            Html(format!("{}{}", self.nav(), self.panels_html()))
        };
        content_tag("div", &attrs, &inner)
    }

    fn nav(&self) -> Html {
        let base = "w-full inline-flex justify-center items-center text-sm font-medium px-2 py-1 rounded-md motion-safe:transition-colors motion-safe:duration-200";
        let mut buttons = String::new();
        for button in &self.buttons {
            let active = button.id == self.active_tab;
            let attrs = Attrs::new()
                .set("id", self.tab_dom_id(&button.id))
                .set("type", "button")
                .set(
                    "class",
                    class_names([
                        "focus-ring",
                        if self.unstyled { "" } else { base },
                        if active {
                            self.active_classes()
                        } else {
                            self.inactive_classes()
                        },
                        button.classes.as_deref().unwrap_or(""),
                    ]),
                )
                .set("role", "tab")
                .set("aria-selected", active)
                .set("aria-controls", self.panel_dom_id(&button.id))
                .set("tabindex", if active { "0" } else { "-1" })
                .data("id", &button.id)
                .data(
                    "action",
                    "click->DS--tabs#show keydown->DS--tabs#handleKeydown",
                )
                .data("DS__tabs_target", "navBtn");
            buttons.push_str(&content_tag("button", &attrs, &Html::text(&button.label)).0);
        }
        let nav_class = class_names([
            if self.unstyled {
                ""
            } else {
                "flex bg-surface-inset p-1 rounded-lg mb-4"
            },
            self.nav_classes.as_deref().unwrap_or(""),
        ]);
        let attrs = Attrs::new()
            .set("class", nav_class)
            .set("role", "tablist")
            .set("aria-orientation", "horizontal");
        content_tag("div", &attrs, &Html(buttons))
    }

    fn panels_html(&self) -> Html {
        let mut out = String::new();
        for (tab_id, content) in &self.panels {
            let attrs = Attrs::new()
                .set(
                    "class",
                    if *tab_id == self.active_tab {
                        ""
                    } else {
                        "hidden"
                    },
                )
                .set("role", "tabpanel")
                .set("id", self.panel_dom_id(tab_id))
                .set("aria-labelledby", self.tab_dom_id(tab_id))
                .set("tabindex", "0")
                .data("id", tab_id)
                .data("DS__tabs_target", "panel");
            // `class: nil` is left out, as Rails does.
            let attrs = if *tab_id == self.active_tab {
                attrs.except("class")
            } else {
                attrs
            };
            out.push_str(&content_tag("div", &attrs, content).0);
        }
        Html(out)
    }
}

// ---------------------------------------------------------------- Tooltip

#[derive(Template, Clone, Debug)]
#[template(path = "ds/tooltip.html")]
pub struct Tooltip {
    text: Option<String>,
    placement: String,
    offset: i32,
    cross_axis: i32,
    icon: String,
    size: String,
    color: String,
    as_span: bool,
    html_class: Option<String>,
    trigger_content: Option<Html>,
    variant: String,
    tooltip_id: String,
    trigger: Option<Html>,
    content: Option<Html>,
}

impl Default for Tooltip {
    fn default() -> Self {
        Self::new()
    }
}

impl Tooltip {
    pub fn new() -> Self {
        Tooltip {
            text: None,
            placement: "top".into(),
            offset: 10,
            cross_axis: 0,
            icon: "info".into(),
            size: "sm".into(),
            color: "default".into(),
            as_span: false,
            html_class: None,
            trigger_content: None,
            variant: "inverse".into(),
            tooltip_id: format!("tooltip-{}", random_hex8()),
            trigger: None,
            content: None,
        }
    }

    pub fn text(mut self, text: &str) -> Self {
        self.text = Some(text.into());
        self
    }

    pub fn placement(mut self, placement: &str) -> Self {
        self.placement = placement.into();
        self
    }

    pub fn offset(mut self, offset: i32) -> Self {
        self.offset = offset;
        self
    }

    pub fn cross_axis(mut self, cross_axis: i32) -> Self {
        self.cross_axis = cross_axis;
        self
    }

    pub fn icon(mut self, icon: &str) -> Self {
        self.icon = icon.into();
        self
    }

    pub fn size(mut self, size: &str) -> Self {
        self.size = size.into();
        self
    }

    pub fn color(mut self, color: &str) -> Self {
        self.color = color.into();
        self
    }

    /// `button` (default) or `span`; panics on anything else, like Sure's `ArgumentError`.
    pub fn as_element(mut self, element: &str) -> Self {
        assert!(
            ["button", "span"].contains(&element),
            "as: must be one of [:button, :span]"
        );
        self.as_span = element == "span";
        self
    }

    pub fn html_class(mut self, class: &str) -> Self {
        self.html_class = Some(class.into());
        self
    }

    pub fn trigger_content(mut self, content: Html) -> Self {
        self.trigger_content = Some(content);
        self
    }

    /// `inverse` (default) or `surface`; panics on anything else, like Sure's `ArgumentError`.
    pub fn variant(mut self, variant: &str) -> Self {
        assert!(
            ["inverse", "surface"].contains(&variant),
            "variant: must be one of [:inverse, :surface]"
        );
        self.variant = variant.into();
        self
    }

    /// The `trigger` slot, which replaces the icon.
    pub fn trigger(mut self, trigger: Html) -> Self {
        self.trigger = Some(trigger);
        self
    }

    /// Block content, shown instead of `text`.
    pub fn content(mut self, content: Html) -> Self {
        self.content = Some(content);
        self
    }

    pub fn render(&self) -> Html {
        Html(Template::render(self).expect("tooltip template"))
    }

    fn wrapper_class(&self) -> String {
        class_names(["inline-flex", self.html_class.as_deref().unwrap_or("")])
    }

    fn panel_classes(&self) -> String {
        class_names([
            "hidden fixed z-50 w-max",
            if self.variant == "surface" {
                "chart-tooltip text-sm"
            } else {
                "bg-inverse text-sm px-1.5 py-1 rounded-md"
            },
        ])
    }

    fn content_classes(&self) -> &'static str {
        if self.variant == "surface" {
            "text-primary font-normal max-w-[20rem]"
        } else {
            "text-inverse font-normal max-w-[20rem]"
        }
    }

    fn trigger_label(&self) -> String {
        crate::i18n::t("ds.tooltip.trigger_label")
    }

    fn trigger_html(&self) -> Html {
        match &self.trigger_content {
            Some(content) => content.clone(),
            None => Icon::new(&self.icon)
                .size(&self.size)
                .color(&self.color)
                .render(),
        }
    }

    fn tooltip_content(&self) -> Html {
        let text = self.text.as_deref().filter(|t| !t.trim().is_empty());
        if self.trigger.is_some()
            && let Some(text) = text
        {
            return Html::text(text);
        }
        match &self.content {
            Some(content) if !content.is_empty() => content.clone(),
            _ => Html::text(self.text.as_deref().unwrap_or("")),
        }
    }

    fn id_attr(&self) -> String {
        escape(&self.tooltip_id)
    }
}
