//! Port of Sure's `test/controllers/invite_codes_controller_test.rb`. RSure is always
//! self-hosted, so the stub of `self_hosted?` has nothing to do.

mod common;

use axum::http::StatusCode;
use common::*;

async fn code_count(app: &SignedIn) -> i64 {
    app.count("SELECT count(*) FROM invite_codes").await
}

#[tokio::test]
async fn super_admin_can_generate_invite_codes() {
    let app = SignedIn::as_user("sure_support_staff").await;

    let response = app.post("/invite_codes", &[]).await;

    assert_eq!(code_count(&app).await, 1);
    assert_redirect_to(&response, "/invite_codes");
    assert_eq!(
        flash(&response).0.as_deref(),
        Some(ui::i18n::t("invite_codes.create.success").as_str())
    );
}

#[tokio::test]
async fn non_super_admin_cannot_generate_invite_codes() {
    let app = SignedIn::new().await;

    let response = app.post("/invite_codes", &[]).await;

    assert_eq!(code_count(&app).await, 0);
    assert_redirect_to(&response, "/");
}

#[tokio::test]
async fn index_lists_the_codes_in_the_invite_codes_frame() {
    let app = SignedIn::as_user("sure_support_staff").await;
    app.post("/invite_codes", &[]).await;
    let token: String = sqlx::query_scalar("SELECT token FROM invite_codes")
        .fetch_one(&*app.db)
        .await
        .unwrap();

    let response = app.get("/invite_codes").await;

    assert_eq!(response.status(), StatusCode::OK);
    let page = body(response).await;
    assert!(page.contains("<turbo-frame id=\"invite_codes\">"));
    assert!(page.contains(&token));
    assert!(page.contains("data-controller=\"clipboard\""));
}

#[tokio::test]
async fn index_without_codes_says_there_are_none() {
    let app = SignedIn::as_user("sure_support_staff").await;

    let page = body(app.get("/invite_codes").await).await;

    assert!(page.contains(&ui::i18n::t("invite_codes.index.no_invite_codes")));
}

#[tokio::test]
async fn super_admin_can_delete_an_invite_code() {
    let app = SignedIn::as_user("sure_support_staff").await;
    app.post("/invite_codes", &[]).await;
    let id: uuid::Uuid = sqlx::query_scalar("SELECT id FROM invite_codes")
        .fetch_one(&*app.db)
        .await
        .unwrap();

    let response = app.delete(&format!("/invite_codes/{id}")).await;

    assert_eq!(code_count(&app).await, 0);
    assert_eq!(
        flash(&response).0.as_deref(),
        Some(ui::i18n::t("invite_codes.destroy.success").as_str())
    );
}

#[tokio::test]
async fn non_super_admin_cannot_delete_or_list_invite_codes() {
    let app = SignedIn::new().await;

    assert_redirect_to(&app.get("/invite_codes").await, "/");
    assert_redirect_to(&app.delete("/invite_codes/anything").await, "/");
}
