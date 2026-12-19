//! Sign-in, first-run registration, password changes and onboarding routes.
use std::collections::HashMap;

use askama::Template;
use axum::{
    Router,
    extract::{Extension, Form, Path, Query, State},
    http::StatusCode,
    response::{Html as ResponseHtml, IntoResponse, Redirect, Response},
    routing::get,
};
use axum_extra::extract::cookie::SignedCookieJar;
use kernel::localize::RequestLocale;
use kernel::{
    AppState,
    auth::{self, CurrentUser, csrf::PageCsrf, users},
};
use ui::{
    html::{Html, escape},
    i18n::t,
    layouts::{AuthTab, Layout, Page},
};
use uuid::Uuid;

#[derive(Template)]
#[template(path = "auth/form.html")]
struct AuthForm {
    title: String,
    csrf_token: String,
    email_label: String,
    email_placeholder: String,
    email_value: String,
    password_label: String,
    password_placeholder: String,
    registration: bool,
    button_html: String,
    forgot_password: Option<String>,
    requirement_length: String,
    requirement_case: String,
    requirement_number: String,
    requirement_special: String,
}

#[derive(Template)]
#[template(path = "auth/password.html")]
struct PasswordForm {
    title: String,
    challenge_label: String,
    password_label: String,
    confirmation_label: String,
    csrf_token: String,
    button_html: String,
}

#[derive(Template)]
#[template(path = "auth/onboarding.html")]
struct OnboardingForm {
    title: String,
    subtitle: String,
    csrf_token: String,
    user_id: String,
    first_name: String,
    last_name: String,
    family_name: String,
    country: String,
    moniker: String,
    invited: bool,
    first_name_label: String,
    first_name_placeholder: String,
    last_name_label: String,
    last_name_placeholder: String,
    moniker_prompt: String,
    moniker_family: String,
    moniker_group: String,
    family_name_label: String,
    family_name_placeholder: String,
    country_label: String,
    household_label: String,
    household_placeholder: String,
    group_label: String,
    group_placeholder: String,
    button_html: String,
}

#[derive(Template)]
#[template(path = "auth/preferences.html")]
struct PreferencesForm {
    title: String,
    subtitle: String,
    csrf_token: String,
    user_id: String,
    locale: String,
    currency: String,
    date_format: String,
    timezone: String,
    theme: String,
    locale_label: String,
    currency_label: String,
    date_format_label: String,
    timezone_label: String,
    theme_label: String,
    theme_system: String,
    theme_light: String,
    theme_dark: String,
    button_html: String,
}

/// Routes usable before sign-in. The app applies the anonymous CSRF layer.
pub(crate) fn public_routes() -> Router<AppState> {
    Router::new()
        .route("/sessions/new", get(login_page))
        .route("/sessions", get(session_index).post(login))
        .route("/registration/new", get(registration_page))
        .route("/registration", axum::routing::post(register))
}

/// Authenticated routes; the app applies login and session CSRF layers.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/sessions/{id}", axum::routing::delete(logout))
        .route("/password/edit", get(password_page))
        .route("/password", axum::routing::patch(change_password))
        .route("/onboarding", get(onboarding_page))
        .route("/onboarding/preferences", get(preferences_page))
}

async fn session_index() -> Redirect {
    Redirect::to("/sessions/new")
}

async fn login_page(
    State(state): State<AppState>,
    Extension(RequestLocale(locale)): Extension<RequestLocale>,
    csrf: PageCsrf,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let show_signup = !has_users(&state).await.unwrap_or(true);
    auth_form(
        csrf,
        false,
        show_signup,
        &locale,
        query.get("email").cloned().unwrap_or_default(),
    )
}

async fn registration_page(
    State(state): State<AppState>,
    Extension(RequestLocale(locale)): Extension<RequestLocale>,
    csrf: PageCsrf,
) -> Response {
    if has_users(&state).await.unwrap_or(true) {
        return StatusCode::NOT_FOUND.into_response();
    }
    auth_form(csrf, true, true, &locale, String::new())
}

