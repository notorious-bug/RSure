//! Counts the SQL a piece of code issues: Sure's `capture_sql_queries`.
//!
//! sqlx reports every statement as a `tracing` event on the `sqlx::query` target. A process-wide
//! subscriber, installed on first use, hands those events to the capture running in the current
//! task; the global subscriber keeps tracing's callsite caches stable while tests run in parallel.

use std::future::Future;
use std::sync::{Arc, Mutex, Once};

use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Metadata, Subscriber};

type Sink = Arc<Mutex<Vec<String>>>;

tokio::task_local! {
    static SINK: Sink;
}

#[derive(Default)]
struct Statement {
    /// The full text, which sqlx reports only when it is longer than the summary.
    sql: Option<String>,
    summary: Option<String>,
}

impl Statement {
    fn text(self) -> Option<String> {
        self.sql.or(self.summary)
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

    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        let slot = match field.name() {
            "db.statement" => &mut self.sql,
            "summary" => &mut self.summary,
            _ => return,
        };
        let text = format!("{value:?}");
        if slot.is_none() && !text.is_empty() {
            *slot = Some(text);
        }
    }
}

/// Transaction control is not a query of the code under test.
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
        let squished = sql.split_whitespace().collect::<Vec<_>>().join(" ");
        // An event outside any capture is dropped.
        let _ = SINK.try_with(|sink| sink.lock().expect("capture poisoned").push(squished));
    }

    fn enter(&self, _: &Id) {}

    fn exit(&self, _: &Id) {}
}

static INSTALL: Once = Once::new();

/// Runs `future` and returns its output with the (whitespace-squished) statements it issued, in
/// order. Transaction control (`BEGIN`, `COMMIT`, ...) is left out. Only statements issued from
/// the future's own task are seen, not those of tasks it spawns.
pub async fn capture_sql<F: Future>(future: F) -> (F::Output, Vec<String>) {
    // A test binary that already installed its own global subscriber gets no capture.
    INSTALL.call_once(|| {
        let _ = tracing::subscriber::set_global_default(Router);
    });
    let sink: Sink = Arc::default();
    let output = SINK.scope(sink.clone(), future).await;
    let statements = sink.lock().expect("capture poisoned").clone();
    (output, statements)
}
