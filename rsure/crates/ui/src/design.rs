//! `GET /design`: every design-system component in the states Sure's Lookbook previews show, on one
//! page. Development only (`SURE_DEV_AUTOLOGIN`); a normal deployment answers 404.

use axum::{
    Router,
    extract::State,
    http::StatusCode,
    response::{Html as HtmlResponse, IntoResponse, Response},
    routing::get,
};
use chrono::{Duration, NaiveDate};
use kernel::AppState;

use crate::{
    combobox::Combobox,
    ds::{
        alert::Alert,
        button::Button,
        controls::{Segment, SegmentedControl, Tabs, Toggle, Tooltip},
        disclosure::{Disclosure, Section},
        link::Link,
        overlays::{Dialog, DialogHeader, Menu, MenuItem, Popover},
        pill::Pill,
        progress_ring::ProgressRing,
        select::{Select, SelectItem},
        simple::{
            ActionRow, Card, DetailRow, EmptyState, ExpandToggle, FilledIcon, Note, ReviewRow,
            SearchInput, SearchResult,
        },
        sparkline::Sparkline,
        table::{Column, Table},
    },
    forms::{Field, FormBuilder},
    html::{Attrs, Html, escape},
    icons::{Icon, icon},
    layouts::{Layout, Page},
    pagination::{Pagination, Pagy},
    partials::{badge, color_avatar, color_badge, progress_circle},
    period_picker::PeriodPicker,
};

/// The gallery's route; `routes()` in the crate root merges it.
pub fn router() -> Router<AppState> {
    Router::new().route("/design", get(design))
}

async fn design(State(state): State<AppState>) -> Response {
    if !state.config.dev_autologin {
        return StatusCode::NOT_FOUND.into_response();
    }
    kernel::i18n::ensure_loaded();
    let layout = Layout {
        development: true,
        ..Layout::default()
    };
    HtmlResponse(layout.blank(&Page::new(gallery()).title("Design system")).0).into_response()
}

fn section(title: &str, body: &str) -> String {
    format!(
        "<section class=\"space-y-3\" id=\"{}\"><h2 class=\"text-lg font-medium text-primary\">{}</h2><div class=\"flex flex-wrap items-start gap-4\">{body}</div></section>",
        escape(&title.to_lowercase().replace(' ', "-")),
        escape(title)
    )
}

fn join(items: impl IntoIterator<Item = Html>) -> String {
    items.into_iter().map(|h| h.0).collect()
}

