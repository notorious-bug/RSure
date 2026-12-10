//! The recurring engine (WS-23a): no UI. One module per Sure class; see each module's doc.

pub mod allocation;
pub mod allocator;
pub mod classifier;
pub mod cleaner;
pub mod declared_bill;
pub mod frequency_preset;
pub mod history_backfiller;
pub mod identifier;
pub mod jobs;
pub mod matcher;
pub mod occurrence;
pub mod occurrence_generator;
pub mod paycheck_planner;
pub mod pipeline;
pub mod price_change;
pub mod recurrence_rule;
pub mod schedule;
pub mod search;
pub mod series;
pub mod series_create;
