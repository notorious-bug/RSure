//! `DS::Disclosure` and `DS::Section`.

use askama::Template;

use super::simple::opts_setters;
use crate::{
    html::{Attrs, Html, class_names, content_tag},
    icons::Icon,
};

/// `disclosure_chevron`: the chevron for a Disclosure summary slot; it turns as the disclosure opens.
pub fn disclosure_chevron() -> Html {
    Icon::new("chevron-right")
        .size("sm")
        .class("[details[open]>summary_&]:rotate-90 motion-safe:transition-transform motion-safe:duration-150")
        .render()
}

#[derive(Template, Clone, Debug)]
#[template(path = "ds/disclosure.html")]
pub struct Disclosure {
    title: Option<String>,
    align_left: bool,
    open: bool,
    variant: String,
    summary_class: Option<String>,
    summary_aria_label: Option<String>,
    summary_data: Attrs,
    body_class: Option<String>,
    opts: Attrs,
    summary_content: Option<Html>,
    content: Html,
}

impl Default for Disclosure {
    fn default() -> Self {
        Self::new()
    }
}

impl Disclosure {
    pub fn new() -> Self {
        Disclosure {
            title: None,
            align_left: false,
            open: false,
            variant: "default".into(),
            summary_class: None,
            summary_aria_label: None,
            summary_data: Attrs::new(),
            body_class: Some("mt-2".into()),
            opts: Attrs::new(),
            summary_content: None,
            content: Html::default(),
        }
    }

    opts_setters!();

    pub fn title(mut self, title: &str) -> Self {
        self.title = Some(title.into());
        self
    }

    /// `left` puts the chevron before the title; the default is `right`.
    pub fn align(mut self, align: &str) -> Self {
        self.align_left = align == "left";
        self
    }

    pub fn open(mut self, open: bool) -> Self {
        self.open = open;
        self
    }

    /// `default`, `card`, `card_inset`, `inline` or `bare`.
    pub fn variant(mut self, variant: &str) -> Self {
        assert!(
            ["default", "card", "card_inset", "inline", "bare"].contains(&variant),
            "Invalid variant: {variant}"
        );
        self.variant = variant.into();
        self
    }

    pub fn summary_class(mut self, class: &str) -> Self {
        self.summary_class = Some(class.into());
        self
    }

    pub fn summary_aria_label(mut self, label: &str) -> Self {
        self.summary_aria_label = Some(label.into());
        self
    }

    pub fn summary_data(mut self, data: Attrs) -> Self {
        self.summary_data = data;
        self
    }

    /// `None` drops the body wrapper's margin class; the default is `mt-2`.
    pub fn body_class(mut self, class: Option<&str>) -> Self {
        self.body_class = class.map(str::to_string);
        self
    }

    /// The `summary_content` slot.
    pub fn summary_content(mut self, content: Html) -> Self {
        self.summary_content = Some(content);
        self
    }

    pub fn content(mut self, content: Html) -> Self {
        self.content = content;
        self
    }

    pub fn render(&self) -> Html {
        Html(Template::render(self).expect("disclosure template"))
    }

    fn details_attrs(&self) -> Attrs {
        let base = match self.variant.as_str() {
            "card" => "group bg-container p-4 shadow-border-xs rounded-xl",
            "card_inset" => "group bg-surface-inset rounded-xl p-4",
            _ => "group",
        };
        let class = class_names([base, self.opts.get("class").unwrap_or("")]);
        Attrs::new()
            .set("class", class)
            .flag("open", self.open)
            .merge(self.opts.except("class"))
    }

    fn summary_attrs(&self) -> Attrs {
        let class = match self.summary_class.as_deref().filter(|c| !c.is_empty()) {
            Some(class) => class.to_string(),
            None => match self.variant.as_str() {
                "card" | "card_inset" => "list-none cursor-pointer focus-ring rounded-xl",
                "inline" => "list-none cursor-pointer focus-ring rounded-sm",
                "bare" => "list-none cursor-pointer focus-ring",
                _ => "px-3 py-2 rounded-xl cursor-pointer flex items-center justify-between bg-surface focus-ring min-h-11",
            }
            .to_string(),
        };
        Attrs::new()
            .set("class", class)
            .set_opt(
                "aria-label",
                self.summary_aria_label.as_deref().filter(|l| !l.is_empty()),
            )
            .merge(self.summary_data.clone())
    }

