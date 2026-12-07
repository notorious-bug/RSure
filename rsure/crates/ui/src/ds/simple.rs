//! Small components: `DS::Card`, `Note`, `FilledIcon`, `EmptyState`, `ExpandToggle`, `DetailRow`,
//! `ReviewRow`, `ActionRow`, `SearchResult`, `SearchInput`.

use askama::Template;

use crate::{
    html::{Attrs, Html, class_names, content_tag},
    icons::Icon,
};

/// Builder methods for the open-ended `**opts` every component takes.
macro_rules! opts_setters {
    () => {
        /// Extra classes, merged after the component's own.
        pub fn class(mut self, class: &str) -> Self {
            self.opts = self.opts.append("class", class);
            self
        }
        pub fn attr(mut self, name: &str, value: impl std::fmt::Display) -> Self {
            self.opts = self.opts.set(name, value);
            self
        }
        pub fn data(mut self, key: &str, value: impl std::fmt::Display) -> Self {
            self.opts = self.opts.data(key, value);
            self
        }
        pub fn aria(mut self, key: &str, value: impl std::fmt::Display) -> Self {
            self.opts = self.opts.aria(key, value);
            self
        }
    };
}
#[allow(unused_imports)]
pub(crate) use opts_setters;

fn extra_class(opts: &Attrs) -> &str {
    opts.get("class").unwrap_or("")
}

// ---------------------------------------------------------------- Card

#[derive(Clone, Debug, Default)]
pub struct Card {
    opts: Attrs,
    content: Html,
}

impl Card {
    pub fn new() -> Self {
        Self::default()
    }

    opts_setters!();

    pub fn content(mut self, content: Html) -> Self {
        self.content = content;
        self
    }

    pub fn render(&self) -> Html {
        let class = class_names([
            "bg-container rounded-xl shadow-border-xs p-5 flex flex-col",
            extra_class(&self.opts),
        ]);
        let attrs = Attrs::new()
            .set("class", class)
            .merge(self.opts.except("class"));
        content_tag("section", &attrs, &self.content)
    }
}

// ---------------------------------------------------------------- Note

#[derive(Clone, Debug, Default)]
pub struct Note {
    title: Option<String>,
    opts: Attrs,
    content: Html,
}

impl Note {
    pub fn new() -> Self {
        Self::default()
    }

    opts_setters!();

    pub fn title(mut self, title: &str) -> Self {
        self.title = Some(title.into());
        self
    }

    pub fn content(mut self, content: Html) -> Self {
        self.content = content;
        self
    }

    pub fn render(&self) -> Html {
        let class = class_names([
            "rounded-md border border-secondary p-3 bg-container-inset text-xs text-secondary space-y-1",
            extra_class(&self.opts),
        ]);
        let attrs = Attrs::new()
            .set("class", class)
            .merge(self.opts.except("class"));
        let mut inner = String::new();
        if let Some(title) = self.title.as_deref().filter(|t| !t.trim().is_empty()) {
            inner.push_str(&format!(
                "<p class=\"font-medium text-primary\">{}</p>",
                crate::html::escape(title)
            ));
        }
        inner.push_str(self.content.as_str());
        content_tag("div", &attrs, &Html(inner))
    }
}

// ---------------------------------------------------------------- FilledIcon

#[derive(Clone, Debug)]
pub struct FilledIcon {
    variant: String,
    icon: Option<String>,
    text: Option<String>,
    hex_color: Option<String>,
    size: String,
    rounded: bool,
    description: Option<String>,
    aria_hidden: bool,
    text_length: usize,
    class_name: Option<String>,
}

impl Default for FilledIcon {
    fn default() -> Self {
        Self::new()
    }
}

impl FilledIcon {
    pub fn new() -> Self {
        FilledIcon {
            variant: "default".into(),
            icon: None,
            text: None,
            hex_color: None,
            size: "md".into(),
            rounded: false,
            description: None,
            aria_hidden: true,
            text_length: 1,
            class_name: None,
        }
    }

    /// `default`, `text`, `surface`, `container` or `inverse`.
    pub fn variant(mut self, variant: &str) -> Self {
        self.variant = variant.into();
        self
    }

    pub fn icon(mut self, icon: &str) -> Self {
        self.icon = Some(icon.into());
        self
    }

