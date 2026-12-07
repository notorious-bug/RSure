//! Durable jobs on the `rsure_jobs` table, replacing Sidekiq and sidekiq-cron.
//!
//! [`enqueue`] inserts a row with the caller's executor, so a job enqueued inside a transaction
//! exists only once it commits and vanishes on rollback, as Sure's `ApplicationJob` arranges with
//! `enqueue_after_transaction_commit`. A pending job with a unique key blocks another with the
//! same key (sidekiq-unique-jobs). [`Runner`] starts N workers that claim due jobs with
//! `FOR UPDATE SKIP LOCKED`, retry failures with Sidekiq's backoff, and a scheduler that enqueues
//! the cron entries registered by crates, including fires missed while the server was down.

mod cron;

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Duration as ChronoDuration, NaiveDateTime, Utc};
use chrono_tz::Tz;
use serde_json::Value;
use sqlx::PgExecutor;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use uuid::Uuid;

pub use cron::{Cron, CronError};

use crate::AppState;
use crate::db::Db;

/// Sidekiq's default: a job is retried up to 25 times before it is left as `failed`.
pub const MAX_ATTEMPTS: i32 = 25;
/// `SIDEKIQ_CRON_GRACE_PERIOD_SECONDS` default: a cron fire missed by up to this long still runs.
pub const CRON_GRACE: ChronoDuration = ChronoDuration::seconds(600);
/// A `running` job locked for longer than this belongs to a worker that died.
pub const STUCK_AFTER: ChronoDuration = ChronoDuration::hours(1);
/// Finished jobs are kept this long.
pub const KEEP_DONE_FOR: ChronoDuration = ChronoDuration::days(7);

type JobFuture = Pin<Box<dyn Future<Output = anyhow::Result<()>> + Send>>;
type Handler = Arc<dyn Fn(AppState, Value) -> JobFuture + Send + Sync>;

/// A cron entry: runs `job` with `args` whenever `schedule` fires, read in `zone`.
#[derive(Debug, Clone)]
pub struct CronEntry {
    pub name: String,
    pub schedule: Cron,
    pub zone: Tz,
    pub job: String,
    pub args: Value,
}

impl CronEntry {
    /// An entry in UTC with no arguments. `name` identifies it, like a `schedule.yml` key.
    pub fn new(name: &str, expression: &str, job: &str) -> Result<Self, CronError> {
        Ok(Self {
            name: name.to_string(),
            schedule: Cron::parse(expression)?,
            zone: Tz::UTC,
            job: job.to_string(),
            args: Value::Object(Default::default()),
        })
    }

    pub fn in_zone(mut self, zone: Tz) -> Self {
        self.zone = zone;
        self
    }

    pub fn with_args(mut self, args: Value) -> Self {
        self.args = args;
        self
    }
}

/// Job handlers and cron entries that feature crates register through `register_jobs`.
#[derive(Default)]
pub struct Registry {
    handlers: HashMap<String, Handler>,
    crons: Vec<CronEntry>,
}

impl Registry {
    /// Registers the function that runs jobs called `name`. The arguments are the JSON given to
    /// [`enqueue`].
    ///
    /// # Panics
    /// If `name` is already registered, which would leave one of two crates' jobs unrun.
    pub fn register<F, Fut>(&mut self, name: &str, handler: F)
    where
        F: Fn(AppState, Value) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = anyhow::Result<()>> + Send + 'static,
    {
        let handler: Handler = Arc::new(move |state, args| Box::pin(handler(state, args)));
        assert!(
            self.handlers.insert(name.to_string(), handler).is_none(),
            "job {name:?} is registered twice"
        );
    }

    /// Adds a cron entry, replacing the one with the same name.
    pub fn cron(&mut self, entry: CronEntry) {
        self.crons.retain(|existing| existing.name != entry.name);
        self.crons.push(entry);
    }

    pub fn crons(&self) -> &[CronEntry] {
        &self.crons
    }

    pub fn handles(&self, name: &str) -> bool {
        self.handlers.contains_key(name)
    }
}

#[derive(Debug, Clone, Default)]
pub struct JobOptions {
    /// At most one pending job per key; enqueuing another meanwhile does nothing.
    pub unique_key: Option<String>,
    /// Not before this time (UTC). Defaults to now.
    pub run_at: Option<NaiveDateTime>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Enqueued {
    Queued(Uuid),
    /// A pending job with the same unique key already exists.
    AlreadyPending,
}

pub async fn enqueue<'e>(
    executor: impl PgExecutor<'e>,
    name: &str,
    args: &Value,
) -> sqlx::Result<Enqueued> {
    enqueue_with(executor, name, args, &JobOptions::default()).await
}

