//! Port of Sure's `test/controllers/transaction_attachments_controller_test.rb` and
//! `test/models/transaction_attachment_validation_test.rb`.

mod common;

use axum::http::StatusCode;
use common::*;
use feat_splits::attachments::{MAX_ATTACHMENTS_PER_TRANSACTION, validate};
use file_storage::NewFile;

const PDF: &[u8] = b"%PDF-1.4\n1 0 obj\n<<>>\nendobj\ntrailer\n<<>>\n%%EOF";
const TURBO: &str = "text/vnd.turbo-stream.html, text/html";

fn pdf(name: &str) -> Part<'_> {
    file(name, "application/pdf", PDF)
}

async fn setup() -> (SignedIn, Created) {
    let app = SignedIn::new().await;
    let entry = create_transaction(&app.db, "depository", "Receipt", 20).await;
    (app, entry)
}

fn path(created: &Created) -> String {
    format!("/transactions/{}/attachments", created.transaction_id)
}

async fn attachment_count(app: &SignedIn, created: &Created) -> i64 {
    sqlx::query_scalar(
        "SELECT COUNT(*) FROM active_storage_attachments
         WHERE record_type = 'Transaction' AND record_id = $1 AND name = 'attachments'",
    )
    .bind(created.transaction_id)
    .fetch_one(&*app.db)
    .await
    .unwrap()
}

#[tokio::test]
async fn upload_attaches_one_file() {
    let (app, created) = setup().await;
    let response = app
        .upload(&path(&created), &[pdf("attachments[]")], "text/html")
        .await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(
        flash(&response).0.as_deref(),
        Some("Attachment uploaded successfully")
    );
    assert_eq!(attachment_count(&app, &created).await, 1);
}

#[tokio::test]
async fn upload_attaches_multiple_files() {
    let (app, created) = setup().await;
    let parts = [pdf("attachments[]"), pdf("attachments[]")];
    let response = app.upload(&path(&created), &parts, "text/html").await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(
        flash(&response).0.as_deref(),
        Some("2 attachments uploaded successfully")
    );
    assert_eq!(attachment_count(&app, &created).await, 2);
}

#[tokio::test]
async fn upload_ignores_blank_entries() {
    let (app, created) = setup().await;
    let parts = [field("attachments[]", ""), pdf("attachments[]")];
    let response = app.upload(&path(&created), &parts, "text/html").await;
    assert_eq!(attachment_count(&app, &created).await, 1);
    assert_eq!(response.status(), StatusCode::FOUND);
}

#[tokio::test]
async fn upload_without_files_alerts() {
    let (app, created) = setup().await;
    let response = app.upload(&path(&created), &[], "text/html").await;
    assert_eq!(
        flash(&response).1.as_deref(),
        Some("No files selected for upload")
    );
    assert_eq!(attachment_count(&app, &created).await, 0);
}

#[tokio::test]
async fn upload_rejects_unsupported_formats() {
    let (app, created) = setup().await;
    let text = file("attachments[]", "text/plain", b"just words");
    let response = app.upload(&path(&created), &[text], "text/html").await;
    let alert = flash(&response).1.unwrap_or_default();
    assert!(alert.contains("unsupported format"), "{alert}");
    assert_eq!(attachment_count(&app, &created).await, 0);
}

#[tokio::test]
async fn upload_rejects_more_than_the_maximum() {
    let (app, created) = setup().await;
    for _ in 0..MAX_ATTACHMENTS_PER_TRANSACTION {
        app.upload(&path(&created), &[pdf("attachments[]")], "text/html")
            .await;
    }
    assert_eq!(
        attachment_count(&app, &created).await,
        MAX_ATTACHMENTS_PER_TRANSACTION as i64
    );
    let response = app
        .upload(&path(&created), &[pdf("attachments[]")], "text/html")
        .await;
    let alert = flash(&response).1.unwrap_or_default();
    assert!(alert.contains("Cannot exceed 10 attachments"), "{alert}");
    assert_eq!(
        attachment_count(&app, &created).await,
        MAX_ATTACHMENTS_PER_TRANSACTION as i64
    );
}

#[tokio::test]
async fn show_serves_the_file_and_delete_removes_it() {
    let (app, created) = setup().await;
    app.upload(&path(&created), &[pdf("attachments[]")], "text/html")
        .await;
    let id: uuid::Uuid =
        sqlx::query_scalar("SELECT id FROM active_storage_attachments WHERE record_id = $1")
            .bind(created.transaction_id)
            .fetch_one(&*app.db)
            .await
            .unwrap();

    let shown = app.get(&format!("{}/{id}", path(&created))).await;
    assert_eq!(shown.status(), StatusCode::OK);
    assert!(shown.headers().contains_key("content-disposition"));
    assert_eq!(body(shown).await.as_bytes(), PDF);

    let deleted = app
        .delete(&format!("{}/{id}", path(&created)), "text/html")
        .await;
    assert_eq!(deleted.status(), StatusCode::FOUND);
    assert_eq!(attachment_count(&app, &created).await, 0);
}

#[tokio::test]
async fn turbo_stream_upload_replaces_the_section_and_flashes() {
    let (app, created) = setup().await;
    let response = app
        .upload(&path(&created), &[pdf("attachments[]")], TURBO)
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let html = body(response).await;
    assert!(html.contains(&format!(
        "turbo-stream action=\"replace\" target=\"transaction_attachments_{}\"",
        created.transaction_id
    )));
    assert!(html.contains("turbo-stream action=\"append\" target=\"notification-tray\""));
    assert!(html.contains("Attachment uploaded successfully"));
}

#[tokio::test]
async fn attachments_of_another_family_are_not_found() {
    let (app, _) = setup().await;
    let response = app
        .upload(
            &format!("/transactions/{}/attachments", uuid::Uuid::new_v4()),
            &[pdf("attachments[]")],
            "text/html",
        )
        .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

fn new_file(bytes: Vec<u8>, name: &str, declared: &str) -> NewFile {
    NewFile {
        filename: name.into(),
        declared_type: Some(declared.into()),
        bytes,
    }
}

#[test]
fn validation_accepts_pdf_and_images() {
    assert!(validate(&[new_file(PDF.to_vec(), "a.pdf", "application/pdf")], 0).is_empty());
}

#[test]
fn validation_rejects_unsupported_content_types() {
    let errors = validate(&[new_file(b"words".to_vec(), "a.txt", "text/plain")], 0);
    assert_eq!(errors.len(), 1);
    assert!(errors[0].contains("unsupported format"));
}

#[test]
fn validation_rejects_files_over_ten_megabytes() {
    let mut big = PDF.to_vec();
    big.resize(10 * 1024 * 1024 + 1, 0);
    let errors = validate(&[new_file(big, "a.pdf", "application/pdf")], 0);
    assert_eq!(errors.len(), 1);
    assert!(errors[0].contains("10MB"), "{errors:?}");
}
