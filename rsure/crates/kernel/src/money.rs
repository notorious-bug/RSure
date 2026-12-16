//! `Money` and `Currency`: arithmetic, Sure's formatting and half-away-from-zero rounding.

mod currency;
mod formatting;
mod normalize;

use std::cmp::Ordering;
use std::collections::HashSet;
use std::fmt;
use std::ops::{Add, Div, Mul, Neg, Sub};
use std::panic::Location;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering as AtomicOrdering};
use std::sync::{LazyLock, Mutex};

use rust_decimal::{Decimal, RoundingStrategy};

pub use currency::Currency;
pub use formatting::FormatOptions;
pub use normalize::parse_currency;

/// Rounds half away from zero, like Ruby's `BigDecimal#round` and Postgres `ROUND`.
/// `rust_decimal`'s own `round_dp` rounds halves to even, so never use it for money.
pub fn round(value: Decimal, dp: u32) -> Decimal {
    value.round_dp_with_strategy(dp, RoundingStrategy::MidpointAwayFromZero)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownCurrencyError(pub String);

impl fmt::Display for UnknownCurrencyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Unknown currency {}", self.0)
    }
}

impl std::error::Error for UnknownCurrencyError {}

/// Raised (strict mode) or reported (otherwise) when an operation combines two amounts in
/// different currencies. In strict mode the operators panic with this error as the payload
/// (`std::panic::resume_unwind`, so no message is printed); callers convert with `exchange_to` first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CurrencyMismatchError {
    pub left_currency: String,
    pub right_currency: String,
    pub operation: &'static str,
}

impl fmt::Display for CurrencyMismatchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Can't apply {} to {} and {} amounts; convert one with exchange_to first",
            self.operation, self.left_currency, self.right_currency
        )
    }
}

impl std::error::Error for CurrencyMismatchError {}

/// No usable rate converts between the currencies on the date.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConversionError {
    pub from_currency: String,
    pub to_currency: String,
    pub date: chrono::NaiveDate,
}

impl fmt::Display for ConversionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Couldn't find exchange rate from {} to {} on {}",
            self.from_currency, self.to_currency, self.date
        )
    }
}

impl std::error::Error for ConversionError {}

