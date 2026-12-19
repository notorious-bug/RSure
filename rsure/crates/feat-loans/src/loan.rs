//! Sure's `Loan` (`app/models/loan.rb`): the loan terms and the account facts the engine reads.
//!
//! A [`Loan`] is a plain value: the `loans` row, plus the few facts about its account that the
//! engine needs ([`LoanAccount`]). Everything that Sure computes from the record (what was
//! borrowed, when it was drawn down, which rate is in force) is a method here, so the engine and
//! the tests run without a database. Anything that reads the ledger lives in the engine modules
//! that need it and takes a database handle.

use chrono::{Datelike, Months, NaiveDate};
use kernel::db::Db;
use kernel::i18n;
use kernel::money::Money;
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::engine::amortization_math::ArgumentError;
use crate::engine::amortization_schedule::{AmortizationSchedule, Payment};
use crate::engine::insurance::Insurance;
use crate::engine::paid_breakdown::{PaidBreakdown, PaidBreakdownError};
use crate::engine::payoff_projection::PayoffProjection;
use crate::engine::rate_resolver::RateResolver;

/// Sure's `Loan::FIXED_RATE_TYPE`.
pub const FIXED_RATE_TYPE: &str = "fixed";

/// Sure's `Loan::VARIABLE_RATE_TYPES`: the form's vocabulary for a rate that can move.
pub const VARIABLE_RATE_TYPES: [&str; 2] = ["variable", "adjustable"];

/// Sure's `Loan::MAX_INTEREST_RATE`: an annual percentage.
pub const MAX_INTEREST_RATE: i32 = 100;

/// Sure's `Loan::SUBTYPES`: key, short label, long label.
pub const SUBTYPES: [(&str, &str, &str); 7] = [
    ("mortgage", "Mortgage", "Mortgage"),
    ("student", "Student Loan", "Student Loan"),
    ("auto", "Auto Loan", "Auto Loan"),
    ("home_equity", "Home Equity", "Home Equity Loan"),
    ("line_of_credit", "Line of Credit", "Line of Credit"),
    ("business", "Business Loan", "Business Loan"),
    ("other", "Other Loan", "Other Loan"),
];

/// Sure's `Loan::DAY_COUNT_CONVENTIONS` (the simulator's, as strings).
pub const DAY_COUNT_CONVENTIONS: [&str; 3] = ["thirty_360", "actual_365", "actual_actual"];

/// Sure's `Loan::DEFAULT_DAY_COUNT_CONVENTION`.
pub const DEFAULT_DAY_COUNT_CONVENTION: &str = "thirty_360";

/// The longest schedule a loan can be amortised over (Sure's `Loan::Simulator::MAX_PERIODS`).
pub const MAX_PERIODS: i32 = 1200;

/// A valuation entry of the account: its date and amount.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DatedAmount {
    pub date: NaiveDate,
    pub amount: Decimal,
}

/// What the engine reads of a loan's account (`Account`, `Account::Anchorable`).
#[derive(Debug, Clone, PartialEq)]
pub struct LoanAccount {
    pub id: Uuid,
    pub family_id: Uuid,
    pub currency: String,
    /// `accounts.balance`: nullable, and a loan with none has nothing to project.
    pub balance: Option<Decimal>,
    /// The earliest valuation entry of any kind (`Account#first_valuation`).
    pub first_valuation: Option<DatedAmount>,
    /// The opening anchor entry (`Account#has_opening_anchor?`, `opening_anchor_date`/`_balance`).
    pub opening_anchor: Option<DatedAmount>,
    /// The date `Account#opening_anchor_date` answers when there is no anchor: the earlier of the
    /// first valuation's date and the day before the oldest non-valuation entry, else today.
    pub fallback_opening_date: NaiveDate,
    /// `Account#manual?`: no provider account is linked.
    pub manual: bool,
    /// `Family#preview_features_enabled?`: one opted-in member enables it for the family.
    pub preview_features_enabled: bool,
}