/// Inserts a job using the caller's executor: pass `&mut *tx` to tie it to a transaction.
pub async fn enqueue_with<'e>(
    executor: impl PgExecutor<'e>,
    name: &str,
    args: &Value,
    options: &JobOptions,
) -> sqlx::Result<Enqueued> {
    let id: Option<Uuid> = sqlx::query_scalar(
        "INSERT INTO rsure_jobs (name, args, unique_key, run_at) \
         VALUES ($1, $2, $3, coalesce($4, now() AT TIME ZONE 'utc')) \
         ON CONFLICT (unique_key) WHERE unique_key IS NOT NULL AND state = 'pending' DO NOTHING \
         RETURNING id",
    )
    .bind(name)
    .bind(args)
    .bind(&options.unique_key)
    .bind(options.run_at)
    .fetch_optional(executor)
    .await?;
    Ok(id.map_or(Enqueued::AlreadyPending, Enqueued::Queued))
}

/// Seconds before a job that has failed `attempts` times runs again: Sidekiq's `count**4 + 15`,
/// without its random jitter.
pub fn backoff(attempts: i32) -> ChronoDuration {
    ChronoDuration::seconds(i64::from(attempts).pow(4) + 15)
}

#[derive(sqlx::FromRow)]
struct Claimed {
    id: Uuid,
    name: String,
    args: Value,
    attempts: i32,
}

/// Claims the next due job and runs it. Returns whether there was one.
pub async fn run_next(
    state: &AppState,
    registry: &Registry,
    now: NaiveDateTime,
) -> sqlx::Result<bool> {
    let claimed: Option<Claimed> = sqlx::query_as(
        "UPDATE rsure_jobs SET state = 'running', locked_at = $1, attempts = attempts + 1, updated_at = $1 \
         WHERE id = (SELECT id FROM rsure_jobs WHERE state = 'pending' AND run_at <= $1 \
                     ORDER BY run_at, id FOR UPDATE SKIP LOCKED LIMIT 1) \
         RETURNING id, name, args, attempts",
    )
    .bind(now)
    .fetch_optional(&state.db)
    .await?;
    let Some(job) = claimed else {
        return Ok(false);
    };

    let outcome = match registry.handlers.get(&job.name) {
        None => Err(format!("no handler is registered for job {:?}", job.name)),
        Some(handler) => {
            // A panic is a failure of this job, not of the worker.
            match tokio::spawn(handler(state.clone(), job.args.clone())).await {
                Ok(Ok(())) => Ok(()),
                Ok(Err(error)) => Err(format!("{error:#}")),
                Err(join) => Err(format!("the job panicked: {join}")),
            }
        }
    };
    match outcome {
        Ok(()) => finish(&state.db, job.id, now).await?,
        Err(error) => {
            tracing::warn!(job = %job.name, attempt = job.attempts, %error, "job failed");
            let known = registry.handlers.contains_key(&job.name);
            fail(&state.db, &job, &error, known, now).await?;
        }
    }
    Ok(true)
}

async fn finish(db: &Db, id: Uuid, now: NaiveDateTime) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE rsure_jobs SET state = 'done', locked_at = NULL, updated_at = $2 WHERE id = $1",
    )
    .bind(id)
    .bind(now)
    .execute(db)
    .await?;
    Ok(())
}

async fn fail(
    db: &Db,
    job: &Claimed,
    error: &str,
    retry: bool,
    now: NaiveDateTime,
) -> sqlx::Result<()> {
    if retry && job.attempts < MAX_ATTEMPTS {
        let retried = sqlx::query(
            "UPDATE rsure_jobs SET state = 'pending', locked_at = NULL, last_error = $2, run_at = $3, updated_at = $4 \
             WHERE id = $1",
        )
        .bind(job.id)
        .bind(error)
        .bind(now + backoff(job.attempts))
        .bind(now)
        .execute(db)
        .await;
        match retried {
            Ok(_) => return Ok(()),
            // Another job with the same key was enqueued meanwhile and will do the work.
            Err(sqlx::Error::Database(e)) if e.is_unique_violation() => {
                return finish(db, job.id, now).await;
            }
            Err(e) => return Err(e),
        }
    }
    sqlx::query(
        "UPDATE rsure_jobs SET state = 'failed', locked_at = NULL, last_error = $2, updated_at = $3 WHERE id = $1",
    )
    .bind(job.id)
    .bind(error)
    .bind(now)
    .execute(db)
    .await?;
    Ok(())
}

/// Puts jobs whose worker died (`running` for longer than [`STUCK_AFTER`]) back in the queue.
pub async fn recover_stuck(db: &Db, now: NaiveDateTime) -> sqlx::Result<u64> {
    let recovered = sqlx::query(
        "UPDATE rsure_jobs SET state = 'pending', locked_at = NULL, updated_at = $1 \
         WHERE state = 'running' AND locked_at < $2",
    )
    .bind(now)
    .bind(now - STUCK_AFTER)
    .execute(db)
    .await;
    match recovered {
        Ok(result) => Ok(result.rows_affected()),
        Err(sqlx::Error::Database(e)) if e.is_unique_violation() => Ok(0),
        Err(e) => Err(e),
    }
}

