//! Sure's `CategoriesController`: the categories index, the category dialogs, the merge and the
//! lock. Guests read the taxonomy; members create and edit it; only admins lock it.

use std::collections::HashMap;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Form, Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{Html as HtmlResponse, IntoResponse, Response};
use kernel::AppState;
use kernel::auth::CurrentUser;
use kernel::auth::flash::{self, Flash};
use kernel::db::Db;
use kernel::models::Category;
use ui::html::Html;
use ui::i18n::t;
use ui::layouts::{Layout, Page};
use uuid::Uuid;

use super::json;
use super::request::{
    Fields, cookies, field, is_admin, is_guest, not_permitted, redirect, redirect_with, uuid_field,
    values,
};
use super::views::{self, CategoryForm};
use crate::badges;
use crate::models::TaxonomyError;
use crate::models::category::{self as model, COLORS, CategoryNode};
use crate::models::category_merger;

/// The message a locked taxonomy answers a JSON create with. Admins are told how to unlock it.
fn locked_message(current: &CurrentUser) -> String {
    t(if is_admin(current) {
        "categories.create.locked_admin"
    } else {
        "categories.create.locked_member"
    })
}

/// `GET /categories`: the family's categories grouped under their roots, in the settings layout.
pub(super) async fn index(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
) -> Result<Response, kernel::AppError> {
    let groups = model::category_tree(&state.db, current.family.id).await?;
    let total: usize = groups.iter().map(|node| 1 + node.subcategories.len()).sum();
    let ids = all_ids(&groups);
    let with_transactions =
        model::ids_with_transactions(&state.db, current.family.id, &ids).await?;
    let body = views::index_body(
        current.family.categories_locked,
        is_guest(&current),
        &groups,
        total,
        &with_transactions,
    );
    let actions = views::index_actions(current.family.categories_locked, is_admin(&current));
    let title = t("categories.index.categories");
    Ok(settings_page(
        &state,
        &current,
        &headers,
        "/categories",
        &title,
        body,
        Some(actions),
    )
    .await)
}

/// `GET /categories/new`: the dialog that adds a category.
pub(super) async fn new(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
) -> Result<Response, kernel::AppError> {
    if is_guest(&current) {
        return Ok(not_permitted(&headers, &state));
    }
    if current.family.categories_locked {
        let dialog = views::locked_dialog(&t("categories.create.locked_member"));
        return Ok(modal_fragment(StatusCode::OK, dialog));
    }
    let categories = model::list_by_hierarchy(&state.db, current.family.id).await?;
    let blank = blank_category(current.family.id);
    let dialog = views::category_dialog(
        &t("categories.new.new_category"),
        &CategoryForm {
            category: &blank,
            persisted: false,
            has_children: false,
            parents: parent_options(&categories, None),
            transaction_id: None,
            url: "/categories",
            errors: &[],
        },
    );
    Ok(modal_fragment(StatusCode::OK, dialog))
}

/// `POST /categories`: adds a category. A category created for a transaction is assigned to it.
pub(super) async fn create(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Form(fields): Form<Fields>,
) -> Result<Response, kernel::AppError> {
    if is_guest(&current) {
        return Ok(not_permitted(&headers, &state));
    }
    if current.family.categories_locked {
        let alert = Flash::alert(t("categories.create.locked_member"));
        return Ok(redirect_with(&headers, &state, "/categories", &alert));
    }
    let transaction_id = field(&fields, "transaction_id").map(str::to_string);
    let input = CategoryInput::from_fields(&fields, None);
    match model::create(&state.db, current.family.id, input.form()).await {
        Ok(category) => {
            if let Some(transaction) = transaction_id.as_deref().and_then(parse_uuid) {
                super::dropdowns::assign_category(&state, &current, transaction, Some(category.id))
                    .await?;
            }
            let notice = Flash::notice(t("categories.create.success"));
            Ok(redirect_with(&headers, &state, "/categories", &notice))
        }
        Err(error @ (TaxonomyError::Invalid(_) | TaxonomyError::Rejected(_))) => {
            new_dialog_with_errors(&state, &current, transaction_id, &error.full_messages()).await
        }
        Err(error) => Err(error.into()),
    }
}

