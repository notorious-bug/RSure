//! Sure's `transaction_attachments_controller` and the `transactions/_attachments` partial:
//! receipts and invoices on a transaction. The id in these URLs is the *transaction's* id, as in
//! Sure (`transaction_attachments_path(transaction)`).

use axum::Router;
use axum::extract::{DefaultBodyLimit, FromRequest, Multipart, Path, Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum_extra::extract::cookie::SignedCookieJar;
use file_storage::{Attachment, NewFile, Storage};
use kernel::AppState;
use kernel::auth::CurrentUser;
use kernel::auth::flash::Flash;
use serde::Deserialize;
use sqlx::PgConnection;
use ui::ds::{button::Button, link::Link};
use ui::forms::{Field, FormBuilder};
use ui::helpers::CustomConfirm;
use ui::html::{Attrs, Html, escape};
use ui::i18n::{t, t_with};
use ui::icons::Icon;
use uuid::Uuid;

use crate::http::{
    accepts_turbo_stream, flash_stream, redirect_back_or_to, turbo_replace, turbo_stream_response,
};

/// `Transaction::MAX_ATTACHMENTS_PER_TRANSACTION`.
pub const MAX_ATTACHMENTS_PER_TRANSACTION: usize = 10;
/// `Transaction::MAX_ATTACHMENT_SIZE`: 10 megabytes.
pub const MAX_ATTACHMENT_SIZE: usize = 10 * 1024 * 1024;
/// `Transaction::ALLOWED_CONTENT_TYPES`.
pub const ALLOWED_CONTENT_TYPES: [&str; 6] = [
    "image/jpeg",
    "image/jpg",
    "image/png",
    "image/gif",
    "image/webp",
    "application/pdf",
];

/// The attachment name Sure's `has_many_attached :attachments` stores.
const NAME: &str = "attachments";
const RECORD_TYPE: &str = "Transaction";

/// Room for every file of a full upload and the form around them.
const UPLOAD_BODY_LIMIT: usize =
    MAX_ATTACHMENTS_PER_TRANSACTION * MAX_ATTACHMENT_SIZE + 1024 * 1024;

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/transactions/{transaction_id}/attachments",
            post(create).layer(DefaultBodyLimit::max(UPLOAD_BODY_LIMIT)),
        )
        .route(
            "/transactions/{transaction_id}/attachments/{id}",
            get(show).delete(destroy),
        )
}

/// Whether the transaction belongs to the family (`Current.family.transactions.find`).
async fn in_family(
    conn: &mut PgConnection,
    family_id: Uuid,
    transaction_id: Uuid,
) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM transactions t \
         JOIN entries e ON e.entryable_id = t.id AND e.entryable_type = 'Transaction' \
         JOIN accounts a ON a.id = e.account_id \
         WHERE t.id = $1 AND a.family_id = $2)",
    )
    .bind(transaction_id)
    .bind(family_id)
    .fetch_one(conn)
    .await
}

/// Sure's fallback for `redirect_back_or_to transaction_path(@transaction)`.
fn fallback(transaction_id: Uuid) -> String {
    format!("/transactions/{transaction_id}")
}

#[derive(Deserialize)]
struct ShowParams {
    disposition: Option<String>,
}

/// `GET /transactions/:transaction_id/attachments/:id`: the file, inline or as a download.
async fn show(
    State(state): State<AppState>,
    current: CurrentUser,
    Path((transaction_id, id)): Path<(Uuid, Uuid)>,
    Query(params): Query<ShowParams>,
) -> Result<Response, kernel::AppError> {
    let mut conn = state.db.acquire().await?;
    if !in_family(&mut conn, current.family.id, transaction_id).await? {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    let Some(attachment) =
        file_storage::find(&mut conn, RECORD_TYPE, transaction_id, NAME, id).await?
    else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    drop(conn);

    let storage = Storage::from_data_dir(&state.config.data_dir);
    let bytes = match storage.read(&attachment.blob.key).await {
        Ok(bytes) => bytes,
        Err(error) => {
            tracing::warn!(%error, key = attachment.blob.key, "attachment file is missing");
            return Ok(StatusCode::NOT_FOUND.into_response());
        }
    };
    let disposition = if params.disposition.as_deref() == Some("attachment") {
        "attachment"
    } else {
        "inline"
    };
    let content_type = attachment
        .blob
        .content_type
        .as_deref()
        .unwrap_or("application/octet-stream");
    let mut response = (StatusCode::OK, bytes).into_response();
    let headers = response.headers_mut();
    if let Ok(value) = HeaderValue::from_str(content_type) {
        headers.insert(header::CONTENT_TYPE, value);
    }
    if let Ok(value) =
        HeaderValue::from_str(&content_disposition(disposition, &attachment.blob.filename))
    {
        headers.insert(header::CONTENT_DISPOSITION, value);
    }
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, max-age=300"),
    );
    Ok(response)
}

