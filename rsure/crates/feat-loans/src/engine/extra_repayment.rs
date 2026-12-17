//! Sure: app/models/loan/extra_repayment.rb
//!
//! The extra amount, and how often it is paid, that the Extra repayments tab models, as its form
//! submits them. The form submits over GET, so the server cannot rely on its `min: 0`. Blank and zero
//! mean no extra. Anything that is not a plain, non-negative decimal is refused rather than coerced:
//! a negative extra would shrink every repayment, and reading "abc" as zero would quote a figure for
//! something the borrower did not ask.

use kernel::money::{Money, round};
use rust_decimal::Decimal;

/// The frequencies the form offers. Sure reads these from `PayoffProjection::EXTRA_FREQUENCIES`; keep
/// the two in step.
pub const FREQUENCIES: [&str; 3] = ["weekly", "fortnightly", "monthly"];

/// What a blank frequency means: monthly, the tab's default.
pub const DEFAULT_FREQUENCY: &str = "monthly";

const INVALID_AMOUNT: &str = "loans.tabs.extra_repayments.invalid_amount";
const INVALID_FREQUENCY: &str = "loans.tabs.extra_repayments.invalid_frequency";

/// One refused field and the message the form shows for it (ActiveModel's `errors[field]`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldError {
    pub field: &'static str,
    pub message: String,
}

/// Sure's `Loan::ExtraRepayment`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtraRepayment {
    input: String,
    currency: String,
    frequency: String,
    errors: Vec<FieldError>,
}

impl ExtraRepayment {
    /// `amount` is what the form submitted, `None` for a missing parameter.
    pub fn new(amount: Option<&str>, currency: &str, frequency: Option<&str>) -> Self {
        let input = amount.unwrap_or_default().trim().to_string();
        let frequency = frequency
            .filter(|frequency| !frequency.trim().is_empty())
            .unwrap_or(DEFAULT_FREQUENCY)
            .to_string();

        let mut errors = Vec::new();
        if !input.is_empty() && !is_plain_decimal(&input) {
            errors.push(FieldError {
                field: "amount",
                message: translate(INVALID_AMOUNT),
            });
        }
        if !FREQUENCIES.contains(&frequency.as_str()) {
            errors.push(FieldError {
                field: "frequency",
                message: translate(INVALID_FREQUENCY),
            });
        }

        Self {
            input,
            currency: currency.to_string(),
            frequency,
            errors,
        }
    }

    /// Sure's `valid?`: no refused field.
    pub fn is_valid(&self) -> bool {
        self.errors.is_empty()
    }

    /// The refused fields, in the order Sure validates them.
    pub fn errors(&self) -> &[FieldError] {
        &self.errors
    }

    /// The extra per period in the loan's currency, or `None` when there is none to apply: blank,
    /// zero once taken to the currency's precision, or refused.
    pub fn amount(&self) -> Option<Decimal> {
        if self.input.is_empty() || !self.is_valid() {
            return None;
        }
        let parsed: Decimal = self.input.parse().ok()?;
        let rounded = round(parsed, currency_precision(&self.currency));
        (rounded > Decimal::ZERO).then_some(rounded)
    }

    pub fn applied(&self) -> bool {
        self.amount().is_some()
    }

    /// The params the form submitted, for a link that reloads the page and must keep the extra.
    pub fn to_params(&self) -> [(&'static str, &str); 2] {
        [("amount", &self.input), ("frequency", &self.frequency)]
    }

    /// What the amount field shows: the typed amount when it is a plain decimal, sign allowed, so a
    /// refused "-1" comes back as typed. `None` otherwise, since "abc" cannot sit in a number field and
    /// "1e3" or "Infinity" would show a figure nobody typed.
    pub fn field_value(&self) -> Option<Decimal> {
        let unsigned = self.input.strip_prefix('-').unwrap_or(&self.input);
        if is_plain_decimal(unsigned) {
            self.input.parse().ok()
        } else {
            None
        }
    }

    pub fn input(&self) -> &str {
        &self.input
    }

    pub fn frequency(&self) -> &str {
        &self.frequency
    }

    pub fn currency(&self) -> &str {
        &self.currency
    }
}

/// Sure's `AMOUNT_FORMAT`, `/\A\d+(\.\d+)?\z/`: ASCII digits, an optional fractional part, no sign.
fn is_plain_decimal(text: &str) -> bool {
    fn digits(text: &str) -> bool {
        !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
    }

    match text.split_once('.') {
        None => digits(text),
        Some((whole, fraction)) => digits(whole) && digits(fraction),
    }
}

fn translate(key: &str) -> String {
    kernel::i18n::ensure_loaded();
    kernel::i18n::t(key)
}

/// The currency's precision: Sure's `Money::Currency.new(currency).default_precision`.
fn currency_precision(currency: &str) -> u32 {
    Money::new(Decimal::ZERO, currency)
        .currency()
        .default_precision
}
