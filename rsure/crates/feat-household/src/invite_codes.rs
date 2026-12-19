//! Sure's `InviteCodesController` and `invite_codes/*` views: a super admin generates single-use
//! codes that gate sign-up on an invite-only instance. RSure is always self-hosted, so the
//! `ensure_self_hosted` guard has nothing to refuse.

use axum::Router;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum_extra::extract::cookie::SignedCookieJar;
use kernel::AppState;
use kernel::auth::CurrentUser;
use kernel::auth::flash::Flash;
use kernel::models::{InviteCode, Role};
use ui::html::{Attrs, Html, button_to, escape};
use ui::i18n::t;
use ui::icons::Icon;
use uuid::Uuid;

use crate::http::{back_or, dialog_page, now, redirect_with};

const INDEX: &str = "/invite_codes";

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route(INDEX, get(index).post(create))
        .route("/invite_codes/{id}", axum::routing::delete(destroy))
}

/// `ensure_super_admin`: anyone else goes to the home page with an alert.
fn super_admin_only(
    current: &CurrentUser,
    jar: SignedCookieJar,
) -> Result<SignedCookieJar, Response> {
    if current.user.role == Role::SuperAdmin {
        return Ok(jar);
    }
    Err(redirect_with(
        jar,
        "/",
        &Flash::alert(t("settings.hostings.not_authorized")),
    ))
}

/// `GET /invite_codes`: the codes, in the `invite_codes` Turbo Frame the hosting page loads.
async fn index(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
) -> Result<Response, kernel::AppError> {
    let jar = match super_admin_only(&current, jar) {
        Ok(jar) => jar,
        Err(response) => return Ok(response),
    };
    let codes = InviteCode::all(&state.db).await?;
    Ok(dialog_page(
        &state,
        &current,
        jar,
        INDEX,
        &t("invite_codes.index.no_invite_codes"),
        frame(&codes),
    )
    .await)
}

fn frame(codes: &[InviteCode]) -> Html {
    let inner = if codes.is_empty() {
        format!(
            "<div class=\"flex flex-col items-center w-full h-64 bg-container text-center justify-center\">{}\
             <p class=\"text-base pt-4\">{}</p>\
             <p class=\"text-sm text-secondary pt-2 w-2/3\">{}</p></div>",
            Icon::new("binary").size("lg").render().0,
            escape(&t("invite_codes.index.no_invite_codes")),
            escape(&t("invite_codes.index.invite_code_description")),
        )
    } else {
        codes.iter().map(invite_code).collect()
    };
    Html(format!(
        "<turbo-frame id=\"invite_codes\">{inner}</turbo-frame>"
    ))
}

/// `invite_codes/_invite_code.html.erb`.
fn invite_code(code: &InviteCode) -> String {
    let delete = button_to(
        &format!("/invite_codes/{}", code.id),
        "delete",
        &Attrs::new()
            .set("class", "ml-2 text-red-600 text-xs")
            .data("confirm", "Are you sure?"),
        &Icon::new("trash-2")
            .size("sm")
            .class("inline mr-1")
            .render(),
    );
    format!(
        "<div class=\"invite_code pt-2\">\
         <div class=\"flex items-center justify-between p-2 w-1/2 bg-inverse rounded-md\" data-controller=\"clipboard\">\
         <div><span data-clipboard-target=\"source\" class=\"text-inverse text-sm font-medium\">{token}</span></div>\
         <div class=\"flex items-center gap-2\">\
         <button data-action=\"clipboard#copy\" class=\"shrink-0 z-10 inline-flex items-center px-1 text-sm text-secondary font-sm text-center\" type=\"button\">\
         <span data-clipboard-target=\"iconDefault\">{copy}</span>\
         <span class=\"hidden inline-flex items-center\" data-clipboard-target=\"iconSuccess\">{check}</span></button>\
         {delete}</div></div></div>",
        token = escape(&code.token),
        copy = Icon::new("copy").render().0,
        check = Icon::new("check").render().0,
        delete = delete.0,
    )
}

/// `POST /invite_codes`.
async fn create(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    headers: HeaderMap,
) -> Result<Response, kernel::AppError> {
    let jar = match super_admin_only(&current, jar) {
        Ok(jar) => jar,
        Err(response) => return Ok(response),
    };
    InviteCode::generate(&state.db, now()).await?;
    Ok(redirect_with(
        jar,
        &back_or(&headers, INDEX),
        &Flash::notice(t("invite_codes.create.success")),
    ))
}

/// `DELETE /invite_codes/:id`.
async fn destroy(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Response, kernel::AppError> {
    let jar = match super_admin_only(&current, jar) {
        Ok(jar) => jar,
        Err(response) => return Ok(response),
    };
    let Ok(id) = Uuid::parse_str(&id) else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    if !InviteCode::destroy(&state.db, id).await? {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    Ok(redirect_with(
        jar,
        &back_or(&headers, INDEX),
        &Flash::notice(t("invite_codes.destroy.success")),
    ))
}
