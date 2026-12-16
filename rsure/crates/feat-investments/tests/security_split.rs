//! Port of Sure's test/models/security/split_test.rb: the pure parts. Tests
//! that need a Security record or the database are not ported here (see the
//! worker report, PENDING-DB).

use feat_investments::engine::split::{Ratio, SplitError, validate_terms};

/// Sure: test/models/security/split_test.rb: "a split needs positive terms that are not one-for-one"
#[test]
fn a_split_needs_positive_terms_that_are_not_one_for_one() {
    for (numerator, denominator) in [(0, 1), (2, 0), (-2, 1), (3, 3)] {
        assert!(
            validate_terms(numerator, denominator).is_err(),
            "{numerator}:{denominator} should be refused"
        );
    }

    assert!(validate_terms(1, 10).is_ok());
}

/// Sure: test/models/security/split_test.rb: "the ratio is exact"
#[test]
fn the_ratio_is_exact() {
    let ratio = validate_terms(1, 3).expect("1:3 is a valid split");

    assert_eq!((ratio.numerator(), ratio.denominator()), (1, 3));
}

#[test]
fn the_ratio_is_reduced_by_gcd_with_a_positive_denominator() {
    let ratio = Ratio::new(2, -6).expect("non-zero denominator");

    assert_eq!((ratio.numerator(), ratio.denominator()), (-1, 3));
}

#[test]
fn zero_denominator_is_refused() {
    assert_eq!(Ratio::new(2, 0), Err(SplitError::ZeroDenominator));
}

#[test]
fn ratios_multiply_and_reduce() {
    let product = Ratio::new(2, 3).unwrap() * Ratio::new(3, 4).unwrap();

    assert_eq!(product, Ratio::new(1, 2).unwrap());
}