/// Why [`Money::exchange_to`] failed.
#[derive(Debug, thiserror::Error)]
pub enum ExchangeError {
    #[error(transparent)]
    Conversion(#[from] ConversionError),
    #[error(transparent)]
    UnknownCurrency(#[from] UnknownCurrencyError),
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

/// An amount in a currency. Amounts keep full precision; `for_display` and `format` round.
///
/// Only the commutative `number + money` and `number * money` exist. `number - money` and
/// `number / money` do not compile; write `money - number` (and a ratio of two `Money`s) instead.
///
/// ```compile_fail
/// use kernel::money::Money;
/// use rust_decimal::Decimal;
/// let _ = Decimal::ONE - Money::new(Decimal::ONE, "USD");
/// ```
///
/// ```compile_fail
/// use kernel::money::Money;
/// use rust_decimal::Decimal;
/// let _ = Decimal::ONE / Money::new(Decimal::ONE, "USD");
/// ```
#[derive(Debug, Clone, Copy)]
pub struct Money {
    amount: Decimal,
    currency: &'static Currency,
}

static STRICT_CURRENCY: AtomicBool = AtomicBool::new(cfg!(debug_assertions));
static REPORTED: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Default::default);
static REPORT_COUNT: AtomicUsize = AtomicUsize::new(0);

impl Money {
    pub const REPORTED_MISMATCHES_LIMIT: usize = 500;

    /// Panics on an unknown currency code, as Sure raises `UnknownCurrencyError`; use `try_new` for user input.
    #[track_caller]
    pub fn new(amount: Decimal, currency: &str) -> Money {
        Money::try_new(amount, currency).unwrap_or_else(|error| panic!("{error}"))
    }

    pub fn try_new(amount: Decimal, currency: &str) -> Result<Money, UnknownCurrencyError> {
        let currency =
            Currency::find(currency).ok_or_else(|| UnknownCurrencyError(currency.to_string()))?;
        Ok(Money { amount, currency })
    }

    pub fn amount(&self) -> Decimal {
        self.amount
    }

    pub fn currency(&self) -> &'static Currency {
        self.currency
    }

    /// On in debug builds (development and test): mixing currencies panics. Off in release builds:
    /// the mismatch is reported once per call site and the operation keeps its legacy result.
    pub fn strict_currency() -> bool {
        STRICT_CURRENCY.load(AtomicOrdering::Relaxed)
    }

    pub fn set_strict_currency(strict: bool) {
        STRICT_CURRENCY.store(strict, AtomicOrdering::Relaxed);
    }

    /// Once the memory is full it starts over instead of going quiet, so a long-running
    /// process still reports new call sites (known ones may be reported once more).
    pub fn first_mismatch_report(key: &str) -> bool {
        let mut reported = REPORTED.lock().unwrap_or_else(|e| e.into_inner());
        if reported.len() >= Self::REPORTED_MISMATCHES_LIMIT {
            reported.clear();
        }
        reported.insert(key.to_string())
    }

    pub fn reset_reported_mismatches() {
        REPORTED.lock().unwrap_or_else(|e| e.into_inner()).clear();
        REPORT_COUNT.store(0, AtomicOrdering::Relaxed);
    }

    /// How many mismatches were reported since the last reset.
    pub fn reported_mismatches() -> usize {
        REPORT_COUNT.load(AtomicOrdering::Relaxed)
    }

    /// Converts at `rate`. The same currency returns the amount unchanged, whatever the rate;
    /// otherwise a missing rate, or one that is zero or negative, is a [`ConversionError`].
    pub fn exchange_with(
        &self,
        other_currency: &str,
        rate: Option<Decimal>,
        date: chrono::NaiveDate,
    ) -> Result<Money, ExchangeError> {
        let other = Currency::find(other_currency)
            .ok_or_else(|| UnknownCurrencyError(other_currency.to_string()))?;
        if self.currency.iso_code == other.iso_code {
            return Ok(*self);
        }
        match rate {
            Some(rate) if rate > Decimal::ZERO => Ok(Money {
                amount: self.amount * rate,
                currency: other,
            }),
            _ => Err(ConversionError {
                from_currency: self.currency.iso_code.clone(),
                to_currency: other.iso_code.clone(),
                date,
            }
            .into()),
        }
    }

    /// Converts into `other_currency` on `date`: at `custom_rate` when given (an unusable one
    /// fails), else at the stored rate (see [`crate::fx::find_rate`]).
    pub async fn exchange_to(
        &self,
        db: &crate::db::Db,
        other_currency: &str,
        date: chrono::NaiveDate,
        custom_rate: Option<Decimal>,
    ) -> Result<Money, ExchangeError> {
        let Some(other) = self.target_currency(other_currency)? else {
            return Ok(*self);
        };
        let rate = match custom_rate {
            Some(rate) => Some(rate),
            None => crate::fx::rate(db, &self.currency.iso_code, &other.iso_code, date).await?,
        };
        self.exchange_with(other_currency, rate, date)
    }

    /// [`Money::exchange_to`] on the caller's connection, so a caller inside a transaction reads
    /// the stored rate through it and takes no second connection from the pool.
    pub async fn exchange_to_in(
        &self,
        conn: &mut sqlx::PgConnection,
        other_currency: &str,
        date: chrono::NaiveDate,
        custom_rate: Option<Decimal>,
    ) -> Result<Money, ExchangeError> {
        let Some(other) = self.target_currency(other_currency)? else {
            return Ok(*self);
        };
        let rate = match custom_rate {
            Some(rate) => Some(rate),
            None => {
                crate::fx::rate_in(conn, &self.currency.iso_code, &other.iso_code, date).await?
            }
        };
        self.exchange_with(other_currency, rate, date)
    }

    /// The currency to convert into, or `None` when it is this one and no rate is needed.
    fn target_currency(
        &self,
        other_currency: &str,
    ) -> Result<Option<&'static Currency>, UnknownCurrencyError> {
        let other = Currency::find(other_currency)
            .ok_or_else(|| UnknownCurrencyError(other_currency.to_string()))?;
        Ok((self.currency.iso_code != other.iso_code).then_some(other))
    }

    pub fn abs(&self) -> Money {
        Money {
            amount: self.amount.abs(),
            ..*self
        }
    }

