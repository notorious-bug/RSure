//! `DS::Pill`: tinted chips and badges.

use askama::Template;

use crate::{
    html::{Html, class_names},
    i18n::{t, t_with},
    icons::Icon,
};

const TONES: [&str; 7] = [
    "violet", "indigo", "fuchsia", "amber", "green", "gray", "red",
];

/// The color names behind a tone: `(bg, bg_dark, text, text_dark, border, dot, fill)`.
pub struct Palette {
    pub bg: String,
    pub bg_dark: String,
    pub text: String,
    pub text_dark: String,
    pub border: String,
    pub dot: String,
    pub fill: String,
}

#[derive(Template, Clone, Debug)]
#[template(path = "ds/pill.html")]
pub struct Pill {
    label: String,
    tone: String,
    style: String,
    size: String,
    show_dot: bool,
    dot_only: bool,
    title: Option<String>,
    icon: Option<String>,
    marker: bool,
    custom_color: Option<String>,
    truncate: bool,
    label_testid: Option<String>,
    icon_size: String,
    mono: bool,
}

impl Default for Pill {
    fn default() -> Self {
        Self::new()
    }
}

impl Pill {
    pub fn new() -> Self {
        Pill {
            label: t("ds.pill.default_label"),
            tone: "violet".into(),
            style: "soft".into(),
            size: "sm".into(),
            show_dot: true,
            dot_only: false,
            title: None,
            icon: None,
            marker: true,
            custom_color: None,
            truncate: false,
            label_testid: None,
            icon_size: "xs".into(),
            mono: false,
        }
    }

    pub fn label(mut self, label: &str) -> Self {
        self.label = label.into();
        self
    }

    /// A palette tone or a semantic alias (`success`, `warning`, `error`, `destructive`, `info`,
    /// `neutral`); anything else is `violet`.
    pub fn tone(mut self, tone: &str) -> Self {
        let resolved = match tone {
            "success" => "green",
            "warning" => "amber",
            "error" | "destructive" => "red",
            "info" => "indigo",
            "neutral" => "gray",
            other => other,
        };
        self.tone = if TONES.contains(&resolved) {
            resolved
        } else {
            "violet"
        }
        .into();
        self
    }

    pub fn style(mut self, style: &str) -> Self {
        self.style = if matches!(style, "soft" | "filled" | "outline") {
            style
        } else {
            "soft"
        }
        .into();
        self
    }

    pub fn size(mut self, size: &str) -> Self {
        self.size = if size == "md" { "md" } else { "sm" }.into();
        self
    }

    /// The dot defaults to following `marker`; call after `marker`.
    pub fn show_dot(mut self, show: bool) -> Self {
        self.show_dot = show;
        self
    }

    pub fn dot_only(mut self) -> Self {
        self.dot_only = true;
        self
    }

    pub fn title(mut self, title: &str) -> Self {
        self.title = Some(title.into());
        self
    }

    pub fn icon(mut self, icon: &str) -> Self {
        self.icon = Some(icon.into());
        self
    }

    /// `marker: false` gives a rounded-full badge without the dot.
    pub fn marker(mut self, marker: bool) -> Self {
        self.marker = marker;
        self.show_dot = marker;
        self
    }

    pub fn custom_color(mut self, color: &str) -> Self {
        self.custom_color = Some(color.into());
        self
    }

    pub fn truncate(mut self) -> Self {
        self.truncate = true;
        self
    }

    pub fn label_testid(mut self, testid: &str) -> Self {
        self.label_testid = Some(testid.into());
        self
    }

    pub fn icon_size(mut self, size: &str) -> Self {
        self.icon_size = size.into();
        self
    }

    pub fn mono(mut self) -> Self {
        self.mono = true;
        self
    }

    pub fn render(&self) -> Html {
        Html(Template::render(self).expect("pill template"))
    }

    pub fn tone_name(&self) -> &str {
        &self.tone
    }

    pub fn palette(&self) -> Palette {
        let (name, color_name) = match self.tone.as_str() {
            "amber" => ("amber", "yellow"),
            other => (other, other),
        };
        let shade = |n: u32| format!("var(--color-{color_name}-{n})");
        let _ = name;
        let gray = color_name == "gray";
        Palette {
            bg: shade(if gray { 100 } else { 50 }),
            bg_dark: format!("var(--color-{color_name}-tint-10)"),
            text: format!("color-mix(in oklab, var(--color-{color_name}-700), black 30%)"),
            text_dark: shade(200),
            border: shade(200),
            dot: shade(500),
            fill: shade(500),
        }
    }

    fn dot_size_px(&self) -> u32 {
        if self.size == "md" { 6 } else { 5 }
    }

    fn dot_label(&self) -> String {
        match &self.title {
            Some(title) => title.clone(),
            None => t_with("ds.pill.aria_label", &[("label", &self.label)]),
        }
    }

    fn title_text(&self) -> &str {
        self.title.as_deref().unwrap_or(&self.label)
    }

    fn icon_html(&self) -> Option<Html> {
        self.icon.as_ref().map(|icon| {
            Icon::new(icon)
                .size(&self.icon_size)
                .color("current")
                .render()
        })
    }

    fn container_styles(&self) -> String {
        if let Some(c) = self.custom_color.as_deref().filter(|c| !c.is_empty()) {
            return match self.style.as_str() {
                "filled" => format!(
                    "background-color: {c}; color: var(--color-white); border-color: transparent;"
                ),
                "outline" => format!(
                    "background-color: transparent; color: {c}; border-color: color-mix(in oklab, {c} 40%, transparent);"
                ),
                _ => format!(
                    "background-color: color-mix(in oklab, {c} 10%, transparent); color: {c}; border-color: color-mix(in oklab, {c} 20%, transparent);"
                ),
            };
        }
        let p = self.palette();
        match self.style.as_str() {
            "filled" => {
                let strong = p.fill.replacen("-500)", "-700)", 1);
                format!(
                    "background-color: {strong}; color: var(--color-white); border-color: transparent;"
                )
            }
            "outline" => format!(
                "background-color: transparent; color: light-dark({}, {}); border-color: light-dark({}, color-mix(in oklab, {} 40%, transparent));",
                p.text, p.text_dark, p.border, p.dot
            ),
            _ => format!(
                "background-color: light-dark({}, {}); color: light-dark({}, {}); border-color: light-dark({}, color-mix(in oklab, {} 20%, transparent));",
                p.bg, p.bg_dark, p.text, p.text_dark, p.border, p.dot
            ),
        }
    }

    fn dot_color(&self) -> String {
        if let Some(c) = self.custom_color.as_deref().filter(|c| !c.is_empty()) {
            return c.to_string();
        }
        if self.style == "filled" {
            "rgba(255,255,255,0.85)".into()
        } else {
            self.palette().dot
        }
    }

    fn container_classes(&self) -> String {
        let md = self.size == "md";
        class_names([
            "inline-flex items-center align-middle font-medium",
            if self.truncate {
                "max-w-full min-w-0"
            } else {
                "whitespace-nowrap shrink-0"
            },
            "border leading-none",
            if self.mono { "font-mono" } else { "" },
            if self.marker {
                "rounded-md uppercase"
            } else {
                "rounded-full"
            },
            match (self.marker, md) {
                (true, true) => "px-2 py-1 text-[11px] tracking-wide gap-1",
                (true, false) => "px-1.5 py-0.5 text-[10px] tracking-wider gap-1",
                (false, true) => "px-2 py-1 text-sm gap-1.5",
                (false, false) => "px-1.5 py-0.5 text-xs gap-1",
            },
        ])
    }
}
