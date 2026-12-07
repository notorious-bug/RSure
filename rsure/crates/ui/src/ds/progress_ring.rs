//! `DS::ProgressRing`.

use askama::Template;

use crate::html::{Attrs, Html};

const DEFAULT_TRACK: &str = "var(--budget-unused-fill)";

#[derive(Template, Clone, Debug)]
#[template(path = "ds/progress_ring.html")]
pub struct ProgressRing {
    percent: i64,
    size: u32,
    stroke_width: u32,
    tone: String,
    label: Option<String>,
    show_percent: bool,
    track: String,
}

impl ProgressRing {
    pub fn new(percent: i64) -> Self {
        ProgressRing {
            percent,
            size: 64,
            stroke_width: 6,
            tone: "neutral".into(),
            label: None,
            show_percent: true,
            track: DEFAULT_TRACK.into(),
        }
    }

    pub fn size(mut self, size: u32) -> Self {
        self.size = size;
        self
    }

    pub fn stroke_width(mut self, width: u32) -> Self {
        self.stroke_width = width;
        self
    }

    /// `success`, `warning`, `destructive` or `neutral`; anything else is `neutral`.
    pub fn tone(mut self, tone: &str) -> Self {
        self.tone = tone.into();
        self
    }

    /// Makes the ring a `progressbar` with this accessible name.
    pub fn label(mut self, label: &str) -> Self {
        self.label = Some(label.into());
        self
    }

    pub fn show_percent(mut self, show: bool) -> Self {
        self.show_percent = show;
        self
    }

    pub fn track(mut self, track: &str) -> Self {
        self.track = track.into();
        self
    }

    pub fn render(&self) -> Html {
        Html(Template::render(self).expect("progress ring template"))
    }

    pub fn clamped_percent(&self) -> i64 {
        self.percent.clamp(0, 100)
    }

    pub fn stroke_color(&self) -> &'static str {
        match self.tone.as_str() {
            "success" => "var(--color-success)",
            "warning" => "var(--color-warning)",
            "destructive" => "var(--color-destructive)",
            _ => "var(--color-gray-400)",
        }
    }

    fn center(&self) -> String {
        format!("{:?}", f64::from(self.size) / 2.0)
    }

    fn radius_f(&self) -> f64 {
        (f64::from(self.size) - f64::from(self.stroke_width)) / 2.0
    }

    fn radius(&self) -> String {
        format!("{:?}", self.radius_f())
    }

    pub fn circumference_f(&self) -> f64 {
        2.0 * std::f64::consts::PI * self.radius_f()
    }

    fn circumference(&self) -> String {
        format!("{:?}", self.circumference_f())
    }

    pub fn dash_offset_f(&self) -> f64 {
        self.circumference_f() * (1.0 - self.clamped_percent() as f64 / 100.0)
    }

    fn dash_offset(&self) -> String {
        format!("{:?}", self.dash_offset_f())
    }

    fn percent_font_px(&self) -> i64 {
        (f64::from(self.size) * 0.17).round() as i64
    }

    fn wrapper_aria(&self) -> Attrs {
        match &self.label {
            Some(label) if !label.trim().is_empty() => Attrs::new()
                .set("role", "progressbar")
                .aria("valuenow", self.clamped_percent())
                .aria("valuemin", 0)
                .aria("valuemax", 100)
                .aria("label", label),
            _ => Attrs::new(),
        }
    }
}