/// The `loans` row (`Loan`), with the account it belongs to when it has one.
#[derive(Debug, Clone, PartialEq)]
pub struct Loan {
    pub id: Uuid,
    pub subtype: Option<String>,
    pub rate_type: Option<String>,
    /// An annual percentage (`3.5` is 3.5%).
    pub interest_rate: Option<Decimal>,
    pub term_months: Option<i32>,
    pub initial_balance: Option<Decimal>,
    pub start_date: Option<NaiveDate>,
    pub down_payment: Option<Decimal>,
    pub insurance_rate: Option<Decimal>,
    pub insurance_rate_type: Option<String>,
    /// One of [`DAY_COUNT_CONVENTIONS`].
    pub day_count_convention: String,
    pub principal_only_transfers: bool,
    /// A JSON object of `{"YYYY-MM-DD": "rate"}` rate changes.
    pub variable_rate_schedule: Value,
    pub account: Option<LoanAccount>,
}

impl Default for Loan {
    /// A loan with no terms and no account, as `Loan.new` builds one.
    fn default() -> Self {
        Self {
            id: Uuid::nil(),
            subtype: None,
            rate_type: None,
            interest_rate: None,
            term_months: None,
            initial_balance: None,
            start_date: None,
            down_payment: None,
            insurance_rate: None,
            insurance_rate_type: None,
            day_count_convention: DEFAULT_DAY_COUNT_CONVENTION.to_string(),
            principal_only_transfers: false,
            variable_rate_schedule: json!({}),
            account: None,
        }
    }
}

/// The rate changes of a schedule column as `[Date, rate]` pairs, oldest first (Sure's
/// `parse_rate_schedule`). Rows whose date or rate does not parse are left out; Sure raises on
/// them, and the form rejects them before they are stored.
pub fn parse_rate_schedule(schedule: &Value) -> Vec<(NaiveDate, Decimal)> {
    let Some(rows) = schedule.as_object() else {
        return Vec::new();
    };
    let mut parsed: Vec<(NaiveDate, Decimal)> = rows
        .iter()
        .filter_map(|(date, rate)| {
            let date = NaiveDate::parse_from_str(date, "%Y-%m-%d").ok()?;
            let text = match rate {
                Value::String(text) => text.clone(),
                other => other.to_string(),
            };
            let rate = text
                .parse::<Decimal>()
                .or_else(|_| Decimal::from_scientific(&text))
                .ok()?;
            Some((date, rate))
        })
        .collect();
    parsed.sort_by_key(|(date, _)| *date);
    parsed
}

impl Loan {
    /// Whether a save from `self` to `after` changed a column the balance replay reads
    /// (`Loan::BALANCE_INPUTS`: the schedule inputs, the insurance inputs, the original balance and
    /// principal-only transfers), so the stored balances need a sync.
    pub fn balance_inputs_changed(&self, after: &Loan) -> bool {
        self.interest_rate != after.interest_rate
            || self.term_months != after.term_months
            || self.rate_type != after.rate_type
            || self.start_date != after.start_date
            || self.variable_rate_schedule != after.variable_rate_schedule
            || self.day_count_convention != after.day_count_convention
            || self.insurance_rate != after.insurance_rate
            || self.insurance_rate_type != after.insurance_rate_type
            || self.initial_balance != after.initial_balance
            || self.principal_only_transfers != after.principal_only_transfers
    }

    /// `Loan#variable_rate_type?`: anything non-blank that is not "fixed" counts, so a provider's
    /// own vocabulary is variable rather than unknown.
    pub fn is_variable_rate_type(&self) -> bool {
        self.rate_type
            .as_deref()
            .is_some_and(|rate_type| !rate_type.is_empty() && rate_type != FIXED_RATE_TYPE)
    }

