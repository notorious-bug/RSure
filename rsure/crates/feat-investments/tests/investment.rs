//! Port of Sure's test/models/investment_test.rb.

use feat_investments::investment::{Investment, SUBTYPES, TaxTreatment};

/// Sure: test/models/investment_test.rb: "tax_treatment returns tax_deferred for US retirement accounts"
#[test]
fn tax_treatment_returns_tax_deferred_for_us_retirement_accounts() {
    for subtype in [
        "401k",
        "403b",
        "457b",
        "tsp",
        "ira",
        "sep_ira",
        "simple_ira",
    ] {
        assert_eq!(
            Investment::new(Some(subtype)).tax_treatment(),
            TaxTreatment::TaxDeferred,
            "Expected {subtype} to be tax_deferred"
        );
    }
}

/// Sure: test/models/investment_test.rb: "tax_treatment returns tax_exempt for Roth accounts"
#[test]
fn tax_treatment_returns_tax_exempt_for_roth_accounts() {
    for subtype in ["roth_401k", "roth_ira"] {
        assert_eq!(
            Investment::new(Some(subtype)).tax_treatment(),
            TaxTreatment::TaxExempt,
            "Expected {subtype} to be tax_exempt"
        );
    }
}

/// Sure: test/models/investment_test.rb: "tax_treatment returns tax_advantaged for special accounts"
#[test]
fn tax_treatment_returns_tax_advantaged_for_special_accounts() {
    for subtype in ["529_plan", "hsa"] {
        assert_eq!(
            Investment::new(Some(subtype)).tax_treatment(),
            TaxTreatment::TaxAdvantaged,
            "Expected {subtype} to be tax_advantaged"
        );
    }
}

/// Sure: test/models/investment_test.rb: "tax_treatment returns taxable for standard accounts"
#[test]
fn tax_treatment_returns_taxable_for_standard_accounts() {
    for subtype in [
        "brokerage",
        "cash_management",
        "mutual_fund",
        "angel",
        "trust",
        "ugma",
        "utma",
        "other",
    ] {
        assert_eq!(
            Investment::new(Some(subtype)).tax_treatment(),
            TaxTreatment::Taxable,
            "Expected {subtype} to be taxable"
        );
    }
}

/// Sure: test/models/investment_test.rb: "tax_treatment returns taxable for nil subtype"
#[test]
fn tax_treatment_returns_taxable_for_nil_subtype() {
    assert_eq!(Investment::new(None).tax_treatment(), TaxTreatment::Taxable);
}

/// Sure: test/models/investment_test.rb: "tax_treatment returns taxable for unknown subtype"
#[test]
fn tax_treatment_returns_taxable_for_unknown_subtype() {
    assert_eq!(
        Investment::new(Some("unknown_type")).tax_treatment(),
        TaxTreatment::Taxable
    );
}

/// Sure: test/models/investment_test.rb: "tax_treatment returns tax_exempt for UK ISA accounts"
#[test]
fn tax_treatment_returns_tax_exempt_for_uk_isa_accounts() {
    for subtype in ["isa", "lisa"] {
        assert_eq!(
            Investment::new(Some(subtype)).tax_treatment(),
            TaxTreatment::TaxExempt,
            "Expected {subtype} to be tax_exempt"
        );
    }
}

/// Sure: test/models/investment_test.rb: "tax_treatment returns tax_deferred for UK pension accounts"
#[test]
fn tax_treatment_returns_tax_deferred_for_uk_pension_accounts() {
    for subtype in ["sipp", "workplace_pension_uk"] {
        assert_eq!(
            Investment::new(Some(subtype)).tax_treatment(),
            TaxTreatment::TaxDeferred,
            "Expected {subtype} to be tax_deferred"
        );
    }
}

/// Sure: test/models/investment_test.rb: "tax_treatment returns tax_deferred for Canadian retirement accounts"
#[test]
fn tax_treatment_returns_tax_deferred_for_canadian_retirement_accounts() {
    for subtype in ["rrsp", "lira", "rrif"] {
        assert_eq!(
            Investment::new(Some(subtype)).tax_treatment(),
            TaxTreatment::TaxDeferred,
            "Expected {subtype} to be tax_deferred"
        );
    }
}

/// Sure: test/models/investment_test.rb: "tax_treatment returns tax_exempt for Canadian TFSA"
#[test]
fn tax_treatment_returns_tax_exempt_for_canadian_tfsa() {
    assert_eq!(
        Investment::new(Some("tfsa")).tax_treatment(),
        TaxTreatment::TaxExempt
    );
}

/// Sure: test/models/investment_test.rb: "tax_treatment returns tax_advantaged for Canadian RESP"
#[test]
fn tax_treatment_returns_tax_advantaged_for_canadian_resp() {
    assert_eq!(
        Investment::new(Some("resp")).tax_treatment(),
        TaxTreatment::TaxAdvantaged
    );
}

/// Sure: test/models/investment_test.rb: "tax_treatment returns tax_deferred for Australian super accounts"
#[test]
fn tax_treatment_returns_tax_deferred_for_australian_super_accounts() {
    for subtype in ["super", "smsf"] {
        assert_eq!(
            Investment::new(Some(subtype)).tax_treatment(),
            TaxTreatment::TaxDeferred,
            "Expected {subtype} to be tax_deferred"
        );
    }
}

