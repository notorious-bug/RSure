//! A credit card's submitted columns and Sure's `CreditCard` validations over them: ranges for the
//! limit, rates and amounts, the intro rate that needs both its end date and the rate after it, the
//! minimum-payment rule, the due offset and the statement days. The values are checked as submitted,
//! as Rails' numericality validation reads the raw string, and the first refusal is reported in
//! Sure's wording.

use std::str::FromStr;

use chrono::NaiveDate;
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use ui::i18n::{t, t_with};

use crate::credit_card_statement::DAY_COUNT_BASES;
use crate::service::full_message;
use crate::update::CreditCardColumns;

/// `credit_limit`, `available_credit`, `apr` and `annual_fee` are `decimal(10, 2)`, which holds
/// values strictly between -10^8 and 10^8.
pub const CREDIT_LIMIT_CEILING: i64 = 100_000_000;

/// The card fields as the form submitted them. A blank field is `None`, except the day count
/// convention, where `None` means the form did not send it and the stored one stays.
#[derive(Debug, Clone, Default)]
pub struct RawCard {
    pub available_credit: Option<String>,
    pub credit_limit: Option<String>,
    pub minimum_payment: Option<String>,
    pub minimum_payment_percent: Option<String>,
    pub minimum_payment_floor: Option<String>,
    pub apr: Option<String>,
    pub intro_apr_expires_on: Option<String>,
    pub after_intro_apr: Option<String>,
    pub annual_fee: Option<String>,
    pub expiration_date: Option<String>,
    pub statement_close_day: Option<String>,
    pub due_day: Option<String>,
    pub due_days_after_close: Option<String>,
    pub day_count_convention: Option<String>,
}

/// How a number is bounded: each end is a limit and whether the limit itself is allowed.
struct Bounds {
    min: Option<(Decimal, bool)>,
    max: Option<(Decimal, bool)>,
    integer: bool,
}

fn ceiling() -> Decimal {
    Decimal::from(CREDIT_LIMIT_CEILING)
}

/// The rules of `validates ..., numericality:`: `[0, 10^8)`.
fn amount() -> Bounds {
    Bounds {
        min: Some((Decimal::ZERO, true)),
        max: Some((ceiling(), false)),
        integer: false,
    }
}

/// `(-10^8, 10^8)`, for the fields that may be negative.
fn wide() -> Bounds {
    Bounds {
        min: Some((-ceiling(), false)),
        max: Some((ceiling(), false)),
        integer: false,
    }
}

fn days(max: i64) -> Bounds {
    Bounds {
        min: Some((Decimal::ONE, true)),
        max: Some((Decimal::from(max), true)),
        integer: true,
    }
}

/// A submitted number, as Rails reads a decimal: a plain or scientific number.
fn number(raw: &str) -> Option<Decimal> {
    Decimal::from_str(raw)
        .or_else(|_| Decimal::from_scientific(raw))
        .ok()
}

/// The message numericality gives `raw` against `bounds`, or `None` when it passes.
fn numericality(raw: &str, bounds: &Bounds) -> Option<String> {
    let Some(value) = number(raw) else {
        return Some(t("errors.messages.not_a_number"));
    };
    if bounds.integer && !value.fract().is_zero() {
        return Some(t("errors.messages.not_an_integer"));
    }
    if let Some((min, inclusive)) = bounds.min {
        let key = if inclusive {
            "errors.messages.greater_than_or_equal_to"
        } else {
            "errors.messages.greater_than"
        };
        if value < min || (!inclusive && value == min) {
            return Some(t_with(key, &[("count", &min.normalize())]));
        }
    }
    if let Some((max, inclusive)) = bounds.max {
        let key = if inclusive {
            "errors.messages.less_than_or_equal_to"
        } else {
            "errors.messages.less_than"
        };
        if value > max || (!inclusive && value == max) {
            return Some(t_with(key, &[("count", &max.normalize())]));
        }
    }
    None
}

/// A custom message of the card's own validations.
fn card_message(attribute: &str, key: &str) -> String {
    t(&format!(
        "activerecord.errors.models.credit_card.attributes.{attribute}.{key}"
    ))
}

fn parse_date(raw: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(raw, "%Y-%m-%d").ok()
}

fn check(name: &str, raw: Option<&str>, bounds: &Bounds) -> Option<String> {
    let message = numericality(raw?, bounds)?;
    Some(full_message(name, &message))
}

/// What a stored card holds that the validations compare with: the intro rate's end, and the
/// minimum amounts, which are checked only when they change so a row that predates a rule still
/// takes other edits.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StoredCard {
    pub intro_apr_expires_on: Option<NaiveDate>,
    pub minimum_payment: Option<Decimal>,
    pub minimum_payment_floor: Option<Decimal>,
}

/// Whether the submitted value differs from the stored one.
fn changed(raw: Option<&str>, stored: Option<Decimal>) -> bool {
    raw.and_then(number) != stored
}

/// [`check`] against `[0, 10^8)`, when `changed`.
fn check_if(changed: bool, name: &str, raw: Option<&str>) -> Option<String> {
    changed.then(|| check(name, raw, &amount())).flatten()
}

