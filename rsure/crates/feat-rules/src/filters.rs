//! The condition filters of a transaction rule (Sure's `Rule::ConditionFilter::*` and
//! `Rule::Registry::TransactionResource`): what each offers in the form, and the SQL it adds to
//! the query for the family's transactions.
//!
//! The query always joins `entries`, `accounts`, `categories` and `merchants` (Sure joins them
//! when a condition needs them), so a filter only writes its boolean expression.

use feat_taxonomy::models::category;
use kernel::db::Db;
use rust_decimal::Decimal;
use sqlx::{Postgres, QueryBuilder};
use ui::i18n::{t, t_or};
use uuid::Uuid;

use crate::model::Condition;

/// The `transactions.kind` values that are transfers (`Transaction::TRANSFER_KINDS`).
pub const TRANSFER_KINDS: [&str; 4] = [
    "funds_movement",
    "cc_payment",
    "loan_payment",
    "investment_contribution",
];

/// `Plaid::Entry::Processor::SOURCE` and `NAME_SEPARATOR`, which the name filter recognises.
const PLAID_SOURCE: &str = "plaid";
const PLAID_NAME_SEPARATOR: &str = " - ";

/// Operators whose value is a pattern, bound and matched as given.
pub const REGEX_OPERATORS: [&str; 1] = ["matches_regex"];

/// Operators that need no value (the form hides the value field for them).
pub const VALUELESS_OPERATORS: [&str; 2] = ["is_null", "is_not_null"];

/// The condition types a rule can have, in the order the form lists them
/// (`CONDITION_FILTER_CLASSES`).
pub const FILTER_KEYS: [&str; 10] = [
    "transaction_name",
    "transaction_amount",
    "transaction_type",
    "transaction_merchant",
    "transaction_category",
    "transaction_tag",
    "transaction_details",
    "transaction_additional_detail",
    "transaction_notes",
    "transaction_account",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilterType {
    Text,
    Number,
    Select,
}

impl FilterType {
    pub fn as_str(self) -> &'static str {
        match self {
            FilterType::Text => "text",
            FilterType::Number => "number",
            FilterType::Select => "select",
        }
    }
}

/// A condition could not be turned into SQL.
#[derive(Debug, thiserror::Error)]
pub enum ConditionError {
    /// `Rule::ConditionFilter::UnsupportedOperatorError`.
    #[error("Unsupported operator: {operator} for type: {kind}")]
    UnsupportedOperator { operator: String, kind: String },
}

/// One of the ten filters, or a condition type Sure does not know (`Unsupported`), which matches
/// nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Filter {
    Known(&'static str),
    Unsupported,
}

/// `registry.get_filter!(key)`, with `Unsupported` for a type no filter knows.
pub fn filter_for(condition_type: &str) -> Filter {
    FILTER_KEYS
        .iter()
        .find(|key| **key == condition_type)
        .map_or(Filter::Unsupported, |key| Filter::Known(key))
}