/// `ActiveStorage::Filename#sanitized`: path separators and other awkward characters become `-`.
fn sanitized_filename(filename: &str) -> String {
    filename
        .chars()
        .map(|c| {
            if c.is_control() || "/\\?*:|\"<>".contains(c) {
                '-'
            } else {
                c
            }
        })
        .collect()
}

/// `Content-Disposition` with an ASCII fallback and the full name percent-encoded (RFC 6266).
fn content_disposition(disposition: &str, filename: &str) -> String {
    let sanitized = sanitized_filename(filename);
    let ascii: String = sanitized
        .chars()
        .map(|c| if c.is_ascii() && c != '%' { c } else { '_' })
        .collect();
    let mut encoded = String::new();
    for byte in sanitized.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    format!("{disposition}; filename=\"{ascii}\"; filename*=UTF-8''{encoded}")
}

/// What an attachment action tells the user.
enum Outcome {
    Notice(String),
    Alert(String),
}

impl Outcome {
    fn flash(&self) -> Flash {
        match self {
            Self::Notice(message) => Flash::notice(message.clone()),
            Self::Alert(message) => Flash::alert(message.clone()),
        }
    }
}

/// The answer to an attachment action: a Turbo Stream that replaces the section and shows the
/// flash, or a redirect back with the flash.
async fn respond(
    state: &AppState,
    jar: SignedCookieJar,
    headers: &HeaderMap,
    transaction_id: Uuid,
    outcome: Outcome,
) -> Result<Response, kernel::AppError> {
    let flash = outcome.flash();
    if !accepts_turbo_stream(headers) {
        return Ok(redirect_back_or_to(
            jar,
            headers,
            &fallback(transaction_id),
            &flash,
        ));
    }
    let mut conn = state.db.acquire().await?;
    let section = section(&mut conn, transaction_id, true, true).await?;
    let body = format!(
        "{}{}",
        turbo_replace(&section_id(transaction_id), &section),
        flash_stream(&flash)
    );
    Ok((jar, turbo_stream_response(body)).into_response())
}

/// `POST /transactions/:transaction_id/attachments`.
async fn create(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    Path(transaction_id): Path<Uuid>,
    request: Request,
) -> Result<Response, kernel::AppError> {
    let headers = request.headers().clone();
    {
        let mut conn = state.db.acquire().await?;
        if !in_family(&mut conn, current.family.id, transaction_id).await? {
            return Ok(StatusCode::NOT_FOUND.into_response());
        }
    }
    let outcome = match upload(&state, current.family.id, transaction_id, request).await {
        Ok(outcome) => outcome,
        Err(error) => {
            tracing::error!(%error, "attachment upload failed");
            Outcome::Alert(t("transactions.attachments.upload_failed"))
        }
    };
    respond(&state, jar, &headers, transaction_id, outcome).await
}

