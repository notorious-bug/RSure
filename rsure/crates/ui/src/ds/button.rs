//! `DS::Button`: a `<button>`, or a `button_to` form when given an `href`.

use super::buttonish::{Buttonish, buttonish_setters};
use crate::{
    html::{Html, button_to, content_tag},
    icons::Icon,
};

#[derive(Clone, Debug)]
pub struct Button {
    pub b: Buttonish,
    /// `confirm:`; the value of `data-turbo-confirm`.
    pub confirm: Option<String>,
    /// HTTP method of the `button_to` form, `post` unless set.
    pub method: Option<String>,
}

impl Default for Button {
    fn default() -> Self {
        Self::new()
    }
}

impl Button {
    pub fn new() -> Self {
        Button {
            b: Buttonish::new(false),
            confirm: None,
            method: None,
        }
    }

    buttonish_setters!();

    pub fn confirm(mut self, confirm: &str) -> Self {
        self.confirm = Some(confirm.into());
        self
    }

    pub fn method(mut self, method: &str) -> Self {
        self.method = Some(method.into());
        self
    }

    pub fn render(&self) -> Html {
        let b = &self.b;
        let mut attrs = b.opts.clone();
        if let Some(confirm) = self.confirm.as_deref().filter(|c| !c.is_empty()) {
            attrs = attrs.data("turbo_confirm", confirm);
        }
        if let Some(frame) = b.frame.as_deref().filter(|f| !f.is_empty()) {
            attrs = attrs.data("turbo_frame", frame);
        }
        // `<button>` defaults to submit; a DS::Button must not steal Enter from a form's inputs.
        if b.href.as_deref().is_none_or(str::is_empty) && !attrs.has("type") {
            attrs = attrs.set("type", "button");
        }
        if let Some(icon) = b.icon.as_deref().filter(|_| b.icon_only())
            && !attrs.has("aria-label")
        {
            attrs = attrs.aria("label", capitalize(&icon.replace(['-', '_'], " ")));
        }
        let attrs = attrs.set("class", b.container_classes());
        let content = self.content();
        match b.href.as_deref().filter(|h| !h.is_empty()) {
            Some(href) => button_to(
                href,
                self.method.as_deref().unwrap_or("post"),
                &attrs,
                &content,
            ),
            None => content_tag("button", &attrs, &content),
        }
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
                    .custom(b.icon_custom)
                    .class(b.icon_classes())
                    .render()
                    .0,
            );
        }
        if !b.icon_only() {
            out.push_str(&format!(
                "<span class=\"min-w-0 truncate\">{}</span>",
                crate::html::escape(b.text.as_deref().unwrap_or(""))
            ));
        }
        if let Some(icon) = &b.icon
            && b.icon_position_right
        {
            out.push_str(
                &Icon::new(icon)
                    .size(&b.size)
                    .color(b.icon_color())
                    .custom(b.icon_custom)
                    .render()
                    .0,
            );
        }
        Html(out)
    }
}

pub(crate) fn capitalize(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + &chars.as_str().to_lowercase(),
        None => String::new(),
    }
}
