use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use axum::response::Response;
use tower::ServiceExt;

pub(super) async fn request(
    app: &Router,
    method: &str,
    path: &str,
    cookie: &str,
    fields: &str,
) -> Response {
    app.clone()
        .oneshot(
            Request::builder()
                .method(method)
                .uri(path)
                .header(header::COOKIE, cookie)
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(fields.to_owned()))
                .unwrap(),
        )
        .await
        .unwrap()
}

pub(super) fn cookie(response: &Response, name: &str) -> String {
    response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .map(|value| value.to_str().unwrap().split(';').next().unwrap())
        .find(|value| value.split_once('=').is_some_and(|(key, _)| key == name))
        .unwrap_or_else(|| panic!("missing {name} cookie in {response:?}"))
        .to_owned()
}

pub(super) async fn body(response: Response) -> String {
    let bytes = to_bytes(response.into_body(), 2_000_000).await.unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

pub(super) async fn csrf(response: Response) -> String {
    assert_eq!(response.status(), StatusCode::OK);
    let html = body(response).await;
    assert!(!html.contains("Translation missing:"), "untranslated form");
    html.split_once("name=\"csrf-token\" content=\"")
        .and_then(|(_, tail)| tail.split_once('"'))
        .unwrap()
        .0
        .to_owned()
}
