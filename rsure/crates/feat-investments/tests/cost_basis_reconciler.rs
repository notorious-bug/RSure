//! Port of Sure's test/models/holding/cost_basis_reconciler_test.rb. The
//! existing holdings Sure creates in the database are built as
//! `ExistingHolding` values with the same field values.

use feat_investments::engine::cost_basis_reconciler::{ExistingHolding, reconcile};
use rust_decimal_macros::dec;

/// Sure: test/models/holding/cost_basis_reconciler_test.rb: "new holding uses incoming cost_basis"
#[test]
fn new_holding_uses_incoming_cost_basis() {
    let result = reconcile(None, Some(dec!(150)), "provider");

    assert!(result.should_update);
    assert_eq!(result.cost_basis, Some(dec!(150)));
    assert_eq!(result.cost_basis_source.as_deref(), Some("provider"));
}

/// Sure: test/models/holding/cost_basis_reconciler_test.rb: "new holding with nil cost_basis gets nil source"
#[test]
fn new_holding_with_nil_cost_basis_gets_nil_source() {
    let result = reconcile(None, None, "provider");

    assert!(result.should_update);
    assert_eq!(result.cost_basis, None);
    assert_eq!(result.cost_basis_source, None);
}

/// Sure: test/models/holding/cost_basis_reconciler_test.rb: "locked holding is never overwritten"
#[test]
fn locked_holding_is_never_overwritten() {
    let holding = ExistingHolding {
        cost_basis: Some(dec!(175)),
        cost_basis_source: Some("manual".into()),
        cost_basis_locked: true,
    };

    let result = reconcile(Some(&holding), Some(dec!(200)), "calculated");

    assert!(!result.should_update);
    assert_eq!(result.cost_basis, Some(dec!(175)));
    assert_eq!(result.cost_basis_source.as_deref(), Some("manual"));
}

/// Sure: test/models/holding/cost_basis_reconciler_test.rb: "calculated overwrites provider"
#[test]
fn calculated_overwrites_provider() {
    let holding = ExistingHolding {
        cost_basis: Some(dec!(150)),
        cost_basis_source: Some("provider".into()),
        cost_basis_locked: false,
    };

    let result = reconcile(Some(&holding), Some(dec!(175)), "calculated");

    assert!(result.should_update);
    assert_eq!(result.cost_basis, Some(dec!(175)));
    assert_eq!(result.cost_basis_source.as_deref(), Some("calculated"));
}

/// Sure: test/models/holding/cost_basis_reconciler_test.rb: "provider does not overwrite calculated"
#[test]
fn provider_does_not_overwrite_calculated() {
    let holding = ExistingHolding {
        cost_basis: Some(dec!(175)),
        cost_basis_source: Some("calculated".into()),
        cost_basis_locked: false,
    };

    let result = reconcile(Some(&holding), Some(dec!(150)), "provider");

    assert!(!result.should_update);
    assert_eq!(result.cost_basis, Some(dec!(175)));
    assert_eq!(result.cost_basis_source.as_deref(), Some("calculated"));
}

/// Sure: test/models/holding/cost_basis_reconciler_test.rb: "provider does not overwrite manual"
#[test]
fn provider_does_not_overwrite_manual() {
    let holding = ExistingHolding {
        cost_basis: Some(dec!(175)),
        cost_basis_source: Some("manual".into()),
        cost_basis_locked: false,
    };

    let result = reconcile(Some(&holding), Some(dec!(150)), "provider");

    assert!(!result.should_update);
    assert_eq!(result.cost_basis, Some(dec!(175)));
    assert_eq!(result.cost_basis_source.as_deref(), Some("manual"));
}

/// Sure: test/models/holding/cost_basis_reconciler_test.rb: "zero provider cost_basis treated as unknown"
#[test]
fn zero_provider_cost_basis_treated_as_unknown() {
    let result = reconcile(None, Some(dec!(0)), "provider");

    assert!(result.should_update);
    assert_eq!(result.cost_basis, None);
    assert_eq!(result.cost_basis_source, None);
}

/// Sure: test/models/holding/cost_basis_reconciler_test.rb: "nil incoming cost_basis does not overwrite existing"
#[test]
fn nil_incoming_cost_basis_does_not_overwrite_existing() {
    let holding = ExistingHolding {
        cost_basis: Some(dec!(175)),
        cost_basis_source: Some("provider".into()),
        cost_basis_locked: false,
    };

    // Even though calculated > provider, nil incoming shouldn't overwrite existing value
    let result = reconcile(Some(&holding), None, "calculated");

    assert!(!result.should_update);
    assert_eq!(result.cost_basis, Some(dec!(175)));
    assert_eq!(result.cost_basis_source.as_deref(), Some("provider"));
}