    pub fn text(mut self, text: &str) -> Self {
        self.text = Some(text.into());
        self
    }

    pub fn hex_color(mut self, color: &str) -> Self {
        self.hex_color = Some(color.into());
        self
    }

    pub fn size(mut self, size: &str) -> Self {
        self.size = size.into();
        self
    }

    pub fn rounded(mut self) -> Self {
        self.rounded = true;
        self
    }

    /// An accessible name; also turns `aria-hidden` off unless set explicitly afterwards.
    pub fn description(mut self, description: &str) -> Self {
        self.description = Some(description.to_string()).filter(|d| !d.is_empty());
        self.aria_hidden = self.description.is_none();
        self
    }

    pub fn aria_hidden(mut self, hidden: bool) -> Self {
        self.aria_hidden = hidden;
        self
    }

    pub fn text_length(mut self, length: usize) -> Self {
        self.text_length = length;
        self
    }

    pub fn class_name(mut self, class: &str) -> Self {
        self.class_name = Some(class.into());
        self
    }

    fn transparent(&self) -> bool {
        matches!(self.variant.as_str(), "default" | "text")
    }

    fn size_data(&self) -> (&'static str, &'static str, &'static str, &'static str) {
        match self.size.as_str() {
            "sm" => ("w-6 h-6", "rounded-md", "sm", "text-xs"),
            "lg" => ("w-9 h-9", "rounded-xl", "lg", "text-sm"),
            _ => ("w-8 h-8", "rounded-lg", "md", "text-xs"),
        }
    }

    pub fn render(&self) -> Html {
        let (container_size, radius, icon_size, text_size) = self.size_data();
        let classes = class_names([
            "flex justify-center items-center shrink-0",
            container_size,
            if self.rounded { "rounded-full" } else { radius },
            if self.transparent() {
                "border"
            } else {
                match self.variant.as_str() {
                    "surface" => "bg-surface-inset",
                    "container" => "bg-container-inset",
                    "inverse" => "bg-container",
                    _ => "",
                }
            },
            self.class_name.as_deref().unwrap_or(""),
        ]);
        let mut attrs = Attrs::new();
        if self.transparent() {
            let fg = self.hex_color.as_deref().unwrap_or("var(--color-gray-500)");
            let tint = format!("color-mix(in oklab, {fg} 10%, transparent)");
            attrs = attrs.set(
                "style",
                format!("background-color: {tint};\nborder-color: {tint};\ncolor: {fg};"),
            );
        }
        attrs = attrs.set("class", classes);
        if !self.aria_hidden && self.description.is_some() {
            attrs = attrs.set("role", "img");
        }
        if !self.aria_hidden {
            attrs = attrs.set_opt("aria-label", self.description.as_deref());
        } else {
            attrs = attrs.set("aria-hidden", "true");
        }
        let inner = if let Some(icon) = &self.icon {
            Icon::new(icon).size(icon_size).color("current").render()
        } else if let Some(text) = &self.text {
            let shown: String = text.chars().take(self.text_length).collect();
            Html(format!(
                "<span class=\"{}\">{}</span>",
                class_names(["text-center font-medium uppercase", text_size]),
                crate::html::escape(&shown)
            ))
        } else {
            Html::default()
        };
        content_tag("div", &attrs, &inner)
    }
}

// ---------------------------------------------------------------- EmptyState

#[derive(Template, Clone, Debug)]
#[template(path = "ds/empty_state.html")]
pub struct EmptyState {
    icon: String,
    title: String,
    description: Option<String>,
    icon_size: String,
    icon_custom: bool,
    opts: Attrs,
    action: Option<Html>,
}

impl EmptyState {
    pub fn new(icon: &str, title: &str) -> Self {
        EmptyState {
            icon: icon.into(),
            title: title.into(),
            description: None,
            icon_size: "xl".into(),
            icon_custom: false,
            opts: Attrs::new(),
            action: None,
        }
    }

    opts_setters!();

    pub fn description(mut self, description: &str) -> Self {
        self.description = Some(description.into());
        self
    }

    pub fn icon_size(mut self, size: &str) -> Self {
        self.icon_size = size.into();
        self
    }

    pub fn icon_custom(mut self, custom: bool) -> Self {
        self.icon_custom = custom;
        self
    }