    /// `Loan#variable_rates`: the recorded rate changes, oldest first.
    pub fn variable_rates(&self) -> Vec<(NaiveDate, Decimal)> {
        parse_rate_schedule(&self.variable_rate_schedule)
    }

    /// The account's currency, when the loan has an account.
    pub fn currency(&self) -> Option<&str> {
        self.account
            .as_ref()
            .map(|account| account.currency.as_str())
    }

    /// `Loan#origination_date`: the recorded start date, else the account's first valuation, else
    /// its opening anchor date. `None` for a loan with no account and no start date.
    pub fn origination_date(&self) -> Option<NaiveDate> {
        if let Some(start_date) = self.start_date {
            return Some(start_date);
        }
        let account = self.account.as_ref()?;
        Some(match (&account.first_valuation, &account.opening_anchor) {
            (Some(first), _) => first.date,
            (None, Some(anchor)) => anchor.date,
            (None, None) => account.fallback_opening_date,
        })
    }

    /// `Loan#original_balance`: the recorded principal when it is positive, else the first
    /// valuation's amount, else the account's balance. `None` for a loan with no account.
    pub fn original_balance(&self) -> Option<Money> {
        let account = self.account.as_ref()?;
        if let Some(recorded) = self
            .initial_balance
            .filter(|amount| amount.is_sign_positive() && !amount.is_zero())
        {
            return Some(Money::new(recorded, &account.currency));
        }
        let amount = match &account.first_valuation {
            Some(first) => first.amount,
            None => account.balance.unwrap_or(Decimal::ZERO),
        };
        Some(Money::new(amount, &account.currency))
    }

    /// `Loan#amortizable?`: what was borrowed, at what rate and over how long is known, and the
    /// term fits the simulator.
    pub fn is_amortizable(&self) -> bool {
        let term = self.term_months.unwrap_or(0);
        self.account.is_some()
            && self
                .rate_type
                .as_deref()
                .is_some_and(|rate_type| !rate_type.is_empty())
            && self.interest_rate.is_some()
            && term > 0
            && term <= MAX_PERIODS
            && self
                .original_balance()
                .is_some_and(|balance| balance.amount() > Decimal::ZERO)
    }

    /// Sure's `Loan#current_variable_rate(as_of)`: the rate in force on `as_of`, from the same lookup
    /// the schedule uses.
    pub fn current_variable_rate(&self, as_of: NaiveDate) -> Option<Decimal> {
        RateResolver::for_loan(self).accrual_rate_for(as_of)
    }

    /// Sure's `Loan#amortization_schedule`. Not memoised: the schedule is a pure function of the loan,
    /// so each call builds a fresh value.
    pub fn amortization_schedule(&self) -> Option<AmortizationSchedule> {
        AmortizationSchedule::for_loan(self)
    }