/// An operator as the form offers it: `(label, operator)`.
pub type OperatorOption = (String, &'static str);

fn operator_label(key: &str) -> String {
    t(&format!("rules.condition_filters.operators.{key}"))
}

/// `String#humanize` for a filter key.
fn humanize(key: &str) -> String {
    let text = key.replace('_', " ");
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

impl Filter {
    pub fn key(self, condition_type: &str) -> String {
        match self {
            Filter::Known(key) => key.to_string(),
            Filter::Unsupported => condition_type.to_string(),
        }
    }

    pub fn kind(self) -> FilterType {
        match self {
            Filter::Known("transaction_amount") => FilterType::Number,
            Filter::Known(
                "transaction_type"
                | "transaction_merchant"
                | "transaction_category"
                | "transaction_tag"
                | "transaction_account",
            ) => FilterType::Select,
            _ => FilterType::Text,
        }
    }

    /// `Rule::ConditionFilter#label`.
    pub fn label(self, condition_type: &str) -> String {
        match self {
            Filter::Known("transaction_additional_detail") => {
                t("rules.condition_filters.transaction_additional_detail.label")
            }
            Filter::Known(key) => humanize(key),
            Filter::Unsupported => kernel::i18n::t_with(
                "rule.conditions.unsupported_label",
                &[("type", &condition_type)],
            ),
        }
    }

    /// The operators the form offers, `(label, operator)`.
    pub fn operators(self) -> Vec<OperatorOption> {
        match self {
            Filter::Known("transaction_type") => {
                vec![(t("rules.condition_filters.transaction_type.equal_to"), "=")]
            }
            Filter::Known("transaction_details") => vec![
                (operator_label("contains"), "like"),
                (operator_label("equal_to"), "="),
                (operator_label("is_empty"), "is_null"),
            ],
            Filter::Known("transaction_additional_detail") => vec![
                (operator_label("equal_to"), "="),
                (operator_label("contains"), "like"),
            ],
            _ => match self.kind() {
                FilterType::Text => vec![
                    (operator_label("contains"), "like"),
                    (operator_label("does_not_contain"), "not_like"),
                    (operator_label("starts_with"), "starts_with"),
                    (operator_label("ends_with"), "ends_with"),
                    (operator_label("matches_regex"), "matches_regex"),
                    (operator_label("equal_to"), "="),
                    (operator_label("not_equal_to"), "!="),
                    (operator_label("is_empty"), "is_null"),
                    (operator_label("is_not_empty"), "is_not_null"),
                ],
                FilterType::Number => vec![
                    (operator_label("greater_than"), ">"),
                    (operator_label("greater_or_equal_to"), ">="),
                    (operator_label("less_than"), "<"),
                    (operator_label("less_than_or_equal_to"), "<="),
                    (operator_label("is_equal_to"), "="),
                    (operator_label("not_equal_to"), "!="),
                ],
                FilterType::Select => vec![
                    (operator_label("equal_to"), "="),
                    (operator_label("not_equal_to"), "!="),
                    (operator_label("is_empty"), "is_null"),
                    (operator_label("is_not_empty"), "is_not_null"),
                ],
            },
        }
    }

    fn supports(self, operator: &str) -> bool {
        self.operators().iter().any(|(_, op)| *op == operator)
    }

    /// The select options of the value field, `(label, value)`; `None` for a text or number filter.
    pub async fn options(
        self,
        db: &Db,
        family_id: Uuid,
    ) -> sqlx::Result<Option<Vec<(String, String)>>> {
        let options = match self {
            Filter::Known("transaction_type") => vec![
                (
                    t("rules.condition_filters.transaction_type.income"),
                    "income".to_string(),
                ),
                (
                    t("rules.condition_filters.transaction_type.expense"),
                    "expense".to_string(),
                ),
                (
                    t("rules.condition_filters.transaction_type.transfer"),
                    "transfer".to_string(),
                ),
            ],
            Filter::Known("transaction_account") => accounts(db, family_id).await?,
            Filter::Known("transaction_category") => categories(db, family_id).await?,
            Filter::Known("transaction_merchant") => merchants(db, family_id).await?,
            Filter::Known("transaction_tag") => tags(db, family_id).await?,
            _ => return Ok(None),
        };
        Ok(Some(options))
    }
}

/// `family.accounts.alphabetically.pluck(:name, :id)`.
pub async fn accounts(db: &Db, family_id: Uuid) -> sqlx::Result<Vec<(String, String)>> {
    let rows: Vec<(String, Uuid)> = sqlx::query_as(
        "SELECT name, id FROM accounts WHERE family_id = $1 ORDER BY LOWER(name), id",
    )
    .bind(family_id)
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(name, id)| (name, id.to_string()))
        .collect())
}

/// `Category::Group.select_options(family.categories, indent: false)`.
pub async fn categories(db: &Db, family_id: Uuid) -> sqlx::Result<Vec<(String, String)>> {
    let all = kernel::models::Category::for_family(db, family_id)
        .await
        .map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
    Ok(category::select_options(&all, false)
        .into_iter()
        .map(|(label, id)| (label, id.to_string()))
        .collect())
}

/// `family.assignable_merchants`: the family's merchants and the provider merchants on its
/// transactions, alphabetically.
pub async fn merchants(db: &Db, family_id: Uuid) -> sqlx::Result<Vec<(String, String)>> {
    let rows: Vec<(String, Uuid)> = sqlx::query_as(
        "SELECT m.name, m.id FROM merchants m \
         WHERE m.family_id = $1 OR m.id IN ( \
           SELECT t.merchant_id FROM transactions t \
           JOIN entries e ON e.entryable_type = 'Transaction' AND e.entryable_id = t.id \
           JOIN accounts a ON a.id = e.account_id \
           WHERE a.family_id = $1 AND t.merchant_id IS NOT NULL) \
         ORDER BY LOWER(m.name), m.id",
    )
    .bind(family_id)
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(name, id)| (name, id.to_string()))
        .collect())
}