/// Every component with each of its variants. Public so a test can walk it.
pub fn gallery() -> Html {
    let mut out = String::from(
        "<div class=\"mx-auto max-w-5xl space-y-10 p-8\"><h1 class=\"text-3xl font-medium text-primary\">Design system</h1>",
    );

    out.push_str(&section(
        "Alert",
        &join(
            ["info", "success", "warning", "error", "destructive"].map(|variant| {
                Alert::new()
                    .variant(variant)
                    .message(&format!("This is a {variant} alert"))
                    .render()
            }),
        ),
    ));

    let button_variants = [
        "primary",
        "secondary",
        "destructive",
        "outline",
        "outline-destructive",
        "ghost",
    ];
    out.push_str(&section(
        "Button",
        &(join(button_variants.map(|v| Button::new().text(v).variant(v).render()))
            + &join(["sm", "md", "lg"].map(|s| Button::new().text(s).size(s).render()))
            + &join([Button::new().text("With icon").icon("plus").render()])
            + &join([Button::new()
                .text("Disabled")
                .attr("disabled", "disabled")
                .render()])
            + &join(
                ["icon", "icon_inverse"]
                    .map(|v| Button::new().variant(v).icon("settings").render()),
            )),
    ));

    out.push_str(&section(
        "Link",
        &(join(button_variants.map(|v| Link::new().text(v).variant(v).href("#").render()))
            + &join([
                Link::new().text("Default link").href("#").render(),
                Link::new()
                    .variant("icon")
                    .icon("arrow-left")
                    .href("#")
                    .render(),
            ])),
    ));

    out.push_str(&section(
        "Pill",
        &(join(
            [
                "violet", "indigo", "fuchsia", "amber", "green", "gray", "red",
            ]
            .map(|tone| Pill::new().label(tone).tone(tone).render()),
        ) + &join([Pill::new()
            .tone("green")
            .dot_only()
            .title("Dot only")
            .render()])),
    ));

    out.push_str(&section(
        "Card and Note",
        &join([
            Card::new()
                .content(Html::raw("<p class=\"text-primary\">A card</p>"))
                .render(),
            Note::new()
                .title("Heads up")
                .content(Html::raw("<p>A note with a title.</p>"))
                .render(),
        ]),
    ));

    out.push_str(&section(
        "Filled icon",
        &join(
            ["default", "text", "surface", "container", "inverse"].map(|variant| {
                FilledIcon::new()
                    .variant(variant)
                    .icon("credit-card")
                    .render()
            }),
        ),
    ));

    out.push_str(&section(
        "Empty state",
        &EmptyState::new("inbox", "Nothing here yet")
            .description("Add one to get started.")
            .action(Button::new().text("Add").variant("primary").render())
            .render()
            .0,
    ));

    out.push_str(&section(
        "Progress ring",
        &join([0, 40, 100].map(|p| ProgressRing::new(p).label("Done").render())),
    ));

    out.push_str(&section(
        "Toggle",
        &join([
            Toggle::new("t1").checked(false).render(),
            Toggle::new("t2").checked(true).render(),
            Toggle::new("t3").disabled(true).render(),
        ]),
    ));

    out.push_str(&section(
        "Segmented control",
        &SegmentedControl::new()
            .aria_label("Range")
            .segment(Segment::new("Day").active().href("#"))
            .segment(Segment::new("Week").href("#"))
            .segment(Segment::new("Month").href("#"))
            .render()
            .0,
    ));

    out.push_str(&section(
        "Tabs",
        &Tabs::new("one")
            .button("one", "One")
            .button("two", "Two")
            .panel("one", Html::raw("<p class=\"p-3\">First panel</p>"))
            .panel("two", Html::raw("<p class=\"p-3\">Second panel</p>"))
            .render()
            .0,
    ));

    out.push_str(&section(
        "Tooltip",
        &Tooltip::new().text("Helpful text").icon("info").render().0,
    ));

    out.push_str(&section(
        "Disclosure",
        &join([
            Disclosure::new()
                .title("Open disclosure")
                .open(true)
                .content(Html::raw("<p class=\"p-3\">Content</p>"))
                .render(),
            Disclosure::new()
                .title("Closed disclosure")
                .content(Html::raw("<p class=\"p-3\">Content</p>"))
                .render(),
            Section::new("Section", 3)
                .content(Html::raw("<p class=\"p-3\">Rows</p>"))
                .render(),
        ]),
    ));

    out.push_str(&section(
        "Menu and popover",
        &join([
            Menu::new()
                .item(MenuItem::new("link").text("Edit").icon("pencil").href("#"))
                .item(MenuItem::new("divider"))
                .item(
                    MenuItem::new("button")
                        .text("Delete")
                        .icon("trash-2")
                        .href("#")
                        .method("delete")
                        .destructive(),
                )
                .render(),
            Popover::new()
                .variant("button")
                .custom_content(Html::raw("<p class=\"p-3\">Popover content</p>"))
                .render(),
        ]),
    ));

    out.push_str(&section(
        "Detail, review and action rows",
        &join([
            DetailRow::new("Label").value("Value").render(),
            ReviewRow::new()
                .content(Html::raw("<span>Review this</span>"))
                .render(),
            ActionRow::new().text("Do it").icon("check").render(),
        ]),
    ));

    let start = NaiveDate::from_ymd_opt(2026, 1, 1).unwrap();
    let series: Vec<(NaiveDate, f64)> = (0..30)
        .map(|i| {
            (
                start + Duration::days(i),
                100.0 + (i as f64 * 0.7).sin() * 20.0 + i as f64,
            )
        })
        .collect();
    out.push_str(&section(
        "Sparkline",
        &Sparkline::new(series, "Balance trend").render().0,
    ));

    out.push_str(&section(
        "Badges and avatars",
        &join([
            badge(Some("success"), false, "Active"),
            badge(Some("error"), true, "Failed"),
            color_avatar(Some("grocery"), "#22c55e"),
            color_badge(Some("Food"), "#3b82f6"),
            progress_circle(65.0, 12, 3, None),
        ]),
    ));

    let form = FormBuilder::new("account");
    out.push_str(&section(
        "Form fields",
        &form
            .form_with("/design", "post", &Attrs::new(), |f| {
                Html(
                    [
                        f.text_field("name", &Field::new().label("Name").placeholder("Checking")),
                        f.number_field("balance", &Field::new().label("Balance")),
                        f.date_field("opened", &Field::new().label("Opened on")),
                        f.textarea("notes", &Field::new().label("Notes")),
                        f.submit("Save"),
                    ]
                    .into_iter()
                    .map(|h| h.0)
                    .collect(),
                )
            })
            .0,
    ));

    out.push_str(&section(
        "Combobox",
        &Combobox::new(&form, "category_id", "/design/options")
            .label("Category")
            .render()
            .0,
    ));

    out.push_str(&section(
        "Pagination",
        &Pagination::new(Pagy::new(1000, 5, 20))
            .path("/design")
            .render()
            .0,
    ));

    out.push_str(&section(
        "Icons",
        &[
            "home",
            "pie-chart",
            "credit-card",
            "settings",
            "bell",
            "search",
        ]
        .iter()
        .map(|name| icon(name).0)
        .collect::<String>(),
    ));
    out.push_str(&section(
        "Icon button",
        &Icon::new("x").as_button(true).render().0,
    ));

    out.push_str(&section("Table", &tables()));
    out.push_str(&section("Select", &selects()));
    out.push_str(&section("Search", &search()));
    out.push_str(&section("Expand toggle", &expand_toggle()));
    out.push_str(&section("Period picker", &period_picker()));
    out.push_str(&section("Dialog", &dialogs()));

    out.push_str("</div>");
    Html(out)
}