/// Deletes finished jobs older than [`KEEP_DONE_FOR`].
pub async fn clean(db: &Db, now: NaiveDateTime) -> sqlx::Result<u64> {
    let deleted = sqlx::query("DELETE FROM rsure_jobs WHERE state = 'done' AND updated_at < $1")
        .bind(now - KEEP_DONE_FOR)
        .execute(db)
        .await?;
    Ok(deleted.rows_affected())
}

/// Enqueues every cron fire in `(now - grace, now]` not yet enqueued, so a fire missed while the
/// server was down runs once on start-up, and a fire seen by two ticks runs once. Returns the
/// number of jobs queued.
pub async fn enqueue_due_crons(
    db: &Db,
    registry: &Registry,
    now: DateTime<Utc>,
    grace: ChronoDuration,
) -> sqlx::Result<u64> {
    let mut queued = 0;
    for entry in &registry.crons {
        for fire in entry.schedule.fires_between(&entry.zone, now - grace, now) {
            let key = format!("cron:{}:{}", entry.name, fire.timestamp());
            let inserted = sqlx::query(
                "INSERT INTO rsure_jobs (name, args, unique_key, run_at, created_at, updated_at) \
                 SELECT $1, $2, $3, $4, $4, $4 \
                 WHERE NOT EXISTS (SELECT 1 FROM rsure_jobs WHERE unique_key = $3) \
                 ON CONFLICT DO NOTHING",
            )
            .bind(&entry.job)
            .bind(&entry.args)
            .bind(key)
            .bind(now.naive_utc())
            .execute(db)
            .await?;
            queued += inserted.rows_affected();
        }
    }
    Ok(queued)
}

#[derive(Debug, Clone)]
pub struct RunnerSettings {
    pub workers: usize,
    /// How long an idle worker waits before looking for due jobs again.
    pub poll_interval: Duration,
    pub cron_grace: ChronoDuration,
}

impl Default for RunnerSettings {
    fn default() -> Self {
        Self {
            workers: 5,
            poll_interval: Duration::from_secs(1),
            cron_grace: CRON_GRACE,
        }
    }
}

/// The worker tasks and the cron scheduler.
pub struct Runner {
    stop: watch::Sender<bool>,
    tasks: Vec<JoinHandle<()>>,
}

impl Runner {
    pub fn start(state: AppState, registry: Arc<Registry>, settings: RunnerSettings) -> Self {
        let (stop, stopped) = watch::channel(false);
        let mut tasks = Vec::new();
        for _ in 0..settings.workers.max(1) {
            tasks.push(tokio::spawn(work(
                state.clone(),
                registry.clone(),
                settings.poll_interval,
                stopped.clone(),
            )));
        }
        tasks.push(tokio::spawn(schedule(
            state,
            registry,
            settings.cron_grace,
            stopped,
        )));
        Self { stop, tasks }
    }

    /// Stops claiming jobs and waits for the ones running to finish.
    pub async fn shutdown(self) {
        let _ = self.stop.send(true);
        for task in self.tasks {
            let _ = task.await;
        }
    }
}

async fn work(
    state: AppState,
    registry: Arc<Registry>,
    poll: Duration,
    mut stopped: watch::Receiver<bool>,
) {
    while !*stopped.borrow() {
        let now = Utc::now().naive_utc();
        match run_next(&state, &registry, now).await {
            Ok(true) => continue,
            Ok(false) => {}
            Err(error) => tracing::error!(%error, "job worker could not reach the database"),
        }
        tokio::select! {
            () = tokio::time::sleep(poll) => {}
            _ = stopped.changed() => {}
        }
    }
}

async fn schedule(
    state: AppState,
    registry: Arc<Registry>,
    grace: ChronoDuration,
    mut stopped: watch::Receiver<bool>,
) {
    const TICK: Duration = Duration::from_secs(15);
    while !*stopped.borrow() {
        let now = Utc::now();
        let naive = now.naive_utc();
        if let Err(error) = recover_stuck(&state.db, naive).await {
            tracing::error!(%error, "could not recover stuck jobs");
        }
        if let Err(error) = enqueue_due_crons(&state.db, &registry, now, grace).await {
            tracing::error!(%error, "could not enqueue cron jobs");
        }
        if let Err(error) = clean(&state.db, naive).await {
            tracing::error!(%error, "could not clean finished jobs");
        }
        tokio::select! {
            () = tokio::time::sleep(TICK) => {}
            _ = stopped.changed() => {}
        }
    }
}
