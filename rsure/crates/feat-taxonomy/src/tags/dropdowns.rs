//! The tag dropdown of a transaction row (Sure's `Tag::DropdownsController` and `tag/dropdowns`):
//! the family's tags, each a button that toggles the tag on the transaction.

use std::collections::HashMap;

use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use kernel::AppState;
use kernel::auth::CurrentUser;
use kernel::models::Tag;
use ui::ds::pill::Pill;
use ui::forms::FormBuilder;
use ui::html::{Attrs, Html, content_tag, escape, hidden_field_tag, link_to};
use ui::i18n::t;
use ui::icons::{Icon, icon};
use ui::layouts::Page;
use ui::shared::ruler;
use uuid::Uuid;

use super::views;
use crate::http::{self, Shell};
use crate::models::tag as tag_model;

/// `Tag::DropdownsController#show`: the dropdown of the transaction behind the entry in
/// `entry_id`. An entry of another family is not found.
pub async fn show(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Response, kernel::AppError> {
    let Some(entry_id) = params
        .get("entry_id")
        .and_then(|value| Uuid::parse_str(value).ok())
    else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let family = current.family.id;
    let transaction: Option<Option<Uuid>> = sqlx::query_scalar(
        "SELECT e.entryable_id FROM entries e JOIN accounts a ON a.id = e.account_id \
         WHERE e.id = $1 AND a.family_id = $2 AND e.entryable_type = 'Transaction'",
    )
    .bind(entry_id)
    .bind(family)
    .fetch_optional(&state.db)
    .await?;
    let Some(Some(transaction_id)) = transaction else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let tags = tag_model::list(&state.db, family).await?;
    let selected: Vec<Uuid> = sqlx::query_scalar(
        "SELECT tag_id FROM taggings WHERE taggable_type = 'Transaction' AND taggable_id = $1",
    )
    .bind(transaction_id)
    .fetch_all(&state.db)
    .await?;

    let page = Page::new(body(entry_id, &tags, &selected));
    Ok(http::page(
        &state,
        &current,
        &headers,
        "/tag/dropdown",
        Shell::Application,
        page,
        StatusCode::OK,
    )
    .await)
}

/// `tag/dropdowns/show.html.erb`, inside the `tag_dropdown` frame.
fn body(entry_id: Uuid, tags: &[Tag], selected: &[Uuid]) -> Html {
    let search = t("tag.dropdowns.show.search_placeholder");
    let input = format!(
        "<input placeholder=\"{search}\" autocomplete=\"nope\" type=\"search\" role=\"combobox\" aria-label=\"{search}\" aria-expanded=\"false\" aria-autocomplete=\"list\" class=\"bg-container placeholder:text-sm placeholder:text-secondary font-normal h-10 relative pl-10 w-full border-none rounded-lg focus:outline-hidden focus:ring-0\" data-list-filter-target=\"input\" data-action=\"list-filter#filter keydown->list-filter#handleKeydown\">",
        search = escape(&search),
    );
    let search_icon = Icon::new("search")
        .class("absolute inset-0 ml-2 transform top-1/2 -translate-y-1/2")
        .render();
    let rows: String = if tags.is_empty() {
        format!(
            "<p class=\"py-6 text-center text-sm text-secondary\">{}</p>",
            escape(&t("tag.dropdowns.show.empty"))
        )
    } else {
        tags.iter()
            .map(|tag| row(entry_id, tag, selected.contains(&tag.id)).0)
            .collect()
    };
    let manage = link_to(
        "/tags",
        &Attrs::new()
            .data("turbo_frame", "_top")
            .set(
                "class",
                "flex text-sm font-medium items-center gap-2 text-secondary w-full rounded-lg p-2 hover:bg-container-inset-hover",
            ),
        &Html(format!(
            "{}<p>{}</p>",
            icon("settings-2").0,
            escape(&t("tag.dropdowns.show.manage"))
        )),
    );
    let list = format!(
        "<div data-list-filter-target=\"list\" role=\"listbox\" aria-multiselectable=\"true\" class=\"flex flex-col gap-0.5 p-1.5 mt-0.5 mr-2 max-h-64 overflow-y-scroll scrollbar\"><div class=\"pb-2 pl-4 mr-2 text-secondary hidden\" data-list-filter-target=\"emptyMessage\">{}</div>{rows}</div>",
        escape(&t("tag.dropdowns.show.no_tags")),
    );
    let content = format!(
        "<div class=\"flex flex-col relative\" data-controller=\"list-filter\"><div class=\"grow p-1.5\"><div class=\"relative flex items-center bg-container border border-secondary rounded-lg\">{input}{}</div></div>{list}{}<div class=\"relative p-1.5 w-full\">{}</div></div>",
        search_icon.0,
        ruler(Some("my-2")).0,
        manage.0,
    );
    let frame = Attrs::new().set("id", "tag_dropdown");
    content_tag("turbo-frame", &frame, &Html(content))
}

/// `tag/dropdowns/_row.html.erb`: one tag, with a check when the transaction carries it.
fn row(entry_id: Uuid, tag: &Tag, selected: bool) -> Html {
    let name = views::name_of(tag);
    let option_id = format!("tag_option_entry_{entry_id}_{}", tag.id);
    let check = if selected {
        icon("check").0
    } else {
        String::new()
    };
    let pill = Pill::new()
        .label(&name)
        .marker(false)
        .size("md")
        .custom_color(&tag.color)
        .truncate()
        .render();
    let button = content_tag(
        "button",
        &Attrs::new()
            .set("type", "submit")
            .set("class", "flex w-full items-center gap-1.5 cursor-pointer"),
        &Html(format!(
            "<span class=\"flex items-center justify-center w-5 h-5 shrink-0\">{check}</span>{}",
            pill.0
        )),
    );
    let form = FormBuilder::bare().form_with(
        &format!("/transactions/{entry_id}/tags"),
        "patch",
        &Attrs::new().set("class", "button_to"),
        |_| {
            Html(format!(
                "{}{}",
                hidden_field_tag("toggle_tag_id", &tag.id.to_string()).0,
                button.0
            ))
        },
    );
    let attrs = Attrs::new()
        .set("id", option_id)
        .set("role", "option")
        .set("aria-selected", if selected { "true" } else { "false" })
        .set(
            "class",
            if selected {
                "filterable-item flex items-center border-none rounded-lg px-2 py-1 w-full hover:bg-container-inset-hover bg-container-inset"
            } else {
                "filterable-item flex items-center border-none rounded-lg px-2 py-1 w-full hover:bg-container-inset-hover"
            },
        )
        .set("data-filter-name", &name);
    content_tag("div", &attrs, &form)
}