fn auth_form(
    csrf: PageCsrf,
    registration: bool,
    show_signup: bool,
    locale: &str,
    email_value: String,
) -> Response {
    let (jar, token) = csrf.into_parts();
    let (title, submit) = if registration {
        (t("registrations.new.title"), t("registrations.new.submit"))
    } else {
        (t("sessions.new.title"), t("sessions.new.submit"))
    };
    let body = AuthForm {
        title: title.clone(),
        csrf_token: token.clone(),
        button_html: ui::ds::button::Button::new()
            .variant("primary")
            .text(&submit)
            .attr("type", "submit")
            .render()
            .0,
        email_label: t("sessions.new.email"),
        email_placeholder: if registration {
            "you@example.com".to_string()
        } else {
            t("sessions.new.email_placeholder")
        },
        email_value,
        password_label: t("sessions.new.password"),
        password_placeholder: t(if registration {
            "registrations.new.password_placeholder"
        } else {
            "sessions.new.password_placeholder"
        }),
        registration,
        forgot_password: (!registration && crate::recovery::password_reset_enabled())
            .then(|| t("sessions.new.forgot_password")),
        requirement_length: t("registrations.new.password_requirements.length"),
        requirement_case: t("registrations.new.password_requirements.case"),
        requirement_number: t("registrations.new.password_requirements.number"),
        requirement_special: t("registrations.new.password_requirements.special"),
    }
    .render()
    .expect("auth template renders");
    let mut page = Page::new(Html::raw(body)).title(&title);
    page.auth_tab = if registration || show_signup {
        Some(if registration {
            AuthTab::SignUp
        } else {
            AuthTab::SignIn
        })
    } else {
        None
    };
    let mut layout = Layout::new().csrf_token(Some(&token));
    layout.locale = locale.to_string();
    let document = layout.auth(&page);
    (jar, ResponseHtml(document.0)).into_response()
}

async fn login(
    State(state): State<AppState>,
    jar: SignedCookieJar,
    Form(fields): Form<HashMap<String, String>>,
) -> Response {
    let email = fields.get("email").map(String::as_str).unwrap_or_default();
    let password = fields
        .get("password")
        .map(String::as_str)
        .unwrap_or_default();
    let Ok(Some(user)) = users::authenticate_by_email(&state.db, email, password).await else {
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            ResponseHtml(escape(&t("sessions.create.invalid_credentials"))),
        )
            .into_response();
    };
    let now = database_now(&state).await;
    let Ok(Some(session)) = users::sign_in(&state.db, &user, None, None, now).await else {
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            ResponseHtml(escape(&t("sessions.create.invalid_credentials"))),
        )
            .into_response();
    };
    (auth::sign_in_cookie(jar, &session), Redirect::to("/")).into_response()
}

const FIRST_REGISTRATION_LOCK: i64 = 8_391_247;

async fn register(
    State(state): State<AppState>,
    jar: SignedCookieJar,
    Form(fields): Form<HashMap<String, String>>,
) -> Result<Response, kernel::AppError> {
    if has_users(&state).await? {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    let email = kernel::models::normalize_email(
        fields
            .get("user[email]")
            .map(String::as_str)
            .unwrap_or_default(),
    );
    let password = fields
        .get("user[password]")
        .map(String::as_str)
        .unwrap_or_default();
    if !valid_email(&email)
        || !strong_password(password)
        || fields
            .get("user[password_confirmation]")
            .is_some_and(|value| value != password)
    {
        return Ok(registration_failure());
    }
    let Ok(digest) = kernel::auth::password::digest(password) else {
        return Ok(registration_failure());
    };
    let now = chrono::Utc::now().naive_utc();
    let mut tx = state.db.begin().await?;
    kernel::db::advisory_xact_lock_bigint(&mut tx, FIRST_REGISTRATION_LOCK).await?;
    if sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM users)")
        .fetch_one(&mut *tx)
        .await?
    {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    let family_id: Uuid = sqlx::query_scalar(
        "INSERT INTO families (created_at, updated_at) VALUES ($1, $1) RETURNING id",
    )
    .bind(now)
    .fetch_one(&mut *tx)
    .await?;
    let user_id: Uuid = sqlx::query_scalar(
        "INSERT INTO users (family_id, email, password_digest, role, created_at, updated_at,
                            last_login_at, sessions_count)
         VALUES ($1, $2, $3, $4, $5, $5, $5, 1) RETURNING id",
    )
    .bind(family_id)
    .bind(kernel::encryption::EncryptedEmail::new(email))
    .bind(digest)
    .bind(kernel::models::Role::SuperAdmin)
    .bind(now)
    .fetch_one(&mut *tx)
    .await?;
    let session: kernel::models::Session = sqlx::query_as(
        "INSERT INTO sessions (user_id, created_at, updated_at) VALUES ($1, $2, $2) RETURNING *",
    )
    .bind(user_id)
    .bind(now)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok((
        auth::sign_in_cookie(jar, &session),
        Redirect::to("/onboarding"),
    )
        .into_response())
}

