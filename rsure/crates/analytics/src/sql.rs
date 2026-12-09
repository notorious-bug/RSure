//! Literal quoting for the dynamic SQL the statements build, the way Sure's
//! `sanitize_sql_array` inlines values. Only typed values (uuids, dates, numbers) and
//! quoted text ever reach a query string.

use uuid::Uuid;

/// A single-quoted SQL string literal.
pub fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

/// A comma-separated list of uuid literals; `NULL` for an empty list, so `IN (...)` stays valid
/// and matches nothing.
pub fn uuid_list(ids: &[Uuid]) -> String {
    if ids.is_empty() {
        return "NULL".to_string();
    }
    ids.iter()
        .map(|id| format!("'{id}'"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// A comma-separated list of text literals; `NULL` for an empty list.
pub fn text_list<S: AsRef<str>>(values: &[S]) -> String {
    if values.is_empty() {
        return "NULL".to_string();
    }
    values
        .iter()
        .map(|value| quote(value.as_ref()))
        .collect::<Vec<_>>()
        .join(", ")
}
