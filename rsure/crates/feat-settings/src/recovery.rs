//! Password reset by email and confirmation of a changed email address (WS-40).
//!
//! Everything here needs outgoing mail (see [`kernel::mail`]). Without it the reset pages answer
//! with a redirect to the login page and the CLI (`rsure user reset-password`) remains the way
//! back in.

use std::collections::HashMap;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use askama::Template;
use axum::{
    Router,
    extract::{Extension, Form, Path, Query, State},
    http::StatusCode,
    response::{Html as ResponseHtml, IntoResponse, Redirect, Response},
    routing::get,
};
use axum_extra::extract::cookie::SignedCookieJar;
use kernel::{
    AppState,
    auth::{
        CurrentUser,
        csrf::PageCsrf,
        flash::{self, Flash},
        throttle::Throttle,
        tokens::{self, Purpose},
        users::{self, CreateUserError, EmailChange, EmailChangeError},
    },
    localize::RequestLocale,
    mail::{self, Email, MailSettings},
    models::{User, normalize_email},
};
use ui::{
    html::Html,
    i18n::{t, t_with},
    layouts::{Layout, Page},
};
use uuid::Uuid;

/// Reset requests an address may make: enough for a typo or two, too few to flood an inbox.
static RESET_THROTTLE: LazyLock<Throttle> =
    LazyLock::new(|| Throttle::new(5, Duration::from_secs(15 * 60)));

const LINK_EXPIRY_HOURS: u32 = 24;

#[derive(Template)]
#[template(path = "recovery/request.html")]
struct RequestForm {
    title: String,
    pending: bool,
    requested: String,
    csrf_token: String,
    email_label: String,
    button_html: String,
    back: String,
}

#[derive(Template)]
#[template(path = "recovery/reset.html")]
struct ResetForm {
    title: String,
    token: String,
    error: String,
    csrf_token: String,
    password_label: String,
    confirmation_label: String,
    button_html: String,
}

#[derive(Template)]
#[template(path = "mail/message.html")]
struct MailMessage {
    heading: String,
    paragraphs: Vec<String>,
    link: String,
    cta: String,
    footer: String,
}

impl MailMessage {
    fn into_email(self, to: String, subject: String) -> Result<Email, askama::Error> {
        let html = self.render()?;
        let mut text = String::new();
        if !self.heading.is_empty() {
            text.push_str(&format!("{}\n\n", self.heading));
        }
        for paragraph in &self.paragraphs {
            text.push_str(&format!("{paragraph}\n\n"));
        }
        text.push_str(&format!("{}: {}\n", self.cta, self.link));
        if !self.footer.is_empty() {
            text.push_str(&format!("\n{}\n", self.footer));
        }
        Ok(Email {
            to,
            subject,
            text,
            html,
        })
    }
}

/// Routes usable before sign-in. The app applies the anonymous CSRF layer.
pub(crate) fn public_routes() -> Router<AppState> {
    Router::new()
        .route("/password_reset/new", get(new_reset))
        .route(
            "/password_reset",
            axum::routing::post(create_reset).patch(update_reset),
        )
        .route("/password_reset/edit", get(edit_reset))
        .route("/email_confirmation/new", get(confirm_email))
}

/// Routes for a signed-in user.
pub(crate) fn routes() -> Router<AppState> {
    Router::new().route(
        "/users/{id}/resend_confirmation_email",
        get(resend_confirmation_email),
    )
}

fn mail_settings() -> Option<MailSettings> {
    mail::settings()
}

/// Whether the "Forgot your password?" link and the reset pages are available.
pub(crate) fn password_reset_enabled() -> bool {
    mail_settings().is_some()
}

fn now() -> chrono::NaiveDateTime {
    chrono::Utc::now().naive_utc()
}

fn disabled(jar: SignedCookieJar) -> Response {
    let jar = flash::set(jar, &Flash::alert(t("password_resets.disabled")));
    (jar, Redirect::to("/sessions/new")).into_response()
}

fn button(text: &str) -> String {
    ui::ds::button::Button::new()
        .variant("primary")
        .text(text)
        .attr("type", "submit")
        .render()
        .0
}

