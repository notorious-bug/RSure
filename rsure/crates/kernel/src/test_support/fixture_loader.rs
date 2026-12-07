//! Loads Sure's `test/fixtures/*.yml` the way Rails' `fixtures :all` does.
//!
//! What is reproduced: label to UUID (`ActiveRecord::FixtureSet.identify(label, :uuid)`),
//! `created_at`/`updated_at` filled with one load time, `$LABEL` interpolation, belongs_to
//! labels (`family: dylan_family` sets `family_id`, `accountable: one (Type)` also sets
//! `accountable_type`), ERB date expressions, and inserts with foreign keys not enforced.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use chrono::{Datelike, Duration, Months, NaiveDate, NaiveDateTime};
use serde_json::Value;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::db::Db;

/// `ActiveRecord::FixtureSet.identify(label, :uuid)`: a version 5 UUID of the label in the OID namespace.
pub fn identify(label: &str) -> Uuid {
    Uuid::new_v5(&Uuid::NAMESPACE_OID, label.as_bytes())
}

pub fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/sure")
}

/// Loads every fixture file into the database, replacing what its tables held.
pub async fn load(db: &Db, now: NaiveDateTime) -> Result<()> {
    let dir = fixtures_dir();
    let mut files = Vec::new();
    collect_yml(&dir, &dir, &mut files)?;
    files.sort();

    let mut tx = db.begin().await?;
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *tx)
        .await
        .context("loading fixtures needs a PostgreSQL superuser, to skip foreign key checks")?;

    let mut tables = Vec::new();
    for relative in &files {
        let table = relative
            .with_extension("")
            .to_string_lossy()
            .replace(['/', '\\'], "_");
        let text = std::fs::read_to_string(dir.join(relative))?;
        let yaml = erb(&text, now).with_context(|| format!("{}", relative.display()))?;
        let rows: BTreeMap<String, Value> = serde_saphyr::from_str(&yaml)
            .with_context(|| format!("parsing {}", relative.display()))?;
        tables.push((table, rows));
    }

    for (table, _) in &tables {
        sqlx::query(sqlx::AssertSqlSafe(format!("DELETE FROM \"{table}\"")))
            .execute(&mut *tx)
            .await?;
    }
    for (table, rows) in tables {
        insert_table(&mut tx, &table, rows, now).await?;
    }
    tx.commit().await?;
    Ok(())
}

fn collect_yml(root: &Path, dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            collect_yml(root, &path, out)?;
        } else if path.extension().is_some_and(|e| e == "yml") {
            out.push(path.strip_prefix(root)?.to_path_buf());
        }
    }
    Ok(())
}

struct Column {
    name: String,
    sql_type: String,
}

async fn table_columns(tx: &mut Transaction<'_, Postgres>, table: &str) -> Result<Vec<Column>> {
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT a.attname::text, pg_catalog.format_type(a.atttypid, a.atttypmod) \
         FROM pg_attribute a \
         WHERE a.attrelid = to_regclass($1) AND a.attnum > 0 AND NOT a.attisdropped \
           AND a.attgenerated = ''",
    )
    .bind(format!("public.\"{table}\""))
    .fetch_all(&mut **tx)
    .await?;
    if rows.is_empty() {
        bail!("fixtures for table {table}, which has no columns in the database");
    }
    Ok(rows
        .into_iter()
        .map(|(name, sql_type)| Column { name, sql_type })
        .collect())
}

async fn insert_table(
    tx: &mut Transaction<'_, Postgres>,
    table: &str,
    fixtures: BTreeMap<String, Value>,
    now: NaiveDateTime,
) -> Result<()> {
    let columns = table_columns(tx, table).await?;
    let known: BTreeSet<&str> = columns.iter().map(|c| c.name.as_str()).collect();
    let timestamp = now.format("%Y-%m-%d %H:%M:%S%.6f").to_string();

    for (label, fixture) in fixtures {
        let mut row: BTreeMap<String, Value> = match fixture {
            Value::Object(map) => map.into_iter().collect(),
            Value::Null => BTreeMap::new(),
            other => bail!("{table}.{label}: expected a mapping, got {other}"),
        };

        for name in ["created_at", "updated_at"] {
            if known.contains(name) && !row.contains_key(name) {
                row.insert(name.into(), Value::String(timestamp.clone()));
            }
        }
        for value in row.values_mut() {
            if let Value::String(text) = value {
                *text = text.replace("$LABEL", &label);
            }
        }
        if known.contains("id") && !row.contains_key("id") {
            row.insert("id".into(), Value::String(identify(&label).to_string()));
        }
        resolve_belongs_to(table, &label, &known, &mut row)?;

        let mut names = Vec::new();
        let mut placeholders = Vec::new();
        let mut values = Vec::new();
        for (name, value) in &row {
            let column = columns
                .iter()
                .find(|c| &c.name == name)
                .with_context(|| format!("{table}.{label}: no column {name}"))?;
            names.push(format!("\"{name}\""));
            placeholders.push(format!("${}::text::{}", values.len() + 1, column.sql_type));
            values.push(sql_text(value));
        }
        let sql = format!(
            "INSERT INTO \"{table}\" ({}) VALUES ({})",
            names.join(", "),
            placeholders.join(", ")
        );
        let mut query = sqlx::query(sqlx::AssertSqlSafe(sql));
        for value in values {
            query = query.bind(value);
        }
        query
            .execute(&mut **tx)
            .await
            .with_context(|| format!("inserting {table}.{label}"))?;
    }
    Ok(())
}