fn registration_failure() -> Response {
    (
        StatusCode::UNPROCESSABLE_ENTITY,
        ResponseHtml(escape(&t("registrations.create.failure"))),
    )
        .into_response()
}

fn valid_email(email: &str) -> bool {
    let Some((local, domain)) = email.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && !domain.is_empty()
        && local
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || ".!#$%&'*+/=?^_`{|}~-".contains(c))
        && domain.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
                && label
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_alphanumeric())
                && label
                    .chars()
                    .last()
                    .is_some_and(|c| c.is_ascii_alphanumeric())
        })
}

fn strong_password(password: &str) -> bool {
    password.chars().count() >= 8
        && password.len() <= kernel::auth::password::MAX_BYTES
        && password.chars().any(|c| c.is_ascii_lowercase())
        && password.chars().any(|c| c.is_ascii_uppercase())
        && password.chars().any(|c| c.is_ascii_digit())
        && password
            .chars()
            .any(|c| "!@#$%^&*(),.?\":{}|<>".contains(c))
}

async fn logout(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    Path(id): Path<Uuid>,
) -> Response {
    if id != current.session.id {
        return StatusCode::NOT_FOUND.into_response();
    }
    match auth::sign_out(&state.db, jar, current.session.id).await {
        Ok(jar) => (jar, Redirect::to("/sessions/new")).into_response(),
        Err(error) => kernel::AppError::from(error).into_response(),
    }
}

async fn password_page(State(state): State<AppState>, current: CurrentUser) -> Response {
    let csrf_token = current.csrf_token(&state.config.secret_key_base);
    let title = t("passwords.edit.title");
    let page = PasswordForm {
        title: title.clone(),
        challenge_label: t("passwords.edit.password_challenge"),
        password_label: t("passwords.edit.password"),
        confirmation_label: t("activerecord.attributes.user.password_confirmation"),
        csrf_token,
        button_html: ui::ds::button::Button::new()
            .variant("primary")
            .text(&t("passwords.edit.submit"))
            .attr("type", "submit")
            .render()
            .0,
    };
    let body = match page.render() {
        Ok(body) => body,
        Err(error) => return kernel::AppError::from(error).into_response(),
    };
    let page = Page::new(Html::raw(body)).title(&title);
    let layout = Layout::for_request(&state, &current)
        .await
        .path("/password/edit");
    ResponseHtml(layout.application(&page).0).into_response()
}