    /// Sure's `Loan#payoff_projection`: where the loan is heading from today's balance. `extra` is a
    /// hypothetical amount paid on top of the contract's repayment, `extra_frequency` how often.
    pub fn payoff_projection(
        &self,
        as_of: NaiveDate,
        extra: Option<Decimal>,
        extra_frequency: &str,
    ) -> Result<PayoffProjection<'_>, ArgumentError> {
        PayoffProjection::new(self, as_of, extra, extra_frequency)
    }

    /// Sure's `Loan#monthly_payment`: the contracted repayment of a fixed loan. `None` for a variable
    /// loan, whose repayment is re-sized at each recorded change and so has no single figure to quote.
    pub fn monthly_payment(&self) -> Option<Money> {
        let term_months = self.term_months?;
        if self.interest_rate.is_none() || self.rate_type.as_deref() != Some(FIXED_RATE_TYPE) {
            return None;
        }
        let currency = self.currency()?;
        let balance = self.original_balance()?;
        if balance.amount() <= Decimal::ZERO || term_months <= 0 {
            return Some(Money::new(Decimal::ZERO, currency));
        }
        self.amortization_schedule()
            .map(|schedule| schedule.periodic_payment())
    }

    /// Sure's `Loan#insurance`: the policy charged alongside the instalments, `None` when no premium
    /// is recorded.
    pub fn insurance(&self) -> Option<Insurance> {
        Insurance::for_loan(self)
    }

    /// Sure's `Loan#total_insurance`: the policy's total, or a zero of the loan's currency.
    pub fn total_insurance(&self) -> Money {
        match self.insurance() {
            Some(insurance) => insurance.total(),
            None => Money::new(
                Decimal::ZERO,
                self.currency()
                    .expect("a loan with a premium has an account"),
            ),
        }
    }

    /// Sure's `Loan#total_cost`: what the schedule has the borrower repay, plus the premium charged
    /// beside it. `None` without a schedule, since a cost without interest would understate the loan.
    pub fn total_cost(&self) -> Option<Money> {
        let schedule = self.amortization_schedule()?;
        Some(schedule.total_paid() + self.total_insurance())
    }

    /// Sure's `Loan#months_elapsed`. A month counts once it has been served in full, so a loan
    /// originated on the 15th is one month in on the 15th of the next month. Clamped to the term.
    pub fn months_elapsed(&self, as_of: NaiveDate) -> i32 {
        let (Some(origin), Some(term)) = (self.origination_date(), self.term_months) else {
            return 0;
        };
        if as_of < origin {
            return 0;
        }

        let mut months = (as_of.year() * 12 + as_of.month() as i32)
            - (origin.year() * 12 + origin.month() as i32);
        let served_to = origin.checked_add_months(Months::new(months as u32));
        if served_to.is_some_and(|served_to| served_to > as_of) {
            months -= 1;
        }
        months.clamp(0, term.max(0))
    }

    /// Sure's `Loan#remaining_months`. `None` without a term.
    pub fn remaining_months(&self, as_of: NaiveDate) -> Option<i32> {
        let term = self.term_months?;
        Some((term - self.months_elapsed(as_of)).max(0))
    }

    /// Sure's `Loan#finished?`. `None` without a term.
    pub fn is_finished(&self, as_of: NaiveDate) -> Option<bool> {
        let term = self.term_months?;
        Some(self.months_elapsed(as_of) >= term)
    }

    /// Sure's `Loan#remaining_balance_at`, read off the schedule. `payment_number` is 1-based.
    pub fn remaining_balance_at(&self, payment_number: usize) -> Option<Money> {
        if payment_number == 0 {
            return None;
        }
        self.amortization_schedule()?
            .payments()
            .get(payment_number - 1)
            .map(|payment| payment.ending_balance)
    }

    /// Sure's `Loan#payment_breakdown`: one instalment split into what it repays, what it costs and
    /// what it insures. Without a `payment_number` it is the instalment the loan is on at `as_of`.
    ///
    /// The ratios are floats summing to 1 for a progress bar; a zero payment gives zeroes.
    pub fn payment_breakdown(
        &self,
        payment_number: Option<usize>,
        as_of: NaiveDate,
    ) -> Option<PaymentBreakdown> {
        let schedule = self.amortization_schedule()?;
        self.payment_breakdown_over(schedule.payments(), payment_number, as_of)
    }

    /// `payment_breakdown` over an explicit list of payments, so a test can hand it a schedule that
    /// ends before the term, as Sure's test stubs `amortization_schedule.payments`.
    pub fn payment_breakdown_over(
        &self,
        payments: &[Payment],
        payment_number: Option<usize>,
        as_of: NaiveDate,
    ) -> Option<PaymentBreakdown> {
        let number = match payment_number {
            Some(number) => number,
            None => {
                // A finished loan is on no instalment, and neither is one whose schedule rounding
                // cleared before the term ended: the clamp below would answer with the final, paid one.
                let elapsed = self.months_elapsed(as_of);
                let term = self.term_months?;
                if elapsed >= term || elapsed as usize >= payments.len() {
                    return None;
                }
                elapsed as usize + 1
            }
        };
        if payments.is_empty() {
            return None;
        }

        let payment = &payments[number.clamp(1, payments.len()) - 1];
        let premium = self
            .insurance()
            .and_then(|insurance| insurance.premium_for(payment.number).map(|p| p.amount))
            .unwrap_or_else(|| {
                Money::new(
                    Decimal::ZERO,
                    self.currency().expect("an amortised loan has an account"),
                )
            });
        let total = payment.principal + payment.interest + premium;

        Some(PaymentBreakdown {
            number: payment.number,
            date: payment.date,
            principal: payment.principal,
            interest: payment.interest,
            insurance: premium,
            total,
            ratios: payment_ratios(payment, premium, total),
        })
    }

    /// Sure's `Loan#paid_breakdown(as_of:)`: what has actually been repaid by `as_of`, split into
    /// principal and interest. `None` without a schedule, or when the family's preview features are
    /// off. Async because the ledger replay reads the database; `today` is the date the replay reads
    /// entries up to, passed in rather than read from the clock.
    pub async fn paid_breakdown(
        &self,
        db: &Db,
        as_of: NaiveDate,
        today: NaiveDate,
    ) -> Result<Option<PaidBreakdown>, PaidBreakdownError> {
        if self.amortization_schedule().is_none() {
            return Ok(None);
        }
        let Some(account) = self.account.as_ref() else {
            return Ok(None);
        };
        if !account.preview_features_enabled {
            return Ok(None);
        }
        PaidBreakdown::load(db, self, as_of, today).await.map(Some)
    }

    /// Sure's `Loan#balance_paid_ratio`: how much of what was borrowed has been repaid, measured
    /// against the account's balance rather than the schedule. Clamped to 0..=1, so a balance above
    /// what was borrowed is no progress rather than negative progress.
    pub fn balance_paid_ratio(&self) -> Option<f64> {
        let borrowed = self.original_balance()?.amount();
        if borrowed <= Decimal::ZERO {
            return None;
        }
        let balance = self.account.as_ref()?.balance?;
        Some((1.0 - to_f64(balance.abs()) / to_f64(borrowed)).clamp(0.0, 1.0))
    }

    /// Sure's `Loan#to_donut_segments`: the repayment ring's segments. `None` when the paydown cannot
    /// be computed, which is the cue to leave the ring out.
    pub fn to_donut_segments(&self) -> Option<Vec<DonutSegment>> {
        let ratio = self.balance_paid_ratio()?;
        Some(vec![
            DonutSegment {
                color: "var(--color-warning)",
                amount: ratio,
                id: "paid",
            },
            DonutSegment {
                color: "var(--budget-unused-fill)",
                amount: 1.0 - ratio,
                id: "unused",
            },
        ])
    }

    /// Sure's `Loan#to_donut_segments_json`. Keys keep Sure's order (`color`, `amount`, `id`), which
    /// `serde_json`'s default map would sort, so the JSON is written out directly.
    pub fn to_donut_segments_json(&self) -> Option<String> {
        let segments = self.to_donut_segments()?;
        let entries: Vec<String> = segments
            .iter()
            .map(|segment| {
                format!(
                    r#"{{"color":"{}","amount":{:?},"id":"{}"}}"#,
                    segment.color, segment.amount, segment.id
                )
            })
            .collect();
        Some(format!("[{}]", entries.join(",")))
    }

    /// Sure's `Loan#initial_leverage_ratio`: how much was borrowed for each unit of deposit. `None`
    /// without a deposit, or with no positive amount borrowed.
    pub fn initial_leverage_ratio(&self) -> Option<f64> {
        let down_payment = self.down_payment.filter(|amount| *amount > Decimal::ZERO)?;
        let borrowed = self.original_balance()?.amount();
        if borrowed <= Decimal::ZERO {
            return None;
        }
        Some(to_f64(borrowed) / to_f64(down_payment))
    }

    /// Sure's `Loan#loan_to_value_percentage`: today's balance as a percentage of what the asset
    /// cost, the amount borrowed plus the deposit. That is the purchase price, not today's value: a
    /// loan carries no link to the property it financed. `None` without a deposit, and without a
    /// balance, since an unknown balance is not a loan paid off. Reads the recorded principal, not
    /// `original_balance`, whose fallback to the first valuation can be a part-repaid balance.
    pub fn loan_to_value_percentage(&self) -> Option<f64> {
        let down_payment = self.down_payment.filter(|amount| *amount > Decimal::ZERO)?;
        let initial_balance = self
            .initial_balance
            .filter(|amount| *amount > Decimal::ZERO)?;
        let balance = self.account.as_ref()?.balance?;
        Some(to_f64(balance.max(Decimal::ZERO)) / to_f64(initial_balance + down_payment) * 100.0)
    }

    /// Sure's `Loan#leverage_band`: the first band whose inclusive range holds the ratio.
    pub fn leverage_band(&self) -> Option<LeverageBand> {
        let ratio = self.initial_leverage_ratio()?;
        LEVERAGE_BANDS
            .iter()
            .find(|(_, low, high)| (*low..=*high).contains(&ratio))
            .map(|(band, _, _)| *band)
    }
}

