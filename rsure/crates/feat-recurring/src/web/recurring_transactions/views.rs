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
use ui::i18n::{t, t_with};

use super::service::{self, SeriesView};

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
    Html(format!(
        "<div class=\"space-y-4 flex flex-col\">{body}</div>"
    ))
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
    let persist_key = if income {
        "income-suggested"
    } else {
        "bills-suggested"
    };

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

/// What the picker shows: the search, the matching transactions and whether the list was capped.
pub struct PickerView {
    pub income: bool,
    pub query: String,
    pub capped: bool,
    pub entries: Vec<service::PickerEntry>,
}

/// `pick_entry.html.erb`: a search over every transaction, each row a prefill link.
pub fn pick_entry(view: &PickerView) -> Html {
    let income_param = if view.income { "&income=1" } else { "" };
    let hidden_income = if view.income {
        "<input type=\"hidden\" name=\"income\" value=\"1\" autocomplete=\"off\" />"
    } else {
        ""
    };
    let search = format!(
        "<form action=\"/recurring_transactions/new\" method=\"get\" data-turbo-frame=\"modal\"><input type=\"hidden\" name=\"picker\" value=\"1\" autocomplete=\"off\" />{hidden_income}<input type=\"search\" name=\"q\" value=\"{query}\" placeholder=\"{placeholder}\" autofocus class=\"form-field__input\" /></form>",
        query = escape(&view.query),
        placeholder = escape(&t("recurring_transactions.pick_entry.search_placeholder")),
    );
    let rows = if view.entries.is_empty() {
        format!(
            "<p class=\"text-sm text-secondary\">{}</p>",
            escape(&t_with(
                "recurring_transactions.pick_entry.no_results",
                &[("query", &view.query)],
            ))
        )
    } else {
        let mut out = String::from(
            "<div class=\"max-h-80 overflow-y-auto rounded-lg shadow-border-xs divide-y divide-subdued\">",
        );
        for entry in &view.entries {
            out.push_str(&picker_row(entry, income_param));
        }
        out.push_str("</div>");
        if view.capped {
            out.push_str(&format!(
                "<p class=\"text-xs text-secondary\">{}</p>",
                escape(&t_with(
                    "recurring_transactions.pick_entry.showing_recent",
                    &[("count", &view.entries.len())],
                ))
            ));
        }
        out
    };
    let back = format!(
        "<a href=\"/recurring_transactions/new{}\" data-turbo-frame=\"modal\" class=\"block text-sm text-secondary hover:text-primary\">{}</a>",
        if view.income { "?income=1" } else { "" },
        escape(&t("recurring_transactions.pick_entry.back")),
    );
    let body = format!("<div class=\"space-y-3\">{search}{rows}{back}</div>");
    Html(body)
}

/// `_picker_row.html.erb`: a transaction as a whole-row link into the add dialog.
fn picker_row(entry: &service::PickerEntry, income_param: &str) -> String {
    let claimed = match &entry.claimed_by {
        Some(name) => format!(
            " &middot; {}",
            escape(&t_with(
                "recurring_transactions.picker_row.claimed",
                &[("name", name)]
            ))
        ),
        None => String::new(),
    };
    let account = match &entry.account_name {
        Some(name) => format!(" &middot; {}", escape(name)),
        None => String::new(),
    };
    format!(
        "<a href=\"/recurring_transactions/new?entry_id={id}{income_param}\" data-turbo-frame=\"modal\" class=\"flex items-center justify-between gap-3 px-3 py-3 hover:bg-surface-inset\"><span class=\"min-w-0\"><span class=\"block text-sm text-primary truncate\">{name}</span><span class=\"block text-xs text-secondary truncate\">{date}{account}{claimed}</span></span><span class=\"text-sm text-primary privacy-sensitive shrink-0\">{amount}</span></a>",
        id = entry.id,
        name = escape(&entry.name),
        date = escape(&kernel::i18n::l_date(entry.date, "short_with_year")),
        amount = escape(&super::helper::money_text(&kernel::money::Money::new(
            entry.amount.abs(),
            &entry.currency,
        ))),
    )
}

/// The "start from a detected charge" strip of the add dialog (`new.html.erb`).
pub fn candidate_strip(candidates: &[service::Candidate], income: bool) -> String {
    let rows: String = candidates
        .iter()
        .map(|candidate| {
            let date = kernel::i18n::l_date(candidate.last_date, "short_with_year");
            format!(
                "<a href=\"/recurring_transactions/new?entry_id={id}{income_param}\" data-turbo-frame=\"modal\" class=\"flex items-center justify-between gap-3 px-3 py-2 hover:bg-surface-inset\"><div class=\"min-w-0\"><p class=\"text-sm text-primary truncate\">{name}</p><p class=\"text-xs text-secondary\">{meta}</p></div><p class=\"text-sm text-primary privacy-sensitive shrink-0\">{amount}</p></a>",
                id = candidate.entry_id,
                income_param = if income { "&income=1" } else { "" },
                name = escape(&candidate.name),
                meta = escape(&t_with(
                    "recurring_transactions.new.candidate_meta",
                    &[
                        ("count", &candidate.count as &dyn std::fmt::Display),
                        ("date", &date as &dyn std::fmt::Display),
                    ],
                )),
                amount = escape(&super::helper::money_text(&kernel::money::Money::new(
                    candidate.amount,
                    &candidate.currency,
                ))),
            )
        })
        .collect();
    format!(
        "<div class=\"space-y-2 mb-5\"><p class=\"text-sm font-medium text-primary\">{title}</p><div class=\"max-h-44 overflow-y-auto rounded-lg shadow-border-xs divide-y divide-subdued\">{rows}</div><p class=\"text-xs text-secondary\">{hint}</p></div>",
        title = escape(&t(if income {
            "recurring_transactions.new.start_from_income_title"
        } else {
            "recurring_transactions.new.start_from_title"
        })),
        hint = escape(&t("recurring_transactions.new.start_from_hint")),
    )
}

/// The links under the candidates: to the picker, and back to the picker from a prefilled form.
pub fn picker_links(prefilled: bool, income: bool) -> Html {
    let income_param = if income { "&income=1" } else { "" };
    if prefilled {
        return Html(format!(
            "<div class=\"mb-5 text-sm flex flex-wrap items-center gap-x-3 gap-y-1\"><a href=\"/recurring_transactions/new?picker=1{income_param}\" data-turbo-frame=\"modal\" class=\"text-primary underline\">{}</a></div>",
            escape(&t("recurring_transactions.new.pick_different")),
        ));
    }
    Html(format!(
        "<div class=\"mb-5 text-sm flex flex-wrap items-center gap-x-3 gap-y-1\"><span class=\"text-secondary\">{prompt}</span><a href=\"/recurring_transactions/new?picker=1{income_param}\" data-turbo-frame=\"modal\" class=\"text-primary underline\">{cta}</a></div>",
        prompt = escape(&t("recurring_transactions.new.search_all_prompt")),
        cta = escape(&t("recurring_transactions.new.search_all_cta")),
    ))
}
