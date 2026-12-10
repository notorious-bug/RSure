//! Port of Sure's `test/models/recurring_price_change_test.rb`.

mod common;
#[path = "common/t2_small.rs"]
mod t2;

use common::today;
use feat_recurring::engine::price_change::{is_material, shift};
use kernel::models::{PriceChangeSource, RecurringPriceChange};
use t2::{dec, now};
use uuid::Uuid;

fn change(previous_amount: &str, new_amount: &str) -> RecurringPriceChange {
    RecurringPriceChange {
        id: Uuid::nil(),
        created_at: now(),
        currency: "USD".to_string(),
        effective_on: today(),
        entry_id: None,
        new_amount: dec(new_amount),
        previous_amount: dec(previous_amount),
        recurring_transaction_id: Uuid::nil(),
        source: PriceChangeSource::Detected,
        updated_at: now(),
    }
}

// One threshold for the notices and the bill row: a tenth either way.
#[test]
fn a_change_is_material_from_a_tenth_either_way() {
    for (new_amount, material) in [
        ("109.99", false),
        ("110", true),
        ("90", true),
        ("90.01", false),
    ] {
        assert_eq!(
            is_material(&change("100", new_amount)),
            material,
            "100 to {new_amount}"
        );
    }
}

#[test]
fn a_change_from_nothing_has_no_shift_to_measure() {
    let change = change("0", "12");

    assert_eq!(shift(&change), dec("0"));
    assert!(!is_material(&change));
}
