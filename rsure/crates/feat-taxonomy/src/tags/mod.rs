//! Tags (Sure's `TagsController`, `Tag::DeletionsController` and `Tag::DropdownsController`): the
//! tag list and its dialogs, the create, update and delete actions, the replacement dialog, and
//! the tag dropdown of a transaction row.

mod deletions;
mod dropdowns;
pub(crate) mod http;
pub(crate) mod views;

use axum::Json;
use axum::Router;
use axum::extract::{Form, Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post};
use kernel::AppState;
use kernel::auth::CurrentUser;
use kernel::auth::flash::Flash;
use kernel::db::Db;
use kernel::models::Tag;
use ui::i18n::{t, t_with};
use ui::layouts::Page;
use ui::partials::to_sentence;
use uuid::Uuid;

use crate::models::TaxonomyError;
use crate::models::tag::{self, COLORS, TagForm};

use http::{Fields, Shell, field, non_blank};
use views::TagFormValues;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/tags", get(index).post(create))
        .route("/tags.json", post(create_json))
        .route("/tags/new", get(new))
        .route("/tags/destroy_all", delete(destroy_all))
        .route("/tags/{id}", patch(update).put(update).delete(destroy))
        .route("/tags/{id}/edit", get(edit))
        .route("/tags/{id}/deletions/new", get(deletions::new))
        .route("/tags/{id}/deletions", post(deletions::create))
        .route("/tag/dropdown", get(dropdowns::show))
}

/// `Current.family.tags.find(id)`: a tag of the family, or `None` (a 404).
pub(super) async fn find_tag(db: &Db, family_id: Uuid, id: Uuid) -> sqlx::Result<Option<Tag>> {
    sqlx::query_as("SELECT * FROM tags WHERE id = $1 AND family_id = $2")
        .bind(id)
        .bind(family_id)
        .fetch_optional(db)
        .await
}

fn not_found() -> Response {
    StatusCode::NOT_FOUND.into_response()
}

/// The tag form's attributes as submitted (`tag[name]`, `tag[color]`).
fn tag_form(fields: &Fields) -> TagForm<'_> {
    TagForm {
        name: field(fields, "tag[name]").unwrap_or_default(),
        color: non_blank(field(fields, "tag[color]")),
    }
}

/// `Tag::COLORS.sample`: the color a new tag's form starts with.
fn sample_color() -> &'static str {
    COLORS[usize::from(Uuid::new_v4().as_bytes()[0]) % COLORS.len()]
}

/// `TagsController#index`.
async fn index(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
) -> Result<Response, kernel::AppError> {
    let family = current.family.id;
    let tags = tag::list(&state.db, family).await?;
    let ids: Vec<Uuid> = tags.iter().map(|tag| tag.id).collect();
    let with_transactions: Vec<Uuid> = tag::ids_with_transactions(&state.db, family, &ids)
        .await?
        .into_iter()
        .collect();
    let title = t("tags.index.tags");
    let page = Page {
        page_title: Some(title.clone()),
        page_actions: Some(views::index_actions()),
        ..Page::new(views::index_body(&tags, &with_transactions)).title(&title)
    };
    Ok(http::page(
        &state,
        &current,
        &headers,
        "/tags",
        Shell::Settings,
        page,
        StatusCode::OK,
    )
    .await)
}

/// `TagsController#new`: the tag form in a dialog, with a sampled color.
async fn new(State(state): State<AppState>, current: CurrentUser, headers: HeaderMap) -> Response {
    let values = TagFormValues {
        id: None,
        name: String::new(),
        color: sample_color().to_string(),
        errors: Vec::new(),
    };
    let page = Page::new(views::tag_dialog(&t("tags.new.new"), &values));
    http::page(
        &state,
        &current,
        &headers,
        "/tags/new",
        Shell::Application,
        page,
        StatusCode::OK,
    )
    .await
}