fn render_page(
    body: Result<String, askama::Error>,
    csrf: PageCsrf,
    locale: &str,
    title: &str,
    status: StatusCode,
) -> Response {
    let (jar, token) = csrf.into_parts();
    let body = match body {
        Ok(body) => body,
        Err(error) => return kernel::AppError::from(error).into_response(),
    };
    let mut layout = Layout::new().csrf_token(Some(&token));
    layout.locale = locale.to_string();
    let page = Page::new(Html::raw(body)).title(title);
    (jar, (status, ResponseHtml(layout.auth(&page).0))).into_response()
}

async fn new_reset(
    jar: SignedCookieJar,
    Extension(RequestLocale(locale)): Extension<RequestLocale>,
    csrf: PageCsrf,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if !password_reset_enabled() {
        return disabled(jar);
    }
    let title = t("password_resets.new.title");
    let body = RequestForm {
        title: title.clone(),
        pending: query.get("step").is_some_and(|step| step == "pending"),
        requested: t("password_resets.new.requested"),
        csrf_token: String::new(),
        email_label: t("sessions.new.email"),
        button_html: button(&t("password_resets.new.submit")),
        back: t("password_resets.new.back"),
    };
    let body = RequestForm {
        csrf_token: csrf.token.clone(),
        ..body
    };
    render_page(body.render(), csrf, &locale, &title, StatusCode::OK)
}

/// Queues a reset link for the address, if it belongs to a user with a local password. The reply
/// is the same either way, so the form cannot be used to find out who has an account.
async fn create_reset(
    State(state): State<AppState>,
    jar: SignedCookieJar,
    Form(fields): Form<HashMap<String, String>>,
) -> Response {
    let Some(settings) = mail_settings() else {
        return disabled(jar);
    };
    let email = normalize_email(fields.get("email").map(String::as_str).unwrap_or_default());
    if RESET_THROTTLE.allow(&email, Instant::now())
        && let Err(error) = send_reset_link(&state, &settings, &email).await
    {
        tracing::error!(%error, "queueing a password reset email failed");
    }
    Redirect::to("/password_reset/new?step=pending").into_response()
}

async fn send_reset_link(
    state: &AppState,
    settings: &MailSettings,
    email: &str,
) -> anyhow::Result<()> {
    let Some(user) = User::find_by_email(&state.db, email).await? else {
        return Ok(());
    };
    // No local password means the account signs in some other way and has nothing to reset.
    let Some(digest) = user.password_digest.as_deref().filter(|d| !d.is_empty()) else {
        return Ok(());
    };
    let token = tokens::generate(
        &state.config.secret_key_base,
        Purpose::PasswordReset,
        user.id,
        &tokens::password_fingerprint(digest),
        now(),
    );
    let link = settings.url(&format!("/password_reset/edit?token={token}"));
    let product = ui::layouts::Layout::new().product_name;
    let message = MailMessage {
        heading: String::new(),
        paragraphs: vec![t_with(
            "password_mailer.password_reset.request_made",
            &[("product_name", &product)],
        )],
        link,
        cta: t("password_mailer.password_reset.cta"),
        footer: t("password_mailer.password_reset.ignore_if_not_requested"),
    };
    let subject = t_with(
        "password_mailer.password_reset.subject",
        &[("product_name", &product)],
    );
    mail::enqueue(&state.db, &message.into_email(email.to_owned(), subject)?).await?;
    Ok(())
}

async fn find_user(state: &AppState, id: Uuid) -> Option<User> {
    sqlx::query_as("SELECT * FROM users WHERE id = $1 AND active")
        .bind(id)
        .fetch_optional(&state.db)
        .await
        .ok()
        .flatten()
}

/// The user a reset token was issued to, while it is still good: the right purpose, unexpired
/// and not used already (a new password has a new salt).
async fn user_for_reset_token(state: &AppState, token: &str) -> Option<User> {
    let verified = tokens::verify(
        &state.config.secret_key_base,
        Purpose::PasswordReset,
        token,
        now(),
    )?;
    let user = find_user(state, verified.user_id).await?;
    let digest = user.password_digest.as_deref().filter(|d| !d.is_empty())?;
    verified
        .matches(&tokens::password_fingerprint(digest))
        .then_some(user)
}

