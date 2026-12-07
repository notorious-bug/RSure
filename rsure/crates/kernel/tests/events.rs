//! Turbo Streams over SSE: `turbo_stream_from` and `GET /streams/{signed_stream}`.

use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use kernel::events::{signed_stream_name, turbo_stream_source, verify_stream_name};
use kernel::test_support;
use tower::ServiceExt;

const SECRET: &str = "test-secret-key-base";

#[test]
fn a_signed_stream_name_verifies_back_to_the_name() {
    let signed = signed_stream_name(SECRET, "family_1234");

    assert_eq!(
        verify_stream_name(SECRET, &signed).as_deref(),
        Some("family_1234")
    );
}

#[test]
fn a_tampered_or_foreign_signature_is_refused() {
    let signed = signed_stream_name(SECRET, "family_1234");
    let other_stream = signed_stream_name(SECRET, "family_9999");
    let (_, other_signature) = other_stream.split_once('.').unwrap();
    let (name, _) = signed.split_once('.').unwrap();

    assert_eq!(verify_stream_name("another secret", &signed), None);
    assert_eq!(
        verify_stream_name(SECRET, &format!("{name}.{other_signature}")),
        None
    );
    assert_eq!(verify_stream_name(SECRET, "garbage"), None);
    assert_eq!(verify_stream_name(SECRET, ""), None);
}

#[test]
fn turbo_stream_source_renders_the_element_turbo_subscribes_with() {
    let html = turbo_stream_source(SECRET, "family_1234");

    assert!(html.starts_with(r#"<turbo-stream-source src="/streams/"#));
    assert!(html.ends_with("></turbo-stream-source>"));
    assert!(html.contains(&signed_stream_name(SECRET, "family_1234")));
}

#[tokio::test]
async fn a_client_receives_the_turbo_stream_published_to_its_stream() {
    let db = test_support::test_db().await;
    let state = test_support::app_state(&db);
    let app = kernel::routes().with_state(state.clone());
    let signed = signed_stream_name(SECRET, "family_1234");

    let response = app
        .oneshot(
            Request::builder()
                .uri(format!("/streams/{signed}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "text/event-stream"
    );
    let mut body = response.into_body();

    state
        .events
        .publish("another_stream", "<turbo-stream>not for us</turbo-stream>");
    let html =
        "<turbo-stream action=\"replace\" target=\"x\">\n<template>hi</template>\n</turbo-stream>";
    state.events.publish("family_1234", html);
    let frame = tokio::time::timeout(Duration::from_secs(5), body.frame())
        .await
        .expect("an event arrives")
        .unwrap()
        .unwrap();

    let text = String::from_utf8(frame.into_data().unwrap().to_vec()).unwrap();
    assert_eq!(
        text,
        "data: <turbo-stream action=\"replace\" target=\"x\">\ndata: <template>hi</template>\ndata: </turbo-stream>\n\n"
    );
}

#[tokio::test]
async fn an_unsigned_stream_is_not_found() {
    let db = test_support::test_db().await;
    let app = kernel::routes().with_state(test_support::app_state(&db));

    let response = app
        .oneshot(
            Request::builder()
                .uri("/streams/not-signed")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[test]
fn publishing_with_nobody_listening_is_harmless() {
    let events = kernel::events::Events::default();

    assert_eq!(events.publish("family_1234", "<turbo-stream/>"), 0);
}

#[tokio::test]
async fn up_answers_200_while_the_database_is_reachable() {
    let db = test_support::test_db().await;
    let app = kernel::routes().with_state(test_support::app_state(&db));

    let response = app
        .oneshot(Request::builder().uri("/up").body(Body::empty()).unwrap())
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
}