/// Sure's `Loan::LEVERAGE_BANDS` bands, from the ratio of borrowed to deposit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeverageBand {
    Conservative,
    Moderate,
    High,
}

/// Inclusive ranges, checked in order, as Sure's `LEVERAGE_BANDS.find` does. `High` is open-ended.
const LEVERAGE_BANDS: [(LeverageBand, f64, f64); 3] = [
    (LeverageBand::Conservative, 0.0, 4.0),
    (LeverageBand::Moderate, 4.0, 8.0),
    (LeverageBand::High, 8.0, f64::INFINITY),
];

/// Sure's `Loan#payment_breakdown` hash, as a struct.
#[derive(Debug, Clone, PartialEq)]
pub struct PaymentBreakdown {
    pub number: usize,
    pub date: NaiveDate,
    pub principal: Money,
    pub interest: Money,
    pub insurance: Money,
    pub total: Money,
    pub ratios: PaymentRatios,
}

/// The share of one instalment that each part takes, as floats.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PaymentRatios {
    pub principal: f64,
    pub interest: f64,
    pub insurance: f64,
}

/// One segment of the repayment ring, in the shape the donut-chart controller reads.
#[derive(Debug, Clone, PartialEq)]
pub struct DonutSegment {
    pub color: &'static str,
    pub amount: f64,
    pub id: &'static str,
}