fn invalid_token(jar: SignedCookieJar) -> Response {
    let jar = flash::set(
        jar,
        &Flash::alert(t("password_resets.update.invalid_token")),
    );
    (jar, Redirect::to("/password_reset/new")).into_response()
}

fn reset_form(token: &str, error: String, csrf: &PageCsrf) -> Result<String, askama::Error> {
    ResetForm {
        title: t("password_resets.edit.title"),
        token: urlencode(token),
        error,
        csrf_token: csrf.token.clone(),
        password_label: t("passwords.edit.password"),
        confirmation_label: t("activerecord.attributes.user.password_confirmation"),
        button_html: button(&t("password_resets.edit.submit")),
    }
    .render()
}

/// Tokens are URL-safe base64 and a dot already; this keeps a hand-edited one from breaking the
/// form's action URL.
fn urlencode(text: &str) -> String {
    url::form_urlencoded::byte_serialize(text.as_bytes()).collect()
}

async fn edit_reset(
    State(state): State<AppState>,
    jar: SignedCookieJar,
    Extension(RequestLocale(locale)): Extension<RequestLocale>,
    csrf: PageCsrf,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if !password_reset_enabled() {
        return disabled(jar);
    }
    let token = query.get("token").map(String::as_str).unwrap_or_default();
    if user_for_reset_token(&state, token).await.is_none() {
        return invalid_token(jar);
    }
    let body = reset_form(token, String::new(), &csrf);
    render_page(
        body,
        csrf,
        &locale,
        &t("password_resets.edit.title"),
        StatusCode::OK,
    )
}

async fn update_reset(
    State(state): State<AppState>,
    jar: SignedCookieJar,
    Extension(RequestLocale(locale)): Extension<RequestLocale>,
    csrf: PageCsrf,
    Query(query): Query<HashMap<String, String>>,
    Form(fields): Form<HashMap<String, String>>,
) -> Response {
    if !password_reset_enabled() {
        return disabled(jar);
    }
    let token = query.get("token").map(String::as_str).unwrap_or_default();
    let Some(user) = user_for_reset_token(&state, token).await else {
        return invalid_token(jar);
    };
    let field = |name: &str| fields.get(name).map(String::as_str).unwrap_or_default();
    let password = field("user[password]");
    let failure = if password.trim().is_empty() {
        Some(t("errors.messages.blank"))
    } else if password != field("user[password_confirmation]") {
        Some(t_with(
            "errors.messages.confirmation",
            &[("attribute", &t("passwords.edit.password"))],
        ))
    } else {
        match users::complete_password_reset(
            &state.db,
            &user,
            password,
            kernel::auth::password::COST,
        )
        .await
        {
            Ok(()) => None,
            Err(CreateUserError::Password(error)) => Some(error.to_string()),
            Err(error) => {
                tracing::error!(%error, "completing a password reset failed");
                Some(t("password_resets.update.invalid_token"))
            }
        }
    };
    match failure {
        None => {
            let jar = flash::set(jar, &Flash::notice(t("password_resets.update.success")));
            (jar, Redirect::to("/sessions/new")).into_response()
        }
        Some(error) => {
            let body = reset_form(token, error, &csrf);
            render_page(
                body,
                csrf,
                &locale,
                &t("password_resets.edit.title"),
                StatusCode::UNPROCESSABLE_ENTITY,
            )
        }
    }
}

/// Mails the user a link to confirm the address saved as `unconfirmed_email`.
pub(crate) async fn send_confirmation_email(state: &AppState, user: &User) -> anyhow::Result<bool> {
    let (Some(settings), Some(pending)) = (mail_settings(), user.unconfirmed_email.as_ref()) else {
        return Ok(false);
    };
    let token = tokens::generate(
        &state.config.secret_key_base,
        Purpose::EmailConfirmation,
        user.id,
        pending.as_str(),
        now(),
    );
    let product = ui::layouts::Layout::new().product_name;
    let message = MailMessage {
        heading: t("email_confirmation_mailer.confirmation_email.greeting"),
        paragraphs: vec![t("email_confirmation_mailer.confirmation_email.body")],
        link: settings.url(&format!("/email_confirmation/new?token={token}")),
        cta: t("email_confirmation_mailer.confirmation_email.cta"),
        footer: t_with(
            "email_confirmation_mailer.confirmation_email.expiry_notice",
            &[("hours", &LINK_EXPIRY_HOURS)],
        ),
    };
    let subject = t_with(
        "email_confirmation_mailer.confirmation_email.subject",
        &[("product_name", &product)],
    );
    mail::enqueue(
        &state.db,
        &message.into_email(pending.as_str().to_owned(), subject)?,
    )
    .await?;
    Ok(true)
}

