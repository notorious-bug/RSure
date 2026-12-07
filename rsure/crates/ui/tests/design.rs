//! `/design`: the dev-only gallery that renders every component.

mod common;

use std::sync::Arc;

use axum::{body::Body, http::Request};
use common::*;
use http_body_util::BodyExt;
use tower::ServiceExt;
use ui::html::Html;

async fn get(dev: bool) -> (u16, String) {
    let db = kernel::test_support::test_db().await;
    let mut state = kernel::test_support::app_state(&db);
    let mut config = (*state.config).clone();
    config.dev_autologin = dev;
    state.config = Arc::new(config);
    let response = ui::routes()
        .with_state(state)
        .oneshot(
            Request::builder()
                .uri("/design")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status().as_u16();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8(body.to_vec()).unwrap())
}

#[tokio::test]
async fn the_gallery_renders_every_component_in_development() {
    let (status, body) = get(true).await;
    let html = Html::raw(body);

    assert_eq!(200, status);
    assert_selector_text(&html, "h1", "Design system");
    for id in [
        "alert",
        "button",
        "link",
        "pill",
        "card-and-note",
        "filled-icon",
        "empty-state",
        "progress-ring",
        "toggle",
        "segmented-control",
        "tabs",
        "tooltip",
        "disclosure",
        "menu-and-popover",
        "detail,-review-and-action-rows",
        "sparkline",
        "badges-and-avatars",
        "form-fields",
        "combobox",
        "pagination",
        "icons",
    ] {
        assert_selector(&html, &format!("section[id='{id}']"));
    }
    for variant in ["info", "success", "warning", "error", "destructive"] {
        assert!(
            text(&html).contains(&format!("This is a {variant} alert")),
            "{variant}"
        );
    }
    assert_eq!(6 + 3 + 1 + 1 + 2, count(&html, "#button button"));
    assert_selector(&html, "#form-fields form");
    assert_selector(&html, "#pagination nav");
}

#[tokio::test]
async fn the_gallery_is_not_found_outside_development() {
    let (status, _) = get(false).await;

    assert_eq!(404, status);
}
