//! Durable jobs on the `rsure_jobs` table, replacing Sidekiq and sidekiq-cron.

/// Job handlers and cron entries that feature crates register through `register_jobs`.
#[derive(Default)]
pub struct Registry {}