/// `family.tags.alphabetically.pluck(:name, :id)`.
pub async fn tags(db: &Db, family_id: Uuid) -> sqlx::Result<Vec<(String, String)>> {
    let rows: Vec<(Option<String>, Uuid)> =
        sqlx::query_as("SELECT name, id FROM tags WHERE family_id = $1 ORDER BY LOWER(name), id")
            .bind(family_id)
            .fetch_all(db)
            .await?;
    Ok(rows
        .into_iter()
        .map(|(name, id)| (name.unwrap_or_default(), id.to_string()))
        .collect())
}

/// `Rule::ConditionFilter#normalize_value`: whitespace runs collapsed, then stripped.
fn normalize_value(value: &str) -> String {
    value
        .split(|c: char| c.is_ascii_whitespace() || c == '\u{b}')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// `Rule::ConditionFilter#normalize_field`.
fn normalize_field(field: &str) -> String {
    format!("BTRIM(REGEXP_REPLACE({field}, '[[:space:]]+', ' ', 'g'))")
}

/// `ActiveRecord::Base.sanitize_sql_like`: escapes `\`, `%` and `_`.
fn sanitize_like(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        if matches!(c, '\\' | '%' | '_') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Ruby's `String#to_d`: the leading number of the text, zero when it has none.
pub fn to_d(value: &str) -> Decimal {
    let text = value.trim_start();
    let mut end = 0;
    let mut seen_digit = false;
    let mut seen_dot = false;
    for (index, c) in text.char_indices() {
        let ok = match c {
            '+' | '-' => index == 0,
            '.' if !seen_dot => {
                seen_dot = true;
                true
            }
            '0'..='9' => {
                seen_digit = true;
                true
            }
            _ => false,
        };
        if !ok {
            break;
        }
        end = index + c.len_utf8();
    }
    if !seen_digit {
        return Decimal::ZERO;
    }
    text[..end].parse().unwrap_or(Decimal::ZERO)
}

/// How a comparison binds its value.
enum Bind {
    Text(String),
    Uuid(String),
    Number(Decimal),
}

fn sql_operator(operator: &str) -> &str {
    match operator {
        "like" => "ILIKE",
        "not_like" => "NOT ILIKE",
        "matches_regex" => "~*",
        "is_null" => "IS NULL",
        "is_not_null" => "IS NOT NULL",
        // IS DISTINCT FROM treats NULL as a regular value, so "not equal to X" also matches rows
        // where the field is NULL: intended for select fields where NULL means "not set".
        "!=" => "IS DISTINCT FROM",
        other => other,
    }
}

/// `build_sanitized_where_condition(field, operator, value)`.
fn push_comparison(
    qb: &mut QueryBuilder<Postgres>,
    field: &str,
    operator: &str,
    value: &str,
    kind: FilterType,
) {
    if VALUELESS_OPERATORS.contains(&operator) {
        qb.push(format!("{field} {}", sql_operator(operator)));
        return;
    }
    let regex = REGEX_OPERATORS.contains(&operator);
    let text = kind == FilterType::Text && !regex;
    let normalized = if text {
        normalize_value(value)
    } else {
        value.to_string()
    };
    let normalized_field = if text {
        normalize_field(field)
    } else {
        field.to_string()
    };

    match operator {
        "starts_with" | "ends_with" => {
            let like = sanitize_like(&normalized);
            let like = if operator == "starts_with" {
                format!("{like}%")
            } else {
                format!("%{like}")
            };
            qb.push(format!("{normalized_field} ILIKE "))
                .push_bind(like);
        }
        "like" | "not_like" => {
            let like = format!("%{}%", sanitize_like(&normalized));
            let negated = operator == "not_like";
            if negated {
                qb.push("(");
            }
            qb.push(format!("{normalized_field} {} ", sql_operator(operator)))
                .push_bind(like);
            if negated {
                // "Does not contain" also matches rows where the field is absent (NULL).
                qb.push(format!(" OR {field} IS NULL)"));
            }
        }
        _ => {
            let bind = match kind {
                FilterType::Select => Bind::Uuid(normalized),
                FilterType::Number => Bind::Number(to_d(&normalized)),
                FilterType::Text => Bind::Text(normalized),
            };
            qb.push(format!("{normalized_field} {} ", sql_operator(operator)));
            push_bind(qb, bind);
        }
    }
}

fn push_bind(qb: &mut QueryBuilder<Postgres>, bind: Bind) {
    match bind {
        Bind::Text(value) => {
            qb.push_bind(value);
        }
        Bind::Uuid(value) => {
            qb.push_bind(value).push("::uuid");
        }
        Bind::Number(value) => {
            qb.push_bind(value);
        }
    }
}

/// The condition as a boolean SQL expression pushed onto `qb`. Compound conditions combine their
/// members with `and` or `or`.
pub fn push_condition(
    qb: &mut QueryBuilder<Postgres>,
    condition: &Condition,
    subs: &[Condition],
) -> Result<(), ConditionError> {
    if condition.compound() {
        let joiner = if condition.operator == "or" {
            " OR "
        } else {
            " AND "
        };
        if subs.is_empty() {
            qb.push("TRUE");
            return Ok(());
        }
        qb.push("(");
        for (index, sub) in subs.iter().enumerate() {
            if index > 0 {
                qb.push(joiner);
            }
            push_leaf(qb, sub)?;
        }
        qb.push(")");
        return Ok(());
    }
    push_leaf(qb, condition)
}

fn push_leaf(qb: &mut QueryBuilder<Postgres>, condition: &Condition) -> Result<(), ConditionError> {
    let value = condition.value.as_deref().unwrap_or_default();
    let operator = condition.operator.as_str();
    let filter = filter_for(&condition.condition_type);
    let Filter::Known(key) = filter else {
        // `Rule::ConditionFilter::Unsupported` matches zero records.
        qb.push("FALSE");
        return Ok(());
    };
    // Sure validates the operator before it reaches any SQL; the tag and type filters read it
    // themselves.
    if !filter.supports(operator) {
        return Err(ConditionError::UnsupportedOperator {
            operator: operator.to_string(),
            kind: filter.kind().as_str().to_string(),
        });
    }
    qb.push("(");
    match key {
        "transaction_name" => push_name(qb, operator, value),
        "transaction_amount" => push_comparison(
            qb,
            "ABS(entries.amount)",
            operator,
            value,
            FilterType::Number,
        ),
        "transaction_type" => push_type(qb, value),
        "transaction_merchant" => {
            push_comparison(qb, "merchants.id", operator, value, FilterType::Select)
        }
        "transaction_category" => {
            push_comparison(qb, "categories.id", operator, value, FilterType::Select)
        }
        "transaction_tag" => push_tag(qb, operator, value),
        "transaction_details" => push_details(qb, operator, value),
        "transaction_additional_detail" => push_additional_detail(qb, operator, value),
        "transaction_notes" => {
            push_comparison(qb, "entries.notes", operator, value, FilterType::Text)
        }
        "transaction_account" => push_comparison(
            qb,
            "entries.account_id",
            operator,
            value,
            FilterType::Select,
        ),
        _ => {
            qb.push("FALSE");
        }
    }
    qb.push(")");
    Ok(())
}

/// `Rule::ConditionFilter::TransactionName`. For `=` and `!=` a Plaid row also matches when its
/// name is exactly the value, the separator and the stored original description: the name Plaid's
/// processor would have built from them.
fn push_name(qb: &mut QueryBuilder<Postgres>, operator: &str, value: &str) {
    if operator != "=" && operator != "!=" {
        push_comparison(qb, "entries.name", operator, value, FilterType::Text);
        return;
    }
    let normalized = normalize_value(value);
    let field = normalize_field("entries.name");
    // COALESCE settles the predicate to a real boolean before the negation sees it: entries.source
    // is nullable, so the Plaid arm is NULL for manual rows and `NOT (FALSE OR NULL)` would drop
    // them from a `!=` rule.
    if operator == "!=" {
        qb.push("NOT ");
    }
    qb.push(format!("COALESCE({field} = "))
        .push_bind(normalized.clone());
    qb.push(" OR (entries.source = ")
        .push_bind(PLAID_SOURCE.to_string())
        .push(format!(" AND {field} = "));
    qb.push("BTRIM(REGEXP_REPLACE((").push_bind(normalized);
    qb.push(" || ").push_bind(PLAID_NAME_SEPARATOR.to_string());
    qb.push(
        " || (transactions.extra -> 'plaid' ->> 'original_description')), '[[:space:]]+', ' ', 'g'))), FALSE)",
    );
}

/// `Rule::ConditionFilter::TransactionType`: shares `Transaction::Search`'s income, expense and
/// transfer split. Any other value leaves the rows alone.
fn push_type(qb: &mut QueryBuilder<Postgres>, value: &str) {
    let kinds = TRANSFER_KINDS.map(|kind| format!("'{kind}'")).join(", ");
    match value {
        "income" => {
            qb.push(format!(
                "entries.amount < 0 AND transactions.kind NOT IN ({kinds})"
            ));
        }
        "expense" => {
            qb.push(format!(
                "entries.amount >= 0 AND transactions.kind NOT IN ({kinds})"
            ));
        }
        "transfer" => {
            qb.push(format!("transactions.kind IN ({kinds})"));
        }
        _ => {
            qb.push("TRUE");
        }
    }
}

/// `Rule::ConditionFilter::TransactionTag`: a correlated EXISTS, never a join, so two ANDed tag
/// conditions stay independent and a transaction is never returned twice.
fn push_tag(qb: &mut QueryBuilder<Postgres>, operator: &str, value: &str) {
    const ANY: &str = "EXISTS (SELECT 1 FROM taggings WHERE taggings.taggable_id = transactions.id AND taggings.taggable_type = 'Transaction'";
    match operator {
        "=" | "!=" => {
            if operator == "!=" {
                qb.push("NOT ");
            }
            qb.push(format!("{ANY} AND taggings.tag_id = "));
            qb.push_bind(value.to_string()).push("::uuid)");
        }
        "is_null" => {
            qb.push(format!("NOT {ANY})"));
        }
        _ => {
            qb.push(format!("{ANY})"));
        }
    }
}

/// `Rule::ConditionFilter::TransactionDetails`: the string and number values of the `extra` JSON,
/// at any depth (not its keys or its true, false and null literals).
fn push_details(qb: &mut QueryBuilder<Postgres>, operator: &str, value: &str) {
    if operator == "is_null" {
        qb.push("transactions.extra IS NULL OR transactions.extra = '{}'::jsonb");
        return;
    }
    let comparison = if operator == "like" { "ILIKE" } else { "LIKE" };
    qb.push(format!(
        "EXISTS (SELECT 1 FROM jsonb_path_query(transactions.extra, 'strict $.**') AS node \
         WHERE jsonb_typeof(node) IN ('string', 'number') AND node #>> '{{}}' {comparison} "
    ))
    .push_bind(format!("%{}%", sanitize_like(value)))
    .push(")");
}

/// `Rule::ConditionFilter::TransactionAdditionalDetail`: `key=value` (or just `key`) against the
/// named field of the `extra` JSON, at any depth.
fn push_additional_detail(qb: &mut QueryBuilder<Postgres>, operator: &str, value: &str) {
    let raw = value.trim();
    if raw.is_empty() {
        qb.push("FALSE");
        return;
    }
    let (key, target) = match raw.split_once('=') {
        Some((key, target)) => (key.trim(), Some(target.trim())),
        None => (raw, None),
    };
    if key.is_empty() {
        qb.push("FALSE");
        return;
    }
    match target {
        // jsonb_exists, not `->> key IS NOT NULL`: the latter reports a JSON null as absent.
        None => {
            qb.push(
                "EXISTS (SELECT 1 FROM jsonb_path_query(transactions.extra, 'strict $.**') AS node \
                 WHERE jsonb_typeof(node) = 'object' AND jsonb_exists(node, ",
            )
            .push_bind(key.to_string())
            .push("))");
        }
        Some(target) => {
            let comparison = if operator == "like" { "ILIKE" } else { "=" };
            let bound = if operator == "like" {
                format!("%{}%", sanitize_like(target))
            } else {
                target.to_string()
            };
            qb.push(
                "EXISTS (SELECT 1 FROM jsonb_path_query(transactions.extra, 'strict $.**') AS node \
                 WHERE jsonb_typeof(node) = 'object' AND node ->> ",
            )
            .push_bind(key.to_string())
            .push(format!(" {comparison} "))
            .push_bind(bound)
            .push(")");
        }
    }
}

/// The text shown for a condition's value: the label of the matching option, or the value.
pub fn value_display(value: Option<&str>, options: Option<&[(String, String)]>) -> String {
    let Some(value) = value.filter(|value| !value.is_empty()) else {
        return String::new();
    };
    match options {
        Some(options) => options
            .iter()
            .find(|(_, option)| option == value)
            .map(|(label, _)| label.clone())
            .unwrap_or_default(),
        None => value.to_string(),
    }
}

/// The translated label of the "no condition" placeholder.
pub fn no_condition() -> String {
    t_or("rules.no_condition", "No condition")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn to_d_reads_the_leading_number() {
        assert_eq!(to_d("12.5abc"), Decimal::new(125, 1));
        assert_eq!(to_d("-3"), Decimal::from(-3));
        assert_eq!(to_d("abc"), Decimal::ZERO);
        assert_eq!(to_d(""), Decimal::ZERO);
    }

    #[test]
    fn like_values_are_escaped() {
        assert_eq!(sanitize_like("50%_off\\"), "50\\%\\_off\\\\");
    }

    #[test]
    fn values_are_whitespace_normalised() {
        assert_eq!(normalize_value("  a \t b\n"), "a b");
    }
}
