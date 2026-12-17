//! Sure's `Loan` (`app/models/loan.rb`): the loan terms and the account facts the engine reads.
//!
//! A [`Loan`] is a plain value: the `loans` row, plus the few facts about its account that the
//! engine needs ([`LoanAccount`]). Everything that Sure computes from the record (what was
//! borrowed, when it was drawn down, which rate is in force) is a method here, so the engine and
//! the tests run without a database. Anything that reads the ledger lives in the engine modules
//! that need it and takes a database handle.

use chrono::NaiveDate;
use kernel::money::Money;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::engine::amortization_schedule::AmortizationSchedule;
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
}