    /// The `action` slot.
    pub fn action(mut self, action: Html) -> Self {
        self.action = Some(action);
        self
    }

    pub fn render(&self) -> Html {
        Html(Template::render(self).expect("empty state template"))
    }

    fn wrapper_attrs(&self) -> Attrs {
        let class = class_names([
            "flex flex-col items-center text-center px-4 py-12",
            extra_class(&self.opts),
        ]);
        Attrs::new()
            .set("class", class)
            .merge(self.opts.except("class"))
    }

    fn icon_html(&self) -> Html {
        Icon::new(&self.icon)
            .size(&self.icon_size)
            .custom(self.icon_custom)
            .render()
    }

    fn description_text(&self) -> Option<&str> {
        self.description.as_deref().filter(|d| !d.trim().is_empty())
    }

    fn description_classes(&self) -> String {
        class_names([
            "text-secondary text-sm max-w-md",
            if self.action.is_some() { "mb-4" } else { "" },
        ])
    }
}

// ---------------------------------------------------------------- ExpandToggle

#[derive(Clone, Debug)]
pub struct ExpandToggle {
    expand_label: String,
    collapse_label: String,
    data: Attrs,
    class_name: Option<String>,
}

impl ExpandToggle {
    /// `data` holds the presence marker the page's JavaScript keys off, e.g.
    /// `Attrs::new().data("account_sidebar_expand_all", "true")`.
    pub fn new(expand_label: &str, collapse_label: &str, data: Attrs) -> Self {
        ExpandToggle {
            expand_label: expand_label.into(),
            collapse_label: collapse_label.into(),
            data,
            class_name: None,
        }
    }

    pub fn class_name(mut self, class: &str) -> Self {
        self.class_name = Some(class.into());
        self
    }

    pub fn render(&self) -> Html {
        const DEFAULT: &str = "inline-flex items-center justify-center rounded-lg border border-primary bg-container p-2 text-primary hover:bg-surface-inset transition-colors";
        let attrs = Attrs::new()
            .set("type", "button")
            .set(
                "class",
                class_names([DEFAULT, self.class_name.as_deref().unwrap_or("")]),
            )
            .merge(self.data.clone())
            .data("expand_label", &self.expand_label)
            .data("collapse_label", &self.collapse_label)
            .aria("expanded", "false")
            .aria("label", &self.expand_label);
        let inner = format!(
            "<span data-icon=\"expand\" aria-hidden=\"true\">{}</span><span data-icon=\"collapse\" aria-hidden=\"true\" style=\"display:none\">{}</span>",
            Icon::new("chevrons-up-down").size("sm").render(),
            Icon::new("chevrons-down-up").size("sm").render()
        );
        content_tag("button", &attrs, &Html(inner))
    }
}

// ---------------------------------------------------------------- DetailRow

#[derive(Clone, Debug)]
pub struct DetailRow {
    label: String,
    plain_value: Option<String>,
    value: Option<Html>,
    align: String,
    truncate: bool,
    value_class: Option<String>,
    opts: Attrs,
}

impl DetailRow {
    pub fn new(label: &str) -> Self {
        DetailRow {
            label: label.into(),
            plain_value: None,
            value: None,
            align: "start".into(),
            truncate: false,
            value_class: None,
            opts: Attrs::new(),
        }
    }

    opts_setters!();

    pub fn value(mut self, value: &str) -> Self {
        self.plain_value = Some(value.into());
        self
    }

    /// The `value` slot, for markup.
    pub fn value_slot(mut self, value: Html) -> Self {
        self.value = Some(value);
        self
    }

    /// `start`, `center` or `baseline`; anything else is `start`.
    pub fn align(mut self, align: &str) -> Self {
        self.align = if matches!(align, "center" | "baseline") {
            align
        } else {
            "start"
        }
        .into();
        self
    }

    pub fn truncate(mut self) -> Self {
        self.truncate = true;
        self
    }

    pub fn value_class(mut self, class: &str) -> Self {
        self.value_class = Some(class.into());
        self
    }

