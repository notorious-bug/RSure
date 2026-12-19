use std::collections::BTreeSet;

use axum::extract::{FromRequest, Path, Request, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Redirect, Response};
use axum::{Form, Json};
use kernel::{AppState, auth::CurrentUser};
use serde::Deserialize;
use uuid::Uuid;

use crate::service::{self, TagEdit};

#[derive(Deserialize)]
struct Selection {
    tag_ids: BTreeSet<Uuid>,
    previous_tag_ids: Option<BTreeSet<Uuid>>,
}

#[derive(Deserialize)]
struct Toggle {
    toggle_tag_id: Uuid,
}

pub async fn update(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(entry_id): Path<Uuid>,
    request: Request,
) -> Result<Response, kernel::AppError> {
    let json = request
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.split(';').next() == Some("application/json"));
    let dropdown = request
        .headers()
        .get("turbo-frame")
        .is_some_and(|value| value == "tag_dropdown");
    let edit = if json {
        match Json::<Selection>::from_request(request, &state).await {
            Ok(Json(Selection {
                tag_ids,
                previous_tag_ids: Some(previous),
            })) => TagEdit::Merge {
                selected: tag_ids,
                previous,
            },
            Ok(Json(Selection {
                tag_ids,
                previous_tag_ids: None,
            })) => TagEdit::Replace(tag_ids),
            Err(error) => return Ok(error.into_response()),
        }
    } else {
        match Form::<Toggle>::from_request(request, &state).await {
            Ok(Form(Toggle { toggle_tag_id })) => TagEdit::Toggle(toggle_tag_id),
            Err(error) => return Ok(error.into_response()),
        }
    };
    let tag_ids = match service::update_tags(&state, current.family.id, entry_id, edit).await {
        Ok(Some(tag_ids)) => tag_ids,
        Ok(None) => return Ok(StatusCode::NOT_FOUND.into_response()),
        Err(error) if error.is::<service::TagNotFound>() => {
            return Ok(StatusCode::NOT_FOUND.into_response());
        }
        Err(error) => return Err(error.into()),
    };
    if json {
        return Ok(Json(serde_json::json!({ "tag_ids": tag_ids })).into_response());
    }
    let destination = if dropdown {
        format!("/tag/dropdown?entry_id={entry_id}")
    } else {
        format!("/transactions/{entry_id}")
    };
    Ok(Redirect::to(&destination).into_response())
}
