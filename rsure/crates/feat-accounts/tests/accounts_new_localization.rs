//! Sure's `accounts_new_localization_test`: the new-account page's keyboard labels come from the
//! German and English locale files, and the German page shows them.

mod common;

use axum::http::{StatusCode, header};
use common::{SignedIn, body};
use kernel::i18n::t_in;
use kernel::test_support::identify;

#[test]
fn german_account_container_keyboard_labels_resolve_without_fallback() {
    // English would be the fallback, so an English label here means the German one is missing.
    kernel::i18n::ensure_loaded();
    assert_eq!(t_in("de", "accounts.new.container.previous"), "Zurück");
    assert_eq!(t_in("de", "accounts.new.container.next"), "Weiter");
}

#[tokio::test]
async fn german_account_creation_renders_localized_keyboard_controls() {
    let app = SignedIn::new().await;
    sqlx::query("UPDATE users SET locale = 'de' WHERE id = $1")
        .bind(identify("family_admin"))
        .execute(&*app.db)
        .await
        .unwrap();

    let response = app.get("/accounts/new").await;

    assert_eq!(response.status(), StatusCode::OK);
    let html = body(response).await;
    assert!(
        html.contains(r#"data-action="list-keyboard-navigation#focusPrevious">Zurück</button>"#),
        "{html}"
    );
    assert!(
        html.contains(r#"data-action="list-keyboard-navigation#focusNext">Weiter</button>"#),
        "{html}"
    );
    assert!(!html.contains(">Previous<"), "{html}");
    assert!(!html.contains(">Next<"), "{html}");
}

#[tokio::test]
async fn english_account_creation_preserves_the_keyboard_controls() {
    let app = SignedIn::new().await;

    let response = app
        .get_with("/accounts/new", &[(header::ACCEPT_LANGUAGE, "en")])
        .await;

    assert_eq!(response.status(), StatusCode::OK);
    let html = body(response).await;
    assert!(
        html.contains(r#"data-action="list-keyboard-navigation#focusPrevious">Previous</button>"#),
        "{html}"
    );
    assert!(
        html.contains(r#"data-action="list-keyboard-navigation#focusNext">Next</button>"#),
        "{html}"
    );
}
