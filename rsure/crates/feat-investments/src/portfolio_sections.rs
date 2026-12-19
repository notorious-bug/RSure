//! `Portfolio::SectionRegistry` (Sure's app/models/portfolio/section_registry.rb): the sections the
//! portfolio hub renders, in the order the user last left them.
//!
//! The ordering rule is generic over the locals a section carries, so the built-in sections can
//! be supplied by whatever builds them (they read an `InvestmentStatement`, which is not ported
//! here). A saved order mentions keys; anything it omits is appended in declaration order, a
//! repeated key renders once, and a key with no section is ignored.

use std::collections::HashSet;

/// The built-in section keys, in declaration order.
pub const KEYS: [&str; 6] = [
    "kpis",
    "performance",
    "index_chart",
    "value_chart",
    "holdings",
    "accounts",
];

/// `PortfoliosHelper#holdings_sort_link`: the link a holdings column header follows. The same
/// column flips its direction; another column opens on its natural one (names ascending, figures
/// descending).
pub fn holdings_sort_link(key: &str, active_sort: &str, active_dir: &str) -> String {
    let next_dir = if active_sort == key {
        if active_dir == "asc" { "desc" } else { "asc" }
    } else if key == "name" {
        "asc"
    } else {
        "desc"
    };
    format!("/portfolio?dir={next_dir}&sort={key}")
}

/// `PortfoliosHelper#holdings_aria_sort`: the `aria-sort` value of a column header, or None when
/// it is not the active sort (the attribute is then omitted).
pub fn holdings_aria_sort(
    key: Option<&str>,
    active_sort: &str,
    active_dir: &str,
) -> Option<&'static str> {
    let key = key?;
    if key != active_sort {
        return None;
    }
    Some(if active_dir == "asc" {
        "ascending"
    } else {
        "descending"
    })
}

/// One section: what the hub's section chrome and partial need.
#[derive(Debug, Clone, PartialEq)]
pub struct Section<L> {
    pub key: String,
    /// An i18n key.
    pub title: String,
    pub partial: String,
    pub locals: L,
    pub visible: bool,
    pub collapsible: bool,
}

/// The sections of one portfolio page.
#[derive(Debug, Clone)]
pub struct SectionRegistry<L> {
    built_in: Vec<Section<L>>,
    extra: Vec<Section<L>>,
    saved_order: Vec<String>,
}

impl<L: Clone> SectionRegistry<L> {
    /// `extra` are appended after the built-ins, in the order given.
    pub fn new(built_in: Vec<Section<L>>, saved_order: &[String], extra: Vec<Section<L>>) -> Self {
        Self {
            built_in,
            extra,
            saved_order: saved_order.to_vec(),
        }
    }

    /// `#sections`: the saved order first (each key once, first match wins), then every section
    /// the saved order does not mention, in declaration order.
    pub fn sections(&self) -> Vec<Section<L>> {
        let all: Vec<&Section<L>> = self.built_in.iter().chain(self.extra.iter()).collect();

        let mut seen: HashSet<&str> = HashSet::new();
        let mut ordered: Vec<Section<L>> = Vec::new();
        for key in &self.saved_order {
            if !seen.insert(key.as_str()) {
                continue;
            }
            if let Some(section) = all.iter().find(|s| s.key == *key) {
                ordered.push((*section).clone());
            }
        }

        let placed: HashSet<&str> = ordered.iter().map(|s| s.key.as_str()).collect();
        let rest: Vec<Section<L>> = all
            .iter()
            .filter(|s| !placed.contains(s.key.as_str()))
            .map(|s| (*s).clone())
            .collect();
        ordered.extend(rest);
        ordered
    }
}
