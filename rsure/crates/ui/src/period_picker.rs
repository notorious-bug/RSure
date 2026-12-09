//! `UI::PeriodPicker`: the time-range menu shared by the dashboard and account charts. One
//! `menuitemradio` link per period, carrying `?period=<key>` plus any extra params, and a trailing
//! checked row for a custom range so the list always has exactly one selection.
//!
//! `url` must be a path without a query string; pass query state through `extra_params`.

use kernel::period::Period;

use crate::{
    ds::overlays::{Menu, MenuItem, Trigger},
    html::{Attrs, Html, escape, to_query},
    i18n::t_with,
    icons::Icon,
};

/// What the picker marks as selected: a preset key, or a `Period` (which may be a custom range).
#[derive(Clone, Debug)]
pub enum Selected {
    Key(String),
    Period(Period),
}

impl From<&str> for Selected {
    fn from(key: &str) -> Self {
        Selected::Key(key.into())
    }
}

impl From<Period> for Selected {
    fn from(period: Period) -> Self {
        Selected::Period(period)
    }
}

type Params = Vec<(String, String)>;

#[derive(Clone, Debug)]
pub struct PeriodPicker {
    selected: Selected,
    url: String,
    today: chrono::NaiveDate,
    frame: Option<String>,
    extra_params: Params,
    custom_extra_params: Option<Params>,
    placement: String,
    options: Option<Vec<(String, String)>>,
}

impl PeriodPicker {
    /// `today` is the family's date (`kernel::period::today_in`), used to label a custom range.
    pub fn new(selected: impl Into<Selected>, url: &str, today: chrono::NaiveDate) -> Self {
        PeriodPicker {
            selected: selected.into(),
            url: url.into(),
            today,
            frame: None,
            extra_params: Vec::new(),
            custom_extra_params: None,
            placement: "bottom-end".into(),
            options: None,
        }
    }

    /// The Turbo Frame the links re-render; without one they are normal visits.
    pub fn frame(mut self, frame: &str) -> Self {
        self.frame = Some(frame.into());
        self
    }

    pub fn extra_param(mut self, key: &str, value: impl std::fmt::Display) -> Self {
        self.extra_params.push((key.into(), value.to_string()));
        self
    }

    /// Replaces the extra params on every preset link with owned pairs (nested params such as
    /// `q[categories][]` are built at run time).
    pub fn extra_params_owned(mut self, params: Params) -> Self {
        self.extra_params = params;
        self
    }

    /// Replaces the extra params on the custom row with owned pairs, as
    /// [`custom_extra_params`](Self::custom_extra_params) does with static ones.
    pub fn custom_extra_params_owned(mut self, params: Params) -> Self {
        self.custom_extra_params = Some(params);
        self
    }

    /// Replaces the extra params on the custom row only.
    pub fn custom_extra_params(mut self, params: &[(&str, &str)]) -> Self {
        self.custom_extra_params = Some(
            params
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        );
        self
    }

    pub fn placement(mut self, placement: &str) -> Self {
        self.placement = placement.into();
        self
    }

    /// Narrows the menu to `(key, label)` pairs, for a chart with its own timescales.
    pub fn options(mut self, options: &[(&str, &str)]) -> Self {
        self.options = Some(
            options
                .iter()
                .map(|(k, l)| (k.to_string(), l.to_string()))
                .collect(),
        );
        self
    }

    fn selected_key(&self) -> String {
        match &self.selected {
            Selected::Key(key) => key.clone(),
            Selected::Period(period) => period.key().unwrap_or("").to_string(),
        }
    }

    fn selected_period(&self) -> Option<Period> {
        match &self.selected {
            Selected::Period(period) => Some(period.clone()),
            Selected::Key(key) => {
                Some(Period::from_key(key, self.today).unwrap_or_else(|_| {
                    Period::from_key("last_30_days", self.today).expect("preset")
                }))
            }
        }
    }

    fn custom_selected(&self) -> bool {
        matches!(&self.selected, Selected::Period(p) if p.key().is_none())
    }

    fn custom_row(&self) -> bool {
        self.options.is_none() && self.custom_selected()
    }

    fn selected_label(&self) -> String {
        let key = self.selected_key();
        if let Some(label) = self
            .options
            .as_ref()
            .and_then(|o| o.iter().find(|(k, _)| *k == key))
            .map(|(_, l)| l.clone())
        {
            return label;
        }
        let period = self.selected_period().expect("period");
        if self.custom_selected() {
            period.label_range(self.today)
        } else {
            period.label_short()
        }
    }

    fn items(&self) -> Vec<(String, String)> {
        self.options.clone().unwrap_or_else(Period::key_options)
    }

    fn href_for(&self, key: &str) -> String {
        let mut params = self.extra_params.clone();
        params.push(("period".into(), key.into()));
        format!("{}?{}", self.url, to_query(&params))
    }

    fn custom_href(&self, period: &Period) -> String {
        let mut params = self
            .custom_extra_params
            .clone()
            .unwrap_or_else(|| self.extra_params.clone());
        params.push(("start_date".into(), period.start_date().to_string()));
        params.push(("end_date".into(), period.end_date().to_string()));
        format!("{}?{}", self.url, to_query(&params))
    }

    /// A pick that changes the range advances the URL; re-picking the checked row replaces it.
    fn turbo_action(selected: bool) -> &'static str {
        if selected { "replace" } else { "advance" }
    }

    fn item(&self, text: &str, href: &str, selected: bool) -> MenuItem {
        let mut item = MenuItem::new("link")
            .text(text)
            .href(href)
            .selected(selected)
            .data("turbo_action", Self::turbo_action(selected));
        if let Some(frame) = &self.frame {
            item = item.frame(frame);
        }
        item
    }

    pub fn render(&self) -> Html {
        let label = self.selected_label();
        let aria = t_with("UI.period_picker.aria_label", &[("period", &label)]);
        let trigger = Trigger::Custom {
            attrs: Attrs::new()
                .set("type", "button")
                .set("class", "inline-flex items-center gap-1.5 bg-container border border-secondary font-medium rounded-lg pl-3 pr-2 py-2 text-sm cursor-pointer text-primary hover:bg-container-inset-hover focus:outline-hidden focus:ring-0")
                .aria("label", aria),
            content: Html(format!(
                "<span class=\"whitespace-nowrap\">{}</span>{}",
                escape(&label),
                Icon::new("chevron-down").size("sm").render()
            )),
        };
        let selected_key = self.selected_key();
        let mut menu = Menu::new()
            .variant("button")
            .placement(&self.placement)
            .button(trigger);
        for (key, text) in self.items() {
            let selected = key == selected_key;
            menu = menu.item(self.item(&text, &self.href_for(&key), selected));
        }
        if self.custom_row() {
            let period = self.selected_period().expect("period");
            menu = menu.item(self.item(&period.label_short(), &self.custom_href(&period), true));
        }
        menu.render()
    }
}