/// Rails turns `family: dylan_family` into `family_id` through the model's belongs_to; without
/// models, a key that is not a column but has a matching `<key>_id` column is the same thing.
fn resolve_belongs_to(
    table: &str,
    label: &str,
    known: &BTreeSet<&str>,
    row: &mut BTreeMap<String, Value>,
) -> Result<()> {
    let keys: Vec<String> = row
        .keys()
        .filter(|k| !known.contains(k.as_str()))
        .cloned()
        .collect();
    for key in keys {
        let foreign_key = format!("{key}_id");
        if !known.contains(foreign_key.as_str()) {
            bail!("{table}.{label}: {key} is neither a column nor a belongs_to label");
        }
        let value = row.remove(&key).unwrap_or(Value::Null);
        let Value::String(mut target) = value else {
            continue;
        };
        if let Some(open) = target.rfind('(')
            && target.ends_with(')')
        {
            let kind = target[open + 1..target.len() - 1].trim().to_string();
            target = target[..open].trim().to_string();
            row.insert(format!("{key}_type"), Value::String(kind));
        }
        row.insert(foreign_key, Value::String(identify(&target).to_string()));
    }
    Ok(())
}

fn sql_text(value: &Value) -> Option<String> {
    match value {
        Value::Null => None,
        Value::String(text) => Some(text.clone()),
        Value::Bool(flag) => Some(flag.to_string()),
        Value::Number(number) => Some(number.to_string()),
        other => Some(other.to_string()),
    }
}

/// Evaluates the `<%= ... %>` expressions the fixtures use, relative to `now`.
fn erb(text: &str, now: NaiveDateTime) -> Result<String> {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("<%=") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 3..];
        let end = after.find("%>").context("unterminated <%= in fixture")?;
        out.push_str(&eval_expression(after[..end].trim(), now)?);
        rest = &after[end + 2..];
    }
    out.push_str(rest);
    Ok(out)
}

enum Instant {
    Date(NaiveDate),
    Time(NaiveDateTime),
}

fn eval_expression(expression: &str, now: NaiveDateTime) -> Result<String> {
    let (base, chain) = split_base(expression)
        .with_context(|| format!("unsupported fixture expression <%= {expression} %>"))?;
    let mut value = base(now)?;
    for method in chain {
        value = match (method, value) {
            ("to_date", Instant::Time(t)) => Instant::Date(t.date()),
            ("to_date", date @ Instant::Date(_)) => date,
            ("beginning_of_month", Instant::Date(d)) => {
                Instant::Date(d.with_day(1).context("beginning_of_month")?)
            }
            ("end_of_month", Instant::Date(d)) => Instant::Date(end_of_month(d)),
            _ => bail!("unsupported fixture expression <%= {expression} %>"),
        };
    }
    Ok(match value {
        Instant::Date(date) => date.format("%Y-%m-%d").to_string(),
        Instant::Time(time) => time.format("%Y-%m-%d %H:%M:%S%.6f").to_string(),
    })
}

type Base = Box<dyn Fn(NaiveDateTime) -> Result<Instant>>;

fn split_base(expression: &str) -> Option<(Base, Vec<&str>)> {
    for prefix in ["Date.current", "Time.current", "Time.now"] {
        if let Some(rest) = expression.strip_prefix(prefix) {
            let is_date = prefix == "Date.current";
            let base: Base = Box::new(move |now| {
                Ok(if is_date {
                    Instant::Date(now.date())
                } else {
                    Instant::Time(now)
                })
            });
            return Some((base, methods(rest)?));
        }
    }

    // `3.days.ago`, `2.months.ago`, `4.years.from_now`
    let mut parts = expression.split('.');
    let amount: i64 = parts.next()?.parse().ok()?;
    let unit = parts.next()?;
    let direction = parts.next()?;
    let sign = match direction {
        "ago" => -1,
        "from_now" => 1,
        _ => return None,
    };
    let unit = unit.to_string();
    let base: Base = Box::new(move |now| {
        let shifted = match unit.as_str() {
            "day" | "days" => now.checked_add_signed(Duration::days(sign * amount)),
            "month" | "months" => shift_months(now, sign * amount),
            "year" | "years" => shift_months(now, sign * amount * 12),
            other => bail!("unsupported unit {other}"),
        };
        Ok(Instant::Time(shifted.context("date out of range")?))
    });
    Some((base, parts.collect()))
}

fn methods(rest: &str) -> Option<Vec<&str>> {
    if rest.is_empty() {
        return Some(Vec::new());
    }
    Some(rest.strip_prefix('.')?.split('.').collect())
}

/// ActiveSupport's `advance(months:)` clamps the day to the end of the target month.
fn shift_months(time: NaiveDateTime, months: i64) -> Option<NaiveDateTime> {
    let count = Months::new(u32::try_from(months.unsigned_abs()).ok()?);
    if months >= 0 {
        time.checked_add_months(count)
    } else {
        time.checked_sub_months(count)
    }
}

fn end_of_month(date: NaiveDate) -> NaiveDate {
    let first = date.with_day(1).unwrap_or(date);
    first
        .checked_add_months(Months::new(1))
        .and_then(|next| next.pred_opt())
        .unwrap_or(date)
}
