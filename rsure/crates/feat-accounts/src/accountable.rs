//! Sure's `Accountable` and `TaxTreatable` concerns for the account types this crate serves: each
//! type's display names, its subtype labels, and the tax treatment an account reports.
//!
//! Investment and crypto subtypes, with their tax treatments, belong to the investments workstream
//! (WS-24). Until it lands, those types report no treatment, so they read as taxable.

use kernel::models::AccountableType;
use ui::i18n::t;

/// `Depository::SUBTYPES`: each subtype's short and long label, used when the locale has none.
const DEPOSITORY_SUBTYPES: &[(&str, &str, &str)] = &[
    ("cash", "Cash", "Cash"),
    ("checking", "Checking", "Checking"),
    ("savings", "Savings", "Savings"),
    ("hsa", "HSA", "Health Savings Account"),
    ("cd", "CD", "Certificate of Deposit"),
    ("money_market", "MM", "Money Market"),
];

/// The tax treatments an account can report (Sure's `tax_treatment` values).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaxTreatment {
    Taxable,
    TaxDeferred,
    TaxExempt,
    TaxAdvantaged,
}

impl TaxTreatment {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Taxable => "taxable",
            Self::TaxDeferred => "tax_deferred",
            Self::TaxExempt => "tax_exempt",
            Self::TaxAdvantaged => "tax_advantaged",
        }
    }

    /// `accounts.tax_treatments.<treatment>`: the badge's label.
    pub fn label(self) -> String {
        t(&format!("accounts.tax_treatments.{}", self.as_str()))
    }

    /// `accounts.tax_treatment_descriptions.<treatment>`: the badge's tooltip.
    pub fn description(self) -> String {
        t(&format!(
            "accounts.tax_treatment_descriptions.{}",
            self.as_str()
        ))
    }

    /// Sure's `TaxTreatable#tax_advantaged?` for one treatment: deferred, exempt and advantaged
    /// accounts all shelter their gains.
    pub const fn is_tax_advantaged(self) -> bool {
        !matches!(self, Self::Taxable)
    }
}

/// Sure's `Accountable#tax_treatment`: the treatment an account of `kind` with `subtype` reports,
/// or `None` for an account that reports none. Cash reports one only for an HSA, which is
/// tax-advantaged; other depository subtypes stay `None`, so their header shows no badge.
pub fn tax_treatment(kind: AccountableType, subtype: Option<&str>) -> Option<TaxTreatment> {
    match kind {
        AccountableType::Depository if subtype == Some("hsa") => Some(TaxTreatment::TaxAdvantaged),
        _ => None,
    }
}

/// Sure's `TaxTreatable#tax_advantaged?`.
pub fn tax_advantaged(treatment: Option<TaxTreatment>) -> bool {
    treatment.is_some_and(TaxTreatment::is_tax_advantaged)
}

/// Sure's `TaxTreatable#taxable?`: no treatment reads as taxable.
pub fn taxable(treatment: Option<TaxTreatment>) -> bool {
    matches!(treatment, None | Some(TaxTreatment::Taxable))
}

/// The snake_case name Rails gives a type's locale keys (`credit_card`, `other_asset`).
fn type_key(kind: AccountableType) -> &'static str {
    match kind {
        AccountableType::Depository => "depository",
        AccountableType::Investment => "investment",
        AccountableType::Property => "property",
        AccountableType::Vehicle => "vehicle",
        AccountableType::Loan => "loan",
        AccountableType::OtherAsset => "other_asset",
        AccountableType::OtherLiability => "other_liability",
        AccountableType::CreditCard => "credit_card",
    }
}

/// Sure's `Accountable.singular_display_name`: the type's name for one account.
pub fn singular_display_name(kind: AccountableType) -> String {
    t(&format!("accounts.types.{}", type_key(kind)))
}

/// Sure's `Accountable.display_name`: the type's name for a group of its accounts.
pub fn display_name(kind: AccountableType) -> String {
    t(&format!("accounts.types_plural.{}", type_key(kind)))
}

/// Sure's `accountable_type.name.underscore.humanize`, which its flash notices use: the class name
/// as words with the first letter capitalised ("Credit card"). It is not the locale's label.
pub fn humanized_class_name(kind: AccountableType) -> String {
    let words = type_key(kind).replace('_', " ");
    let mut chars = words.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => words,
    }
}

/// Sure's `Accountable#subtype_label_for`: the locale's label for `subtype` (`short` or `long`),
/// falling back to the type's own table. `None` for a subtype the type does not have.
fn subtype_label(kind: AccountableType, subtype: &str, long: bool) -> Option<String> {
    let table = match kind {
        AccountableType::Depository => DEPOSITORY_SUBTYPES,
        _ => return None,
    };
    let (_, short, long_fallback) = table.iter().find(|(key, _, _)| *key == subtype)?;
    let (form, fallback) = if long {
        ("long", *long_fallback)
    } else {
        ("short", *short)
    };
    let key = format!("{}.subtypes.{subtype}.{form}", kind.table());
    let text = t(&key);
    Some(if text.starts_with("Translation missing") {
        fallback.to_string()
    } else {
        text
    })
}

/// Sure's `Account#short_subtype_label`: the subtype's short label, or the type's display name
/// when there is no subtype.
pub fn short_subtype_label(kind: AccountableType, subtype: Option<&str>) -> String {
    subtype
        .and_then(|subtype| subtype_label(kind, subtype, false))
        .unwrap_or_else(|| display_name(kind))
}

/// Sure's `Account#long_subtype_label`: the subtype's long label, or the type's display name when
/// there is no subtype.
pub fn long_subtype_label(kind: AccountableType, subtype: Option<&str>) -> String {
    subtype
        .and_then(|subtype| subtype_label(kind, subtype, true))
        .unwrap_or_else(|| display_name(kind))
}
