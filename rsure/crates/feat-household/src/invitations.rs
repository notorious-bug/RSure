//! Sure's `InvitationsController` and `invitations/*` views: inviting a person by email or link,
//! inviting several at once, removing a pending invitation and the page an invitation link opens.

use axum::Router;
use axum::extract::{Form, Path, State};
use axum::http::StatusCode;
use axum::response::{Html as HtmlResponse, IntoResponse, Response};
use axum::routing::{delete, get};
use axum_extra::extract::cookie::SignedCookieJar;
use kernel::AppState;
use kernel::auth::CurrentUser;
use kernel::auth::flash::Flash;
use kernel::localize::RequestLocale;
use kernel::models::{Family, Invitation, InvitationError, User};
use ui::ds::button::Button;
use ui::ds::link::Link;
use ui::ds::overlays::{Dialog, DialogHeader};
use ui::ds::pill::Pill;
use ui::forms::{Field, FormBuilder};
use ui::html::{Attrs, Html, escape};
use ui::i18n::{t, t_with};
use ui::layouts::{Layout, Page};
use uuid::Uuid;

use crate::http::{Fields, PROFILE, admin, dialog_page, moniker_downcase, now, redirect_with};
use crate::service::{self, BULK_INVITE_ROLES, BulkInvitation, BulkStatus, MAX_BULK_INVITES};

/// Routes that need a signed-in user.
pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/invitations/new", get(new))
        .route("/invitations", axum::routing::post(create))
        .route("/invitations/bulk", get(bulk_new).post(bulk_create))
        .route("/invitations/{id}", delete(destroy))
}

/// The page an invitation link opens: anyone with the link, signed in or not.
pub(crate) fn public_routes() -> Router<AppState> {
    Router::new().route("/invitations/{token}/accept", get(accept))
}

fn product_name() -> String {
    Layout::new().product_name
}

fn subtitle(key: &str, current: &CurrentUser) -> String {
    t_with(
        key,
        &[
            ("product_name", &product_name()),
            ("moniker", &moniker_downcase(current)),
        ],
    )
}

/// `GET /invitations/new`.
async fn new(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
) -> Response {
    // `FeatureFlags.intro_ui?` is true for every supported layout, so guests can be invited.
    let roles = [
        (t("invitations.new.role_guest"), "guest"),
        (t("invitations.new.role_member"), "member"),
        (t("invitations.new.role_admin"), "admin"),
    ];
    let choices: Vec<(&str, &str)> = roles
        .iter()
        .map(|(label, value)| (label.as_str(), *value))
        .collect();
    let submit = t("invitations.new.submit");
    let form = FormBuilder::new("invitation").form_with(
        "/invitations",
        "post",
        &Attrs::new()
            .set("class", "space-y-4")
            .data("turbo", "false"),
        |form| {
            let email = form.email_field(
                "email",
                &Field::new()
                    .required()
                    .placeholder(&t("invitations.new.email_placeholder"))
                    .label(&t("invitations.new.email_label")),
            );
            let role = form.select(
                "role",
                &choices,
                &Field::new().label(&t("invitations.new.role_label")),
            );
            Html(format!(
                "{email}{role}<div class=\"w-full\"><input type=\"submit\" name=\"commit\" \
                 value=\"{submit}\" class=\"bg-inverse text-inverse rounded-lg px-4 py-2 w-full\" \
                 data-disable-with=\"{submit}\" /></div>",
                email = email.0,
                role = role.0,
                submit = escape(&submit),
            ))
        },
    );
    let body = Dialog::new()
        .header(
            DialogHeader::new()
                .title(&t("invitations.new.title"))
                .subtitle(&subtitle("invitations.new.subtitle", &current)),
        )
        .body(form)
        .render();
    dialog_page(
        &state,
        &current,
        jar,
        "/invitations/new",
        &t("invitations.new.title"),
        body,
    )
    .await
}

fn field<'a>(fields: &'a Fields, name: &str) -> &'a str {
    fields.get(name).map(String::as_str).unwrap_or_default()
}

