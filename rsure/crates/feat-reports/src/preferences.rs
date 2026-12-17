use axum::{
    extract::{Request, State},
    http::{StatusCode, header},
};
use kernel::{AppError, AppState, auth::CurrentUser};
use serde_json::{Map, Value, json};

const ORDER: &str = "reports_section_order";
const COLLAPSED: &str = "reports_collapsed_sections";
const LIMIT: &str = "reports_biggest_expenses_limit";
pub(crate) const OFFERED_LIMITS: [usize; 3] = [5, 10, 25];

pub(crate) fn saved_limit(preferences: &Value) -> usize {
    preferences[LIMIT]
        .as_u64()
        .and_then(|limit| usize::try_from(limit).ok())
        .filter(|limit| OFFERED_LIMITS.contains(limit))
        .unwrap_or(10)
}

pub(crate) fn collapsed(preferences: &Value, key: &str) -> bool {
    preferences[COLLAPSED][key].as_bool() == Some(true)
}

pub(crate) fn section_order(preferences: &Value) -> Vec<String> {
    preferences[ORDER].as_array().map_or_else(
        || vec!["trends_insights".into(), "transactions_breakdown".into()],
        |values| {
            let mut keys = Vec::new();
            for key in values.iter().map(ruby_string) {
                if !keys.contains(&key) {
                    keys.push(key);
                }
            }
            keys
        },
    )
}

pub(crate) async fn update(
    State(state): State<AppState>,
    current: CurrentUser,
    request: Request,
) -> Result<StatusCode, AppError> {
    let is_json = request
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|content_type| content_type.starts_with("application/json"));
    let Ok(bytes) = axum::body::to_bytes(request.into_body(), 64 * 1024).await else {
        return Ok(StatusCode::BAD_REQUEST);
    };
    let input = if is_json {
        serde_json::from_slice::<Value>(&bytes)
            .ok()
            .and_then(|mut data| data.as_object_mut()?.remove("preferences"))
            .and_then(|value| match value {
                Value::Object(object) => Some(object),
                _ => None,
            })
    } else {
        form_preferences(&bytes)
    };
    let Some(input) = input else {
        return Ok(StatusCode::BAD_REQUEST);
    };
    let mut changes = changes(&input);
    if changes.is_empty() {
        return Ok(StatusCode::OK);
    }

    let mut transaction = state.db.begin().await?;
    let old: Value = sqlx::query_scalar(
        "SELECT preferences FROM users WHERE id = $1 AND family_id = $2 FOR UPDATE",
    )
    .bind(current.user.id)
    .bind(current.family.id)
    .fetch_one(&mut *transaction)
    .await?;
    let mut stored = old.as_object().cloned().unwrap_or_default();
    if let Some(Value::Object(flags)) = changes.remove(COLLAPSED) {
        let mut merged = stored
            .get(COLLAPSED)
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        merged.extend(flags);
        stored.insert(COLLAPSED.into(), Value::Object(merged));
    }
    stored.extend(changes);
    sqlx::query(
        "UPDATE users SET preferences = $1, updated_at = $2 WHERE id = $3 AND family_id = $4",
    )
    .bind(Value::Object(stored))
    .bind(chrono::Utc::now().naive_utc())
    .bind(current.user.id)
    .bind(current.family.id)
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;
    Ok(StatusCode::OK)
}

fn changes(input: &Map<String, Value>) -> Map<String, Value> {
    let mut changes = Map::new();
    if let Some(order) = input.get(ORDER).and_then(Value::as_array) {
        let mut keys = Vec::new();
        for key in order.iter().map(ruby_string) {
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
        changes.insert(ORDER.into(), json!(keys));
    }
    if let Some(flags) = input.get(COLLAPSED).and_then(Value::as_object) {
        let flags: Map<_, _> = flags
            .iter()
            .map(|(key, flag)| (key.clone(), Value::Bool(ruby_bool(flag))))
            .collect();
        changes.insert(COLLAPSED.into(), Value::Object(flags));
    }
    if let Some(limit) = input
        .get(LIMIT)
        .and_then(|limit| ruby_string(limit).trim().parse::<usize>().ok())
        .filter(|limit| OFFERED_LIMITS.contains(limit))
    {
        changes.insert(LIMIT.into(), json!(limit));
    }
    changes
}

fn form_preferences(bytes: &[u8]) -> Option<Map<String, Value>> {
    let mut input = Map::new();
    let mut order = Vec::new();
    let mut collapsed = Map::new();
    let mut found = false;
    for (name, value) in form_urlencoded::parse(bytes) {
        let Some(key) = name.strip_prefix("preferences[") else {
            continue;
        };
        found = true;
        match key {
            "reports_biggest_expenses_limit]" => {
                input.insert(LIMIT.into(), Value::String(value.into_owned()));
            }
            "reports_section_order][]" => order.push(Value::String(value.into_owned())),
            _ => {
                if let Some(section) = key
                    .strip_prefix("reports_collapsed_sections][")
                    .and_then(|key| key.strip_suffix(']'))
                {
                    collapsed.insert(section.to_owned(), Value::String(value.into_owned()));
                }
            }
        }
    }
    if !order.is_empty() {
        input.insert(ORDER.into(), Value::Array(order));
    }
    if !collapsed.is_empty() {
        input.insert(COLLAPSED.into(), Value::Object(collapsed));
    }
    found.then_some(input)
}

fn ruby_string(value: &Value) -> String {
    match value {
        Value::String(value) => value.clone(),
        Value::Null => String::new(),
        _ => value.to_string(),
    }
}

fn ruby_bool(value: &Value) -> bool {
    match value {
        Value::Null | Value::Bool(false) => false,
        Value::String(value) => !matches!(
            value.as_str(),
            "" | "0" | "f" | "F" | "false" | "FALSE" | "off" | "OFF"
        ),
        Value::Number(value) => value.as_i64() != Some(0) && value.as_u64() != Some(0),
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scalar_section_order_is_not_stored() {
        let changes = changes(&json!({(ORDER): "net_worth"}).as_object().cloned().unwrap());
        assert!(!changes.contains_key(ORDER));
    }

    #[test]
    fn a_scalar_collapsed_set_is_not_stored() {
        let changes = changes(
            &json!({(COLLAPSED): "net_worth"})
                .as_object()
                .cloned()
                .unwrap(),
        );
        assert!(!changes.contains_key(COLLAPSED));
    }

    #[test]
    fn stores_an_offered_biggest_expenses_limit_only() {
        for (limit, stored) in [
            (json!("25"), Some(json!(25))),
            (json!(5), Some(json!(5))),
            (json!(999), None),
        ] {
            let input = Map::from_iter([(LIMIT.to_owned(), limit)]);
            assert_eq!(changes(&input).remove(LIMIT), stored);
        }
    }

    #[test]
    fn order_deduplicates_and_only_the_reports_keys_are_stored() {
        let input = json!({
            "reports_section_order": ["net_worth", "net_worth", "transactions_breakdown"],
            "reports_collapsed_sections": {"net_worth": "false", "transactions_breakdown": true},
            "dashboard_section_order": ["net_worth"]
        });
        let result = changes(input.as_object().unwrap());
        assert_eq!(
            result[ORDER],
            json!(["net_worth", "transactions_breakdown"])
        );
        assert_eq!(
            result[COLLAPSED],
            json!({"net_worth": false, "transactions_breakdown": true})
        );
        assert_eq!(result.len(), 2);
    }
}
