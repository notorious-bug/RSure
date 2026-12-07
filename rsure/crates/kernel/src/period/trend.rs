//! Sure's `Trend`: the change between two values, for plain numbers or `Money`.

use std::ops::Sub;

use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use serde_json::{Value, json};

use crate::money::Money;

/// What a `Trend` or `Series` can hold: a `Decimal` or a `Money`.
pub trait Amount: Copy + PartialOrd + Sub<Output = Self> {
    /// Zero in the same currency as `self`.
    fn zero_like(&self) -> Self;
    fn is_zero(&self) -> bool;
    fn is_negative(&self) -> bool;
    fn to_f64(&self) -> f64;
    /// Rounded to the precision it is printed with.
    fn for_display(&self) -> Self;
    fn as_json(&self) -> Value;
}

/// BigDecimal's string form in Rails: always with a decimal point (`"100.0"`).
pub(crate) fn decimal_json(value: Decimal) -> String {
    let text = value.normalize().to_string();
    if text.contains('.') {
        text
    } else {
        format!("{text}.0")
    }
}

impl Amount for Decimal {
    fn zero_like(&self) -> Self {
        Decimal::ZERO
    }
    fn is_zero(&self) -> bool {
        Decimal::is_zero(self)
    }
    fn is_negative(&self) -> bool {
        self.is_sign_negative() && !Decimal::is_zero(self)
    }
    fn to_f64(&self) -> f64 {
        ToPrimitive::to_f64(self).unwrap_or(0.0)
    }
    fn for_display(&self) -> Self {
        *self
    }
    fn as_json(&self) -> Value {
        Value::String(decimal_json(*self))
    }
}

impl Amount for Money {
    fn zero_like(&self) -> Self {
        Money::new(Decimal::ZERO, &self.currency().iso_code)
    }
    fn is_zero(&self) -> bool {
        Money::is_zero(self)
    }
    fn is_negative(&self) -> bool {
        Money::is_negative(self)
    }
    fn to_f64(&self) -> f64 {
        ToPrimitive::to_f64(&self.amount()).unwrap_or(0.0)
    }
    fn for_display(&self) -> Self {
        Money::for_display(self)
    }
    fn as_json(&self) -> Value {
        json!({
            "amount": decimal_json(self.amount()),
            "currency": self.currency().iso_code,
            "formatted": self.format(),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Up,
    Down,
    Flat,
}

impl Direction {
    pub fn as_str(self) -> &'static str {
        match self {
            Direction::Up => "up",
            Direction::Down => "down",
            Direction::Flat => "flat",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Trend<T: Amount> {
    current: T,
    previous: T,
    favorable_direction: Direction,
}

impl<T: Amount> Trend<T> {
    /// A missing `previous` counts as zero. `favorable_direction` is `"up"` or `"down"`; anything else means up.
    pub fn new(current: T, previous: Option<T>, favorable_direction: Option<&str>) -> Trend<T> {
        Trend {
            current,
            previous: previous.unwrap_or_else(|| current.zero_like()),
            favorable_direction: if favorable_direction == Some("down") {
                Direction::Down
            } else {
                Direction::Up
            },
        }
    }

    pub fn current(&self) -> T {
        self.current
    }

    pub fn previous(&self) -> T {
        self.previous
    }

    /// Whether going up or going down is good news (`Up` or `Down`).
    pub fn favorable_direction(&self) -> Direction {
        self.favorable_direction
    }

    pub fn direction(&self) -> Direction {
        if self.current == self.previous {
            Direction::Flat
        } else if self.current > self.previous {
            Direction::Up
        } else {
            Direction::Down
        }
    }

    pub fn color(&self) -> &'static str {
        let down_is_good = self.favorable_direction == Direction::Down;
        match self.direction() {
            Direction::Up if down_is_good => "var(--color-destructive)",
            Direction::Up => "var(--color-success)",
            Direction::Down if down_is_good => "var(--color-success)",
            Direction::Down => "var(--color-destructive)",
            Direction::Flat => "var(--color-gray)",
        }
    }

    pub fn icon(&self) -> &'static str {
        match self.direction() {
            Direction::Flat => "minus",
            Direction::Up => "arrow-up",
            Direction::Down => "arrow-down",
        }
    }

    pub fn value(&self) -> T {
        self.current - self.previous
    }

    /// The change in percent of the base, to one decimal. Infinite when the base is zero.
    /// The base's magnitude is the divisor so the sign always agrees with `direction`
    /// (net worth going from -100 to -50 is +50%).
    pub fn percent(&self) -> f64 {
        if self.previous.is_zero() && self.current.is_zero() {
            return 0.0;
        }
        if self.previous.is_zero() {
            return if self.current.is_negative() {
                f64::NEG_INFINITY
            } else {
                f64::INFINITY
            };
        }
        let change = (self.current - self.previous).to_f64();
        round_half_up_1(change / self.previous.to_f64().abs() * 100.0)
    }

    pub fn percent_formatted(&self) -> String {
        let percent = self.percent();
        if percent.is_finite() {
            format!("{percent:.1}%")
        } else if percent > 0.0 {
            "＋∞".to_string()
        } else {
            "-∞".to_string()
        }
    }

    pub fn as_json(&self) -> Value {
        let percent = self.percent();
        json!({
            "value": self.value().as_json(),
            "percent": percent.is_finite().then_some(percent),
            "percent_formatted": self.percent_formatted(),
            "current": self.current.as_json(),
            "previous": self.previous.as_json(),
            "color": self.color(),
            "icon": self.icon(),
        })
    }
}

fn round_half_up_1(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}
