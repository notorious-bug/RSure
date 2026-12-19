//! Bulk actions on the transactions index. The selection bar posts the checked rows and the bulk
//! fields here; the family scope of the service functions decides which rows are touched.

use askama::Template;
use axum::extract::{Form, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{Html as HtmlResponse, IntoResponse, Response};
use axum_extra::extract::cookie::SignedCookieJar;
use chrono::NaiveDate;
use kernel::AppState;
use kernel::auth::CurrentUser;
use kernel::auth::flash::{self, Flash};
use ui::ds::overlays::{Dialog, DialogHeader};
use ui::html::Html;
use ui::i18n::{t, t_with};
use uuid::Uuid;

use crate::service::{self, BulkChanges};

/// The checked ids and the bulk fields. A blank field means "no change"; an id that does not parse
/// is ignored.
fn selection(pairs: &[(String, String)]) -> (Vec<Uuid>, BulkChanges) {
    let mut ids = Vec::new();
    let mut changes = BulkChanges::default();
    for (key, value) in pairs {
        let key = key
            .strip_prefix("bulk_update[")
            .and_then(|key| key.strip_suffix("][]").or_else(|| key.strip_suffix(']')))
            .unwrap_or(key);
        match key {
            "entry_ids[]" | "entry_ids" => ids.extend(Uuid::parse_str(value).ok()),
            "category_id" if !value.is_empty() => changes.category_id = Uuid::parse_str(value).ok(),
            "merchant_id" if !value.is_empty() => changes.merchant_id = Uuid::parse_str(value).ok(),
            "notes" if !value.trim().is_empty() => changes.notes = Some(value.clone()),
            "name" if !value.trim().is_empty() => changes.name = Some(value.trim().to_string()),
            "date" if !value.is_empty() => {
                changes.date = NaiveDate::parse_from_str(value, "%Y-%m-%d").ok();
            }
            "tag_ids[]" | "tag_ids" => {
                if let Ok(id) = Uuid::parse_str(value) {
                    let tags = changes.tag_ids.get_or_insert_with(Vec::new);
                    if !tags.contains(&id) {
                        tags.push(id);
                    }
                } else if value.is_empty() {
                    changes.tag_ids.get_or_insert_with(Vec::new);
                }
            }
            // An unknown status is ignored, as Sure ignores an invalid reconciled_status.
            "reconciled_status"
                if matches!(value.as_str(), "unreconciled" | "cleared" | "reconciled") =>
            {
                changes.reconciled_status = Some(value.clone())
            }
            _ => {}
        }
    }
    (ids, changes)
}

pub async fn new(
    State(state): State<AppState>,
    current: CurrentUser,
) -> Result<Response, kernel::AppError> {
    let tags = feat_taxonomy::models::tag::list(&state.db, current.family.id)
        .await
        .map_err(anyhow::Error::from)?;
    let form = TagEditForm {
        csrf: ui::context::csrf_token().unwrap_or_default(),
        label: t("transactions.bulk_updates.new.tags_label"),
        none: t("transactions.bulk_updates.new.none"),
        save: t("transactions.bulk_updates.new.save"),
        tags,
    }
    .render()
    .map_err(anyhow::Error::from)?;
    let dialog = Dialog::new()
        .variant("drawer")
        .frame("bulk_transaction_edit_drawer")
        .header(DialogHeader::new().title(&t("transactions.bulk_updates.new.header_title")))
        .body(Html::raw(form))
        .render();
    Ok(HtmlResponse(dialog.0).into_response())
}

#[derive(Template)]
#[template(path = "transactions/bulk_tags.html")]
struct TagEditForm {
    csrf: String,
    label: String,
    none: String,
    save: String,
    tags: Vec<kernel::models::Tag>,
}

/// `POST /transactions/bulk_update`: applies the chosen category, merchant or notes to the rows,
/// then returns to the index the user came from, with its filters and page.
pub async fn update(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    headers: HeaderMap,
    Form(pairs): Form<Vec<(String, String)>>,
) -> Result<Response, kernel::AppError> {
    let (ids, mut changes) = selection(&pairs);
    if let Some(tags) = &changes.tag_ids
        && !tags.is_empty()
    {
        let owned: Vec<Uuid> =
            sqlx::query_scalar("SELECT id FROM tags WHERE family_id = $1 AND id = ANY($2)")
                .bind(current.family.id)
                .bind(tags)
                .fetch_all(&state.db)
                .await?;
        changes.tag_ids = (!owned.is_empty()).then_some(owned);
    }
    let count =
        service::bulk_update_transactions(&state, current.family.id, &ids, &changes).await?;
    // Sure's notice, English and not pluralised.
    let jar = flash::set(jar, &Flash::notice(format!("{count} transactions updated")));
    Ok((jar, redirect_back(&headers)).into_response())
}

/// `POST /transactions/bulk_deletion`: deletes the checked rows, then returns to the index.
pub async fn destroy(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    headers: HeaderMap,
    Form(pairs): Form<Vec<(String, String)>>,
) -> Result<Response, kernel::AppError> {
    let (ids, _) = selection(&pairs);
    let service::BulkDeleted { deleted, kept } =
        service::bulk_delete_keeping_transferred(&state, current.family.id, &ids).await?;
    // Sure's notice: "1 transaction deleted", "2 transactions deleted".
    let plural = if deleted == 1 { "" } else { "s" };
    let mut flash_message = Flash::notice(format!("{deleted} transaction{plural} deleted"));
    if kept > 0 {
        flash_message.alert = Some(t_with(
            "transactions.bulk_deletions.create.part_transferred",
            &[("count", &kept)],
        ));
    }
    let jar = flash::set(jar, &flash_message);
    Ok((jar, redirect_back(&headers)).into_response())
}

/// The index path to return to: the Referer's path and query when it is the transactions index,
/// otherwise the bare index. Only that path is ever used, so the redirect stays on this site.
fn index_path(referer: Option<&str>) -> String {
    let path = referer.and_then(|referer| {
        let rest = referer.split_once("://").map_or(referer, |(_, rest)| rest);
        rest.find('/').map(|start| &rest[start..])
    });
    match path {
        Some(path) if path == "/transactions" || path.starts_with("/transactions?") => {
            path.to_string()
        }
        _ => "/transactions".to_string(),
    }
}

fn redirect_back(headers: &HeaderMap) -> Response {
    let referer = headers.get(header::REFERER).and_then(|v| v.to_str().ok());
    (StatusCode::FOUND, [(header::LOCATION, index_path(referer))]).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blank_fields_mean_no_change_and_bad_ids_are_ignored() {
        let id = Uuid::nil();
        let pairs = vec![
            ("authenticity_token".to_string(), "x".to_string()),
            ("entry_ids[]".to_string(), id.to_string()),
            ("entry_ids[]".to_string(), "not-a-uuid".to_string()),
            ("category_id".to_string(), String::new()),
            ("merchant_id".to_string(), String::new()),
            ("notes".to_string(), "   ".to_string()),
        ];

        let (ids, changes) = selection(&pairs);

        assert_eq!(ids, vec![id]);
        assert!(changes.category_id.is_none());
        assert!(changes.merchant_id.is_none());
        assert!(changes.notes.is_none());
    }

    #[test]
    fn the_referring_index_keeps_its_query() {
        assert_eq!(
            index_path(Some(
                "https://example.test/transactions?q%5Bsearch%5D=tea&page=2"
            )),
            "/transactions?q%5Bsearch%5D=tea&page=2"
        );
        assert_eq!(
            index_path(Some("/transactions?page=3")),
            "/transactions?page=3"
        );
    }

    #[test]
    fn anything_else_returns_to_the_bare_index() {
        assert_eq!(index_path(None), "/transactions");
        assert_eq!(index_path(Some("https://evil.test/")), "/transactions");
        assert_eq!(
            index_path(Some("https://example.test/accounts/1")),
            "/transactions"
        );
        assert_eq!(
            index_path(Some("https://example.test/transactionsX")),
            "/transactions"
        );
    }
}
