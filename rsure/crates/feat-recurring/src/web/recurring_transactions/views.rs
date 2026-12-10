//! The recurring-transactions views, ported from `app/views/recurring_transactions/`: the settings
//! page (`index`) and its suggestion strips (`_suggested_series`). Markup, ids and `data-*`
//! attributes follow the ERB so the copied Stimulus controllers apply unchanged.

use ui::ds::alert::Alert;
use ui::ds::disclosure::Section;
use ui::ds::link::Link;
use ui::ds::overlays::{Menu, MenuItem};
use ui::ds::simple::ReviewRow;
use ui::forms::FormBuilder;
use ui::html::{Attrs, Html, content_tag, escape};
use ui::i18n::t;

use super::service::SeriesView;

/// What the settings page shows, already read from the database.
pub struct IndexView {
    /// `@family.recurring_transactions_disabled?`.
    pub disabled: bool,
    /// `preview_features_enabled?` for the current user.
    pub preview: bool,
    /// `@suggested_bills`, detected bills not yet confirmed, soonest first.
    pub suggested_bills: Vec<SeriesView>,
    /// `@suggested_income`, detected deposits not yet confirmed, soonest first.
    pub suggested_income: Vec<SeriesView>,
}

/// `content_for :page_actions`: the cleanup menu and the identify link, hidden when the family has
/// switched the feature off.
pub fn page_actions(disabled: bool) -> Option<Html> {
    if disabled {
        return None;
    }
    let menu = Menu::new().item(
        MenuItem::new("button")
            .text(&t("recurring_transactions.cleanup_stale"))
            .href("/recurring_transactions/cleanup")
            .method("post")
            .icon("trash-2"),
    );
    let identify = Link::new()
        .text(&t("recurring_transactions.identify_patterns"))
        .icon("search")
        .variant("outline")
        .href("/recurring_transactions/identify")
        .method("post")
        .render();
    Some(Html(format!("{}{}", menu.render().0, identify.0)))
}

/// `index.html.erb`.
pub fn index(view: &IndexView) -> Html {
    let mut body = String::new();
    body.push_str(&settings_toggle(view.disabled).0);
    if !view.disabled {
        body.push_str(&info_alert().0);
        if !view.suggested_bills.is_empty() {
            body.push_str(&suggested_series(&view.suggested_bills, false).0);
        }
        if !view.suggested_income.is_empty() {
            body.push_str(&suggested_series(&view.suggested_income, true).0);
        }
        if view.preview {
            body.push_str(&manage_card().0);
        }
    }
    Html(format!("<div class=\"space-y-4 flex flex-col\">{body}</div>"))
}

/// The "enable" card: the family's recurring toggle, auto-submitted.
fn settings_toggle(disabled: bool) -> Html {
    let toggle = ui::ds::controls::Toggle::new("recurring_transactions_enabled")
        .name("toggle_display")
        .checked(!disabled)
        .render();
    let form = FormBuilder::bare().form_with(
        "/recurring_transactions/update_settings",
        "patch",
        &Attrs::new()
            .data("turbo_frame", "_top")
            .data("controller", "auto-submit-form"),
        |_| {
            Html(format!(
                "<input type=\"hidden\" name=\"recurring_transactions_disabled\" value=\"{}\" autocomplete=\"off\" />{}",
                if disabled { "false" } else { "true" },
                toggle.0.replace(
                    "<input",
                    "<input data-auto-submit-form-target=\"auto\"",
                )
            ))
        },
    );
    Html(format!(
        "<div class=\"bg-container rounded-xl shadow-border-xs p-4\"><div class=\"flex items-center justify-between\"><div><p class=\"text-sm font-medium text-primary\">{}</p><p class=\"text-xs text-secondary\">{}</p></div>{}</div></div>",
        escape(&t("recurring_transactions.settings.enable_label")),
        escape(&t("recurring_transactions.settings.enable_description")),
        form.0,
    ))
}

/// The alert that explains what detection does. Sure's `info.triggers` is a YAML list, which
/// `kernel::i18n` cannot read yet, so the `<li>` items are not rendered (see the port report).
fn info_alert() -> Html {
    let content = format!(
        "<p>{}</p><p>{}</p><ul class=\"list-disc list-inside space-y-0.5\"></ul>",
        escape(&t("recurring_transactions.info.manual_description")),
        escape(&t("recurring_transactions.info.automatic_description")),
    );
    Alert::new()
        .title(&t("recurring_transactions.info.title"))
        .variant("info")
        .content(Html(content))
        .render()
}

/// `_suggested_series.html.erb`: the detected series awaiting a confirm or dismiss, collapsible.
pub fn suggested_series(suggested: &[SeriesView], income: bool) -> Html {
    let (title_key, confirm_key, dismiss_key) = if income {
        (
            "recurring_transactions.suggested_income.title",
            "recurring_transactions.suggested_income.confirm",
            "recurring_transactions.suggested_income.dismiss",
        )
    } else {
        (
            "recurring_transactions.suggested.title",
            "recurring_transactions.suggested.confirm",
            "recurring_transactions.suggested.dismiss",
        )
    };
    let persist_key = if income { "income-suggested" } else { "bills-suggested" };

    let rows: String = suggested
        .iter()
        .map(|suggestion| {
            let id = suggestion.row.id;
            let actions = format!(
                "{}{}",
                Link::new()
                    .text(&t(confirm_key))
                    .variant("primary")
                    .href(&format!("/recurring_transactions/{id}/confirm"))
                    .method("post")
                    .render()
                    .0,
                Link::new()
                    .text(&t(dismiss_key))
                    .variant("ghost")
                    .href(&format!("/recurring_transactions/{id}/dismiss"))
                    .method("post")
                    .render()
                    .0,
            );
            let content = format!(
                "<p class=\"text-sm font-medium text-primary @md:truncate\">{}</p><p class=\"text-xs text-secondary\"><span class=\"privacy-sensitive\">{}</span> &middot; {} &middot; {}</p>",
                escape(&suggestion.display_name),
                escape(&suggestion.amount_text),
                escape(&suggestion.frequency),
                escape(&t_count(
                    "recurring_transactions.suggested.seen_count",
                    suggestion.row.occurrence_count,
                )),
            );
            ReviewRow::new()
                .content(Html(content))
                .actions(Html(actions))
                .render()
                .0
        })
        .collect();

    Section::new(&t(title_key), suggested.len())
        .collapsible(true)
        .persist_key(persist_key)
        .aside(content_tag(
            "p",
            &Attrs::new().set("class", "text-xs text-subdued group-open:hidden"),
            &Html::text(t("recurring_transactions.suggested.collapsed_hint")),
        ))
        .content(Html(rows))
        .render()
}

/// The strip that leads into the Bills workspace (`manage` card), for opted-in users.
fn manage_card() -> Html {
    let cta = Link::new()
        .text(&t("recurring_transactions.manage.cta"))
        .icon("receipt")
        .variant("outline")
        .href("/bills?view=all")
        .render();
    Html(format!(
        "<div class=\"bg-container rounded-xl shadow-border-xs p-4 flex items-center justify-between gap-4\"><div><p class=\"text-sm font-medium text-primary\">{}</p><p class=\"text-xs text-secondary\">{}</p></div>{}</div>",
        escape(&t("recurring_transactions.manage.title")),
        escape(&t("recurring_transactions.manage.description")),
        cta.0,
    ))
}

/// `t(key, count:)` for the one-count keys the strips show.
fn t_count(key: &str, count: i32) -> String {
    ui::i18n::t_with(key, &[("count", &count)])
}