/// `TagsController#create`: redirects to the list with the outcome as the flash.
async fn create(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Form(fields): Form<Fields>,
) -> Result<Response, kernel::AppError> {
    let jar = http::cookies(&headers, &state);
    let flash = match tag::create(&state.db, current.family.id, tag_form(&fields)).await {
        Ok(_) => Flash::notice(t("tags.create.created")),
        Err(TaxonomyError::Database(error)) => return Err(error.into()),
        Err(error) => Flash::alert(t_with(
            "tags.create.error",
            &[("error", &to_sentence(&error.full_messages()))],
        )),
    };
    Ok(http::redirect(jar, &flash, "/tags"))
}

/// `TagsController#create` as JSON, for the tag picker's "create tag" action. The Rails `html`
/// field (the picker's option markup) is not part of this response yet.
async fn create_json(
    State(state): State<AppState>,
    current: CurrentUser,
    Form(fields): Form<Fields>,
) -> Result<Response, kernel::AppError> {
    match tag::create(&state.db, current.family.id, tag_form(&fields)).await {
        Ok(tag) => Ok((
            StatusCode::CREATED,
            Json(serde_json::json!({
                "id": tag.id,
                "name": views::name_of(&tag),
                "color": tag.color,
            })),
        )
            .into_response()),
        Err(TaxonomyError::Database(error)) => Err(error.into()),
        Err(error) => Ok(http::json_errors(&error.full_messages())),
    }
}

/// `TagsController#edit`: the tag form in a dialog.
async fn edit(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Response, kernel::AppError> {
    let Some(tag) = find_tag(&state.db, current.family.id, id).await? else {
        return Ok(not_found());
    };
    let values = TagFormValues {
        id: Some(tag.id),
        name: views::name_of(&tag),
        color: tag.color.clone(),
        errors: Vec::new(),
    };
    let page = Page::new(views::tag_dialog(&t("tags.edit.edit"), &values));
    Ok(http::page(
        &state,
        &current,
        &headers,
        &format!("/tags/{id}/edit"),
        Shell::Application,
        page,
        StatusCode::OK,
    )
    .await)
}

/// `TagsController#update`: `update!`, so a refused update answers 422 with the messages.
async fn update(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Form(fields): Form<Fields>,
) -> Result<Response, kernel::AppError> {
    let jar = http::cookies(&headers, &state);
    match tag::update(&state.db, current.family.id, id, tag_form(&fields)).await {
        Ok(_) => Ok(http::redirect(
            jar,
            &Flash::notice(t("tags.update.updated")),
            "/tags",
        )),
        Err(TaxonomyError::NotFound) => Ok(not_found()),
        Err(TaxonomyError::Database(error)) => Err(error.into()),
        Err(error) => Ok((
            StatusCode::UNPROCESSABLE_ENTITY,
            error.full_messages().join(", "),
        )
            .into_response()),
    }
}

/// `TagsController#destroy`.
async fn destroy(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Response, kernel::AppError> {
    let jar = http::cookies(&headers, &state);
    match tag::destroy(&state.db, current.family.id, id).await {
        Ok(()) => Ok(http::redirect(
            jar,
            &Flash::notice(t("tags.destroy.deleted")),
            "/tags",
        )),
        Err(TaxonomyError::NotFound) => Ok(not_found()),
        Err(TaxonomyError::Database(error)) => Err(error.into()),
        Err(error) => Err(into_app_error(error)),
    }
}

/// `TagsController#destroy_all`: deletes every tag of the family, then goes back.
async fn destroy_all(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
) -> Result<Response, kernel::AppError> {
    let jar = http::cookies(&headers, &state);
    let family = current.family.id;
    let tags = tag::list(&state.db, family).await?;
    for tag in &tags {
        tag::destroy(&state.db, family, tag.id)
            .await
            .map_err(into_app_error)?;
    }
    let back = http::back_or(&headers, "/tags");
    Ok(http::redirect(
        jar,
        &Flash::notice(t("tags.destroy_all.all_deleted")),
        &back,
    ))
}

/// Maps a taxonomy error that cannot be shown on the page to a 500.
fn into_app_error(error: TaxonomyError) -> kernel::AppError {
    kernel::AppError(error.into())
}