async fn upload(
    state: &AppState,
    family_id: Uuid,
    transaction_id: Uuid,
    request: Request,
) -> anyhow::Result<Outcome> {
    let files = read_files(state, request).await?;
    if files.is_empty() {
        return Ok(Outcome::Alert(t(
            "transactions.attachments.no_files_selected",
        )));
    }
    let storage = Storage::from_data_dir(&state.config.data_dir);

    let mut tx = state.db.begin().await?;
    if !in_family(&mut tx, family_id, transaction_id).await? {
        anyhow::bail!("transaction {transaction_id} is not in family {family_id}");
    }
    // `@transaction.with_lock`.
    sqlx::query("SELECT id FROM transactions WHERE id = $1 FOR UPDATE")
        .bind(transaction_id)
        .execute(&mut *tx)
        .await?;
    let current_count = file_storage::list(&mut tx, RECORD_TYPE, transaction_id, NAME)
        .await?
        .len();
    let new_count = files.len();

    if current_count + new_count > MAX_ATTACHMENTS_PER_TRANSACTION {
        return Ok(Outcome::Alert(t_with(
            "transactions.attachments.cannot_exceed",
            &[("count", &MAX_ATTACHMENTS_PER_TRANSACTION)],
        )));
    }
    let errors = validate(&files, current_count);
    if !errors.is_empty() {
        return Ok(Outcome::Alert(t_with(
            "transactions.attachments.failed_upload",
            &[("error", &errors.join(", "))],
        )));
    }

    let written =
        file_storage::attach(&mut tx, &storage, RECORD_TYPE, transaction_id, NAME, files).await?;
    if let Err(error) = tx.commit().await {
        storage.delete_all(&written.keys()).await;
        return Err(error.into());
    }
    Ok(Outcome::Notice(if new_count == 1 {
        t("transactions.attachments.uploaded_one")
    } else {
        t_with(
            "transactions.attachments.uploaded_many",
            &[("count", &new_count)],
        )
    }))
}

/// `Transaction#validate_attachments` for the files about to be attached: their size and type,
/// numbered after the files the transaction already has.
pub fn validate(files: &[NewFile], existing: usize) -> Vec<String> {
    let mut errors = Vec::new();
    for (position, file) in files.iter().enumerate() {
        let index = existing + position + 1;
        if file.bytes.len() > MAX_ATTACHMENT_SIZE {
            errors.push(attachment_error(
                "too_large",
                &[
                    ("index", &index),
                    ("max_mb", &(MAX_ATTACHMENT_SIZE / (1024 * 1024))),
                ],
            ));
        }
        let content_type =
            file_storage::identify(&file.bytes, &file.filename, file.declared_type.as_deref());
        if !ALLOWED_CONTENT_TYPES.contains(&content_type.as_str()) {
            errors.push(attachment_error(
                "invalid_format",
                &[("index", &index), ("file_format", &content_type)],
            ));
        }
    }
    errors
}

/// `errors.full_messages_for(:attachments)`: the attribute's name and the message.
fn attachment_error(key: &str, args: &[(&str, &dyn std::fmt::Display)]) -> String {
    let message = kernel::i18n::t_with(
        &format!("activerecord.errors.models.transaction.attributes.attachments.{key}"),
        args,
    );
    format!("Attachments {message}")
}

/// The files of an upload. Blank entries (the empty string Rails sends with a multiple file field)
/// and file inputs left empty are dropped.
async fn read_files(state: &AppState, request: Request) -> anyhow::Result<Vec<NewFile>> {
    let is_multipart = request
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("multipart/form-data"));
    if !is_multipart {
        return Ok(Vec::new());
    }
    let mut multipart = Multipart::from_request(request, state)
        .await
        .map_err(|error| anyhow::anyhow!("{error}"))?;
    let mut files = Vec::new();
    while let Some(field) = multipart.next_field().await? {
        if !matches!(
            field.name(),
            Some("attachment" | "attachments" | "attachments[]")
        ) {
            continue;
        }
        let Some(filename) = field
            .file_name()
            .map(str::to_string)
            .filter(|name| !name.is_empty())
        else {
            continue;
        };
        let declared_type = field.content_type().map(str::to_string);
        let bytes = field.bytes().await?.to_vec();
        files.push(NewFile {
            filename,
            declared_type,
            bytes,
        });
    }
    Ok(files)
}

/// `DELETE /transactions/:transaction_id/attachments/:id`.
async fn destroy(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    headers: HeaderMap,
    Path((transaction_id, id)): Path<(Uuid, Uuid)>,
) -> Result<Response, kernel::AppError> {
    let found = {
        let mut conn = state.db.acquire().await?;
        if !in_family(&mut conn, current.family.id, transaction_id).await? {
            return Ok(StatusCode::NOT_FOUND.into_response());
        }
        file_storage::find(&mut conn, RECORD_TYPE, transaction_id, NAME, id).await?
    };
    let Some(attachment) = found else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let outcome = match purge(&state, &attachment).await {
        Ok(()) => Outcome::Notice(t("transactions.attachments.attachment_deleted")),
        Err(error) => {
            tracing::error!(%error, "attachment delete failed");
            Outcome::Alert(t("transactions.attachments.delete_failed"))
        }
    };
    respond(&state, jar, &headers, transaction_id, outcome).await
}

