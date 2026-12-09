//! Tag deletions (Sure's `Tag::DeletionsController` and `tag/deletions/new`): a tag is removed
//! from its transactions, or its transactions are moved to a replacement tag first.

use axum::extract::{Form, Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use kernel::AppState;
use kernel::auth::CurrentUser;
use kernel::auth::flash::Flash;
use ui::ds::select::{Select, SelectItem};
use ui::forms::FormBuilder;
use ui::html::{Attrs, Html};
use ui::i18n::{t, t_with};
use ui::layouts::Page;
use uuid::Uuid;

use super::{find_tag, views};
use crate::http::{self, Fields, Shell, field, non_blank};
use crate::models::TaxonomyError;
use crate::models::tag;
use crate::views_support;

/// `tag/deletions/new.html.erb`: the replacement dialog of one tag.
pub async fn new(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Response, kernel::AppError> {
    let Some(tag) = find_tag(&state.db, current.family.id, id).await? else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let name = views::name_of(&tag);
    let others: Vec<SelectItem> = tag::list(&state.db, current.family.id)
        .await?
        .into_iter()
        .filter(|other| other.id != tag.id)
        .map(|other| {
            let label = views::name_of(&other);
            SelectItem::new(other.id, &label)
        })
        .collect();

    let explanation = t_with("tag.deletions.new.explanation", &[("tag_name", &name)]);
    let form_attrs = Attrs::new()
        .data("turbo", "false")
        .data("controller", "deletion")
        .data(
            "deletion_submit_text_when_not_replacing_value",
            t_with(
                "tag.deletions.new.delete_and_leave_uncategorized",
                &[("tag_name", &name)],
            ),
        )
        .data(
            "deletion_submit_text_when_replacing_value",
            t_with(
                "tag.deletions.new.delete_and_recategorize",
                &[("tag_name", &name)],
            ),
        );
    let body = FormBuilder::bare().form_with(
        &format!("/tags/{id}/deletions"),
        "post",
        &form_attrs,
        |_| {
            let select = Select::new(None, "replacement_tag_id", others)
                .placeholder(&t("tag.deletions.new.replacement_tag_prompt"))
                .label(&t("tag.deletions.new.tag"))
                .container_class("mb-4")
                .hidden_data(
                    Attrs::new()
                        .data("deletion_target", "replacementField")
                        .data("action", "deletion#chooseSubmitButton"),
                )
                .render();
            let destructive = ui::ds::button::Button::new()
                .variant("destructive")
                .attr("type", "submit")
                .text(&t_with(
                    "tag.deletions.new.delete_and_leave_uncategorized",
                    &[("tag_name", &name)],
                ))
                .full_width()
                .data("deletion_target", "destructiveSubmitButton")
                .render();
            let safe = ui::ds::button::Button::new()
                .attr("type", "submit")
                .text(&t("tag.deletions.new.delete_and_reassign"))
                .full_width()
                .data("deletion_target", "safeSubmitButton")
                .flag("hidden")
                .render();
            Html(format!("{}{}{}", select.0, destructive.0, safe.0))
        },
    );
    let dialog =
        views_support::dialog(&t("tag.deletions.new.delete_tag"), Some(&explanation), body);
    Ok(http::page(
        &state,
        &current,
        &headers,
        &format!("/tags/{id}/deletions/new"),
        Shell::Application,
        Page::new(dialog),
        StatusCode::OK,
    )
    .await)
}

/// `Tag::DeletionsController#create`: replaces the tag on its transactions (when a replacement is
/// given) and deletes it, then goes back.
pub async fn create(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Form(fields): Form<Fields>,
) -> Result<Response, kernel::AppError> {
    let family = current.family.id;
    if find_tag(&state.db, family, id).await?.is_none() {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    let replacement = match non_blank(field(&fields, "replacement_tag_id")) {
        None => None,
        Some(raw) => {
            let Ok(replacement) = Uuid::parse_str(raw) else {
                return Ok(StatusCode::NOT_FOUND.into_response());
            };
            if find_tag(&state.db, family, replacement).await?.is_none() {
                return Ok(StatusCode::NOT_FOUND.into_response());
            }
            Some(replacement)
        }
    };
    match tag::replace_and_destroy(&state.db, family, id, replacement).await {
        Ok(()) => {
            let back = http::back_or(&headers, "/tags");
            Ok(http::redirect_with(
                &headers,
                &state,
                &back,
                &Flash::notice(t("tag.deletions.create.deleted")),
            ))
        }
        Err(TaxonomyError::NotFound) => Ok(StatusCode::NOT_FOUND.into_response()),
        Err(TaxonomyError::Rejected(message)) => {
            Ok((StatusCode::UNPROCESSABLE_ENTITY, message).into_response())
        }
        Err(error) => Err(kernel::AppError(error.into())),
    }
}
