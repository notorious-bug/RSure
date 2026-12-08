//! Statement timings for the query-timing test: sqlx's `tracing` events on the `sqlx::query`
//! target, each with its elapsed time (`kernel::test_support::capture_sql` records only the text),
//! and a generated data set to run the reads against.
#![allow(dead_code)]

use std::future::Future;
use std::sync::{Arc, Mutex, Once};
use std::time::Duration;

use chrono::NaiveDate;
use kernel::db::Db;
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Metadata, Subscriber};
use uuid::Uuid;

/// The longest any one statement may take, unless `RSURE_QUERY_LIMIT_MS` overrides it.
pub const DEFAULT_LIMIT_MS: u64 = 50;

pub fn limit() -> Duration {
    let ms = std::env::var("RSURE_QUERY_LIMIT_MS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(DEFAULT_LIMIT_MS);
    Duration::from_millis(ms)
}

/// One statement a future issued, with the time sqlx measured for it. `elapsed` is `None` only if
/// sqlx's event carried no timing, which the test treats as a failure of the harness.
#[derive(Debug, Clone)]
pub struct Timed {
    pub sql: String,
    pub elapsed: Option<Duration>,
}

type Sink = Arc<Mutex<Vec<Timed>>>;

tokio::task_local! {
    static SINK: Sink;
}

#[derive(Default)]
struct Statement {
    sql: Option<String>,
    summary: Option<String>,
    elapsed: Option<Duration>,
}

impl Statement {
    fn text(&self) -> Option<String> {
        self.sql.clone().or_else(|| self.summary.clone())
    }
}

impl Visit for Statement {
    fn record_str(&mut self, field: &Field, value: &str) {
        match field.name() {
            "db.statement" if !value.is_empty() => self.sql = Some(value.to_string()),
            "summary" if !value.is_empty() => self.summary = Some(value.to_string()),
            _ => {}
        }
    }

    fn record_f64(&mut self, field: &Field, value: f64) {
        if field.name() == "elapsed_secs" && value.is_finite() && value >= 0.0 {
            self.elapsed = Some(Duration::from_secs_f64(value));
        }
    }

    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        let text = format!("{value:?}");
        match field.name() {
            "db.statement" if self.sql.is_none() && !text.is_empty() => self.sql = Some(text),
            "summary" if self.summary.is_none() && !text.is_empty() => self.summary = Some(text),
            // `?elapsed` is sqlx's `Duration` debug text, such as `1.25ms`; `elapsed_secs` wins.
            "elapsed" if self.elapsed.is_none() => self.elapsed = parse_debug_duration(&text),
            _ => {}
        }
    }
}

/// Parses the `Debug` form of a `Duration` (`12.5µs`, `1.25ms`, `3s`).
pub fn parse_debug_duration(text: &str) -> Option<Duration> {
    let split = text.find(|c: char| !(c.is_ascii_digit() || c == '.'))?;
    let value: f64 = text[..split].parse().ok()?;
    let seconds = match &text[split..] {
        "ns" => value / 1e9,
        "µs" | "us" => value / 1e6,
        "ms" => value / 1e3,
        "s" => value,
        _ => return None,
    };
    Some(Duration::from_secs_f64(seconds))
}

fn is_transaction_control(sql: &str) -> bool {
    let head = sql.trim_start().to_ascii_uppercase();
    ["BEGIN", "COMMIT", "ROLLBACK", "SAVEPOINT", "RELEASE"]
        .iter()
        .any(|keyword| head.starts_with(keyword))
}

struct Router;

impl Subscriber for Router {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        metadata.target() == "sqlx::query"
    }

    fn new_span(&self, _: &Attributes<'_>) -> Id {
        Id::from_u64(1)
    }

    fn record(&self, _: &Id, _: &Record<'_>) {}

    fn record_follows_from(&self, _: &Id, _: &Id) {}

    fn event(&self, event: &Event<'_>) {
        let mut statement = Statement::default();
        event.record(&mut statement);
        let Some(sql) = statement.text() else { return };
        if is_transaction_control(&sql) {
            return;
        }
        let sql = sql.split_whitespace().collect::<Vec<_>>().join(" ");
        let timed = Timed {
            sql,
            elapsed: statement.elapsed,
        };
        // An event outside any capture is dropped.
        let _ = SINK.try_with(|sink| sink.lock().expect("capture poisoned").push(timed));
    }

    fn enter(&self, _: &Id) {}

    fn exit(&self, _: &Id) {}
}

