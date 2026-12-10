//! Port of Sure's `test/models/recurring_transaction_amount_edit_test.rb`. Every test saves an
//! amount edit and reads what `pin_amount_on_dates_already_due` and `record_price_change` wrote, so
//! all five wait for the write path (persisted rows and the after-commit callbacks). They are listed
//! here so the port stays complete by name.

#[test]
#[ignore = "needs persisted rows and pin_amount_on_dates_already_due (write path, later step)"]
fn a_price_rise_leaves_what_is_already_due_alone_and_applies_to_future_dates() {}

#[test]
#[ignore = "needs persisted rows and the pin written on save (write path, later step)"]
fn the_pin_is_stored_so_a_second_edit_cannot_walk_it_forward() {}

#[test]
#[ignore = "needs persisted rows and pin_amount_on_dates_already_due (write path, later step)"]
fn a_price_drop_pins_the_same_way() {}

#[test]
#[ignore = "needs persisted rows and the after-commit callbacks (write path, later step)"]
fn editing_something_other_than_the_amount_pins_nothing() {}

#[test]
#[ignore = "needs persisted occurrences and the allocator's frozen amount (write path, later step)"]
fn an_occurrence_carrying_a_payment_keeps_the_amount_the_allocator_froze() {}
