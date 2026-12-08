//! Bulk actions on the transactions index. The selection bar posts the checked rows and the bulk
//! fields here; the family scope of the service functions decides which rows are touched.

use axum::extract::{Form, State};
use axum::response::{IntoResponse, Response};
use axum_extra::extract::cookie::SignedCookieJar;
use kernel::AppState;
use kernel::auth::CurrentUser;
use kernel::auth::flash::{self, Flash};
use ui::i18n::t;
use uuid::Uuid;

use crate::service::{self, BulkChanges};

/// The checked ids and the bulk fields. A blank field means "no change"; an id that does not parse
/// is ignored.
fn selection(pairs: &[(String, String)]) -> (Vec<Uuid>, BulkChanges) {
    let mut ids = Vec::new();
    let mut changes = BulkChanges::default();
    for (key, value) in pairs {
        match key.as_str() {
            "entry_ids[]" => ids.extend(Uuid::parse_str(value).ok()),
            "category_id" if !value.is_empty() => changes.category_id = Uuid::parse_str(value).ok(),
            "merchant_id" if !value.is_empty() => changes.merchant_id = Uuid::parse_str(value).ok(),
            "notes" if !value.trim().is_empty() => changes.notes = Some(value.clone()),
            _ => {}
        }
    }
    (ids, changes)
}

/// `POST /transactions/bulk_update`: applies the chosen category, merchant or notes to the rows.
pub async fn update(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    Form(pairs): Form<Vec<(String, String)>>,
) -> Result<Response, kernel::AppError> {
    let (ids, changes) = selection(&pairs);
    service::bulk_update_transactions(&state, current.family.id, &ids, &changes).await?;
    let jar = flash::set(jar, &Flash::notice(t("transactions.update.updated")));
    Ok((jar, redirect_to_index()).into_response())
}

/// `POST /transactions/bulk_deletion`: deletes the checked rows.
pub async fn destroy(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    Form(pairs): Form<Vec<(String, String)>>,
) -> Result<Response, kernel::AppError> {
    let (ids, _) = selection(&pairs);
    service::bulk_delete_transactions(&state, current.family.id, &ids).await?;
    let jar = flash::set(jar, &Flash::notice(t("entries.destroy.success")));
    Ok((jar, redirect_to_index()).into_response())
}

fn redirect_to_index() -> Response {
    use axum::http::{StatusCode, header};
    (
        StatusCode::FOUND,
        [(header::LOCATION, "/transactions".to_string())],
    )
        .into_response()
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
}
