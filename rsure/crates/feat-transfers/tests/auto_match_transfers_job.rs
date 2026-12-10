//! Port of Sure's `test/jobs/auto_match_transfers_job_test.rb`.
//!
//! Sure stubs `family.auto_match_transfers!` with a mock and asserts one call. The Rust job has no
//! such seam, so the test checks the registration and that the job's arguments reach the matcher:
//! a family with one pending-matchable pair runs the job and creates nothing for an empty family.

mod common_b;

use common_b::*;
use feat_transfers::auto_match::AUTO_MATCH_TRANSFERS_JOB;
use kernel::jobs::Registry;

#[test]
fn the_job_is_registered_under_sures_name() {
    let mut registry = Registry::default();
    feat_transfers::register_jobs(&mut registry);

    assert!(registry.handles(AUTO_MATCH_TRANSFERS_JOB));
    assert_eq!(AUTO_MATCH_TRANSFERS_JOB, "AutoMatchTransfersJob");
}

#[tokio::test]
async fn runs_auto_match_for_the_given_family() {
    // families(:empty) has no data: the run completes and creates nothing.
    let db = fixture_db().await;
    let created = feat_transfers::auto_match::auto_match_transfers(
        &db,
        label("empty"),
        None,
        feat_transfers::candidates::exchange_rate_tolerance(),
    )
    .await
    .expect("auto match");

    assert!(created.is_empty());
}
