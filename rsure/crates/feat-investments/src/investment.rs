//! `Investment` (Sure's app/models/investment.rb): the account subtypes, their tax treatment, and
//! the grouped subtype list an account form offers.
//!
//! Subtypes keep Sure's declaration order, because the grouped list and its labels follow it.

use kernel::i18n;

#[path = "portfolio_sections.rs"]
pub mod portfolio_sections;

/// `Investment.color`.
pub const COLOR: &str = "#1570EF";
/// `Investment.classification`.
pub const CLASSIFICATION: &str = "asset";
/// `Investment.icon`.
pub const ICON: &str = "chart-line";

/// Tax treatment categories, as Sure's symbols: `:taxable`, `:tax_deferred`, and so on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaxTreatment {
    /// Gains taxed when realized.
    Taxable,
    /// Taxes deferred until withdrawal.
    TaxDeferred,
    /// Qualified gains are tax-free.
    TaxExempt,
    /// Special tax benefits with conditions.
    TaxAdvantaged,
}

/// One entry of `Investment::SUBTYPES`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Subtype {
    pub short: &'static str,
    pub long: &'static str,
    pub region: Option<&'static str>,
    pub tax_treatment: TaxTreatment,
}

const fn st(
    short: &'static str,
    long: &'static str,
    region: Option<&'static str>,
    tax_treatment: TaxTreatment,
) -> Subtype {
    Subtype {
        short,
        long,
        region,
        tax_treatment,
    }
}

use TaxTreatment::{TaxAdvantaged, TaxDeferred, TaxExempt, Taxable};

