//! The assembled app: panic handling, `/up`, the command line and a real server.

use app::cli::{Cli, Command, UserCommand};
use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use clap::Parser;
use kernel::test_support::{self, empty_db};
use tower::ServiceExt;

async fn get(router: Router, path: &str) -> StatusCode {
    router
        .oneshot(Request::get(path).body(Body::empty()).unwrap())
        .await
        .unwrap()
        .status()
}

/// A handler whose body never returns; the `&str` output names the response type the closure form
/// `|| async { panic!() }` leaves to the never-type fallback, which newer compilers refuse.
async fn boom() -> &'static str {
    panic!("boom")
}

#[tokio::test]
async fn a_panicking_handler_answers_500_instead_of_dropping_the_connection() {
    let router = Router::new().route("/boom", axum::routing::get(boom));

    assert_eq!(
        get(app::with_layers(router), "/boom").await,
        StatusCode::INTERNAL_SERVER_ERROR
    );
}

#[tokio::test]
async fn a_method_override_field_sends_the_post_to_the_patch_route() {
    use axum::extract::Form;
    use axum::http::header::CONTENT_TYPE;
    use axum::routing::patch;

    let router = Router::new().route(
        "/things/{id}",
        patch(|Form(fields): Form<Vec<(String, String)>>| async move {
            let kept = fields
                .iter()
                .any(|(key, value)| key == "authenticity_token" && value == "tok");
            if kept { "patched" } else { "fields lost" }
        }),
    );
    let request = Request::post("/things/1")
        .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from("_method=patch&authenticity_token=tok"))
        .unwrap();

    let response = app::with_method_override(router)
        .oneshot(request)
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(&bytes[..], b"patched");
}

#[tokio::test]
async fn a_post_without_the_override_field_keeps_its_method() {
    use axum::http::header::CONTENT_TYPE;
    use axum::routing::{patch, post};

    let router = Router::new()
        .route("/things/{id}", post(|| async { "posted" }))
        .route("/things/{id}", patch(|| async { "patched" }));
    let request = Request::post("/things/1")
        .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from("name=x"))
        .unwrap();

    let response = app::with_method_override(router)
        .oneshot(request)
        .await
        .unwrap();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(&bytes[..], b"posted");
}

#[tokio::test]
async fn up_answers_200_through_the_whole_app() {
    let db = test_support::test_db().await;
    let state = test_support::app_state(&db);

    assert_eq!(get(app::app(state), "/up").await, StatusCode::OK);
}

#[tokio::test]
async fn the_pwa_files_are_served_by_the_whole_app() {
    let db = test_support::test_db().await;
    let state = test_support::app_state(&db);

    assert_eq!(
        get(app::app(state.clone()), "/manifest.json").await,
        StatusCode::OK
    );
    assert_eq!(
        get(app::app(state), "/service-worker.js").await,
        StatusCode::OK
    );
}

#[test]
fn the_command_line_parses_serve_and_user_commands() {
    let cli = Cli::parse_from(["rsure", "--config", "a.toml", "serve"]);
    assert!(matches!(cli.command, Command::Serve));
    assert_eq!(cli.config.as_deref(), Some(std::path::Path::new("a.toml")));

    let cli = Cli::parse_from([
        "rsure",
        "user",
        "create",
        "--email",
        "a@b.c",
        "--password",
        "pw",
    ]);
    assert!(matches!(
        cli.command,
        Command::User {
            command: UserCommand::Create { .. }
        }
    ));

    let cli = Cli::parse_from(["rsure", "user", "reset-password", "--email", "a@b.c"]);
    assert!(matches!(
        cli.command,
        Command::User {
            command: UserCommand::ResetPassword { password: None, .. }
        }
    ));
}

#[tokio::test]
async fn user_create_then_reset_password_changes_what_signs_in() {
    let db = empty_db().await;
    kernel::db::prepare(&db).await.unwrap();

    let message =
        app::cli::create_user(&db, "Ada@Example.com", "First-passw0rd!", Some("Ada"), None)
            .await
            .unwrap();
    assert!(message.contains("ada@example.com"), "{message}");
    assert!(
        kernel::auth::users::authenticate_by_email(&db, "ada@example.com", "First-passw0rd!")
            .await
            .unwrap()
            .is_some()
    );

    app::cli::reset_password(&db, "ada@example.com", "Second-passw0rd!")
        .await
        .unwrap();
    assert!(
        kernel::auth::users::authenticate_by_email(&db, "ada@example.com", "First-passw0rd!")
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        kernel::auth::users::authenticate_by_email(&db, "ada@example.com", "Second-passw0rd!")
            .await
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn reset_password_for_an_unknown_email_is_an_error() {
    let db = empty_db().await;
    kernel::db::prepare(&db).await.unwrap();

    assert!(
        app::cli::reset_password(&db, "nobody@example.com", "pw")
            .await
            .is_err()
    );
}

#[tokio::test]
async fn the_server_answers_up_and_shuts_down_gracefully() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let db = test_support::test_db().await;
    let state = test_support::app_state(&db);
    let (jobs, _) = app::registries();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(app::server::run(state, jobs, listener, async move {
        let _ = stopped.await;
    }));

    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    stream
        .write_all(b"GET /up HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    let mut body = String::new();
    stream.read_to_string(&mut body).await.unwrap();
    assert!(body.starts_with("HTTP/1.1 200"), "{body}");

    stop.send(()).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(10), server)
        .await
        .expect("shuts down in time")
        .unwrap()
        .unwrap();
}