/// `DS::Table` as the Lookbook shows it: on the page, inset in a card, and with a sticky header.
fn tables() -> String {
    let bills = [
        ("Rent", "Monthly", "$1,500.00", "Active"),
        ("Streaming", "Monthly", "$15.99", "Active"),
        ("Car insurance", "Every 6 months", "$412.30", "Paused"),
    ];
    type Bill = (&'static str, &'static str, &'static str, &'static str);
    let columns = |table: Table<Bill>| {
        table
            .column(Column::new("Name", |row: &Bill, _| Html::text(row.0)))
            .column(
                Column::new("Frequency", |row: &Bill, _| Html::text(row.1)).class("text-secondary"),
            )
            .column(Column::new("Amount", |row: &Bill, _| Html::text(row.2)).numeric())
            .column(Column::new("Status", |row: &Bill, _| Html::text(row.3)))
    };
    let payments: Vec<(u32, u32)> = (1..=36).map(|n| (n, 36_000 - n * 1_000)).collect();
    format!(
        "<div class=\"w-full max-w-[640px] space-y-6\">{}<div class=\"bg-container rounded-xl shadow-border-xs p-4\">{}</div>{}</div>",
        columns(Table::new(bills.to_vec()).label("Bills"))
            .render()
            .0,
        columns(Table::new(bills.to_vec()).inset().label("Bills in a card"))
            .render()
            .0,
        Table::new(payments)
            .sticky_header()
            .label("Payment schedule")
            .row_class(|payment| (payment.0 <= 6).then(|| "bg-container-inset".to_string()))
            .column(
                Column::new("#", |payment: &(u32, u32), _| Html::text(
                    &payment.0.to_string()
                ))
                .class("text-secondary tabular-nums")
            )
            .column(Column::new("Payment", |_: &(u32, u32), _| Html::text("$1,000.00")).numeric())
            .column(
                Column::new("Remaining balance", |payment: &(u32, u32), _| Html::text(
                    &format!("${}.00", payment.1)
                ))
                .numeric()
            )
            .render()
            .0,
    )
}

/// `DS::Select` in its plain, placeholder and searchable forms, and disabled.
fn selects() -> String {
    let items = || {
        vec![
            SelectItem::new("checking", "Checking"),
            SelectItem::new("savings", "Savings"),
            SelectItem::new("credit", "Credit card"),
        ]
    };
    join([
        Select::new(Some("account"), "kind", items())
            .label("Account type")
            .selected("savings")
            .render(),
        Select::new(Some("account"), "other_kind", items())
            .label("With a placeholder")
            .placeholder("Pick one")
            .render(),
        Select::new(Some("account"), "searchable_kind", items())
            .label("Searchable")
            .searchable()
            .render(),
        Select::new(Some("account"), "disabled_kind", items())
            .label("Disabled")
            .disabled()
            .render(),
    ])
}

/// `DS::SearchInput` in both variants and a `DS::SearchResult` row.
fn search() -> String {
    join([
        SearchInput::new()
            .name("q")
            .placeholder("Search")
            .aria_label("Search")
            .render(),
        SearchInput::new()
            .variant("sm")
            .name("q_small")
            .placeholder("Search (small)")
            .aria_label("Search small")
            .value("rent")
            .render(),
        SearchResult::new("#")
            .title("Rent")
            .subtitle("Transaction")
            .icon("home")
            .render(),
    ])
}

fn expand_toggle() -> String {
    ExpandToggle::new(
        "Expand all",
        "Collapse all",
        Attrs::new().data("design_expand_all", "true"),
    )
    .render()
    .0
}

/// `DS::PeriodPicker` with a preset period selected.
fn period_picker() -> String {
    let today = NaiveDate::from_ymd_opt(2026, 5, 20).expect("a valid date");
    PeriodPicker::new("last_30_days", "/design", today)
        .render()
        .0
}

/// `DS::Dialog` as a modal and as a drawer, closed: a dialog opens from its own trigger.
fn dialogs() -> String {
    let modal = Dialog::new()
        .variant("modal")
        .header(DialogHeader::new().title("Sample modal title"))
        .body(Html::raw(
            "<p>Welcome to Sure! This is some test modal content.</p>",
        ))
        .action(Button::new().text("Cancel").variant("outline"), true)
        .action(Button::new().text("Submit"), false);
    let drawer = Dialog::new()
        .variant("drawer")
        .header(DialogHeader::new().title("Drawer title"))
        .section(
            "Section 1",
            Html::raw("<div class=\"p-2\">Section 1 content</div>"),
        )
        .section(
            "Section 2",
            Html::raw("<div class=\"p-2\">Section 2 content</div>"),
        )
        .action(Button::new().text("Example action"), false);
    join([modal.render(), drawer.render()])
}
