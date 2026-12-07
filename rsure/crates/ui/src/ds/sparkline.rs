//! `DS::Sparkline`: a labelled line-with-dots chart. The component owns the geometry; the caller
//! sets the colour with a `text-*` class, which strokes and fills pick up through `currentColor`.

use chrono::NaiveDate;

use crate::html::{Html, escape};

const WIDTH: u32 = 336;
const HEIGHT: u32 = 84;
const LEFT_PAD: f64 = 10.0;
const SPAN: f64 = 316.0;
const BASELINE_Y: f64 = 62.0;
const VALUE_HEIGHT: f64 = 48.0;
const LABEL_Y: u32 = 80;

#[derive(Clone, Debug)]
pub struct Sparkline {
    series: Vec<(NaiveDate, f64)>,
    aria_label: String,
    css: String,
    label_format: String,
}

impl Sparkline {
    /// `series` is dated values in display order.
    pub fn new(series: Vec<(NaiveDate, f64)>, aria_label: &str) -> Self {
        Sparkline {
            series,
            aria_label: aria_label.into(),
            css: "w-full text-success".into(),
            label_format: "%b".into(),
        }
    }

    pub fn css(mut self, css: &str) -> Self {
        self.css = css.into();
        self
    }

    /// A strftime pattern or `date.formats` key for the labels under the points.
    pub fn label_format(mut self, format: &str) -> Self {
        self.label_format = format.into();
        self
    }

    fn x_at(&self, index: usize) -> f64 {
        LEFT_PAD + index as f64 * (SPAN / (self.series.len().saturating_sub(1).max(1) as f64))
    }

    fn peak(&self) -> f64 {
        self.series.iter().map(|(_, v)| *v).fold(1.0, f64::max)
    }

    fn points(&self) -> Vec<(f64, f64, f64)> {
        let peak = self.peak();
        self.series
            .iter()
            .enumerate()
            .map(|(i, (_, value))| {
                (
                    self.x_at(i),
                    BASELINE_Y - value / peak * VALUE_HEIGHT,
                    *value,
                )
            })
            .collect()
    }

    pub fn render(&self) -> Html {
        kernel::i18n::ensure_loaded();
        let points = self.points();
        let polyline = points
            .iter()
            .map(|(x, y, _)| format!("{x:.1},{y:.1}"))
            .collect::<Vec<_>>()
            .join(" ");
        let mut out = format!(
            "<svg viewBox=\"0 0 {WIDTH} {HEIGHT}\" class=\"{}\" role=\"img\" aria-label=\"{}\"><polyline points=\"{polyline}\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.5\" opacity=\"0.7\" />",
            escape(&self.css),
            escape(&self.aria_label)
        );
        for (x, y, value) in &points {
            let fill = if *value > 0.0 { "currentColor" } else { "none" };
            out.push_str(&format!(
                "<circle cx=\"{x:.1}\" cy=\"{y:.1}\" r=\"3\" fill=\"{fill}\" stroke=\"currentColor\" stroke-width=\"1.5\" />"
            ));
        }
        // Every other label keeps the axis readable at sparkline width.
        for (index, (date, _)) in self.series.iter().enumerate().filter(|(i, _)| i % 2 == 0) {
            out.push_str(&format!(
                "<text x=\"{:.1}\" y=\"{LABEL_Y}\" text-anchor=\"middle\" fill=\"currentColor\" opacity=\"0.5\" font-size=\"9\">{}</text>",
                self.x_at(index),
                escape(&kernel::i18n::l_date(*date, &self.label_format))
            ));
        }
        out.push_str("</svg>");
        Html(out)
    }
}
