//! The opening anchor's persisted name, exposed for the other workstreams that write anchors
//! (WS-11 reuses it). Names follow Sure's `Valuation.build_opening_anchor_name`.

use feat_accounts::opening_anchor_name;
use kernel::models::AccountableType;

#[test]
fn opening_anchor_names_follow_sures_valuation_names() {
    assert_eq!(
        opening_anchor_name(AccountableType::Property),
        "Original purchase price"
    );
    assert_eq!(
        opening_anchor_name(AccountableType::Vehicle),
        "Original purchase price"
    );
    assert_eq!(
        opening_anchor_name(AccountableType::Loan),
        "Original principal"
    );
    assert_eq!(
        opening_anchor_name(AccountableType::OtherAsset),
        "Opening account value"
    );
    assert_eq!(
        opening_anchor_name(AccountableType::Depository),
        "Opening balance"
    );
    assert_eq!(
        opening_anchor_name(AccountableType::CreditCard),
        "Opening balance"
    );
}
