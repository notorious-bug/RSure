//! `budgets/_picker`: the year switcher and the twelve months of a year, in the header popover and
//! on its own at `GET /budgets/picker`.

use chrono::NaiveDate;
use ui::ds::link::Link;
use ui::html::{Attrs, Html, content_tag, escape};
use ui::icons::{Icon, icon};

use crate::budget::{budget_date_valid, date_to_param};
use crate::family::FamilyInfo;
use crate::web::budget_path;

/// Sure's `Date::ABBR_MONTHNAMES`: English, whatever the locale.
const ABBR_MONTHNAMES: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// `render "budgets/picker", family:, year:`.
pub fn picker(family: &FamilyInfo, year: i32) -> Html {
    let previous_year_valid = NaiveDate::from_ymd_opt(year - 1, 12, 1)
        .is_some_and(|date| budget_date_valid(date, family));
    let previous = if previous_year_valid {
        year_link(year - 1, "chevron-left")
    } else {
        disabled_chevron("chevron-left")
    };
    let next_year_valid =
        NaiveDate::from_ymd_opt(year + 1, 1, 1).is_some_and(|date| budget_date_valid(date, family));
    let next = if next_year_valid {
        year_link(year + 1, "chevron-right")
    } else {
        disabled_chevron("chevron-right")
    };

    let mut months = String::new();
    for (index, month_name) in ABBR_MONTHNAMES.iter().enumerate() {
        let date = NaiveDate::from_ymd_opt(year, index as u32 + 1, 1);
        match date.filter(|date| budget_date_valid(*date, family)) {
            Some(date) => {
                let link = Link::new()
                    .variant("ghost")
                    .text(month_name)
                    .href(&budget_path(&date_to_param(date)))
                    .full_width()
                    .frame("_top")
                    .render();
                months.push_str(&link.0);
            }
            None => months.push_str(&format!(
                "<span class=\"px-3 py-2 text-subdued rounded-md\">{}</span>",
                escape(month_name)
            )),
        }
    }

    let header = format!(
        "<div class=\"flex items-center gap-2 justify-between\">{previous}<span class=\"w-40 text-center px-3 py-2\">{year}</span>{next}</div>"
    );
    let grid = content_tag(
        "div",
        &Attrs::new().set(
            "class",
            "grid grid-cols-3 gap-2 text-sm text-center font-medium",
        ),
        &Html(months),
    );
    let body = content_tag(
        "div",
        &Attrs::new().set("class", "p-3 space-y-4"),
        &Html(format!("{header}{}", grid.0)),
    );
    Html(format!(
        "<turbo-frame id=\"budget_picker\">{}</turbo-frame>",
        body.0
    ))
}

/// The chevron that moves the picker to another year, loading into the picker's own frame.
fn year_link(year: i32, icon_name: &str) -> String {
    format!(
        "<a href=\"/budgets/picker?year={year}\" data-turbo-frame=\"budget_picker\" class=\"p-2 flex items-center justify-center hover:bg-surface-hover rounded-md\">{}</a>",
        icon(icon_name).0
    )
}

/// The chevron of a year the picker cannot move to: a dimmed span, not a link.
fn disabled_chevron(icon_name: &str) -> String {
    format!(
        "<span class=\"p-2 flex items-center justify-center text-subdued rounded-md\">{}</span>",
        Icon::new(icon_name).color("current").render().0
    )
}