/// `Investment::SUBTYPES`, in declaration order.
pub const SUBTYPES: &[(&str, Subtype)] = &[
    // United States
    (
        "brokerage",
        st("Brokerage", "Brokerage", Some("us"), Taxable),
    ),
    (
        "cash_management",
        st("CMA", "Cash Management Account", Some("us"), Taxable),
    ),
    ("401k", st("401(k)", "401(k)", Some("us"), TaxDeferred)),
    (
        "roth_401k",
        st("Roth 401(k)", "Roth 401(k)", Some("us"), TaxExempt),
    ),
    ("403b", st("403(b)", "403(b)", Some("us"), TaxDeferred)),
    ("457b", st("457(b)", "457(b)", Some("us"), TaxDeferred)),
    (
        "tsp",
        st("TSP", "Thrift Savings Plan", Some("us"), TaxDeferred),
    ),
    ("ira", st("IRA", "Traditional IRA", Some("us"), TaxDeferred)),
    (
        "roth_ira",
        st("Roth IRA", "Roth IRA", Some("us"), TaxExempt),
    ),
    ("sep_ira", st("SEP IRA", "SEP IRA", Some("us"), TaxDeferred)),
    (
        "simple_ira",
        st("SIMPLE IRA", "SIMPLE IRA", Some("us"), TaxDeferred),
    ),
    (
        "529_plan",
        st(
            "529 Plan",
            "529 Education Savings Plan",
            Some("us"),
            TaxAdvantaged,
        ),
    ),
    (
        "hsa",
        st("HSA", "Health Savings Account", Some("us"), TaxAdvantaged),
    ),
    (
        "ugma",
        st("UGMA", "UGMA Custodial Account", Some("us"), Taxable),
    ),
    (
        "utma",
        st("UTMA", "UTMA Custodial Account", Some("us"), Taxable),
    ),
    // United Kingdom
    (
        "isa",
        st("ISA", "Individual Savings Account", Some("uk"), TaxExempt),
    ),
    ("lisa", st("LISA", "Lifetime ISA", Some("uk"), TaxExempt)),
    (
        "sipp",
        st(
            "SIPP",
            "Self-Invested Personal Pension",
            Some("uk"),
            TaxDeferred,
        ),
    ),
    (
        "workplace_pension_uk",
        st("Pension", "Workplace Pension", Some("uk"), TaxDeferred),
    ),
    // Canada
    (
        "tfsa",
        st("TFSA", "Tax-Free Savings Account", Some("ca"), TaxExempt),
    ),
    (
        "rrsp",
        st(
            "RRSP",
            "Registered Retirement Savings Plan",
            Some("ca"),
            TaxDeferred,
        ),
    ),
    (
        "non-registered",
        st(
            "Non-Registered",
            "Non-Registered Investment Account",
            Some("ca"),
            Taxable,
        ),
    ),
    (
        "fhsa",
        st("FHSA", "First Home Savings Account", Some("ca"), TaxExempt),
    ),
    (
        "rdsp",
        st(
            "RDSP",
            "Registered Disability Savings Plan",
            Some("ca"),
            TaxAdvantaged,
        ),
    ),
    (
        "resp",
        st(
            "RESP",
            "Registered Education Savings Plan",
            Some("ca"),
            TaxAdvantaged,
        ),
    ),
    (
        "dpsp",
        st(
            "DPSP",
            "Deferred Profit Sharing Plan",
            Some("ca"),
            TaxDeferred,
        ),
    ),
    (
        "prpp",
        st(
            "PRPP",
            "Pooled Registered Pension Plan",
            Some("ca"),
            TaxDeferred,
        ),
    ),
    (
        "lira",
        st(
            "LIRA",
            "Locked-In Retirement Account",
            Some("ca"),
            TaxDeferred,
        ),
    ),
    (
        "rrif",
        st(
            "RRIF",
            "Registered Retirement Income Fund",
            Some("ca"),
            TaxDeferred,
        ),
    ),
    (
        "lif",
        st("LIF", "Life Income Fund", Some("ca"), TaxDeferred),
    ),
    (
        "lrif",
        st(
            "LRIF",
            "Locked-In Retirement Income Fund",
            Some("ca"),
            TaxDeferred,
        ),
    ),
    (
        "prif",
        st(
            "PRIF",
            "Prescribed Registered Retirement Income Fund",
            Some("ca"),
            TaxDeferred,
        ),
    ),
    (
        "rlif",
        st(
            "RLIF",
            "Restricted Life Income Fund",
            Some("ca"),
            TaxDeferred,
        ),
    ),
    // Australia
    (
        "super",
        st("Super", "Superannuation", Some("au"), TaxDeferred),
    ),
    (
        "smsf",
        st("SMSF", "Self-Managed Super Fund", Some("au"), TaxDeferred),
    ),
    // Europe
    (
        "assurance_vie",
        st("AV", "Assurance Vie", Some("eu"), TaxAdvantaged),
    ),
    (
        "pea",
        st(
            "PEA",
            "Plan d'Épargne en Actions",
            Some("eu"),
            TaxAdvantaged,
        ),
    ),
    (
        "pillar_3a",
        st(
            "Pillar 3a",
            "Private Pension (Pillar 3a)",
            Some("eu"),
            TaxDeferred,
        ),
    ),
    (
        "riester",
        st("Riester", "Riester-Rente", Some("eu"), TaxDeferred),
    ),
    // India
    (
        "nps",
        st("NPS", "National Pension System", Some("in"), TaxAdvantaged),
    ),
    (
        "apy",
        st("APY", "Atal Pension Yojana", Some("in"), TaxAdvantaged),
    ),
    (
        "life_insurance",
        st(
            "Life Insurance",
            "Life Insurance",
            Some("in"),
            TaxAdvantaged,
        ),
    ),
    (
        "indian_stocks",
        st(
            "Indian Stocks",
            "Indian Stocks (Demat)",
            Some("in"),
            Taxable,
        ),
    ),
    (
        "indian_equity",
        st("Indian Equity", "Indian Equity", Some("in"), Taxable),
    ),
    (
        "indian_etf",
        st("Indian ETF", "Indian ETF", Some("in"), Taxable),
    ),
    (
        "epf",
        st(
            "EPF",
            "Employees' Provident Fund",
            Some("in"),
            TaxAdvantaged,
        ),
    ),
    (
        "ppf",
        st("PPF", "Public Provident Fund", Some("in"), TaxExempt),
    ),
    (
        "ssy",
        st("SSY", "Sukanya Samriddhi Yojana", Some("in"), TaxExempt),
    ),
    (
        "nsc",
        st(
            "NSC",
            "National Savings Certificate",
            Some("in"),
            TaxAdvantaged,
        ),
    ),
    (
        "scss",
        st(
            "SCSS",
            "Senior Citizens' Savings Scheme",
            Some("in"),
            Taxable,
        ),
    ),
    ("fd", st("FD", "Fixed Deposit", Some("in"), Taxable)),
    ("rd", st("RD", "Recurring Deposit", Some("in"), Taxable)),
    (
        "pomis",
        st(
            "POMIS",
            "Post Office Monthly Income Scheme",
            Some("in"),
            Taxable,
        ),
    ),
    ("kvp", st("KVP", "Kisan Vikas Patra", Some("in"), Taxable)),
    (
        "g_sec",
        st(
            "G-Sec",
            "Government Securities (G-Secs)",
            Some("in"),
            Taxable,
        ),
    ),
    (
        "sdl",
        st("SDL", "State Development Loans (SDLs)", Some("in"), Taxable),
    ),
    (
        "corporate_bond",
        st("Corporate Bond", "Corporate Bond", Some("in"), Taxable),
    ),
    (
        "infrastructure_bond",
        st(
            "Infra Bond",
            "Infrastructure Bond",
            Some("in"),
            TaxAdvantaged,
        ),
    ),
    (
        "tax_free_bond",
        st("Tax-Free Bond", "Tax-Free Bond", Some("in"), TaxExempt),
    ),
    ("gold_etf", st("Gold ETF", "Gold ETF", Some("in"), Taxable)),
    (
        "gold_mf",
        st("Gold MF", "Gold Mutual Fund", Some("in"), Taxable),
    ),
    (
        "sgb",
        st("SGB", "Sovereign Gold Bond", Some("in"), TaxAdvantaged),
    ),
    // Generic
    ("pension", st("Pension", "Pension", None, TaxDeferred)),
    (
        "retirement",
        st("Retirement", "Retirement Account", None, TaxDeferred),
    ),
    (
        "mutual_fund",
        st("Mutual Fund", "Mutual Fund", None, Taxable),
    ),
    (
        "gold",
        st("Gold", "Gold (physical or digital)", None, Taxable),
    ),
    ("angel", st("Angel", "Angel Investment", None, Taxable)),
    ("trust", st("Trust", "Trust", None, Taxable)),
    ("other", st("Other", "Other Investment", None, Taxable)),
];

