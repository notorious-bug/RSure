//! Pagy's page arithmetic and series, `PaginationHelper`, and the `shared/_pagination` bar.

use crate::{
    html::{Html, class_names, escape, to_query},
    icons::icon,
};

/// One slot of a page series.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot {
    Page(u32),
    /// The current page (Pagy marks it by making it a String).
    Current(u32),
    Gap,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pagy {
    pub count: u64,
    pub page: u32,
    pub limit: u32,
}

impl Pagy {
    pub fn new(count: u64, page: u32, limit: u32) -> Self {
        let mut pagy = Pagy {
            count,
            page,
            limit: limit.max(1),
        };
        pagy.page = page.clamp(1, pagy.last());
        pagy
    }

    pub fn last(&self) -> u32 {
        (self.count.div_ceil(self.limit as u64) as u32).max(1)
    }

    pub fn prev(&self) -> Option<u32> {
        (self.page > 1).then(|| self.page - 1)
    }

    pub fn next(&self) -> Option<u32> {
        (self.page < self.last()).then(|| self.page + 1)
    }

    /// Pagy's default series (size 7): every page when there are at most seven, otherwise the
    /// first and last page, the current page with its neighbours, and gaps between.
    pub fn series(&self) -> Vec<Slot> {
        let (last, page) = (self.last(), self.page);
        let mark = |n: u32| {
            if n == page {
                Slot::Current(n)
            } else {
                Slot::Page(n)
            }
        };
        if last <= 7 {
            return (1..=last).map(mark).collect();
        }
        let mut out = Vec::new();
        if page <= 4 {
            out.extend((1..=5).map(mark));
            out.push(Slot::Gap);
            out.push(mark(last));
        } else if last - page <= 3 {
            out.push(mark(1));
            out.push(Slot::Gap);
            out.extend((last - 4..=last).map(mark));
        } else {
            out.push(mark(1));
            out.push(Slot::Gap);
            out.extend((page - 1..=page + 1).map(mark));
            out.push(Slot::Gap);
            out.push(mark(last));
        }
        out
    }
}

/// How a slot of the series is shown on a phone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MobileState {
    Visible,
    DesktopOnly,
    /// Hidden below `sm`, with a mobile-only "..." standing in for the run starting here.
    Collapsed,
}

/// Below this many slots the collection itself has that few pages, so nothing is hidden.
const SHORT_SERIES_LENGTH: usize = 5;

/// `PaginationHelper#pagination_mobile_plan`: keeps the first, last and current page and Pagy's
/// own gaps, and gives each dropped run an ellipsis of its own unless a gap already borders it.
pub fn pagination_mobile_plan(series: &[Slot]) -> Vec<MobileState> {
    if series.len() <= SHORT_SERIES_LENGTH {
        return vec![MobileState::Visible; series.len()];
    }
    let last = series.len() - 1;
    let mut plan: Vec<MobileState> = series
        .iter()
        .enumerate()
        .map(|(i, slot)| {
            let keep = matches!(slot, Slot::Gap | Slot::Current(_)) || i == 0 || i == last;
            if keep {
                MobileState::Visible
            } else {
                MobileState::DesktopOnly
            }
        })
        .collect();
    // Runs are read off `dropped`, not `plan`, which changes as heads are promoted.
    let dropped: Vec<bool> = plan
        .iter()
        .map(|s| *s == MobileState::DesktopOnly)
        .collect();
    for index in 0..plan.len() {
        if !dropped[index] || (index > 0 && dropped[index - 1]) {
            continue;
        }
        let mut run_end = index;
        while dropped.get(run_end + 1).copied().unwrap_or(false) {
            run_end += 1;
        }
        let before = (index > 0).then(|| series[index - 1]);
        let after = series.get(run_end + 1).copied();
        if before != Some(Slot::Gap) && after != Some(Slot::Gap) {
            plan[index] = MobileState::Collapsed;
        }
    }
    plan
}

/// The pagination bar. `path` and `params` build each link (`?page=N` is added).
#[derive(Clone, Debug)]
pub struct Pagination {
    pagy: Pagy,
    path: String,
    params: Vec<(String, String)>,
}

