//! Family merchants (Sure's `FamilyMerchantsController`): the list, the create, edit, update and
//! delete actions, and the merge of several merchants into one.

use std::collections::HashMap;

use axum::Json;
use axum::extract::{Form, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use kernel::AppState;
use kernel::auth::CurrentUser;
use kernel::auth::flash::Flash;
use kernel::models::Merchant;
use ui::i18n::{t, t_with};
use ui::layouts::Page;
use uuid::Uuid;

use super::family_views::{self, MerchantFormValues};
use crate::models::TaxonomyError;
use crate::models::merchant::{self, MerchantForm};
use crate::models::merchant_merger;
use crate::tags::http::{
    self, Fields, Shell, accepts_turbo_stream, field, non_blank, safe_return_to, values,
};

/// `FamilyMerchantsController#index`, with the family's search.
pub async fn index(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Response, kernel::AppError> {
    let family = current.family.id;
    let merchants = merchant::list(&state.db, family).await?;
    let total = merchants.len();
    let search = params
        .get("family_search")
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    let shown: Vec<Merchant> = match &search {
        Some(needle) => {
            let needle = needle.to_lowercase();
            merchants
                .into_iter()
                .filter(|merchant| merchant.name.to_lowercase().contains(&needle))
                .collect()
        }
        None => merchants,
    };
    let title = t("family_merchants.index.title");
    let page = Page {
        page_title: Some(title.clone()),
        page_actions: Some(family_views::index_actions()),
        ..Page::new(family_views::index_body(
            &current.family.moniker,
            &shown,
            total,
            search.as_deref(),
        ))
        .title(&title)
        .breadcrumbs(&[
            (&t("breadcrumbs.home"), Some("/")),
            (&t("breadcrumbs.merchants"), None),
        ])
    };
    Ok(http::page(
        &state,
        &current,
        &headers,
        "/family_merchants",
        Shell::Settings,
        page,
        StatusCode::OK,
    )
    .await)
}

/// `FamilyMerchantsController#new`.
pub async fn new(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
) -> Response {
    let values = MerchantFormValues {
        id: None,
        name: String::new(),
        color: String::new(),
        website_url: String::new(),
        return_to: None,
        errors: Vec::new(),
    };
    let page = Page::new(family_views::new_dialog(&values));
    http::page(
        &state,
        &current,
        &headers,
        "/family_merchants/new",
        Shell::Application,
        page,
        StatusCode::OK,
    )
    .await
}

/// The merchant form's attributes as submitted (`family_merchant[name]`, `[color]`, `[website_url]`).
fn merchant_form(fields: &Fields) -> MerchantForm<'_> {
    MerchantForm {
        name: field(fields, "family_merchant[name]").unwrap_or_default(),
        color: non_blank(field(fields, "family_merchant[color]")),
        website_url: non_blank(field(fields, "family_merchant[website_url]")),
    }
}

/// The values the form shows again after a refused submit.
fn values_from(
    fields: &Fields,
    id: Option<Uuid>,
    return_to: Option<String>,
    errors: Vec<String>,
) -> MerchantFormValues {
    MerchantFormValues {
        id,
        name: field(fields, "family_merchant[name]")
            .unwrap_or_default()
            .to_string(),
        color: field(fields, "family_merchant[color]")
            .unwrap_or_default()
            .to_string(),
        website_url: field(fields, "family_merchant[website_url]")
            .unwrap_or_default()
            .to_string(),
        return_to,
        errors,
    }
}

/// `FamilyMerchantsController#create`. A Turbo submit is answered with a redirect stream; a refused
/// one re-renders the dialog with status 422.
pub async fn create(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Form(fields): Form<Fields>,
) -> Result<Response, kernel::AppError> {
    let jar = http::cookies(&headers, &state);
    match merchant::create(&state.db, current.family.id, merchant_form(&fields)).await {
        Ok(_) if accepts_turbo_stream(&headers) => {
            Ok(http::turbo_stream_redirect("/family_merchants"))
        }
        Ok(_) => Ok(http::redirect(
            jar,
            &Flash::notice(t("family_merchants.create.success")),
            "/family_merchants",
        )),
        Err(TaxonomyError::Database(error)) => Err(error.into()),
        Err(error) => {
            let values = values_from(&fields, None, None, error.full_messages());
            let page = Page::new(family_views::new_dialog(&values));
            Ok(http::page(
                &state,
                &current,
                &headers,
                "/family_merchants",
                Shell::Application,
                page,
                StatusCode::UNPROCESSABLE_ENTITY,
            )
            .await)
        }
    }
}

/// `FamilyMerchantsController#create` as JSON, for the merchant picker's "create" action. The Rails
/// `html` field (the picker's option markup) is not part of this response yet.
pub async fn create_json(
    State(state): State<AppState>,
    current: CurrentUser,
    Form(fields): Form<Fields>,
) -> Result<Response, kernel::AppError> {
    match merchant::create(&state.db, current.family.id, merchant_form(&fields)).await {
        Ok(merchant) => Ok((
            StatusCode::CREATED,
            Json(serde_json::json!({ "id": merchant.id, "name": merchant.name })),
        )
            .into_response()),
        Err(TaxonomyError::Database(error)) => Err(error.into()),
        Err(error) => Ok(http::json_errors(&error.full_messages())),
    }
}

/// `FamilyMerchantsController#edit`, with the `return_to` the link carried.
pub async fn edit(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Response, kernel::AppError> {
    let Some(merchant) = Merchant::find_family_merchant(&state.db, current.family.id, id).await?
    else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let return_to = params
        .get("return_to")
        .and_then(|value| non_blank(Some(value)).map(str::to_string));
    let values = MerchantFormValues::of(&merchant, return_to);
    let page = Page::new(family_views::edit_dialog(&values));
    Ok(http::page(
        &state,
        &current,
        &headers,
        &format!("/family_merchants/{id}/edit"),
        Shell::Application,
        page,
        StatusCode::OK,
    )
    .await)
}

/// `FamilyMerchantsController#update`: a saved merchant goes to the page it was opened from
/// (`return_to`, when it stays on this site), else to the list.
pub async fn update(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Form(fields): Form<Fields>,
) -> Result<Response, kernel::AppError> {
    let family = current.family.id;
    let Some(stored) = Merchant::find_family_merchant(&state.db, family, id).await? else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    // A field the form does not send keeps its stored value, as Rails' partial update does.
    let submitted_name = field(&fields, "family_merchant[name]");
    let name = submitted_name.map_or_else(|| stored.name.clone(), str::to_string);
    let website_url = if fields
        .iter()
        .any(|(key, _)| key == "family_merchant[website_url]")
    {
        non_blank(field(&fields, "family_merchant[website_url]")).map(str::to_string)
    } else {
        stored.website_url.clone()
    };
    let form = MerchantForm {
        name: &name,
        color: non_blank(field(&fields, "family_merchant[color]")),
        website_url: website_url.as_deref(),
    };
    let return_to = field(&fields, "return_to");
    let back = safe_return_to(return_to).unwrap_or("/family_merchants");
    match merchant::update(&state.db, family, id, form).await {
        Ok(_) if accepts_turbo_stream(&headers) => Ok(http::turbo_stream_redirect(back)),
        Ok(_) => {
            let jar = http::cookies(&headers, &state);
            Ok(http::redirect(
                jar,
                &Flash::notice(t("family_merchants.update.success")),
                back,
            ))
        }
        Err(TaxonomyError::NotFound) => Ok(StatusCode::NOT_FOUND.into_response()),
        Err(TaxonomyError::Database(error)) => Err(error.into()),
        Err(error) => {
            let values = values_from(
                &fields,
                Some(id),
                return_to.map(str::to_string),
                error.full_messages(),
            );
            let page = Page::new(family_views::edit_dialog(&values));
            Ok(http::page(
                &state,
                &current,
                &headers,
                &format!("/family_merchants/{id}"),
                Shell::Application,
                page,
                StatusCode::UNPROCESSABLE_ENTITY,
            )
            .await)
        }
    }
}

/// `FamilyMerchantsController#destroy`.
pub async fn destroy(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Response, kernel::AppError> {
    let jar = http::cookies(&headers, &state);
    match merchant::destroy(&state.db, current.family.id, id).await {
        Ok(()) => Ok(http::redirect(
            jar,
            &Flash::notice(t("family_merchants.destroy.success")),
            "/family_merchants",
        )),
        Err(TaxonomyError::NotFound) => Ok(StatusCode::NOT_FOUND.into_response()),
        Err(error) => Err(kernel::AppError(error.into())),
    }
}

/// `FamilyMerchantsController#merge`: the merge dialog.
pub async fn merge(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
) -> Result<Response, kernel::AppError> {
    let merchants = merchant::list(&state.db, current.family.id).await?;
    let page = Page::new(family_views::merge_dialog(&merchants));
    Ok(http::page(
        &state,
        &current,
        &headers,
        "/family_merchants/merge",
        Shell::Application,
        page,
        StatusCode::OK,
    )
    .await)
}

/// `FamilyMerchantsController#perform_merge`: the sources' transactions move to the target, and the
/// family's sources are deleted.
pub async fn perform_merge(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Form(fields): Form<Fields>,
) -> Result<Response, kernel::AppError> {
    let family = current.family.id;
    let jar = http::cookies(&headers, &state);
    let merge_path = "/family_merchants/merge";
    let owned: Vec<Uuid> = merchant::list(&state.db, family)
        .await?
        .into_iter()
        .map(|merchant| merchant.id)
        .collect();

    let target = field(&fields, "target_id")
        .and_then(|raw| Uuid::parse_str(raw).ok())
        .filter(|id| owned.contains(id));
    let Some(target) = target else {
        return Ok(http::redirect(
            jar,
            &Flash::alert(t("family_merchants.perform_merge.target_not_found")),
            merge_path,
        ));
    };
    let sources: Vec<Uuid> = values(&fields, "source_ids[]")
        .into_iter()
        .filter_map(|raw| Uuid::parse_str(raw).ok())
        .filter(|id| owned.contains(id))
        .collect();
    if sources.is_empty() {
        return Ok(http::redirect(
            jar,
            &Flash::alert(t("family_merchants.perform_merge.invalid_merchants")),
            merge_path,
        ));
    }

    match merchant_merger::merge(&state.db, family, target, &sources).await {
        Ok(0) => Ok(http::redirect(
            jar,
            &Flash::alert(t("family_merchants.perform_merge.no_merchants_selected")),
            merge_path,
        )),
        Ok(count) => {
            let message = t_with(
                "family_merchants.perform_merge.success",
                &[("count", &count)],
            );
            Ok(http::redirect(
                jar,
                &Flash::notice(message),
                "/family_merchants",
            ))
        }
        Err(TaxonomyError::Rejected(message)) => {
            Ok(http::redirect(jar, &Flash::alert(message), merge_path))
        }
        Err(error) => Err(kernel::AppError(error.into())),
    }
}