fn payment_ratios(payment: &Payment, premium: Money, total: Money) -> PaymentRatios {
    if total.amount() <= Decimal::ZERO {
        return PaymentRatios {
            principal: 0.0,
            interest: 0.0,
            insurance: 0.0,
        };
    }
    let whole = to_f64(total.amount());
    PaymentRatios {
        principal: to_f64(payment.principal.amount()) / whole,
        interest: to_f64(payment.interest.amount()) / whole,
        insurance: to_f64(premium.amount()) / whole,
    }
}

fn to_f64(value: Decimal) -> f64 {
    value.to_f64().expect("a decimal converts to a float")
}

/// The attribute a validation error is reported on, named as Sure names it. `Base` is the record as
/// a whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum LoanAttribute {
    Base,
    Subtype,
    StartDate,
    DownPayment,
    InsuranceRate,
    InsuranceRateType,
    DayCountConvention,
}

/// Why a validation failed, with the bound Rails' validator reports where it has one.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum LoanErrorKind {
    /// Rails' `inclusion`.
    Inclusion,
    /// Rails' `numericality: { greater_than_or_equal_to: n }`.
    GreaterThanOrEqualTo(i32),
    /// Rails' `comparison: { less_than_or_equal_to: date }`.
    LessThanOrEqualTo(NaiveDate),
    RateChangeBeforeOrigination,
    InvalidRateChange,
    InvalidRateScheduleSnapshot,
}