/// Sure: test/models/investment_test.rb: "tax_treatment returns tax_deferred for European pension accounts"
#[test]
fn tax_treatment_returns_tax_deferred_for_european_pension_accounts() {
    for subtype in ["pillar_3a", "riester"] {
        assert_eq!(
            Investment::new(Some(subtype)).tax_treatment(),
            TaxTreatment::TaxDeferred,
            "Expected {subtype} to be tax_deferred"
        );
    }
}

/// Sure: test/models/investment_test.rb: "tax_treatment returns tax_advantaged for French PEA"
#[test]
fn tax_treatment_returns_tax_advantaged_for_french_pea() {
    assert_eq!(
        Investment::new(Some("pea")).tax_treatment(),
        TaxTreatment::TaxAdvantaged
    );
}

/// Sure: test/models/investment_test.rb: "tax_treatment returns tax_advantaged for French AV"
#[test]
fn tax_treatment_returns_tax_advantaged_for_french_av() {
    assert_eq!(
        Investment::new(Some("assurance_vie")).tax_treatment(),
        TaxTreatment::TaxAdvantaged
    );
}

/// Sure: test/models/investment_test.rb: "tax_treatment returns tax_deferred for generic pension and retirement"
#[test]
fn tax_treatment_returns_tax_deferred_for_generic_pension_and_retirement() {
    for subtype in ["pension", "retirement"] {
        assert_eq!(
            Investment::new(Some(subtype)).tax_treatment(),
            TaxTreatment::TaxDeferred,
            "Expected {subtype} to be tax_deferred"
        );
    }
}

/// Sure: test/models/investment_test.rb: "all subtypes have valid region values"
#[test]
fn all_subtypes_have_valid_region_values() {
    let valid_regions = [
        Some("us"),
        Some("uk"),
        Some("ca"),
        Some("au"),
        Some("eu"),
        Some("in"),
        None,
    ];

    for (key, metadata) in SUBTYPES {
        assert!(
            valid_regions.contains(&metadata.region),
            "Subtype {key} has invalid region: {:?}",
            metadata.region
        );
    }
}

/// Sure: test/models/investment_test.rb: "India pension subtypes have tax_advantaged treatment"
#[test]
fn india_pension_subtypes_have_tax_advantaged_treatment() {
    for subtype in ["nps", "apy", "epf"] {
        assert_eq!(
            Investment::new(Some(subtype)).tax_treatment(),
            TaxTreatment::TaxAdvantaged,
            "Expected {subtype} to be tax_advantaged"
        );
    }
}

/// Sure: test/models/investment_test.rb: "EPF is an India subtype available to INR users"
#[test]
fn epf_is_an_india_subtype_available_to_inr_users() {
    let epf = Investment::subtype("epf").expect("epf is a subtype");
    assert_eq!(epf.region, Some("in"));
    assert_eq!(epf.long, "Employees' Provident Fund");

    let grouped = Investment::subtypes_grouped_for_select(Some("INR"));
    let india_group = &grouped[0].1;
    assert!(india_group.iter().any(|(_, key)| *key == "epf"));
}

/// Sure: test/models/investment_test.rb: "India equity subtypes are taxable"
#[test]
fn india_equity_subtypes_are_taxable() {
    for subtype in ["indian_stocks", "indian_equity", "indian_etf"] {
        assert_eq!(
            Investment::new(Some(subtype)).tax_treatment(),
            TaxTreatment::Taxable,
            "Expected {subtype} to be taxable"
        );
    }
}

/// Sure: test/models/investment_test.rb: "life insurance is tax_advantaged"
#[test]
fn life_insurance_is_tax_advantaged() {
    assert_eq!(
        Investment::new(Some("life_insurance")).tax_treatment(),
        TaxTreatment::TaxAdvantaged
    );
}

/// Sure: test/models/investment_test.rb: "India subtypes all belong to the 'in' region"
#[test]
fn india_subtypes_all_belong_to_the_in_region() {
    let india_keys: Vec<&str> = SUBTYPES
        .iter()
        .filter(|(_, s)| s.region == Some("in"))
        .map(|(k, _)| *k)
        .collect();
    assert!(
        !india_keys.is_empty(),
        "Expected at least one India subtype"
    );
    for key in india_keys {
        assert_eq!(
            Investment::subtype(key).unwrap().region,
            Some("in"),
            "Expected {key} to have region 'in'"
        );
    }
}

/// Sure: test/models/investment_test.rb: "subtypes_grouped_for_select places India region first for INR users"
#[test]
fn subtypes_grouped_for_select_places_india_region_first_for_inr_users() {
    kernel::i18n::ensure_loaded();
    let grouped = Investment::subtypes_grouped_for_select(Some("INR"));
    assert!(!grouped.is_empty(), "grouped should not be empty");
    let first_group_label = &grouped[0].0;
    assert_eq!(
        first_group_label,
        &kernel::i18n::t("accounts.subtype_regions.in")
    );
}