    pub fn render(&self) -> Html {
        let row_class = class_names([
            "flex justify-between gap-2",
            &format!("items-{}", self.align),
            extra_class(&self.opts),
        ]);
        let attrs = Attrs::new()
            .set("class", row_class)
            .merge(self.opts.except("class"));
        let dd_class = class_names([
            "min-w-0 text-sm text-primary text-right",
            if self.truncate {
                "truncate"
            } else {
                "break-words"
            },
            self.value_class.as_deref().unwrap_or(""),
        ]);
        let value = match &self.value {
            Some(slot) => slot.clone(),
            None => Html::text(self.plain_value.as_deref().unwrap_or("")),
        };
        let inner = format!(
            "<dt class=\"text-secondary text-sm shrink-0\">{}</dt><dd class=\"{}\">{}</dd>",
            crate::html::escape(&self.label),
            dd_class,
            value
        );
        content_tag("div", &attrs, &Html(inner))
    }
}

// ---------------------------------------------------------------- ReviewRow

#[derive(Template, Clone, Debug, Default)]
#[template(path = "ds/review_row.html")]
pub struct ReviewRow {
    content: Html,
    actions: Option<Html>,
}

impl ReviewRow {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn content(mut self, content: Html) -> Self {
        self.content = content;
        self
    }

    pub fn actions(mut self, actions: Html) -> Self {
        self.actions = Some(actions);
        self
    }

    pub fn render(&self) -> Html {
        Html(Template::render(self).expect("review row template"))
    }
}

// ---------------------------------------------------------------- ActionRow

#[derive(Clone, Debug)]
pub struct ActionRow {
    text: Option<String>,
    icon: Option<String>,
    tone: String,
    hidden: bool,
    opts: Attrs,
    content: Option<Html>,
}

impl Default for ActionRow {
    fn default() -> Self {
        Self::new()
    }
}

impl ActionRow {
    pub fn new() -> Self {
        ActionRow {
            text: None,
            icon: None,
            tone: "primary".into(),
            hidden: false,
            opts: Attrs::new(),
            content: None,
        }
    }

    opts_setters!();

    pub fn text(mut self, text: &str) -> Self {
        self.text = Some(text.into());
        self
    }

    pub fn icon(mut self, icon: &str) -> Self {
        self.icon = Some(icon.into());
        self
    }

    /// `primary` or `secondary`; anything else is `primary`.
    pub fn tone(mut self, tone: &str) -> Self {
        self.tone = if tone == "secondary" {
            "secondary"
        } else {
            "primary"
        }
        .into();
        self
    }

    pub fn hidden(mut self) -> Self {
        self.hidden = true;
        self
    }

    /// Block content replaces the text label.
    pub fn content(mut self, content: Html) -> Self {
        self.content = Some(content);
        self
    }

    pub fn render(&self) -> Html {
        let class = class_names([
            "items-center gap-1.5 w-full rounded-lg px-2 py-1.5 text-sm text-left cursor-pointer",
            "hover:bg-container-inset-hover focus-ring disabled:opacity-50 disabled:cursor-not-allowed",
            if self.tone == "primary" {
                "font-medium text-primary"
            } else {
                "text-secondary"
            },
            if self.hidden { "hidden" } else { "flex" },
            extra_class(&self.opts),
        ]);
        let attrs = Attrs::new()
            .set("type", "button")
            .set("class", class)
            .merge(self.opts.except("class"));
        let gutter = self
            .icon
            .as_ref()
            .map(|i| Icon::new(i).size("sm").color("current").render())
            .unwrap_or_default();
        let label = match &self.content {
            Some(content) if !content.is_empty() => content.clone(),
            _ => Html(format!(
                "<span class=\"min-w-0 truncate\">{}</span>",
                crate::html::escape(self.text.as_deref().unwrap_or(""))
            )),
        };
        content_tag(
            "button",
            &attrs,
            &Html(format!(
                "<span class=\"flex items-center justify-center w-5 h-5 shrink-0\">{gutter}</span>{label}"
            )),
        )
    }
}

// ---------------------------------------------------------------- SearchResult

#[derive(Clone, Debug)]
pub struct SearchResult {
    href: String,
    title: Option<String>,
    subtitle: Option<String>,
    icon: Option<String>,
    opts: Attrs,
}

impl SearchResult {
    pub fn new(href: &str) -> Self {
        SearchResult {
            href: href.into(),
            title: None,
            subtitle: None,
            icon: None,
            opts: Attrs::new(),
        }
    }

