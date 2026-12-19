use std::collections::{HashMap, HashSet};

use axum::extract::{Query, State};
use axum::http::header;
use axum::response::{IntoResponse, Response};
use kernel::{AppState, auth::CurrentUser};
use ui::html::escape;
use uuid::Uuid;

pub async fn index(
    State(state): State<AppState>,
    current: CurrentUser,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Response, kernel::AppError> {
    let query = params.get("q").map_or("", |q| q.trim());
    let names = names(&state, &current, query).await?;
    let categories: Vec<(String, Uuid)> = sqlx::query_as(
        "SELECT DISTINCT ON (e.name) e.name, c.id
         FROM entries e JOIN accounts a ON a.id = e.account_id
         JOIN transactions t ON t.id = e.entryable_id
         JOIN categories c ON c.id = t.category_id AND c.family_id = a.family_id
         WHERE a.family_id = $1 AND e.entryable_type = 'Transaction' AND e.name = ANY($2)
         GROUP BY e.name, c.id ORDER BY e.name, count(*) DESC, c.id",
    )
    .bind(current.family.id)
    .bind(&names)
    .fetch_all(&state.db)
    .await?;
    let categories: HashMap<_, _> = categories.into_iter().collect();
    let id = params
        .get("for_id")
        .filter(|id| {
            !id.is_empty()
                && id
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        })
        .map_or("entry_name", String::as_str);
    let items = names
        .iter()
        .enumerate()
        .map(|(index, name)| {
            let name_html = escape(name);
            let category = categories
                .get(name)
                .map(Uuid::to_string)
                .unwrap_or_default();
            format!(
                "<li role=\"option\" id=\"{id}-hw-option-{index}\" class=\"hw-combobox__option\"
              aria-selected=\"false\" data-value=\"{name_html}\" data-filterable-as=\"{name_html}\"
              data-autocompletable-as=\"{name_html}\" data-suggested-category-id=\"{category}\"
              data-action=\"click->hw-combobox#selectOnClick\">{name_html}</li>"
            )
        })
        .collect::<String>();
    let html = format!(
        "<turbo-stream action=\"before\" target=\"{id}__hw_combobox_pagination__wrapper\"><template>{items}</template></turbo-stream>
         <turbo-stream action=\"replace\" target=\"{id}__hw_combobox_pagination\"><template><turbo-frame id=\"{id}__hw_combobox_pagination\"></turbo-frame></template></turbo-stream>"
    );
    Ok(([(header::CONTENT_TYPE, "text/vnd.turbo-stream.html")], html).into_response())
}

async fn names(state: &AppState, current: &CurrentUser, query: &str) -> sqlx::Result<Vec<String>> {
    let unknown: Vec<_> = kernel::localize::SUPPORTED_LOCALES
        .iter()
        .map(|locale| kernel::i18n::t_in(locale, "transactions.unknown_name"))
        .collect();
    if query.chars().count() >= 3 {
        return sqlx::query_scalar(
            "SELECT e.name FROM entries e JOIN accounts a ON a.id = e.account_id
             WHERE a.family_id = $1 AND e.entryable_type = 'Transaction'
               AND NOT (e.name = ANY($2)) AND strpos(lower(e.name), lower($3)) > 0
             GROUP BY e.name ORDER BY count(*) DESC, e.name LIMIT 8",
        )
        .bind(current.family.id)
        .bind(&unknown)
        .bind(query)
        .fetch_all(&state.db)
        .await;
    }
    if !current.family.auto_generate_transaction_names {
        return Ok(Vec::new());
    }
    let recent: Vec<String> = sqlx::query_scalar(
        "SELECT e.name FROM entries e JOIN accounts a ON a.id = e.account_id
         WHERE a.family_id = $1 AND e.entryable_type = 'Transaction' AND NOT (e.name = ANY($2))
         ORDER BY e.created_at DESC, e.id DESC LIMIT 200",
    )
    .bind(current.family.id)
    .bind(&unknown)
    .fetch_all(&state.db)
    .await?;
    let query = query.to_lowercase();
    let mut seen = HashSet::new();
    Ok(recent
        .into_iter()
        .filter(|name| seen.insert(name.clone()))
        .take(20)
        .filter(|name| name.to_lowercase().contains(&query))
        .collect())
}