async fn change_password(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    Form(fields): Form<HashMap<String, String>>,
) -> Response {
    let challenge = fields
        .get("user[password_challenge]")
        .map(String::as_str)
        .unwrap_or_default();
    let password = fields
        .get("user[password]")
        .map(String::as_str)
        .unwrap_or_default();
    let confirmation = fields
        .get("user[password_confirmation]")
        .map(String::as_str)
        .unwrap_or_default();
    let email = current
        .user
        .email
        .as_ref()
        .map(ToString::to_string)
        .unwrap_or_default();
    if challenge.is_empty()
        || password != confirmation
        || password.trim().is_empty()
        || password.chars().count() < 8
        || password.len() > kernel::auth::password::MAX_BYTES
    {
        return StatusCode::UNPROCESSABLE_ENTITY.into_response();
    }
    let Ok(Some(user)) = users::authenticate_by_email(&state.db, &email, challenge).await else {
        return StatusCode::UNPROCESSABLE_ENTITY.into_response();
    };
    if user.id != current.user.id {
        return StatusCode::UNPROCESSABLE_ENTITY.into_response();
    }
    let Ok(digest) = kernel::auth::password::digest(password) else {
        return StatusCode::UNPROCESSABLE_ENTITY.into_response();
    };
    let mut tx = match state.db.begin().await {
        Ok(tx) => tx,
        Err(error) => return kernel::AppError::from(error).into_response(),
    };
    let update = sqlx::query(
        "WITH removed AS (DELETE FROM sessions WHERE user_id = $2 AND id <> $3 RETURNING id) \
         UPDATE users SET password_digest = $1, \
             sessions_count = greatest(sessions_count - (SELECT count(*)::integer FROM removed), 0), \
             updated_at = (now() AT TIME ZONE 'utc') WHERE id = $2",
    )
    .bind(digest)
    .bind(current.user.id)
    .bind(current.session.id)
    .execute(&mut *tx)
    .await;
    if update.is_err() {
        return StatusCode::UNPROCESSABLE_ENTITY.into_response();
    }
    let audit = sqlx::query(
        "INSERT INTO security_audit_logs (event_type, user_id, user_email, metadata, created_at, updated_at) \
         VALUES ('password_changed', $1, $2, '{}'::jsonb, (now() AT TIME ZONE 'utc'), (now() AT TIME ZONE 'utc'))",
    )
    .bind(current.user.id)
    .bind(current.user.email.clone())
    .execute(&mut *tx)
    .await;
    if audit.is_err() || tx.commit().await.is_err() {
        return StatusCode::UNPROCESSABLE_ENTITY.into_response();
    }
    let flash = kernel::auth::flash::Flash::notice(t("passwords.update.success"));
    let jar = kernel::auth::flash::set(jar, &flash);
    (jar, Redirect::to("/")).into_response()
}

async fn onboarding_page(State(state): State<AppState>, current: CurrentUser) -> Response {
    let csrf_token = current.csrf_token(&state.config.secret_key_base);
    let product_name = Layout::new().product_name;
    let moniker_prompt = ui::i18n::t_with(
        "onboardings.show.moniker_prompt",
        &[("product_name", &product_name)],
    );
    let user_id = current.user.id.to_string();
    let first_name = current
        .user
        .first_name
        .as_ref()
        .map(ToString::to_string)
        .unwrap_or_default();
    let last_name = current
        .user
        .last_name
        .as_ref()
        .map(ToString::to_string)
        .unwrap_or_default();
    let family_name = current.family.name.as_deref().unwrap_or_default();
    let country = current.family.country.as_deref().unwrap_or_default();
    let template = OnboardingForm {
        title: t("onboardings.show.title"),
        subtitle: t("onboardings.show.subtitle"),
        csrf_token: csrf_token.clone(),
        user_id: user_id.clone(),
        first_name: first_name.clone(),
        last_name: last_name.clone(),
        family_name: family_name.to_string(),
        country: country.to_string(),
        moniker: current.family.moniker.clone(),
        invited: false,
        first_name_label: t("onboardings.show.first_name"),
        first_name_placeholder: t("onboardings.show.first_name_placeholder"),
        last_name_label: t("onboardings.show.last_name"),
        last_name_placeholder: t("onboardings.show.last_name_placeholder"),
        moniker_prompt: moniker_prompt.clone(),
        moniker_family: t("onboardings.show.moniker_family"),
        moniker_group: t("onboardings.show.moniker_group"),
        family_name_label: t("onboardings.show.household_name"),
        family_name_placeholder: t("onboardings.show.household_name_placeholder"),
        country_label: t("onboardings.show.country"),
        household_label: t("onboardings.show.household_name"),
        household_placeholder: t("onboardings.show.household_name_placeholder"),
        group_label: t("onboardings.show.group_name"),
        group_placeholder: t("onboardings.show.group_name_placeholder"),
        button_html: ui::ds::button::Button::new()
            .variant("primary")
            .text(&t("onboardings.show.submit"))
            .attr("type", "submit")
            .render()
            .0,
    };
    render_wizard(
        &state,
        &current,
        template.render(),
        "/onboarding",
        &t("onboardings.show.title"),
    )
    .await
}