static INSTALL: Once = Once::new();

/// Runs `future` and returns its output with the statements it issued, in order, each timed.
pub async fn capture_timed<F: Future>(future: F) -> (F::Output, Vec<Timed>) {
    INSTALL.call_once(|| {
        let _ = tracing::subscriber::set_global_default(Router);
    });
    let sink: Sink = Arc::default();
    let output = SINK.scope(sink.clone(), future).await;
    let statements = sink.lock().expect("capture poisoned").clone();
    (output, statements)
}

/// What the bulk data set adds to Sure's fixtures for one family.
#[derive(Debug, Clone)]
pub struct BulkData {
    pub accounts: Vec<Uuid>,
    pub categories: Vec<Uuid>,
    pub tag: Uuid,
    pub foreign_currency: String,
    pub transactions: i64,
}

/// Adds `days` days of `per_day` transactions ending on `today`, over four accounts (two in the
/// family currency, two in a foreign one), eight categories (six parents, two subcategories),
/// uncategorized rows, a tag on every fifth day, and a daily exchange rate for the foreign
/// currency. Values are a fixed function of the row number, so every run is the same data.
pub async fn seed_bulk(
    db: &Db,
    family_id: Uuid,
    today: NaiveDate,
    days: i64,
    per_day: i64,
) -> BulkData {
    let family_currency: Option<String> =
        sqlx::query_scalar("SELECT currency FROM families WHERE id = $1")
            .bind(family_id)
            .fetch_one(db)
            .await
            .expect("family currency");
    let family_currency = family_currency.unwrap_or_else(|| "USD".to_string());
    let foreign = if family_currency == "EUR" {
        "USD"
    } else {
        "EUR"
    }
    .to_string();

    let accounts = vec![
        insert_account(
            db,
            family_id,
            "Bulk Checking",
            "Depository",
            &family_currency,
        )
        .await,
        insert_account(
            db,
            family_id,
            "Bulk Savings",
            "Depository",
            &family_currency,
        )
        .await,
        insert_account(db, family_id, "Bulk Travel", "Depository", &foreign).await,
        insert_account(db, family_id, "Bulk Card", "CreditCard", &foreign).await,
    ];
    let mut categories = Vec::new();
    for n in 1..=6 {
        categories.push(insert_category(db, family_id, &format!("Bulk Cat {n}"), None).await);
    }
    categories.push(insert_category(db, family_id, "Bulk Sub 1", Some(categories[0])).await);
    categories.push(insert_category(db, family_id, "Bulk Sub 2", Some(categories[1])).await);
    let tag: Uuid = sqlx::query_scalar(
        "INSERT INTO tags (family_id, name, color, created_at, updated_at) \
         VALUES ($1, 'Bulk Tag', '#e99537', now(), now()) RETURNING id",
    )
    .bind(family_id)
    .fetch_one(db)
    .await
    .expect("tag");

    // Every day of the window needs a rate, or the foreign rows drop out of the sums.
    sqlx::query(
        "INSERT INTO exchange_rates (date, from_currency, to_currency, rate, created_at, updated_at) \
         SELECT $1::date - g, $2, $3, 0.9 + (g % 10) / 100.0, now(), now() \
         FROM generate_series(0, $4::int) g ON CONFLICT DO NOTHING",
    )
    .bind(today)
    .bind(&foreign)
    .bind(&family_currency)
    .bind(days as i32)
    .execute(db)
    .await
    .expect("exchange rates");

    let transactions = insert_transactions(db, today, days * per_day, &accounts, &categories).await;

    sqlx::query(
        "INSERT INTO taggings (tag_id, taggable_type, taggable_id, created_at, updated_at) \
         SELECT $1, 'Transaction', e.entryable_id, now(), now() FROM entries e \
         WHERE e.entryable_type = 'Transaction' AND e.account_id = ANY($2::uuid[]) \
           AND (e.date - $3::date) % 5 = 0",
    )
    .bind(tag)
    .bind(&accounts)
    .bind(today)
    .execute(db)
    .await
    .expect("taggings");

    // A restored copy has statistics from autovacuum; bulk-loaded rows do not until ANALYZE runs.
    sqlx::query("ANALYZE transactions, entries, accounts, categories, taggings, exchange_rates")
        .execute(db)
        .await
        .expect("analyze");

    BulkData {
        accounts,
        categories,
        tag,
        foreign_currency: foreign,
        transactions,
    }
}