    fn summary_wrapped(&self) -> bool {
        !matches!(self.variant.as_str(), "default" | "bare")
    }

    fn bare(&self) -> bool {
        self.variant == "bare"
    }

    fn title_class(&self) -> String {
        class_names([
            "font-medium",
            if self.align_left {
                "text-sm text-primary"
            } else {
                "text-xs uppercase text-secondary"
            },
        ])
    }

    fn chevron(&self, name: &str, rotate: &str) -> Html {
        Icon::new(name)
            .class(&format!("[details[open]>summary_&]:{rotate} motion-safe:transition-transform motion-safe:duration-150"))
            .render()
    }

    fn body_attrs(&self) -> Attrs {
        match self.body_class.as_deref().filter(|c| !c.is_empty()) {
            Some(class) => Attrs::new().set("class", class),
            None => Attrs::new(),
        }
    }
}

// ---------------------------------------------------------------- Section

/// `DS::Section`: a titled, counted card of rows, optionally collapsible.
#[derive(Clone, Debug)]
pub struct Section {
    title: String,
    count: String,
    collapsible: bool,
    persist_key: Option<String>,
    inset: bool,
    divided: bool,
    aside: Option<Html>,
    content: Html,
}

impl Section {
    pub fn new(title: &str, count: impl std::fmt::Display) -> Self {
        Section {
            title: title.into(),
            count: count.to_string(),
            collapsible: false,
            persist_key: None,
            inset: true,
            divided: true,
            aside: None,
            content: Html::default(),
        }
    }

    pub fn collapsible(mut self, collapsible: bool) -> Self {
        self.collapsible = collapsible;
        self
    }

    /// Remembers the open state of a collapsible section.
    pub fn persist_key(mut self, key: &str) -> Self {
        self.persist_key = Some(key.into());
        self
    }

    pub fn inset(mut self, inset: bool) -> Self {
        self.inset = inset;
        self
    }

    pub fn divided(mut self, divided: bool) -> Self {
        self.divided = divided;
        self
    }

    pub fn aside(mut self, aside: Html) -> Self {
        self.aside = Some(aside);
        self
    }

    pub fn content(mut self, content: Html) -> Self {
        self.content = content;
        self
    }

    pub fn render(&self) -> Html {
        assert!(
            self.persist_key.is_none() || self.collapsible,
            "persist_key: needs collapsible: true"
        );
        let chevron = if self.collapsible {
            disclosure_chevron().0
        } else {
            String::new()
        };
        let heading = Html(format!(
            "<div class=\"flex items-center justify-between gap-3 px-4 py-2\"><div class=\"flex items-center gap-1.5 text-xs font-medium uppercase text-secondary\">{chevron}<h2>{}</h2><span class=\"text-subdued\" aria-hidden=\"true\">&middot;</span><p>{}</p></div>{}</div>",
            crate::html::escape(&self.title),
            crate::html::escape(&self.count),
            self.aside.as_ref().map(|a| a.0.as_str()).unwrap_or("")
        ));
        let card_class = class_names([
            "@container bg-container rounded-lg shadow-border-xs",
            if self.divided {
                "divide-y divide-subdued"
            } else {
                ""
            },
        ]);
        let card = content_tag("div", &Attrs::new().set("class", card_class), &self.content);
        let inner = if self.collapsible {
            let mut disclosure = Disclosure::new()
                .variant("inline")
                .open(true)
                .summary_class("list-none cursor-pointer focus-ring rounded-lg select-none")
                .body_class(None)
                .summary_content(heading)
                .content(card);
            if let Some(key) = &self.persist_key {
                disclosure = disclosure
                    .data("controller", "persisted-disclosure")
                    .data("persisted_disclosure_key_value", key);
            }
            disclosure.render()
        } else {
            Html(format!("{heading}{card}"))
        };
        let attrs = if self.inset {
            Attrs::new().set("class", "rounded-xl bg-surface-inset p-1")
        } else {
            Attrs::new()
        };
        content_tag("section", &attrs, &inner)
    }
}
