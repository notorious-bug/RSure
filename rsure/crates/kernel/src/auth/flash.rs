//! Flash messages: the `notice` and `alert` a redirect carries to the next page.
//!
//! Rails keeps the flash in its session cookie. RSure signs a short cookie of its own and clears
//! it as soon as the next request reads it.

use axum_extra::extract::cookie::{Cookie, SameSite, SignedCookieJar};
use serde::{Deserialize, Serialize};

pub const FLASH_COOKIE: &str = "_rsure_flash";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Flash {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notice: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alert: Option<String>,
}

impl Flash {
    pub fn notice(message: impl Into<String>) -> Self {
        Self {
            notice: Some(message.into()),
            alert: None,
        }
    }

    pub fn alert(message: impl Into<String>) -> Self {
        Self {
            notice: None,
            alert: Some(message.into()),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.notice.is_none() && self.alert.is_none()
    }
}

/// Stores the flash for the next request. Return the jar in the redirect response.
pub fn set(jar: SignedCookieJar, flash: &Flash) -> SignedCookieJar {
    let value = serde_json::to_string(flash).expect("a flash serializes");
    jar.add(
        Cookie::build((FLASH_COOKIE, value))
            .http_only(true)
            .same_site(SameSite::Lax)
            .path("/")
            .build(),
    )
}

/// Reads and clears the flash left by the previous request. Return the jar in the response so the
/// browser drops the cookie.
pub fn take(jar: SignedCookieJar) -> (SignedCookieJar, Flash) {
    let flash = jar
        .get(FLASH_COOKIE)
        .and_then(|cookie| serde_json::from_str(cookie.value()).ok())
        .unwrap_or_default();
    let jar = jar.remove(Cookie::build(FLASH_COOKIE).path("/").build());
    (jar, flash)
}