    opts_setters!();

    pub fn title(mut self, title: &str) -> Self {
        self.title = Some(title.into());
        self
    }

    pub fn subtitle(mut self, subtitle: &str) -> Self {
        self.subtitle = Some(subtitle.into());
        self
    }

    pub fn icon(mut self, icon: &str) -> Self {
        self.icon = Some(icon.into());
        self
    }

    pub fn render(&self) -> Html {
        let class = class_names([
            "flex items-center gap-3 px-3 py-2 rounded-lg text-sm focus-ring hover:bg-surface-hover aria-selected:bg-surface-hover",
            extra_class(&self.opts),
        ]);
        let attrs = Attrs::new()
            .set("class", class)
            .merge(self.opts.except("class"));
        let icon = self
            .icon
            .as_ref()
            .map(|i| Icon::new(i).render())
            .unwrap_or_default();
        let esc = |s: &Option<String>| crate::html::escape(s.as_deref().unwrap_or(""));
        let inner = format!(
            "<span data-slot=\"icon\" class=\"flex shrink-0\">{icon}</span><span class=\"min-w-0\"><span data-slot=\"title\" class=\"block text-primary font-medium truncate\">{}</span><span data-slot=\"subtitle\" class=\"block text-secondary text-xs truncate\">{}</span></span>",
            esc(&self.title),
            esc(&self.subtitle)
        );
        crate::html::link_to(&self.href, &attrs, &Html(inner))
    }
}

// ---------------------------------------------------------------- SearchInput

#[derive(Clone, Debug)]
pub struct SearchInput {
    variant: String,
    name: Option<String>,
    placeholder: Option<String>,
    value: Option<String>,
    aria_label: Option<String>,
    opts: Attrs,
}

impl Default for SearchInput {
    fn default() -> Self {
        Self::new()
    }
}

impl SearchInput {
    pub fn new() -> Self {
        SearchInput {
            variant: "standalone".into(),
            name: None,
            placeholder: None,
            value: None,
            aria_label: None,
            opts: Attrs::new(),
        }
    }

    opts_setters!();

    /// `standalone` or `embedded`.
    pub fn variant(mut self, variant: &str) -> Self {
        self.variant = variant.into();
        self
    }

    pub fn name(mut self, name: &str) -> Self {
        self.name = Some(name.into());
        self
    }

    pub fn placeholder(mut self, placeholder: &str) -> Self {
        self.placeholder = Some(placeholder.into());
        self
    }

    pub fn value(mut self, value: &str) -> Self {
        self.value = Some(value.into());
        self
    }

    pub fn aria_label(mut self, label: &str) -> Self {
        self.aria_label = Some(label.into());
        self
    }

    pub fn render(&self) -> Html {
        let embedded = self.variant == "embedded";
        let input_class = if embedded {
            "bg-container text-primary text-base sm:text-sm placeholder:text-secondary font-normal h-10 pl-10 w-full border-none rounded-lg focus:outline-hidden focus:ring-0"
        } else {
            "block w-full border border-secondary rounded-md py-2.5 pl-10 pr-3 bg-container text-base sm:text-sm focus-ring"
        };
        let aria_label = self.aria_label.as_ref().or(self.placeholder.as_ref());
        let input_attrs = Attrs::new()
            .set("type", "search")
            .set_opt("name", self.name.as_ref())
            .set_opt("value", self.value.as_ref())
            .set_opt("placeholder", self.placeholder.as_ref())
            .set_opt("aria-label", aria_label)
            .set("autocomplete", "off")
            .set("class", input_class)
            .merge(self.opts.except("class"));
        let icon = if embedded {
            Icon::new("search")
                .class("absolute inset-0 ml-2 transform top-1/2 -translate-y-1/2")
                .render()
                .0
        } else {
            format!(
                "<div class=\"absolute inset-y-0 left-0 flex items-center pl-3 pointer-events-none\">{}</div>",
                Icon::new("search").class("text-secondary").render()
            )
        };
        let wrapper = Attrs::new().set("class", class_names(["relative", extra_class(&self.opts)]));
        content_tag(
            "div",
            &wrapper,
            &Html(format!("<input{input_attrs}>{icon}")),
        )
    }
}