async fn purge(state: &AppState, attachment: &Attachment) -> anyhow::Result<()> {
    let mut tx = state.db.begin().await?;
    let key = file_storage::purge(&mut tx, attachment).await?;
    tx.commit().await?;
    if let Some(key) = key {
        Storage::from_data_dir(&state.config.data_dir)
            .delete_all(&[key])
            .await;
    }
    Ok(())
}

/// The id of the section on the page (`transaction_attachments_<id>`).
pub fn section_id(transaction_id: Uuid) -> String {
    format!("transaction_attachments_{transaction_id}")
}

/// `number_to_human_size`: three significant digits and the unit, as Rails prints it.
pub fn human_size(bytes: i64) -> String {
    const UNITS: [&str; 4] = ["Bytes", "KB", "MB", "GB"];
    if bytes == 1 {
        return "1 Byte".into();
    }
    if bytes < 1024 {
        return format!("{bytes} Bytes");
    }
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    let decimals = if value >= 100.0 {
        0
    } else if value >= 10.0 {
        1
    } else {
        2
    };
    let text = format!("{value:.decimals$}");
    let text = if text.contains('.') {
        text.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        text
    };
    format!("{text} {}", UNITS[unit])
}

/// The `transactions/_attachments` partial: the upload form, then the list of files.
pub async fn section(
    conn: &mut PgConnection,
    transaction_id: Uuid,
    can_upload: bool,
    can_delete: bool,
) -> sqlx::Result<Html> {
    let attachments = file_storage::list(conn, RECORD_TYPE, transaction_id, NAME).await?;
    Ok(render_section(
        transaction_id,
        &attachments,
        can_upload,
        can_delete,
    ))
}

fn render_section(
    transaction_id: Uuid,
    attachments: &[Attachment],
    can_upload: bool,
    can_delete: bool,
) -> Html {
    let count = attachments.len();
    let mut out = format!(
        "<div id=\"{}\" class=\"pb-4\">",
        escape(&section_id(transaction_id))
    );
    if can_upload && count < MAX_ATTACHMENTS_PER_TRANSACTION {
        out.push_str(&upload_form(transaction_id, count).0);
    } else if can_upload {
        out.push_str(&format!(
            "<div class=\"p-3 mb-4 rounded-lg border border-warning bg-warning/5 flex items-start gap-3\">{}<div class=\"text-xs text-warning leading-relaxed font-medium\">{}</div></div>",
            Icon::new("alert-circle").size("sm").color("warning").class("mt-0.5").render(),
            escape(&t_with(
                "transactions.attachments.max_reached",
                &[("count", &count), ("max", &MAX_ATTACHMENTS_PER_TRANSACTION)]
            ))
        ));
    }

    if attachments.is_empty() {
        out.push_str(&format!(
            "<p class=\"text-sm text-secondary\">{}</p>",
            escape(&t("transactions.attachments.no_attachments"))
        ));
    } else {
        out.push_str(&format!(
            "<div class=\"space-y-2\"><h4 class=\"text-sm font-medium text-primary\">{}</h4><div class=\"space-y-2\">",
            escape(&t_with("transactions.attachments.files", &[("count", &count)]))
        ));
        for attachment in attachments {
            out.push_str(&file_row(transaction_id, attachment, can_delete).0);
        }
        out.push_str("</div></div>");
    }
    out.push_str("</div>");
    Html(out)
}