async fn confirm_email(
    State(state): State<AppState>,
    jar: SignedCookieJar,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let token = query.get("token").map(String::as_str).unwrap_or_default();
    let confirmed = confirm_with_token(&state, token).await;
    if confirmed {
        let jar = flash::set(
            jar,
            &Flash::notice(t("email_confirmations.new.success_login")),
        );
        (jar, Redirect::to("/sessions/new")).into_response()
    } else {
        let jar = flash::set(
            jar,
            &Flash::alert(t("email_confirmations.new.invalid_token")),
        );
        (jar, Redirect::to("/")).into_response()
    }
}

async fn confirm_with_token(state: &AppState, token: &str) -> bool {
    let Some(verified) = tokens::verify(
        &state.config.secret_key_base,
        Purpose::EmailConfirmation,
        token,
        now(),
    ) else {
        return false;
    };
    let Some(user) = find_user(state, verified.user_id).await else {
        return false;
    };
    // The link names the address it was sent to; if the pending address changed since, it is stale.
    let Some(pending) = user.unconfirmed_email.as_ref() else {
        return false;
    };
    if !verified.matches(pending.as_str()) {
        return false;
    }
    users::confirm_email_change(&state.db, &user)
        .await
        .unwrap_or(false)
}

async fn resend_confirmation_email(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    Path(id): Path<Uuid>,
) -> Response {
    if id != current.user.id {
        return StatusCode::NOT_FOUND.into_response();
    }
    let sent = match send_confirmation_email(&state, &current.user).await {
        Ok(sent) => sent,
        Err(error) => return kernel::AppError::from(error).into_response(),
    };
    let flash = if sent {
        Flash::notice(t("users.resend_confirmation_email.success"))
    } else {
        Flash::alert(t("users.resend_confirmation_email.no_pending_change"))
    };
    (flash::set(jar, &flash), Redirect::to("/settings/profile")).into_response()
}

/// `UsersController#update` for a changed email: replaces the address, or keeps it pending until
/// the link mailed to the new inbox is opened (Sure's `require_email_confirmation`, which needs
/// mail to be set up here).
pub(crate) async fn change_email(
    state: &AppState,
    current: &CurrentUser,
    jar: SignedCookieJar,
    new_email: &str,
) -> Response {
    let confirm = mail_settings().is_some()
        && kernel::models::Settings::require_email_confirmation(&state.db)
            .await
            .unwrap_or(true);
    let outcome = users::initiate_email_change(&state.db, &current.user, new_email, confirm).await;
    let flash = match outcome {
        Ok(EmailChange::Replaced | EmailChange::Unchanged) => {
            Flash::notice(t("users.update.success"))
        }
        Ok(EmailChange::PendingConfirmation) => {
            let user = find_user(state, current.user.id).await;
            let queued = match user {
                Some(user) => send_confirmation_email(state, &user)
                    .await
                    .unwrap_or_else(|error| {
                        tracing::error!(%error, "queueing a confirmation email failed");
                        false
                    }),
                None => false,
            };
            if queued {
                Flash::notice(t("users.update.email_change_initiated"))
            } else {
                Flash::alert(t("users.update.email_change_failed"))
            }
        }
        Err(EmailChangeError::Db(error)) => {
            tracing::error!(%error, "changing the email address failed");
            Flash::alert(t("users.update.email_change_failed"))
        }
        Err(error) => Flash::alert(capitalize(&error.to_string())),
    };
    (flash::set(jar, &flash), Redirect::to("/settings/profile")).into_response()
}

fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}