/// One set-based insert per table: the transaction and its entry share a generated id, and
/// every value is a function of the row number `g`.
async fn insert_transactions(
    db: &Db,
    today: NaiveDate,
    count: i64,
    accounts: &[Uuid],
    categories: &[Uuid],
) -> i64 {
    let currencies: Vec<String> = sqlx::query_scalar(
        "SELECT currency FROM accounts WHERE id = ANY($1::uuid[]) ORDER BY array_position($1::uuid[], id)",
    )
    .bind(accounts)
    .fetch_all(db)
    .await
    .expect("account currencies");
    let result = sqlx::query(
        "WITH src AS ( \
           SELECT g, \
                  gen_random_uuid() AS tid, \
                  gen_random_uuid() AS eid, \
                  ($1::uuid[])[1 + (g % 4)] AS account_id, \
                  ($2::text[])[1 + (g % 4)] AS currency, \
                  CASE WHEN g % 7 = 0 THEN NULL ELSE ($3::uuid[])[1 + (g % 8)] END AS category_id, \
                  $4::date - (g / 4) AS day, \
                  (((g * 37) % 201) - 100)::numeric * 3.75 AS amount \
           FROM generate_series(0, $5::int - 1) AS g \
         ), tx AS ( \
           INSERT INTO transactions (id, category_id, kind, created_at, updated_at) \
           SELECT tid, category_id, 'standard', now(), now() FROM src \
         ) \
         INSERT INTO entries (id, account_id, name, date, amount, currency, excluded, \
                              entryable_type, entryable_id, created_at, updated_at) \
         SELECT eid, account_id, 'Transaction', day, amount, currency, false, \
                'Transaction', tid, now(), now() FROM src",
    )
    .bind(accounts)
    .bind(&currencies)
    .bind(categories)
    .bind(today)
    .bind(count as i32)
    .execute(db)
    .await
    .expect("transactions");
    result.rows_affected() as i64
}

async fn insert_account(
    db: &Db,
    family_id: Uuid,
    name: &str,
    accountable_type: &str,
    currency: &str,
) -> Uuid {
    let table = match accountable_type {
        "Depository" => "depositories",
        "CreditCard" => "credit_cards",
        other => panic!("unsupported accountable {other}"),
    };
    let accountable_id: Uuid = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "INSERT INTO {table} (created_at, updated_at) VALUES (now(), now()) RETURNING id"
    )))
    .fetch_one(db)
    .await
    .expect("accountable");
    sqlx::query_scalar(
        "INSERT INTO accounts (family_id, name, accountable_type, accountable_id, currency, \
           balance, cash_balance, status, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, 0, 0, 'active', now(), now()) RETURNING id",
    )
    .bind(family_id)
    .bind(name)
    .bind(accountable_type)
    .bind(accountable_id)
    .bind(currency)
    .fetch_one(db)
    .await
    .expect("account")
}

async fn insert_category(db: &Db, family_id: Uuid, name: &str, parent: Option<Uuid>) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO categories (family_id, name, color, lucide_icon, parent_id, created_at, updated_at) \
         VALUES ($1, $2, '#6172F3', 'shapes', $3, now(), now()) RETURNING id",
    )
    .bind(family_id)
    .bind(name)
    .bind(parent)
    .fetch_one(db)
    .await
    .expect("category")
}
