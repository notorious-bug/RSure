//! `DS::Table` and its columns.

use super::simple::opts_setters;
use crate::html::{Attrs, Html, class_names, content_tag, escape};

type Cell<R> = Box<dyn Fn(&R, usize) -> Html>;

pub struct Column<R> {
    header: String,
    cell: Cell<R>,
    align: String,
    numeric: bool,
    row_header: bool,
    class: Option<String>,
    aria_sort: Option<String>,
    hide_below: Option<String>,
}

impl<R> Column<R> {
    /// A column whose cells come from `cell(row, index)`. Cell text is not escaped, so return
    /// `Html::text(..)` for plain values.
    pub fn new(header: &str, cell: impl Fn(&R, usize) -> Html + 'static) -> Self {
        Column {
            header: header.into(),
            cell: Box::new(cell),
            align: "left".into(),
            numeric: false,
            row_header: false,
            class: None,
            aria_sort: None,
            hide_below: None,
        }
    }

    /// `left` or `right`; anything else is `left`.
    pub fn align(mut self, align: &str) -> Self {
        self.align = align.into();
        self
    }

    /// Right-aligned, with tabular digits.
    pub fn numeric(mut self) -> Self {
        self.numeric = true;
        self
    }

    /// Renders body cells as `<th scope="row">`.
    pub fn row_header(mut self) -> Self {
        self.row_header = true;
        self
    }

    /// Class for body cells only.
    pub fn class(mut self, class: &str) -> Self {
        self.class = Some(class.into());
        self
    }

    pub fn aria_sort(mut self, sort: &str) -> Self {
        self.aria_sort = Some(sort.into());
        self
    }

    /// `sm`, `md` or `lg`: hidden below that container size. Panics on another size.
    pub fn hide_below(mut self, size: &str) -> Self {
        assert!(
            ["sm", "md", "lg"].contains(&size),
            "hide_below: key not found: {size:?}"
        );
        self.hide_below = Some(size.into());
        self
    }

    fn alignment_classes(&self) -> String {
        class_names([
            if self.numeric || self.align == "right" {
                "text-right"
            } else {
                "text-left"
            },
            if self.numeric {
                "tabular-nums whitespace-nowrap"
            } else {
                ""
            },
        ])
    }

    fn visibility(&self) -> &'static str {
        match self.hide_below.as_deref() {
            Some("sm") => "hidden @sm:table-cell",
            Some("md") => "hidden @md:table-cell",
            Some("lg") => "hidden @lg:table-cell",
            _ => "",
        }
    }

    fn header_html(&self, sticky: bool, inset: bool) -> String {
        let class = class_names([
            "px-4 py-3 border-b border-divider text-xs uppercase font-medium text-secondary",
            &self.alignment_classes(),
            self.visibility(),
            if sticky { "sticky top-0 z-10" } else { "" },
            if inset {
                "bg-container-inset"
            } else if sticky {
                "bg-container"
            } else {
                ""
            },
        ]);
        let attrs = Attrs::new()
            .set("scope", "col")
            .set_opt("aria-sort", self.aria_sort.as_ref())
            .set("class", class);
        content_tag("th", &attrs, &Html::text(&self.header)).0
    }

    fn cell_html(&self, row: &R, index: usize) -> String {
        let class = class_names([
            "px-4 py-3",
            if index > 0 {
                "border-t border-subdued"
            } else {
                ""
            },
            if self.row_header { "font-medium" } else { "" },
            &self.alignment_classes(),
            self.visibility(),
            self.class.as_deref().unwrap_or(""),
        ]);
        let mut attrs = Attrs::new();
        if self.row_header {
            attrs = attrs.set("scope", "row");
        }
        let attrs = attrs.set("class", class);
        content_tag(
            if self.row_header { "th" } else { "td" },
            &attrs,
            &(self.cell)(row, index),
        )
        .0
    }
}

type RowClass<R> = Box<dyn Fn(&R) -> Option<String>>;
type RowOpts<R> = Box<dyn Fn(&R) -> Attrs>;
type RowDetail<R> = Box<dyn Fn(&R) -> Option<Html>>;

pub struct Table<R> {
    rows: Vec<R>,
    columns: Vec<Column<R>>,
    inset: bool,
    sticky_header: bool,
    label: Option<String>,
    row_class: Option<RowClass<R>>,
    row_opts: Option<RowOpts<R>>,
    row_detail: Option<RowDetail<R>>,
    opts: Attrs,
}

