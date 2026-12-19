//! `MarketDataScheduler`: the daily market data import at the time the settings name.
//!
//! Sure rewrites a sidekiq-cron entry whenever the settings change. RSure's cron entries are fixed
//! at start-up, so one entry fires every minute and [`run_schedule`] reads the settings each time:
//! it queues the import when the configured time fired within the cron grace period, once per fire.
//! The decision is a pure function of the settings and the clock ([`due_import`]).

use chrono::{DateTime, Utc};
use chrono_tz::Tz;
use kernel::db::{Db, advisory_xact_lock_bigint, digest_lock_key};
use kernel::debug_log::{DebugLog, Level, capture};
use kernel::jobs::{CRON_GRACE, Cron, Enqueued, JobOptions, enqueue_with};
use kernel::models::Settings;
use serde_json::{Value, json};

/// `MarketDataScheduler::JOB_NAME`: the job that runs the import.
pub const JOB_NAME: &str = "import_market_data";
/// The job of the every-minute cron entry that decides whether an import is due.
pub const SCHEDULE_JOB: &str = "market_data_schedule";

/// `MarketDataScheduler#default_time` and the fallback of an invalid time.
const DEFAULT_TIME: (u32, u32) = (22, 0);
/// Keeps two schedule runs from queueing the same fire twice.
const SCHEDULE_LOCK: &str = "market_data_schedule";
/// The IANA names Rails' friendly time zone names map to (`ActiveSupport::TimeZone::MAPPING`).
/// Kernel's `period` reads the same file.
const TIME_ZONE_MAPPING: &str = include_str!("../../kernel/data/time_zone_mapping.txt");

/// The `market_data_sync_*` settings the schedule reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarketDataSchedule {
    pub enabled: bool,
    /// `HH:MM` in `timezone`.
    pub time: String,
    /// A Rails friendly name or an IANA identifier.
    pub timezone: String,
}

impl MarketDataSchedule {
    pub async fn load(db: &Db) -> sqlx::Result<Self> {
        Ok(Self {
            enabled: Settings::market_data_sync_enabled(db).await?,
            time: Settings::market_data_sync_time(db).await?,
            timezone: Settings::market_data_sync_timezone(db).await?,
        })
    }
}

/// The daily fire of the schedule: `minute hour * * 1-5` read in a zone.
#[derive(Debug, Clone)]
pub struct DailyFire {
    pub cron: Cron,
    pub zone: Tz,
}

/// `MarketDataScheduler#build_cron` with `CronScheduler#upsert_job`'s fallbacks: an invalid time
/// becomes 22:00 and an unknown zone becomes UTC. Weekdays only, as Sure's cron does.
pub fn daily_fire(time: &str, timezone: &str) -> DailyFire {
    let (hour, minute) = parse_time(time).unwrap_or(DEFAULT_TIME);
    let cron = Cron::parse(&format!("{minute} {hour} * * 1-5"))
        .expect("the hour and minute were validated");
    DailyFire {
        cron,
        zone: resolve_zone(timezone).unwrap_or(Tz::UTC),
    }
}

/// The instant of the import's fire that `now` is due for: the latest fire within the last
/// `CRON_GRACE`, so a fire missed by less than the grace still runs. `None` when the import is off
/// or no fire falls in that window.
pub fn due_import(schedule: &MarketDataSchedule, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    if !schedule.enabled {
        return None;
    }
    let fire = daily_fire(&schedule.time, &schedule.timezone);
    fire.cron
        .fires_between(&fire.zone, now - CRON_GRACE, now)
        .into_iter()
        .last()
}

/// The unique key of the import for one fire. It is kept after the import finishes, so later
/// schedule runs in the same grace period do not queue it again.
pub fn import_key(fire: DateTime<Utc>) -> String {
    format!("market_data:{}", fire.timestamp())
}

/// The arguments the scheduled import runs with.
pub fn import_args() -> Value {
    json!({ "mode": "full", "clear_cache": false })
}

/// The body of the every-minute schedule job: queues the import when a fire is due and it was not
/// queued yet. Returns whether an import was queued.
pub async fn run_schedule(db: &Db, now: DateTime<Utc>) -> anyhow::Result<bool> {
    let schedule = MarketDataSchedule::load(db).await?;
    let Some(fire) = due_import(&schedule, now) else {
        return Ok(false);
    };

    let key = import_key(fire);
    let mut tx = db.begin().await?;
    advisory_xact_lock_bigint(&mut tx, digest_lock_key(SCHEDULE_LOCK)).await?;
    let seen: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM rsure_jobs WHERE unique_key = $1)")
            .bind(&key)
            .fetch_one(&mut *tx)
            .await?;
    let queued = if seen {
        false
    } else {
        let options = JobOptions {
            unique_key: Some(key),
            run_at: None,
        };
        matches!(
            enqueue_with(&mut *tx, JOB_NAME, &import_args(), &options).await?,
            Enqueued::Queued(_)
        )
    };
    tx.commit().await?;
    Ok(queued)
}

/// `MarketDataScheduler.capture_sync_failure`: writes a failed schedule run to the debug log, so an
/// admin can see why the daily import stopped. It never fails, because it runs while a failure is
/// being handled and the settings may be what failed.
pub async fn capture_sync_failure(db: &Db, error: &anyhow::Error, source: &str) {
    let (time, timezone) = match MarketDataSchedule::load(db).await {
        Ok(schedule) => (Some(schedule.time), Some(schedule.timezone)),
        Err(read_error) => {
            tracing::error!(
                "[MarketDataScheduler] Could not read the schedule settings: {read_error}"
            );
            (None, None)
        }
    };
    capture(
        db,
        DebugLog::new(
            "market_data_schedule",
            Level::Error,
            "Market data schedule could not be applied",
            source,
        )
        .with_metadata(json!({
            "job_name": JOB_NAME,
            "time": time,
            "timezone": timezone,
            "exception_message": format!("{error:#}"),
        })),
    )
    .await;
}

/// `Setting.valid_auto_sync_time?` with the split that follows it: `H:MM` or `HH:MM` after trimming
/// blanks, hours up to 23 and minutes up to 59.
fn parse_time(text: &str) -> Option<(u32, u32)> {
    let (hour, minute) = text.trim().split_once(':')?;
    let is_digits = |part: &str, max_len: usize| {
        (1..=max_len).contains(&part.len()) && part.bytes().all(|b| b.is_ascii_digit())
    };
    if !is_digits(hour, 2) || !is_digits(minute, 2) || minute.len() != 2 {
        return None;
    }
    let hour: u32 = hour.parse().ok()?;
    let minute: u32 = minute.parse().ok()?;
    (hour <= 23 && minute <= 59).then_some((hour, minute))
}

/// `ActiveSupport::TimeZone[name]`: a Rails friendly name or an IANA identifier.
fn resolve_zone(name: &str) -> Option<Tz> {
    let name = name.trim();
    let iana = TIME_ZONE_MAPPING
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .find_map(|(friendly, iana)| (friendly == name).then_some(iana))
        .unwrap_or(name);
    iana.parse().ok()
}
