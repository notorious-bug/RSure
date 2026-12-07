//! `DS::Alert`.

use askama::Template;

use crate::{
    html::{Html, random_hex8},
    i18n::t,
    icons::Icon,
};

#[derive(Template, Clone, Debug)]
#[template(path = "ds/alert.html")]
pub struct Alert {
    message: Option<String>,
    title: Option<String>,
    variant: String,
    live: String,
    content: Option<Html>,
    title_id: String,
}

impl Default for Alert {
    fn default() -> Self {
        Self::new()
    }
}

impl Alert {
    pub fn new() -> Self {
        Alert {
            message: None,
            title: None,
            variant: "info".into(),
            live: "none".into(),
            content: None,
            title_id: format!("DS-alert-title-{}", random_hex8()),
        }
    }

    pub fn message(mut self, message: &str) -> Self {
        self.message = Some(message.into());
        self
    }

    pub fn title(mut self, title: &str) -> Self {
        self.title = Some(title.into());
        self
    }

    /// `info`, `success`, `warning`, `error` or `destructive`; anything else is `info`.
    pub fn variant(mut self, variant: &str) -> Self {
        self.variant = match variant {
            "success" | "warning" | "error" | "destructive" => variant.into(),
            _ => "info".into(),
        };
        self
    }

    /// `none`, `status`/`polite` or `alert`/`assertive`.
    pub fn live(mut self, live: &str) -> Self {
        self.live = match live {
            "polite" | "status" => "status",
            "assertive" | "alert" => "alert",
            _ => "none",
        }
        .into();
        self
    }

    pub fn content(mut self, content: Html) -> Self {
        self.content = Some(content);
        self
    }

    pub fn render(&self) -> Html {
        Html(Template::render(self).expect("alert template"))
    }

    fn container_classes(&self) -> String {
        let variant = match self.variant.as_str() {
            "success" => "bg-success/10 border-success/20",
            "warning" => "bg-warning/10 border-warning/20",
            "error" | "destructive" => "bg-destructive/10 border-destructive-subtle",
            _ => "bg-info/10 border-info/20",
        };
        format!("p-4 rounded-lg border {variant}")
    }

    fn icon_html(&self, class: &str) -> Html {
        let (name, color) = match self.variant.as_str() {
            "success" => ("check-circle", "success"),
            "warning" => ("alert-triangle", "warning"),
            "error" | "destructive" => ("x-circle", "destructive"),
            _ => ("info", "info"),
        };
        Icon::new(name)
            .size("sm")
            .color(color)
            .class(class)
            .render()
    }

    fn aria_role(&self) -> Option<&'static str> {
        match self.live.as_str() {
            "status" => Some("status"),
            "alert" => Some("alert"),
            _ => None,
        }
    }

    fn variant_label(&self) -> String {
        t(&format!("ds.alert.variants.{}", self.variant))
    }

    fn title_text(&self) -> Option<&str> {
        self.title.as_deref().filter(|s| !s.trim().is_empty())
    }

    fn has_title(&self) -> bool {
        self.title_text().is_some()
    }

    fn message_text(&self) -> &str {
        self.message.as_deref().unwrap_or("")
    }

    fn has_message(&self) -> bool {
        !self.message_text().trim().is_empty()
    }

    fn content_html(&self) -> Option<&Html> {
        self.content.as_ref().filter(|c| !c.is_empty())
    }

    fn has_content(&self) -> bool {
        self.content_html().is_some()
    }
}