/// One validation error on a loan: Sure's `errors.add(attribute, kind)`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct LoanError {
    pub attribute: LoanAttribute,
    pub kind: LoanErrorKind,
}

impl LoanError {
    pub fn new(attribute: LoanAttribute, kind: LoanErrorKind) -> Self {
        Self { attribute, kind }
    }
}

/// The message Sure shows for the error. The three loan-specific ones are the app's locale text;
/// the rest are Rails' default messages.
impl std::fmt::Display for LoanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.kind {
            LoanErrorKind::Inclusion => f.write_str("is not included in the list"),
            LoanErrorKind::GreaterThanOrEqualTo(bound) => {
                write!(f, "must be greater than or equal to {bound}")
            }
            LoanErrorKind::LessThanOrEqualTo(bound) => {
                write!(f, "must be less than or equal to {bound}")
            }
            LoanErrorKind::RateChangeBeforeOrigination => f.write_str(&i18n::t(
                "activerecord.errors.models.loan.rate_change_before_origination",
            )),
            LoanErrorKind::InvalidRateChange => f.write_str(&i18n::t(
                "activerecord.errors.models.loan.invalid_rate_change",
            )),
            LoanErrorKind::InvalidRateScheduleSnapshot => f.write_str(&i18n::t(
                "activerecord.errors.models.loan.invalid_rate_schedule_snapshot",
            )),
        }
    }
}

impl Loan {
    /// Sure's validations on the loan's own columns (`validates ...` in `app/models/loan.rb`). The
    /// rate-change rules need the form's pending rows and live in `rate_changes`. `today` is the
    /// bound for the start date, passed in rather than read from the clock.
    ///
    /// A blank subtype or insurance rate type passes, as `allow_blank` and the normalisation of a
    /// blank insurance rate type to nil make it do in Sure.
    pub fn validate(&self, today: NaiveDate) -> Vec<LoanError> {
        let mut errors = Vec::new();

        if let Some(subtype) = self
            .subtype
            .as_deref()
            .filter(|value| !value.trim().is_empty())
            && !SUBTYPES.iter().any(|(key, _, _)| *key == subtype)
        {
            errors.push(LoanError::new(
                LoanAttribute::Subtype,
                LoanErrorKind::Inclusion,
            ));
        }
        if self.start_date.is_some_and(|date| date > today) {
            errors.push(LoanError::new(
                LoanAttribute::StartDate,
                LoanErrorKind::LessThanOrEqualTo(today),
            ));
        }
        if self
            .down_payment
            .is_some_and(|amount| amount < Decimal::ZERO)
        {
            errors.push(LoanError::new(
                LoanAttribute::DownPayment,
                LoanErrorKind::GreaterThanOrEqualTo(0),
            ));
        }
        if self.insurance_rate.is_some_and(|rate| rate < Decimal::ZERO) {
            errors.push(LoanError::new(
                LoanAttribute::InsuranceRate,
                LoanErrorKind::GreaterThanOrEqualTo(0),
            ));
        }
        if let Some(rate_type) = self
            .insurance_rate_type
            .as_deref()
            .filter(|value| !value.trim().is_empty())
            && !crate::engine::insurance::RATE_TYPES.contains(&rate_type)
        {
            errors.push(LoanError::new(
                LoanAttribute::InsuranceRateType,
                LoanErrorKind::Inclusion,
            ));
        }
        if !DAY_COUNT_CONVENTIONS.contains(&self.day_count_convention.as_str()) {
            errors.push(LoanError::new(
                LoanAttribute::DayCountConvention,
                LoanErrorKind::Inclusion,
            ));
        }

        errors
    }
}