    pub fn is_zero(&self) -> bool {
        self.amount.is_zero()
    }

    pub fn is_negative(&self) -> bool {
        self.amount.is_sign_negative() && !self.amount.is_zero()
    }

    pub fn is_positive(&self) -> bool {
        self.amount.is_sign_positive() && !self.amount.is_zero()
    }

    /// Rounded to the precision `format` actually prints.
    pub fn for_display(&self) -> Money {
        Money {
            amount: round(self.amount, self.currency.default_precision),
            ..*self
        }
    }

    #[track_caller]
    fn ensure_same_currency(&self, other: &Money, operation: &'static str) {
        if self.currency == other.currency {
            return;
        }
        let error = CurrencyMismatchError {
            left_currency: self.currency.iso_code.clone(),
            right_currency: other.currency.iso_code.clone(),
            operation,
        };
        if Money::strict_currency() {
            std::panic::resume_unwind(Box::new(error));
        }
        // Once per call site and process: a sort or a long sync would otherwise report the same mismatch thousands of times.
        let call_site = Location::caller();
        let key = format!(
            "{operation}|{}|{}|{call_site}",
            error.left_currency, error.right_currency
        );
        if Money::first_mismatch_report(&key) {
            REPORT_COUNT.fetch_add(1, AtomicOrdering::Relaxed);
            tracing::warn!(target: "money", %call_site, "[Money] {error}");
        }
    }
}

/// Amounts in different currencies are simply not equal; only ordering them needs a conversion.
impl PartialEq for Money {
    fn eq(&self, other: &Money) -> bool {
        self.currency == other.currency && self.amount == other.amount
    }
}

impl PartialEq<Decimal> for Money {
    fn eq(&self, other: &Decimal) -> bool {
        self.amount == *other
    }
}

impl PartialOrd for Money {
    #[track_caller]
    fn partial_cmp(&self, other: &Money) -> Option<Ordering> {
        self.ensure_same_currency(other, "<=>");
        match self.amount.cmp(&other.amount) {
            Ordering::Equal => Some(self.currency.iso_code.cmp(&other.currency.iso_code)),
            ordering => Some(ordering),
        }
    }
}

impl PartialOrd<Decimal> for Money {
    fn partial_cmp(&self, other: &Decimal) -> Option<Ordering> {
        Some(self.amount.cmp(other))
    }
}

impl Add for Money {
    type Output = Money;
    #[track_caller]
    fn add(self, other: Money) -> Money {
        self.ensure_same_currency(&other, "+");
        Money {
            amount: self.amount + other.amount,
            ..self
        }
    }
}

impl Add<Decimal> for Money {
    type Output = Money;
    fn add(self, other: Decimal) -> Money {
        Money {
            amount: self.amount + other,
            ..self
        }
    }
}

impl Add<Money> for Decimal {
    type Output = Money;
    fn add(self, other: Money) -> Money {
        other + self
    }
}

impl Sub for Money {
    type Output = Money;
    #[track_caller]
    fn sub(self, other: Money) -> Money {
        self.ensure_same_currency(&other, "-");
        Money {
            amount: self.amount - other.amount,
            ..self
        }
    }
}

impl Sub<Decimal> for Money {
    type Output = Money;
    fn sub(self, other: Decimal) -> Money {
        Money {
            amount: self.amount - other,
            ..self
        }
    }
}

impl Neg for Money {
    type Output = Money;
    fn neg(self) -> Money {
        Money {
            amount: -self.amount,
            ..self
        }
    }
}

impl Mul<Decimal> for Money {
    type Output = Money;
    fn mul(self, other: Decimal) -> Money {
        Money {
            amount: self.amount * other,
            ..self
        }
    }
}

impl Mul<Money> for Decimal {
    type Output = Money;
    fn mul(self, other: Money) -> Money {
        other * self
    }
}

impl Div<Decimal> for Money {
    type Output = Money;
    fn div(self, other: Decimal) -> Money {
        Money {
            amount: self.amount / other,
            ..self
        }
    }
}

/// The ratio of two amounts in the same currency.
impl Div<Money> for Money {
    type Output = Decimal;
    #[track_caller]
    fn div(self, other: Money) -> Decimal {
        self.ensure_same_currency(&other, "/");
        self.amount / other.amount
    }
}
