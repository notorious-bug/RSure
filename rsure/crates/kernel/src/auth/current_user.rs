//! The signed `session_token` cookie, the current user and family, and `require_login`
//! (Sure's `Authentication` concern and `Current`).

use axum::extract::{FromRequestParts, Request, State};
use axum::http::StatusCode;
use axum::http::header::LOCATION;
use axum::http::request::Parts;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum_extra::extract::cookie::{Cookie, Key, SameSite, SignedCookieJar};
use sha2::{Digest, Sha512};
use uuid::Uuid;

use crate::AppState;
use crate::error::AppError;
use crate::models::{Family, Session, User};

pub const SESSION_COOKIE: &str = "session_token";
const LOGIN_PATH: &str = "/sessions/new";
const REGISTRATION_PATH: &str = "/registration/new";

/// The key signing RSure's cookies, derived from `SECRET_KEY_BASE`.
pub fn cookie_key(secret_key_base: &str) -> Key {
    Key::from(&Sha512::digest(secret_key_base.as_bytes()))
}

/// `cookies.signed.permanent[:session_token] = { value: session.id, httponly: true }`, plus the
/// `SameSite=Lax` Rails sets by default.
pub fn session_cookie(session_id: Uuid) -> Cookie<'static> {
    Cookie::build((SESSION_COOKIE, session_id.to_string()))
        .http_only(true)
        .same_site(SameSite::Lax)
        .path("/")
        .permanent()
        .build()
}

/// Adds the session cookie to the response jar after a successful sign-in.
pub fn sign_in_cookie(jar: SignedCookieJar, session: &Session) -> SignedCookieJar {
    jar.add(session_cookie(session.id))
}

/// Ends the session and clears its cookie (`SessionsController#destroy`).
pub async fn sign_out(
    db: &crate::db::Db,
    jar: SignedCookieJar,
    session_id: Uuid,
) -> sqlx::Result<SignedCookieJar> {
    Session::destroy(db, session_id).await?;
    Ok(jar.remove(Cookie::build(SESSION_COOKIE).path("/").build()))
}

/// The session behind a request, with the user and family it belongs to.
#[derive(Debug, Clone)]
pub struct CurrentUser {
    pub user: User,
    pub family: Family,
    pub session: Session,
}

/// Why a request has no current user: the browser is sent to sign in, or to register when
/// nobody has yet (`self_hosted_first_login?`).
#[derive(Debug)]
pub enum Rejection {
    Redirect(&'static str),
    Error(AppError),
}

impl IntoResponse for Rejection {
    fn into_response(self) -> Response {
        match self {
            Self::Redirect(path) => (StatusCode::FOUND, [(LOCATION, path)]).into_response(),
            Self::Error(error) => error.into_response(),
        }
    }
}

impl From<sqlx::Error> for Rejection {
    fn from(error: sqlx::Error) -> Self {
        Self::Error(error.into())
    }
}

impl FromRequestParts<AppState> for CurrentUser {
    type Rejection = Rejection;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Rejection> {
        if let Some(current) = parts.extensions.get::<CurrentUser>() {
            return Ok(current.clone());
        }
        let now = chrono::Utc::now().naive_utc();
        let jar = SignedCookieJar::from_headers(
            &parts.headers,
            cookie_key(&state.config.secret_key_base),
        );
        let cookie = jar.get(SESSION_COOKIE);
        let mut session =
            Session::find_active_by_cookie(&state.db, cookie.as_ref().map(Cookie::value), now)
                .await?;
        if session.is_none() && state.config.dev_autologin {
            session = autologin_session(state, now).await?;
        }
        let Some(session) = session else {
            return Err(Rejection::Redirect(first_login(state).await?));
        };

        let user: User = sqlx::query_as("SELECT * FROM users WHERE id = $1")
            .bind(session.user_id)
            .fetch_one(&state.db)
            .await?;
        let family = Family::find(&state.db, user.family_id)
            .await?
            .ok_or(sqlx::Error::RowNotFound)?;
        Ok(Self {
            user,
            family,
            session,
        })
    }
}

async fn first_login(state: &AppState) -> sqlx::Result<&'static str> {
    let any_user: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM users)")
        .fetch_one(&state.db)
        .await?;
    Ok(if any_user {
        LOGIN_PATH
    } else {
        REGISTRATION_PATH
    })
}

/// `SURE_DEV_AUTOLOGIN=1`: the first user's latest session, opened if it has none.
async fn autologin_session(
    state: &AppState,
    now: chrono::NaiveDateTime,
) -> sqlx::Result<Option<Session>> {
    let Some(user_id) = sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM users WHERE active ORDER BY created_at, id LIMIT 1",
    )
    .fetch_optional(&state.db)
    .await?
    else {
        return Ok(None);
    };
    let latest: Option<Session> = sqlx::query_as(
        "SELECT * FROM sessions WHERE user_id = $1 ORDER BY created_at DESC, id LIMIT 1",
    )
    .bind(user_id)
    .fetch_optional(&state.db)
    .await?;
    match latest {
        Some(session) => Ok(Some(session)),
        None => Session::create(&state.db, user_id, Some("dev-autologin"), None, now)
            .await
            .map(Some),
    }
}

/// Route layer: requests without a signed-in user are redirected to sign in. The resolved
/// [`CurrentUser`] is kept for the handler's own extractor, so the lookup happens once.
pub async fn require_login(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Response {
    let (mut parts, body) = request.into_parts();
    match CurrentUser::from_request_parts(&mut parts, &state).await {
        Ok(current) => {
            parts.extensions.insert(current);
            next.run(Request::from_parts(parts, body)).await
        }
        Err(rejection) => rejection.into_response(),
    }
}

/// Lets handlers take a `SignedCookieJar` straight from the app state.
impl axum::extract::FromRef<AppState> for Key {
    fn from_ref(state: &AppState) -> Self {
        cookie_key(&state.config.secret_key_base)
    }
}
