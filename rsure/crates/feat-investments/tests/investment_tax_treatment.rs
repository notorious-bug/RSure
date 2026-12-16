//! Guards the copy of `Investment::SUBTYPES`' tax treatments that `feat-accounts` keeps, because that
//! crate cannot depend on this one. Not a Sure port: Sure has one table.

use feat_accounts::accountable::INVESTMENT_TAX_TREATMENTS;
use feat_investments::investment::{SUBTYPES, TaxTreatment};

fn treatment_name(treatment: TaxTreatment) -> &'static str {
    match treatment {
        TaxTreatment::Taxable => "taxable",
        TaxTreatment::TaxDeferred => "tax_deferred",
        TaxTreatment::TaxExempt => "tax_exempt",
        TaxTreatment::TaxAdvantaged => "tax_advantaged",
    }
}

#[test]
fn accountable_investment_treatments_list_every_subtype() {
    assert_eq!(INVESTMENT_TAX_TREATMENTS.len(), SUBTYPES.len());
}

#[test]
fn accountable_investment_treatments_match_each_subtype() {
    for (name, subtype) in SUBTYPES {
        let (_, accountable_treatment) = INVESTMENT_TAX_TREATMENTS
            .iter()
            .find(|(key, _)| key == name)
            .unwrap_or_else(|| panic!("feat-accounts has no treatment for {name}"));
        assert_eq!(
            accountable_treatment.as_str(),
            treatment_name(subtype.tax_treatment),
            "{name}"
        );
    }
}