/// `Investment::CURRENCY_REGION_MAP`: the region a currency's users most likely live in.
const CURRENCY_REGIONS: &[(&str, &str)] = &[
    ("USD", "us"),
    ("GBP", "uk"),
    ("CAD", "ca"),
    ("AUD", "au"),
    ("EUR", "eu"),
    ("CHF", "eu"),
    ("INR", "in"),
];

/// The regions the grouped list shows after General, in Sure's order, minus a user's own region.
const REGION_ORDER: &[&str] = &["us", "uk", "ca", "au", "eu", "in"];

/// A subtype key, as stored on an investment account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Investment {
    pub subtype: Option<String>,
}

impl Investment {
    pub fn new(subtype: Option<&str>) -> Self {
        Self {
            subtype: subtype.map(str::to_string),
        }
    }

    /// The metadata of a known subtype key.
    pub fn subtype(key: &str) -> Option<&'static Subtype> {
        SUBTYPES
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, metadata)| metadata)
    }

    /// `Investment#tax_treatment`: a nil or unknown subtype is taxable.
    pub fn tax_treatment(&self) -> TaxTreatment {
        self.subtype
            .as_deref()
            .and_then(Self::subtype)
            .map_or(TaxTreatment::Taxable, |s| s.tax_treatment)
    }

    /// `Investment.region_label_for`: the label of a region, General for the generic subtypes.
    pub fn region_label_for(region: Option<&str>) -> String {
        i18n::t(&format!(
            "accounts.subtype_regions.{}",
            region.unwrap_or("generic")
        ))
    }

    /// `Investment.long_subtype_label_for`: the translated long label, else the table's.
    pub fn long_subtype_label_for(key: &str) -> String {
        let fallback = Self::subtype(key).map_or("", |s| s.long);
        i18n::t_or(&format!("investments.subtypes.{key}.long"), fallback)
    }

    /// `Investment.subtypes_grouped_for_select`: the subtypes by region, the user's region of
    /// `currency` first, then General, then the rest. Each group is its region label and its
    /// `(long label, key)` options.
    pub fn subtypes_grouped_for_select(
        currency: Option<&str>,
    ) -> Vec<(String, Vec<(String, &'static str)>)> {
        let user_region = currency.and_then(|c| {
            CURRENCY_REGIONS
                .iter()
                .find(|(code, _)| *code == c)
                .map(|(_, region)| *region)
        });

        let mut region_order: Vec<Option<&str>> = Vec::new();
        if let Some(region) = user_region {
            region_order.push(Some(region));
        }
        region_order.push(None);
        region_order.extend(
            REGION_ORDER
                .iter()
                .filter(|region| Some(**region) != user_region)
                .map(|region| Some(*region)),
        );

        region_order
            .into_iter()
            .filter_map(|region| {
                let options: Vec<(String, &'static str)> = SUBTYPES
                    .iter()
                    .filter(|(_, s)| s.region == region)
                    .map(|(key, _)| (Self::long_subtype_label_for(key), *key))
                    .collect();
                if options.is_empty() {
                    None
                } else {
                    Some((Self::region_label_for(region), options))
                }
            })
            .collect()
    }
}