impl Pagination {
    pub fn new(pagy: Pagy) -> Self {
        Pagination {
            pagy,
            path: String::new(),
            params: Vec::new(),
        }
    }

    /// The path the links point at; empty keeps them relative (`?page=2`).
    pub fn path(mut self, path: &str) -> Self {
        self.path = path.into();
        self
    }

    /// Other query parameters to keep on every link.
    pub fn param(mut self, key: &str, value: impl std::fmt::Display) -> Self {
        self.params.push((key.into(), value.to_string()));
        self
    }

    fn url_for(&self, page: u32) -> String {
        let mut params = self.params.clone();
        params.push(("page".into(), page.to_string()));
        format!("{}?{}", self.path, to_query(&params))
    }

    fn link(&self, page: u32, class: &str, content: &str) -> String {
        format!(
            "<a data-turbo-frame=\"_top\" class=\"{}\" href=\"{}\">{content}</a>",
            escape(class),
            escape(&self.url_for(page))
        )
    }

    fn chevron(&self, target: Option<u32>, name: &str) -> String {
        match target {
            Some(page) => self.link(
                page,
                "inline-flex items-center p-2 text-sm font-medium text-secondary hover:border-secondary hover:text-secondary",
                &icon(name).0,
            ),
            None => format!(
                "<div class=\"inline-flex items-center p-2 text-sm font-medium hover:border-secondary\">{}</div>",
                icon(name)
            ),
        }
    }

    pub fn render(&self) -> Html {
        let series = self.pagy.series();
        let plan = pagination_mobile_plan(&series);
        let mut slots = String::new();
        for (slot, state) in series.iter().zip(&plan) {
            if *state == MobileState::Collapsed {
                slots.push_str("<span class=\"inline-flex sm:hidden shrink-0 items-center px-2 py-1 text-sm font-medium text-secondary\" aria-hidden=\"true\">...</span>");
            }
            match slot {
                Slot::Page(n) => {
                    let class = class_names([
                        "rounded-md px-2 py-1 shrink-0 items-center text-sm font-medium text-secondary hover:border-secondary hover:text-secondary",
                        if *state == MobileState::Visible { "inline-flex" } else { "hidden sm:inline-flex" },
                    ]);
                    slots.push_str(&self.link(*n, &class, &n.to_string()));
                }
                Slot::Current(n) => slots.push_str(&self.link(
                    *n,
                    "rounded-md px-2 py-1 bg-container border border-secondary shadow-xs inline-flex shrink-0 items-center text-sm font-medium text-primary",
                    &n.to_string(),
                )),
                Slot::Gap => slots.push_str("<span class=\"inline-flex shrink-0 items-center px-2 py-1 text-sm font-medium text-secondary\">...</span>"),
            }
        }
        let per_page: String = ["10", "20", "30", "50", "100"]
            .iter()
            .map(|n| {
                let selected = if n.parse::<u32>().ok() == Some(self.pagy.limit) {
                    " selected=\"selected\""
                } else {
                    ""
                };
                format!("<option{selected} value=\"{n}\">{n}</option>")
            })
            .collect();
        Html(format!(
            "<nav class=\"flex w-full items-center justify-between\"><div class=\"flex min-w-0 items-center gap-1 mr-3\"><div>{prev}</div><div class=\"rounded-xl p-1 bg-container-inset flex items-center flex-nowrap overflow-x-auto max-w-full\">{slots}</div><div>{next}</div></div><div class=\"flex items-center gap-4\"><select name=\"per_page\" id=\"per_page\" data-controller=\"selectable-link\" class=\"py-1.5 pr-8 text-sm text-primary font-medium bg-container-inset border border-secondary rounded-lg focus:border-secondary focus:ring-secondary focus-visible:ring-secondary\">{per_page}</select></div></nav>",
            prev = self.chevron(self.pagy.prev(), "chevron-left"),
            next = self.chevron(self.pagy.next(), "chevron-right"),
        ))
    }
}
