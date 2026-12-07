//! Flash messages and login throttling.

use std::time::{Duration, Instant};

use axum_extra::extract::cookie::{Cookie, Key, SignedCookieJar};
use kernel::auth::flash::{self, FLASH_COOKIE, Flash};
use kernel::auth::throttle::Throttle;

fn key() -> Key {
    kernel::auth::cookie_key("flash-test-secret")
}

#[test]
fn a_flash_set_on_one_request_is_read_once_on_the_next() {
    let jar = flash::set(SignedCookieJar::new(key()), &Flash::notice("Saved"));
    let cookie = jar.get(FLASH_COOKIE).unwrap();

    let next_request =
        SignedCookieJar::new(key()).add(Cookie::new(FLASH_COOKIE, cookie.value().to_string()));
    let (after, flash) = flash::take(next_request);

    assert_eq!(flash, Flash::notice("Saved"));
    assert!(after.get(FLASH_COOKIE).is_none(), "the cookie is cleared");
}

#[test]
fn a_flash_can_carry_a_notice_and_an_alert() {
    let both = Flash {
        notice: Some("a".into()),
        alert: Some("b".into()),
    };

    let jar = flash::set(SignedCookieJar::new(key()), &both);
    let (_, read) = flash::take(jar);

    assert_eq!(read, both);
}

#[test]
fn no_flash_cookie_reads_as_empty() {
    let (_, flash) = flash::take(SignedCookieJar::new(key()));

    assert!(flash.is_empty());
}

#[test]
fn logins_are_limited_per_key() {
    let throttle = Throttle::new(3, Duration::from_secs(60));
    let now = Instant::now();

    assert!(throttle.allow("ip:1.2.3.4", now));
    assert!(throttle.allow("ip:1.2.3.4", now));
    assert!(throttle.allow("ip:1.2.3.4", now));
    assert!(!throttle.allow("ip:1.2.3.4", now));
    assert!(
        throttle.allow("ip:5.6.7.8", now),
        "other keys are unaffected"
    );
}

#[test]
fn the_limit_lifts_when_the_period_has_passed() {
    let throttle = Throttle::new(1, Duration::from_secs(60));
    let now = Instant::now();
    assert!(throttle.allow("a@example.com", now));
    assert!(!throttle.allow("a@example.com", now + Duration::from_secs(59)));

    assert!(throttle.allow("a@example.com", now + Duration::from_secs(61)));
}

#[test]
fn sure_allows_ten_logins_a_minute() {
    let throttle = Throttle::login();
    let now = Instant::now();

    let allowed = (0..12).filter(|_| throttle.allow("ip", now)).count();

    assert_eq!(allowed, 10);
}