fn upload_form(transaction_id: Uuid, used: usize) -> Html {
    let attrs = Attrs::new()
        .set("class", "mb-4")
        .set("enctype", "multipart/form-data")
        .data("controller", "attachment-upload")
        .data(
            "attachment_upload_max_files_value",
            MAX_ATTACHMENTS_PER_TRANSACTION - used,
        )
        .data("attachment_upload_max_size_value", MAX_ATTACHMENT_SIZE);
    let url = format!("/transactions/{transaction_id}/attachments");
    FormBuilder::bare().form_with(&url, "post", &attrs, |form| {
        let file_input = form.file_field(
            "attachments",
            &Field::new()
                .flag("multiple")
                .attr("accept", ALLOWED_CONTENT_TYPES.join(","))
                .class("hidden")
                .data("attachment_upload_target", "fileInput")
                .data("action", "change->attachment-upload#updateSubmitButton"),
        );
        let submit = Button::new()
            .text(&t("transactions.attachments.upload"))
            .variant("primary")
            .size("sm")
            .attr("type", "submit")
            .data("attachment_upload_target", "submitButton")
            .render();
        Html(format!(
            "<div class=\"space-y-3\"><div>\
             <div class=\"flex flex-col items-center justify-center w-full py-8 border border-secondary border-dashed rounded-xl cursor-pointer bg-surface-inset hover:bg-surface-inset-hover transition-colors text-center px-4\" data-action=\"click-&gt;attachment-upload#triggerFileInput\">\
             <div data-attachment-upload-target=\"uploadText\" class=\"flex flex-col items-center\">{plus}<p class=\"text-sm font-medium text-primary\">{browse}</p></div>\
             <div data-attachment-upload-target=\"fileName\" class=\"flex flex-col items-center hidden w-full px-2\">{file_text}<p class=\"text-sm font-medium text-primary truncate w-full\"></p></div>\
             {file_input}</div>\
             <p class=\"text-[10px] text-secondary mt-1 text-center\">{hint}</p></div>\
             <div class=\"flex justify-end\">{submit}</div></div>",
            plus = Icon::new("plus").size("lg").class("mb-2 text-secondary").render(),
            browse = escape(&t("transactions.attachments.browse_to_add")),
            file_text = Icon::new("file-text").size("lg").class("mb-2 text-secondary").render(),
            hint = escape(&t_with(
                "transactions.attachments.select_up_to",
                &[
                    ("count", &MAX_ATTACHMENTS_PER_TRANSACTION),
                    ("size", &(MAX_ATTACHMENT_SIZE / (1024 * 1024))),
                    ("used", &used),
                ]
            )),
        ))
    })
}

fn file_row(transaction_id: Uuid, attachment: &Attachment, can_delete: bool) -> Html {
    let blob = &attachment.blob;
    let icon = if blob.is_image() {
        Icon::new("image").size("sm").color("secondary").render()
    } else {
        Icon::new("file").size("sm").color("secondary").render()
    };
    let path = |disposition: Option<&str>| {
        let base = format!(
            "/transactions/{transaction_id}/attachments/{}",
            attachment.id
        );
        match disposition {
            Some(disposition) => format!("{base}?disposition={disposition}"),
            None => base,
        }
    };
    let view = Link::new()
        .href(&path(Some("inline")))
        .variant("outline")
        .size("sm")
        .icon("eye")
        .text("")
        .attr("target", "_blank")
        .render();
    let download = Link::new()
        .href(&path(Some("attachment")))
        .variant("outline")
        .size("sm")
        .icon("download")
        .text("")
        .data("turbo", "false")
        .render();
    let delete = if can_delete {
        let confirm = serde_json::to_string(
            &CustomConfirm::for_resource_deletion("attachment", false).to_data_attribute(),
        )
        .unwrap_or_default();
        Button::new()
            .href(&path(None))
            .method("delete")
            .variant("outline_destructive")
            .size("sm")
            .icon("trash-2")
            .confirm(&confirm)
            .render()
            .0
    } else {
        String::new()
    };
    Html(format!(
        "<div class=\"flex items-center justify-between p-3 border border-primary rounded-lg bg-container\">\
         <div class=\"flex items-center gap-3\"><div class=\"flex-shrink-0\">{icon}</div>\
         <div class=\"min-w-0 flex-1\"><p class=\"text-sm font-medium text-primary truncate\">{name}</p>\
         <p class=\"text-xs text-secondary\">{size}</p></div></div>\
         <div class=\"flex items-center gap-2\">{view}{download}{delete}</div></div>",
        name = escape(&blob.filename),
        size = escape(&human_size(blob.byte_size)),
    ))
}