/// `POST /invitations`. An invitation never moves an existing account; it only signs up a new
/// one, and the answer is the same for any email, so admins cannot probe which emails have an
/// account.
async fn create(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    Form(fields): Form<Fields>,
) -> Response {
    if !admin(&current) {
        return redirect_with(jar, PROFILE, &Flash::alert(t("invitations.create.failure")));
    }
    let result = service::invite(
        &state,
        &current.family,
        &current.user,
        field(&fields, "invitation[email]"),
        field(&fields, "invitation[role]"),
        now(),
    )
    .await;
    let flash = match result {
        Ok(_) => Flash::notice(t("invitations.create.success")),
        Err(InvitationError::OwnEmail) => Flash::alert(t("invitations.create.own_email")),
        Err(InvitationError::Db(error)) => {
            tracing::error!(%error, "creating an invitation failed");
            Flash::alert(t("invitations.create.failure"))
        }
        Err(_) => Flash::alert(t("invitations.create.failure")),
    };
    redirect_with(jar, PROFILE, &flash)
}

/// `DELETE /invitations/:id`.
async fn destroy(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    Path(id): Path<String>,
) -> Result<Response, kernel::AppError> {
    if !admin(&current) {
        return Ok(redirect_with(
            jar,
            PROFILE,
            &Flash::alert(t("invitations.destroy.not_authorized")),
        ));
    }
    let Ok(id) = Uuid::parse_str(&id) else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    if Invitation::find(&state.db, current.family.id, id)
        .await?
        .is_none()
    {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    let flash = if Invitation::destroy(&state.db, current.family.id, id).await? {
        Flash::notice(t("invitations.destroy.success"))
    } else {
        Flash::alert(t("invitations.destroy.failure"))
    };
    Ok(redirect_with(jar, PROFILE, &flash))
}

/// `GET /invitations/bulk`.
async fn bulk_new(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
) -> Response {
    if !admin(&current) {
        return redirect_with(jar, PROFILE, &Flash::alert(t("invitations.create.failure")));
    }
    let roles = [
        (t("invitations.bulk_new.role_guest"), "guest"),
        (t("invitations.bulk_new.role_member"), "member"),
    ];
    let choices: Vec<(&str, &str)> = roles
        .iter()
        .map(|(label, value)| (label.as_str(), *value))
        .collect();
    let form = FormBuilder::new("bulk_invitation").form_with(
        "/invitations/bulk",
        "post",
        &Attrs::new().set("class", "space-y-4"),
        |form| {
            let emails = form.textarea(
                "emails",
                &Field::new()
                    .required()
                    .attr("rows", 6)
                    .placeholder(&t("invitations.bulk_new.emails_placeholder"))
                    .label(&t("invitations.bulk_new.emails_label")),
            );
            let role = form.select(
                "role",
                &choices,
                &Field::new().label(&t("invitations.bulk_new.role_label")),
            );
            let submit = Button::new()
                .text(&t("invitations.bulk_new.submit"))
                .attr("type", "submit")
                .full_width()
                .render();
            Html(format!("{}{}{}", emails.0, role.0, submit.0))
        },
    );
    let body = Dialog::new()
        .header(
            DialogHeader::new()
                .title(&t("invitations.bulk_new.title"))
                .subtitle(&subtitle("invitations.bulk_new.subtitle", &current)),
        )
        .body(form)
        .render();
    dialog_page(
        &state,
        &current,
        jar,
        "/invitations/bulk",
        &t("invitations.bulk_new.title"),
        body,
    )
    .await
}

/// `POST /invitations/bulk`. The role is checked against [`BULK_INVITE_ROLES`] before use, so it
/// can never be an escalated value, and an oversized batch is refused before any invitation is
/// created or mail queued.
async fn bulk_create(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    Form(fields): Form<Fields>,
) -> Response {
    let rejected = |jar, message: String| redirect_with(jar, PROFILE, &Flash::alert(message));
    if !admin(&current) {
        return rejected(jar, t("invitations.create.failure"));
    }
    let role = field(&fields, "bulk_invitation[role]");
    if !BULK_INVITE_ROLES.contains(&role) {
        return rejected(jar, t("invitations.bulk_create.invalid_role"));
    }
    let mut bulk = BulkInvitation::new(role, field(&fields, "bulk_invitation[emails]"));
    if bulk.over_limit() {
        return rejected(
            jar,
            t_with(
                "invitations.bulk_create.too_many",
                &[("max", &MAX_BULK_INVITES)],
            ),
        );
    }
    if bulk.emails().is_empty() {
        return rejected(jar, t("invitations.bulk_create.no_emails"));
    }
    bulk.process(&state, &current.family, &current.user, now())
        .await;
    let body = bulk_report(&bulk);
    dialog_page(
        &state,
        &current,
        jar,
        "/invitations/bulk",
        &t("invitations.bulk_create.title"),
        body,
    )
    .await
}

/// `invitations/bulk_create.html.erb`.
fn bulk_report(bulk: &BulkInvitation) -> Html {
    let rows: String = bulk
        .results()
        .iter()
        .map(|result| {
            let tone = match result.status {
                BulkStatus::Sent | BulkStatus::LinkOnly => "success",
                BulkStatus::Invalid => "error",
            };
            let pill = Pill::new()
                .label(&t(&format!(
                    "invitations.bulk_create.status.{}",
                    result.status.as_str()
                )))
                .tone(tone)
                .marker(false)
                .size("sm")
                .render();
            format!(
                "<div class=\"flex items-center justify-between gap-2 bg-container p-3 shadow-border-xs rounded-lg\">\
                 <p class=\"text-primary text-sm truncate\">{}</p>{}</div>",
                escape(&result.email),
                pill.0
            )
        })
        .collect();
    let list = if rows.is_empty() {
        String::new()
    } else {
        format!("<div class=\"space-y-2 max-h-72 overflow-y-auto\">{rows}</div>")
    };
    let summary = t_with(
        "invitations.bulk_create.summary",
        &[
            ("sent", &bulk.sent()),
            ("link_only", &bulk.link_only()),
            ("invalid", &bulk.invalid()),
        ],
    );
    let download = Button::new()
        .text(&t("invitations.bulk_create.download"))
        .variant("secondary")
        .class("flex-1 justify-center")
        .data("action", "text-download#download")
        .render();
    let invite_more = Link::new()
        .text(&t("invitations.bulk_create.invite_more"))
        .href("/invitations/bulk")
        .variant("primary")
        .frame("modal")
        .class("flex-1 justify-center")
        .render();
    let body = Html(format!(
        "<div class=\"space-y-4\"><p class=\"text-primary text-sm\">{summary}</p>{list}\
         <div class=\"flex items-center gap-2\" data-controller=\"text-download\" \
         data-text-download-filename-value=\"invitation-report.txt\">\
         <span data-text-download-target=\"source\" class=\"hidden\">{report}</span>{download}{invite_more}</div></div>",
        summary = escape(&summary),
        report = escape(&bulk.report_text()),
        download = download.0,
        invite_more = invite_more.0,
    ));
    Dialog::new()
        .header(DialogHeader::new().title(&t("invitations.bulk_create.title")))
        .body(body)
        .render()
}

/// `GET /invitations/:token/accept`: offers to create an account for the invitation. The page
/// reads the same whether or not the email already has an account.
async fn accept(
    State(state): State<AppState>,
    axum::extract::Extension(RequestLocale(locale)): axum::extract::Extension<RequestLocale>,
    Path(token): Path<String>,
) -> Result<Response, kernel::AppError> {
    let Some(invitation) = Invitation::find_by_token(&state.db, &token)
        .await?
        .filter(|invitation| invitation.pending(now()))
    else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let family: Option<Family> = Family::find(&state.db, invitation.family_id).await?;
    let inviter = User::find(&state.db, invitation.family_id, invitation.inviter_id).await?;
    let title = t_with(
        "invitations.accept_choice.title",
        &[(
            "family",
            &family.and_then(|family| family.name).unwrap_or_default(),
        )],
    );
    let role = ui::i18n::t_or(
        &format!("invitations.new.role_{}", invitation.role()),
        &service::role_label(invitation.role()),
    );
    let message = t_with(
        "invitations.accept_choice.message",
        &[
            (
                "inviter",
                &inviter.map(|user| user.display_name()).unwrap_or_default(),
            ),
            ("role", &role),
        ],
    );
    let create_account = Link::new()
        .text(&t("invitations.accept_choice.create_account"))
        .href(&format!(
            "/registration/new?invitation={}",
            invitation.token()
        ))
        .variant("outline")
        .size("lg")
        .full_width()
        .render();
    let body = Html(format!(
        "<div class=\"space-y-1 mb-6 text-center\"><p class=\"text-secondary\">{message}</p></div>\
         <div class=\"space-y-4\">{create_account}\
         <p class=\"text-secondary text-sm text-center\">{hint}</p></div>",
        message = escape(&message),
        create_account = create_account.0,
        hint = escape(&t("invitations.accept_choice.existing_account_hint")),
    ));
    let mut layout = Layout::new();
    layout.locale = locale;
    let page = Page::new(body).title(&title);
    Ok(HtmlResponse(layout.auth(&page).0).into_response())
}