async fn preferences_page(
    State(state): State<AppState>,
    current: CurrentUser,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let csrf_token = current.csrf_token(&state.config.secret_key_base);
    let user_id = current.user.id.to_string();
    let template = PreferencesForm {
        title: t("onboardings.preferences.title"),
        subtitle: t("onboardings.preferences.subtitle"),
        csrf_token,
        user_id,
        locale: query
            .get("locale")
            .cloned()
            .unwrap_or_else(|| current.family.locale.as_deref().unwrap_or("en").to_string()),
        currency: query.get("currency").cloned().unwrap_or_else(|| {
            current
                .family
                .currency
                .as_deref()
                .unwrap_or("USD")
                .to_string()
        }),
        date_format: query.get("date_format").cloned().unwrap_or_else(|| {
            current
                .family
                .date_format
                .as_deref()
                .unwrap_or("%m-%d-%Y")
                .to_string()
        }),
        timezone: current
            .family
            .timezone
            .as_deref()
            .unwrap_or_default()
            .to_string(),
        theme: current
            .user
            .theme
            .as_deref()
            .unwrap_or("system")
            .to_string(),
        locale_label: t("onboardings.preferences.locale"),
        currency_label: t("onboardings.preferences.currency"),
        date_format_label: t("onboardings.preferences.date_format"),
        timezone_label: t("settings.preferences.show.timezone"),
        theme_label: t("onboardings.preferences.color_theme"),
        theme_system: t("onboardings.preferences.theme_system"),
        theme_light: t("onboardings.preferences.theme_light"),
        theme_dark: t("onboardings.preferences.theme_dark"),
        button_html: ui::ds::button::Button::new()
            .variant("primary")
            .text(&t("onboardings.preferences.submit"))
            .attr("type", "submit")
            .render()
            .0,
    };
    render_wizard(
        &state,
        &current,
        template.render(),
        "/onboarding/preferences",
        &t("onboardings.preferences.title"),
    )
    .await
}

async fn render_wizard(
    state: &AppState,
    current: &CurrentUser,
    body: Result<String, askama::Error>,
    path: &str,
    title: &str,
) -> Response {
    let body = match body {
        Ok(body) => body,
        Err(error) => return kernel::AppError::from(error).into_response(),
    };
    let page = Page::new(Html::raw(body)).title(title);
    let layout = Layout::for_request(state, current).await.path(path);
    ResponseHtml(layout.wizard(&page).0).into_response()
}

async fn has_users(state: &AppState) -> sqlx::Result<bool> {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM users)")
        .fetch_one(&state.db)
        .await
}

async fn database_now(state: &AppState) -> chrono::NaiveDateTime {
    sqlx::query_scalar("SELECT (now() AT TIME ZONE 'utc')")
        .fetch_one(&state.db)
        .await
        .expect("database returns current UTC time")
}

#[cfg(test)]
mod tests {
    use super::strong_password;

    #[test]
    fn registration_password_requires_all_strength_classes() {
        assert!(strong_password("Password1!"));
        assert!(!strong_password("password1!"));
        assert!(!strong_password("PASSWORD1!"));
        assert!(!strong_password("Password!"));
        assert!(!strong_password("Password1"));
        assert!(!strong_password("Short1!"));
    }
}