impl RawCard {
    /// The columns to write, or the first refusal. `previous` is the card as stored (`None` for a
    /// new card): clearing its intro rate's end date moves the rate after the intro into the APR,
    /// so the card does not drop back to the intro rate.
    ///
    /// # Errors
    ///
    /// Returns the full message of the first validation the submitted values fail.
    pub fn columns(&self, previous: Option<&StoredCard>) -> Result<CreditCardColumns, String> {
        let previous_intro_end = previous.and_then(|stored| stored.intro_apr_expires_on);
        let mut apr = self.apr.clone();
        let mut after = self.after_intro_apr.clone();
        let expires = self.intro_apr_expires_on.as_deref().and_then(parse_date);
        // `end_intro_rate`: only a cleared end date, and only a step-up rate that is a valid
        // number in range. Anything else is left for the validations to refuse.
        if previous_intro_end.is_some()
            && self.intro_apr_expires_on.is_none()
            && let Some(rate) = after.as_deref().and_then(number)
            && rate >= Decimal::ZERO
            && rate < ceiling()
        {
            apr = after.take();
        }

        // Every refusal, in the order Sure declares its validations.
        let mut errors: Vec<String> = Vec::new();
        if let Some(convention) = &self.day_count_convention
            && !DAY_COUNT_BASES.iter().any(|(name, _)| name == convention)
        {
            errors.push(full_message(
                "Day count convention",
                &t("errors.messages.inclusion"),
            ));
        }
        errors.extend(check(
            "Credit limit",
            self.credit_limit.as_deref(),
            &amount(),
        ));
        errors.extend(check(
            "Available credit",
            self.available_credit.as_deref(),
            &wide(),
        ));
        errors.extend(check("Apr", apr.as_deref(), &wide()));
        errors.extend(check("Annual fee", self.annual_fee.as_deref(), &wide()));

        // An intro rate is one dated step: `apr` until the end, the rate after it from the end.
        // Either half alone says nothing, so each needs the other.
        if expires.is_some() && after.is_none() {
            errors.push(full_message(
                "After intro apr",
                &card_message("after_intro_apr", "required_with_expiry"),
            ));
        }
        if after.is_some() && self.intro_apr_expires_on.is_none() {
            errors.push(full_message(
                "Intro apr expires on",
                &card_message("intro_apr_expires_on", "required_with_rate"),
            ));
        }
        errors.extend(check("After intro apr", after.as_deref(), &amount()));
        if expires.is_some() && apr.is_none() {
            errors.push(full_message(
                "Apr",
                &card_message("apr", "required_with_intro"),
            ));
        }
        // An end date that was given but is not a date is invalid, not missing.
        if self.intro_apr_expires_on.is_some() && expires.is_none() {
            errors.push(full_message(
                "Intro apr expires on",
                &t("errors.messages.invalid"),
            ));
        }

        let percent = Bounds {
            min: Some((Decimal::ZERO, true)),
            max: Some((Decimal::from(100), true)),
            integer: false,
        };
        errors.extend(check(
            "Minimum payment percent",
            self.minimum_payment_percent.as_deref(),
            &percent,
        ));
        errors.extend(check_if(
            changed(
                self.minimum_payment.as_deref(),
                previous.and_then(|stored| stored.minimum_payment),
            ),
            "Minimum payment",
            self.minimum_payment.as_deref(),
        ));
        errors.extend(check_if(
            changed(
                self.minimum_payment_floor.as_deref(),
                previous.and_then(|stored| stored.minimum_payment_floor),
            ),
            "Minimum payment floor",
            self.minimum_payment_floor.as_deref(),
        ));
        errors.extend(check(
            "Due days after close",
            self.due_days_after_close.as_deref(),
            &days(60),
        ));
        errors.extend(check(
            "Statement close day",
            self.statement_close_day.as_deref(),
            &days(31),
        ));
        errors.extend(check("Due day", self.due_day.as_deref(), &days(31)));
        if !errors.is_empty() {
            return Err(errors.join(", "));
        }

        let decimal = |raw: &Option<String>| raw.as_deref().and_then(number);
        let whole = |raw: &Option<String>| raw.as_deref().and_then(number).and_then(|n| n.to_i32());
        Ok(CreditCardColumns {
            available_credit: decimal(&self.available_credit),
            credit_limit: decimal(&self.credit_limit),
            minimum_payment: decimal(&self.minimum_payment),
            minimum_payment_percent: decimal(&self.minimum_payment_percent),
            minimum_payment_floor: decimal(&self.minimum_payment_floor),
            apr: apr.as_deref().and_then(number),
            intro_apr_expires_on: expires,
            after_intro_apr: after.as_deref().and_then(number),
            annual_fee: decimal(&self.annual_fee),
            expiration_date: self.expiration_date.as_deref().and_then(parse_date),
            statement_close_day: whole(&self.statement_close_day),
            due_day: whole(&self.due_day),
            due_days_after_close: whole(&self.due_days_after_close),
            day_count_convention: self.day_count_convention.clone(),
        })
    }
}