impl<R> Table<R> {
    pub fn new(rows: Vec<R>) -> Self {
        Table {
            rows,
            columns: Vec::new(),
            inset: false,
            sticky_header: false,
            label: None,
            row_class: None,
            row_opts: None,
            row_detail: None,
            opts: Attrs::new(),
        }
    }

    opts_setters!();

    pub fn column(mut self, column: Column<R>) -> Self {
        self.columns.push(column);
        self
    }

    pub fn inset(mut self) -> Self {
        self.inset = true;
        self
    }

    pub fn sticky_header(mut self) -> Self {
        self.sticky_header = true;
        self
    }

    /// Makes the scroll area a named, focusable region.
    pub fn label(mut self, label: &str) -> Self {
        self.label = Some(label.into());
        self
    }

    pub fn row_class(mut self, f: impl Fn(&R) -> Option<String> + 'static) -> Self {
        self.row_class = Some(Box::new(f));
        self
    }

    pub fn row_opts(mut self, f: impl Fn(&R) -> Attrs + 'static) -> Self {
        self.row_opts = Some(Box::new(f));
        self
    }

    /// A hidden detail row after each row the function answers for. Needs an `id` and panics
    /// without one, or when it contains whitespace.
    pub fn row_detail(mut self, f: impl Fn(&R) -> Option<Html> + 'static) -> Self {
        self.row_detail = Some(Box::new(f));
        self
    }

    /// The id of the detail row after row `index`, for a toggle's `aria-controls`.
    pub fn row_detail_id(&self, index: usize) -> String {
        format!("{}-detail-{index}", self.opts.get("id").unwrap_or(""))
    }

    pub fn render(&self) -> Html {
        if self.row_detail.is_some() {
            let id = self.opts.get("id").unwrap_or("");
            assert!(
                !id.is_empty(),
                "DS::Table needs an id: when given row_detail"
            );
            assert!(
                !id.chars().any(char::is_whitespace),
                "DS::Table's id must not contain whitespace when given row_detail"
            );
        }
        let mut head = String::new();
        for column in &self.columns {
            head.push_str(&column.header_html(self.sticky_header, self.inset));
        }
        let mut body = String::new();
        for (index, row) in self.rows.iter().enumerate() {
            let class = self
                .row_class
                .as_ref()
                .and_then(|f| f(row))
                .filter(|c| !c.is_empty());
            let mut attrs = Attrs::new();
            if let Some(class) = class {
                attrs = attrs.set("class", class);
            }
            if let Some(f) = &self.row_opts {
                attrs = attrs.merge(f(row));
            }
            let mut cells = String::new();
            for column in &self.columns {
                cells.push_str(&column.cell_html(row, index));
            }
            body.push_str(&content_tag("tr", &attrs, &Html(cells)).0);
            if let Some(detail) = self
                .row_detail
                .as_ref()
                .and_then(|f| f(row))
                .filter(|d| !d.is_empty())
            {
                body.push_str(&format!(
                    "<tr id=\"{}\" hidden><td colspan=\"{}\" class=\"px-4 pb-4\">{}</td></tr>",
                    escape(&self.row_detail_id(index)),
                    self.columns.len(),
                    detail
                ));
            }
        }
        let table = format!(
            "<table class=\"w-full border-separate border-spacing-0 text-sm text-primary\"><thead><tr>{head}</tr></thead><tbody>{body}</tbody></table>"
        );
        let mut scroll = Attrs::new().set(
            "class",
            class_names([
                "table-scroll shadow-border-xs",
                if self.inset {
                    "rounded-lg"
                } else {
                    "rounded-xl"
                },
                if self.sticky_header {
                    "max-h-128 overflow-y-auto"
                } else {
                    ""
                },
                if self.label.is_some() {
                    "focus-ring"
                } else {
                    ""
                },
            ]),
        );
        scroll = scroll.set("style", "--table-scroll-bg: var(--color-container)");
        if let Some(label) = &self.label {
            scroll = scroll
                .set("role", "region")
                .set("tabindex", "0")
                .aria("label", label);
        }
        let outer_class = class_names([
            if self.inset {
                "rounded-xl bg-container-inset p-1"
            } else {
                ""
            },
            self.opts.get("class").unwrap_or(""),
        ]);
        let outer = Attrs::new().set("class", outer_class);
        let outer = outer.merge(self.opts.except("class"));
        content_tag("div", &outer, &content_tag("div", &scroll, &Html(table)))
    }
}
