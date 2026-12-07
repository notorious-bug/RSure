//! `DS::Link`: `link_to` with the button variants, plus an underlined `default` variant.

use super::{
    button::capitalize,
    buttonish::{Buttonish, buttonish_setters},
};
use crate::{
    html::{Html, link_to},
    i18n::t,
    icons::Icon,
};

#[derive(Clone, Debug)]
pub struct Link {
    pub b: Buttonish,
    /// `method:`; Turbo drives non-GET links through `data-turbo-method`.
    pub method: Option<String>,
}

impl Default for Link {
    fn default() -> Self {
        Self::new()
    }
}

impl Link {
    pub fn new() -> Self {
        Link {
            b: Buttonish::new(true),
            method: None,
        }
    }

    buttonish_setters!();

    pub fn method(mut self, method: &str) -> Self {
        self.method = Some(method.into());
        self
    }

    fn opens_in_new_tab(&self) -> bool {
        self.b.opts.get("target") == Some("_blank")
    }

    pub fn render(&self) -> Html {
        let b = &self.b;
        let mut attrs = b.opts.clone();
        if let Some(frame) = b.frame.as_deref().filter(|f| !f.is_empty()) {
            attrs = attrs.data("turbo_frame", frame);
        }
        if let Some(method) = &self.method {
            attrs = attrs.data("turbo_method", method);
        }
        // `target="_blank"` needs `rel` so the new tab cannot reach window.opener.
        if self.opens_in_new_tab() && !attrs.has("rel") {
            attrs = attrs.set("rel", "noopener noreferrer");
        }
        if let Some(icon) = b.icon.as_deref().filter(|_| b.icon_only())
            && !attrs.has("aria-label")
        {
            let mut label = capitalize(&icon.replace(['-', '_'], " "));
            if self.opens_in_new_tab() {
                label = format!("{label} {}", t("ds.link.opens_in_new_tab"));
            }
            attrs = attrs.aria("label", label);
        }
        let attrs = attrs.set("class", b.container_classes());
        link_to(b.href.as_deref().unwrap_or(""), &attrs, &self.content())
    }

    fn content(&self) -> Html {
        let b = &self.b;
        let mut out = String::new();
        if let Some(icon) = &b.icon
            && !b.icon_position_right
        {
            out.push_str(
                &Icon::new(icon)
                    .size(&b.size)
                    .color(b.icon_color())
                    .render()
                    .0,
            );
        }
        if !b.icon_only() {
            out.push_str(&crate::html::escape(b.text.as_deref().unwrap_or("")));
        }
        if let Some(icon) = &b.icon
            && b.icon_position_right
        {
            out.push_str(
                &Icon::new(icon)
                    .size(&b.size)
                    .color(b.icon_color())
                    .render()
                    .0,
            );
        }
        if self.opens_in_new_tab() {
            out.push_str(&format!(
                "<span class=\"sr-only\">{}</span>",
                crate::html::escape(&t("ds.link.opens_in_new_tab"))
            ));
        }
        Html(out)
    }
}