/// `POST /categories.json`: adds a category and answers with its option, or with the errors.
pub(super) async fn create_json(
    State(state): State<AppState>,
    current: CurrentUser,
    Form(fields): Form<Fields>,
) -> Result<Response, kernel::AppError> {
    if is_guest(&current) {
        return Ok(StatusCode::FORBIDDEN.into_response());
    }
    if current.family.categories_locked {
        return Ok(json::errors(&[locked_message(&current)]));
    }
    let input = CategoryInput::from_fields(&fields, None);
    match model::create(&state.db, current.family.id, input.form()).await {
        Ok(category) => Ok(json::created(&category)),
        Err(error @ (TaxonomyError::Invalid(_) | TaxonomyError::Rejected(_))) => {
            Ok(json::errors(&error.full_messages()))
        }
        Err(error) => Err(error.into()),
    }
}

/// `GET /categories/{id}/edit`: the dialog that edits a category.
pub(super) async fn edit(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Response, kernel::AppError> {
    if is_guest(&current) {
        return Ok(not_permitted(&headers, &state));
    }
    let Some(category) = find(&state.db, current.family.id, id).await? else {
        return Ok(redirect("/categories"));
    };
    let categories = model::list_by_hierarchy(&state.db, current.family.id).await?;
    let dialog = edit_dialog(&categories, &category, &[]);
    Ok(modal_fragment(StatusCode::OK, dialog))
}

/// `PATCH /categories/{id}`: saves a category, or re-renders its dialog with the errors.
pub(super) async fn update(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Form(fields): Form<Fields>,
) -> Result<Response, kernel::AppError> {
    if is_guest(&current) {
        return Ok(not_permitted(&headers, &state));
    }
    let Some(existing) = find(&state.db, current.family.id, id).await? else {
        return Ok(redirect("/categories"));
    };
    let input = CategoryInput::from_fields(&fields, Some(&existing.lucide_icon));
    match model::update(&state.db, current.family.id, id, input.form()).await {
        Ok(_) => {
            let notice = Flash::notice(t("categories.update.success"));
            Ok(redirect_with(&headers, &state, "/categories", &notice))
        }
        Err(TaxonomyError::NotFound) => Ok(redirect("/categories")),
        Err(error @ (TaxonomyError::Invalid(_) | TaxonomyError::Rejected(_))) => {
            let categories = model::list_by_hierarchy(&state.db, current.family.id).await?;
            let Some(category) = find(&state.db, current.family.id, id).await? else {
                return Ok(redirect("/categories"));
            };
            let dialog = edit_dialog(&categories, &category, &error.full_messages());
            Ok(modal_fragment(StatusCode::UNPROCESSABLE_ENTITY, dialog))
        }
        Err(error) => Err(error.into()),
    }
}

/// `DELETE /categories/{id}`: deletes a category with no transactions. Categories that have
/// transactions go through `categories/{id}/deletions` first.
pub(super) async fn destroy(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Response, kernel::AppError> {
    if is_guest(&current) {
        return Ok(not_permitted(&headers, &state));
    }
    model::destroy(&state.db, current.family.id, id).await?;
    let notice = Flash::notice(t("categories.destroy.success"));
    Ok(redirect_with(&headers, &state, "/categories", &notice))
}

/// `GET /categories/merge`: the merge dialog in the settings layout.
pub(super) async fn merge(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
) -> Result<Response, kernel::AppError> {
    if is_guest(&current) {
        return Ok(not_permitted(&headers, &state));
    }
    let categories = model::list_by_hierarchy(&state.db, current.family.id).await?;
    let dialog = views::merge_dialog(&categories);
    if headers.contains_key("turbo-frame") {
        return Ok(modal_fragment(StatusCode::OK, dialog));
    }
    let title = t("categories.index.categories");
    Ok(settings_page(
        &state,
        &current,
        &headers,
        "/categories/merge",
        &title,
        dialog,
        None,
    )
    .await)
}

/// `POST /categories/perform_merge`: moves the source categories' transactions to the target and
/// deletes the sources.
pub(super) async fn perform_merge(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Form(fields): Form<Fields>,
) -> Result<Response, kernel::AppError> {
    if is_guest(&current) {
        return Ok(not_permitted(&headers, &state));
    }
    let target = uuid_field(&fields, "target_id");
    let sources: Result<Vec<Uuid>, ()> = values(&fields, "source_ids[]")
        .into_iter()
        .map(|value| Uuid::parse_str(value).map_err(|_| ()))
        .collect();
    let (Ok(Some(target)), Ok(sources)) = (target, sources) else {
        let alert = Flash::alert(t("categories.merge.failed"));
        return Ok(redirect_with(&headers, &state, "/categories/merge", &alert));
    };
    if sources.contains(&target) {
        let alert = Flash::alert(t("categories.merge.failed"));
        return Ok(redirect_with(&headers, &state, "/categories/merge", &alert));
    }
    match category_merger::merge(&state.db, current.family.id, target, &sources).await {
        Ok(_) => {
            let notice = Flash::notice(t("categories.merge.success"));
            Ok(redirect_with(&headers, &state, "/categories", &notice))
        }
        Err(error) => {
            let alert = Flash::alert(error.full_messages().join(", "));
            Ok(redirect_with(&headers, &state, "/categories/merge", &alert))
        }
    }
}

/// `DELETE /categories/destroy_all`: deletes every category of the family.
pub(super) async fn destroy_all(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
) -> Result<Response, kernel::AppError> {
    if is_guest(&current) {
        return Ok(not_permitted(&headers, &state));
    }
    model::destroy_all(&state.db, current.family.id).await?;
    let notice = Flash::notice(t("categories.destroy_all.success"));
    Ok(redirect_with(&headers, &state, "/categories", &notice))
}

/// `POST /categories/bootstrap`: seeds the family with the default categories.
pub(super) async fn bootstrap(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
) -> Result<Response, kernel::AppError> {
    if is_guest(&current) {
        return Ok(not_permitted(&headers, &state));
    }
    if current.family.categories_locked {
        let alert = Flash::alert(t("categories.create.locked_member"));
        return Ok(redirect_with(&headers, &state, "/categories", &alert));
    }
    model::bootstrap(&state.db, current.family.id).await?;
    let notice = Flash::notice(t("categories.bootstrap.success"));
    Ok(redirect_with(&headers, &state, "/categories", &notice))
}

/// `PATCH /categories/toggle_lock`: locks or unlocks the taxonomy, admins only. `locked` is a JSON
/// boolean, or `true`/`false` in the query or a form; anything else is a bad request.
pub(super) async fn toggle_lock(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, kernel::AppError> {
    if !is_admin(&current) {
        return Ok(not_permitted(&headers, &state));
    }
    let wants_json = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("application/json"));
    let requested = if wants_json {
        serde_json::from_slice::<serde_json::Value>(&body)
            .ok()
            .and_then(|value| value.get("locked").and_then(serde_json::Value::as_bool))
    } else {
        query
            .get("locked")
            .cloned()
            .or_else(|| form_value(&body, "locked"))
            .and_then(|value| match value.as_str() {
                "true" => Some(true),
                "false" => Some(false),
                _ => None,
            })
    };
    let Some(locked) = requested else {
        return Ok(StatusCode::BAD_REQUEST.into_response());
    };
    model::set_categories_locked(&state.db, current.family.id, locked).await?;
    if wants_json {
        return Ok(Json(serde_json::json!({ "locked": locked })).into_response());
    }
    let notice = Flash::notice(t(if locked {
        "categories.toggle_lock.locked"
    } else {
        "categories.toggle_lock.unlocked"
    }));
    Ok(redirect_with(&headers, &state, "/categories", &notice))
}

/// The category form's fields, as the model takes them.
struct CategoryInput {
    name: String,
    color: String,
    lucide_icon: String,
    parent_id: Option<Uuid>,
}

impl CategoryInput {
    /// A blank icon takes `icon_fallback` (the stored icon of an edit), else the icon the name
    /// suggests, as the picker's default does.
    fn from_fields(fields: &Fields, icon_fallback: Option<&str>) -> Self {
        let name = field(fields, "category[name]")
            .unwrap_or_default()
            .trim()
            .to_string();
        let lucide_icon = field(fields, "category[lucide_icon]")
            .map(str::trim)
            .filter(|icon| !icon.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| match icon_fallback {
                Some(icon) => icon.to_string(),
                None => model::suggested_icon(&name).to_string(),
            });
        Self {
            name,
            color: field(fields, "category[color]")
                .unwrap_or(COLORS[0])
                .to_string(),
            lucide_icon,
            parent_id: uuid_field(fields, "category[parent_id]").ok().flatten(),
        }
    }

    fn form(&self) -> model::CategoryForm<'_> {
        model::CategoryForm {
            name: &self.name,
            color: &self.color,
            lucide_icon: &self.lucide_icon,
            parent_id: self.parent_id,
        }
    }
}

/// The new-category dialog with the errors a create did not save with.
async fn new_dialog_with_errors(
    state: &AppState,
    current: &CurrentUser,
    transaction_id: Option<String>,
    messages: &[String],
) -> Result<Response, kernel::AppError> {
    let categories = model::list_by_hierarchy(&state.db, current.family.id).await?;
    let blank = blank_category(current.family.id);
    let dialog = views::category_dialog(
        &t("categories.new.new_category"),
        &CategoryForm {
            category: &blank,
            persisted: false,
            has_children: false,
            parents: parent_options(&categories, None),
            transaction_id: transaction_id.as_deref(),
            url: "/categories",
            errors: messages,
        },
    );
    Ok(modal_fragment(StatusCode::UNPROCESSABLE_ENTITY, dialog))
}

/// The edit dialog of a stored category, with the errors of a save that did not go through.
fn edit_dialog(categories: &[Category], category: &Category, messages: &[String]) -> Html {
    let has_children = categories
        .iter()
        .any(|candidate| candidate.parent_id == Some(category.id));
    let url = format!("/categories/{}", category.id);
    views::category_dialog(
        &t("categories.edit.edit_category"),
        &CategoryForm {
            category,
            persisted: true,
            has_children,
            parents: parent_options(categories, Some(category.id)),
            transaction_id: None,
            url: &url,
            errors: messages,
        },
    )
}

/// The ids of every category in the tree.
fn all_ids(groups: &[CategoryNode]) -> Vec<Uuid> {
    groups
        .iter()
        .flat_map(|node| {
            std::iter::once(node.category.id).chain(node.subcategories.iter().map(|sub| sub.id))
        })
        .collect()
}

/// The top-level categories a subcategory can be filed under, as `(name, id)`, leaving out the
/// category being edited.
fn parent_options(categories: &[Category], editing: Option<Uuid>) -> Vec<(String, String)> {
    let mut parents: Vec<&Category> = categories
        .iter()
        .filter(|category| category.parent_id.is_none() && Some(category.id) != editing)
        .collect();
    parents.sort_by_key(|category| category.name.to_lowercase());
    parents
        .into_iter()
        .map(|category| (badges::display_name(category), category.id.to_string()))
        .collect()
}

/// A category that has not been saved yet, for the new form.
fn blank_category(family_id: Uuid) -> Category {
    let now = chrono::Utc::now().naive_utc();
    Category {
        id: Uuid::nil(),
        classification_unused: String::new(),
        color: COLORS[0].to_string(),
        created_at: now,
        family_id,
        last_used_at: None,
        lucide_icon: model::suggested_icon("").to_string(),
        name: String::new(),
        parent_id: None,
        updated_at: now,
    }
}

/// A category of the family by id.
async fn find(db: &Db, family_id: Uuid, id: Uuid) -> Result<Option<Category>, kernel::AppError> {
    let category = sqlx::query_as("SELECT * FROM categories WHERE id = $1 AND family_id = $2")
        .bind(id)
        .bind(family_id)
        .fetch_optional(db)
        .await?;
    Ok(category)
}

/// The value of a field in a raw urlencoded body. Only the lock's `true`/`false` is read, so the
/// value is taken as written.
fn form_value(body: &Bytes, name: &str) -> Option<String> {
    std::str::from_utf8(body).ok()?.split('&').find_map(|pair| {
        let (key, value) = pair.split_once('=')?;
        (key == name).then(|| value.to_string())
    })
}

fn parse_uuid(value: &str) -> Option<Uuid> {
    Uuid::parse_str(value.trim()).ok()
}

/// A page in the settings layout, with the flash of the request.
async fn settings_page(
    state: &AppState,
    current: &CurrentUser,
    headers: &HeaderMap,
    path: &str,
    title: &str,
    body: Html,
    actions: Option<Html>,
) -> Response {
    let (jar, notice) = flash::take(cookies(headers, state));
    let layout = Layout::for_request(state, current)
        .await
        .path(path)
        .flash(&notice);
    let mut page = Page::new(body).title(title);
    page.page_actions = actions;
    (jar, HtmlResponse(layout.settings(&page).0)).into_response()
}

/// A dialog Turbo loads into the modal frame: the dialog alone, its own `modal` frame included.
pub(super) fn modal_fragment(status: StatusCode, dialog: Html) -> Response {
    (status, HtmlResponse(dialog.0)).into_response()
}
