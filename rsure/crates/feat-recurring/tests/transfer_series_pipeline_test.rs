//! Port of Sure's `test/models/recurring_transaction/transfer_series_pipeline_test.rb`. The test runs
//! the whole pipeline (Pipeline, HistoryBackfiller, then the Matcher) over sibling transfer series, so
//! it waits for the Pipeline and HistoryBackfiller ports.

#[test]
#[ignore = "needs Pipeline and HistoryBackfiller (later task)"]
fn a_transfer_series_made_by_mark_as_recurring_links_every_exact_day_outflow_through_the_whole_pipeline_next_to_sibling_transfer_series()
 {
}
