//! Sure's `test/models/account_test.rb` cases on an account's tax treatment, its subtype labels and
//! its accountable display names. The investment cases read the subtype table this crate keeps for
//! `Investment`; `feat-investments` tests that table against its own.

use feat_accounts::accountable::{self, TaxTreatment};
use kernel::models::AccountableType;
use ui::i18n::t;

fn locale() {
    kernel::i18n::ensure_loaded();
}

#[test]
fn tax_treatment_returns_nil_for_non_hsa_depository_accounts() {
    locale();
    for subtype in ["checking", "savings", "cd", "money_market", "cash"] {
        assert_eq!(
            accountable::tax_treatment(AccountableType::Depository, Some(subtype)),
            None,
            "{subtype}"
        );
    }
    assert_eq!(
        accountable::tax_treatment(AccountableType::Depository, None),
        None
    );
    // Nil reads as no badge: the header shows a treatment only when there is one.
    assert!(accountable::tax_treatment(AccountableType::Depository, Some("checking")).is_none());
}

#[test]
fn tax_treatment_returns_nil_for_accountables_that_do_not_implement_it() {
    locale();
    for kind in [
        AccountableType::CreditCard,
        AccountableType::Loan,
        AccountableType::Property,
        AccountableType::Vehicle,
        AccountableType::OtherAsset,
        AccountableType::OtherLiability,
    ] {
        assert_eq!(accountable::tax_treatment(kind, None), None, "{kind:?}");
    }
}

#[test]
fn tax_advantaged_returns_true_for_hsa_depository_accounts() {
    locale();
    let treatment = accountable::tax_treatment(AccountableType::Depository, Some("hsa"));

    assert_eq!(treatment, Some(TaxTreatment::TaxAdvantaged));
    assert!(accountable::tax_advantaged(treatment));
    assert!(!accountable::taxable(treatment));
}

#[test]
fn taxable_returns_true_for_non_hsa_depository_accounts() {
    locale();
    let treatment = accountable::tax_treatment(AccountableType::Depository, Some("checking"));

    assert!(accountable::taxable(treatment));
    assert!(!accountable::tax_advantaged(treatment));
}

#[test]
fn tax_treatment_label_is_the_locale_label_of_the_treatment() {
    locale();

    assert_eq!(TaxTreatment::TaxAdvantaged.label(), "Tax-Advantaged");
    assert_eq!(
        TaxTreatment::TaxAdvantaged.description(),
        "Special tax benefits with conditions"
    );
}

#[test]
fn gets_short_long_subtype_label() {
    locale();

    assert_eq!(
        accountable::short_subtype_label(AccountableType::Depository, Some("hsa")),
        "HSA"
    );
    assert_eq!(
        accountable::long_subtype_label(AccountableType::Depository, Some("hsa")),
        "Health Savings Account"
    );
    // With no subtype the label is the type's display name, as Sure's fallback gives.
    assert_eq!(
        accountable::short_subtype_label(AccountableType::Depository, None),
        "Cash"
    );
    assert_eq!(
        accountable::long_subtype_label(AccountableType::Depository, None),
        "Cash"
    );
}

#[test]
fn accountable_display_names_expose_singular_and_group_contexts() {
    locale();

    assert_eq!(
        accountable::singular_display_name(AccountableType::Investment),
        "Investment"
    );
    assert_eq!(
        accountable::display_name(AccountableType::Investment),
        "Investments"
    );
    assert_eq!(
        accountable::singular_display_name(AccountableType::Depository),
        "Cash"
    );
    assert_eq!(
        accountable::display_name(AccountableType::Depository),
        "Cash"
    );
}

/// Sure: test/models/account_test.rb: "tax_treatment delegates to accountable for Investment"
#[test]
fn tax_treatment_delegates_to_accountable_for_investment() {
    locale();
    let treatment = accountable::tax_treatment(AccountableType::Investment, Some("401k"));

    assert_eq!(treatment, Some(TaxTreatment::TaxDeferred));
    assert_eq!(
        treatment.map(TaxTreatment::label),
        Some(t("accounts.tax_treatments.tax_deferred"))
    );
}

/// Sure: test/models/account_test.rb: "tax_advantaged? returns true for tax-advantaged accounts"
#[test]
fn tax_advantaged_returns_true_for_tax_advantaged_accounts() {
    locale();
    let treatment = accountable::tax_treatment(AccountableType::Investment, Some("401k"));

    assert!(accountable::tax_advantaged(treatment));
    assert!(!accountable::taxable(treatment));
}

/// Sure: test/models/account_test.rb: "tax_advantaged? returns false for taxable accounts"
#[test]
fn tax_advantaged_returns_false_for_taxable_accounts() {
    locale();
    let treatment = accountable::tax_treatment(AccountableType::Investment, Some("brokerage"));

    assert!(!accountable::tax_advantaged(treatment));
    assert!(accountable::taxable(treatment));
}

/// An investment with no subtype, or one the table does not know, reads as taxable, as Sure's
/// `SUBTYPES.dig(subtype, :tax_treatment) || :taxable` does.
#[test]
fn investment_without_a_known_subtype_is_taxable() {
    locale();

    assert_eq!(
        accountable::tax_treatment(AccountableType::Investment, None),
        Some(TaxTreatment::Taxable)
    );
    assert_eq!(
        accountable::tax_treatment(AccountableType::Investment, Some("not_a_subtype")),
        Some(TaxTreatment::Taxable)
    );
}
