//! Sure's `test/models/credit_card_test.rb` cases for the card's own rules: the credit limit and its
//! utilization, the intro rate, the percentage minimum, and the validations on what the form
//! submits.

use chrono::NaiveDate;
use feat_accounts::credit_card_input::{RawCard, StoredCard};
use feat_accounts::credit_card_statement::Card;
use rust_decimal::Decimal;
use std::str::FromStr;
use uuid::Uuid;

fn date(year: i32, month: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(year, month, day).unwrap()
}

fn dec(text: &str) -> Decimal {
    Decimal::from_str(text).unwrap()
}

fn some(text: &str) -> Option<Decimal> {
    Some(dec(text))
}

/// A USD card as the statement tests build it: an 18.99% APR and a 100 minimum.
fn card() -> Card {
    Card {
        id: Uuid::new_v4(),
        account_id: Uuid::new_v4(),
        family_id: Uuid::new_v4(),
        currency: "USD".to_string(),
        balance: Decimal::ZERO,
        close_day: Some(10),
        due_day: Some(26),
        due_days_after_close: None,
        apr: some("18.99"),
        after_intro_apr: None,
        intro_apr_expires_on: None,
        day_count_convention: "actual_365".to_string(),
        credit_limit: None,
        minimum_payment: some("100"),
        minimum_payment_percent: None,
        minimum_payment_floor: None,
    }
}

/// The submitted fields of a card with nothing but what `fields` sets.
fn raw(fields: &[(&str, &str)]) -> RawCard {
    let mut raw = RawCard::default();
    for (name, value) in fields {
        let value = Some((*value).to_string());
        match *name {
            "available_credit" => raw.available_credit = value,
            "credit_limit" => raw.credit_limit = value,
            "minimum_payment" => raw.minimum_payment = value,
            "minimum_payment_percent" => raw.minimum_payment_percent = value,
            "minimum_payment_floor" => raw.minimum_payment_floor = value,
            "apr" => raw.apr = value,
            "intro_apr_expires_on" => raw.intro_apr_expires_on = value,
            "after_intro_apr" => raw.after_intro_apr = value,
            "annual_fee" => raw.annual_fee = value,
            "statement_close_day" => raw.statement_close_day = value,
            "due_day" => raw.due_day = value,
            "due_days_after_close" => raw.due_days_after_close = value,
            "day_count_convention" => raw.day_count_convention = value,
            other => panic!("no card field {other}"),
        }
    }
    raw
}

fn refused(fields: &[(&str, &str)]) -> String {
    raw(fields)
        .columns(None)
        .expect_err("the fields are refused")
}

#[test]
fn utilization_is_the_share_of_the_credit_limit_the_balance_uses_to_one_decimal() {
    let mut card = card();
    card.credit_limit = some("6000");
    card.balance = dec("533.10");

    // 8.885%: rounding gives 8.9, truncation would give 8.8.
    assert_eq!(card.utilization_percent(), some("8.9"));
}

#[test]
fn utilization_is_exact_at_the_limits_boundaries() {
    let mut card = card();
    card.credit_limit = some("6000");
    card.balance = dec("4800");
    assert_eq!(card.utilization_percent(), some("80"));

    card.balance = dec("6600");
    assert_eq!(card.utilization_percent(), some("110"));
}

#[test]
fn an_overpaid_card_uses_none_of_its_limit() {
    let mut card = card();
    card.credit_limit = some("6000");
    card.balance = dec("-100");

    assert_eq!(card.utilization_percent(), some("0"));
}

#[test]
fn without_a_positive_credit_limit_there_is_no_utilization() {
    let mut card = card();
    card.balance = dec("500");
    for limit in [None, some("0"), some("-50")] {
        card.credit_limit = limit;
        assert_eq!(card.utilization_percent(), None, "limit {limit:?}");
    }
}

#[test]
fn a_credit_limit_cannot_be_negative_and_must_fit_its_column() {
    assert!(refused(&[("credit_limit", "-0.01")]).starts_with("Credit limit"));
    assert!(raw(&[("credit_limit", "0")]).columns(None).is_ok());
    assert!(raw(&[]).columns(None).is_ok());
    assert!(refused(&[("credit_limit", "100000000")]).contains("less than 100000000"));
    assert!(
        raw(&[("credit_limit", "99999999.99")])
            .columns(None)
            .is_ok()
    );
}

#[test]
fn available_credit_apr_and_annual_fee_must_fit_their_columns() {
    for name in ["available_credit", "apr", "annual_fee"] {
        assert!(
            raw(&[(name, "99999999.99")]).columns(None).is_ok(),
            "{name} at the top"
        );
        assert!(
            raw(&[(name, "-99999999.99")]).columns(None).is_ok(),
            "{name} at the bottom"
        );
        assert!(
            refused(&[(name, "100000000")]).contains("must be less than 100000000"),
            "{name} over"
        );
        assert!(
            refused(&[(name, "-100000000")]).contains("must be greater than -100000000"),
            "{name} under"
        );
    }
}

#[test]
fn a_card_accepts_only_the_listed_interest_bases() {
    assert!(
        raw(&[("day_count_convention", "actual_360")])
            .columns(None)
            .is_ok()
    );
    assert!(
        raw(&[("day_count_convention", "actual_365")])
            .columns(None)
            .is_ok()
    );
    assert_eq!(
        refused(&[("day_count_convention", "30_360")]),
        "Day count convention is not included in the list"
    );
    assert_eq!(
        refused(&[("day_count_convention", "")]),
        "Day count convention is not included in the list"
    );
}

#[test]
fn the_daily_rate_divides_the_apr_by_the_cards_interest_basis_days() {
    let mut card = card();
    card.apr = some("19");

    // A fractional daily rate, so rounding the APR to a whole percent would fail.
    assert_eq!(
        format!(
            "{:.5}",
            card.daily_rate(date(2026, 1, 1)).unwrap().round_dp(5)
        ),
        "0.05205"
    );
    card.day_count_convention = "actual_360".to_string();
    assert_eq!(
        format!(
            "{:.5}",
            card.daily_rate(date(2026, 1, 1)).unwrap().round_dp(5)
        ),
        "0.05278"
    );
    card.apr = None;
    assert_eq!(card.daily_rate(date(2026, 1, 1)), None);
}

#[test]
fn the_effective_apr_is_the_intro_rate_before_the_expiry_and_the_step_up_rate_from_it() {
    let mut card = card();
    card.apr = some("0");
    card.after_intro_apr = some("22.9");
    card.intro_apr_expires_on = Some(date(2027, 1, 5));

    assert_eq!(card.effective_apr(date(2027, 1, 4)), some("0"));
    assert_eq!(card.effective_apr(date(2027, 1, 5)), some("22.9"));
    assert_eq!(card.effective_apr(date(2027, 1, 6)), some("22.9"));
}

#[test]
fn without_an_intro_rate_the_effective_apr_is_the_apr() {
    assert_eq!(card().effective_apr(date(2030, 1, 1)), some("18.99"));
}

#[test]
fn an_expiry_needs_a_step_up_rate_and_a_step_up_rate_needs_an_expiry() {
    let message = refused(&[("apr", "0"), ("intro_apr_expires_on", "2027-01-05")]);
    assert!(
        message.contains("is needed when the intro rate has an end date"),
        "{message}"
    );

    let message = refused(&[("apr", "0"), ("after_intro_apr", "22.9")]);
    assert!(
        message.contains("is needed when there is a rate after the intro rate"),
        "{message}"
    );

    assert!(
        raw(&[
            ("apr", "0"),
            ("intro_apr_expires_on", "2027-01-05"),
            ("after_intro_apr", "22.9")
        ])
        .columns(None)
        .is_ok()
    );
}

#[test]
fn an_intro_rate_needs_an_apr() {
    let message = refused(&[
        ("intro_apr_expires_on", "2027-01-05"),
        ("after_intro_apr", "22.9"),
    ]);
    assert!(
        message.contains("is needed when there is an intro rate"),
        "{message}"
    );

    assert!(
        raw(&[
            ("apr", "0"),
            ("intro_apr_expires_on", "2027-01-05"),
            ("after_intro_apr", "22.9")
        ])
        .columns(None)
        .is_ok()
    );
}

#[test]
fn the_step_up_rate_is_not_negative_and_fits_its_column() {
    let with = |rate: &str| {
        raw(&[
            ("apr", "1"),
            ("intro_apr_expires_on", "2027-01-05"),
            ("after_intro_apr", rate),
        ])
        .columns(None)
    };
    assert!(
        with("-0.01")
            .unwrap_err()
            .contains("greater than or equal to 0")
    );
    assert!(
        with("100000000")
            .unwrap_err()
            .contains("less than 100000000")
    );
    assert!(with("0").is_ok());
    assert!(with("99999999.99").is_ok());
}

#[test]
fn clearing_the_intros_end_date_makes_the_rate_after_the_intro_the_apr() {
    let stored = StoredCard {
        intro_apr_expires_on: Some(date(2027, 1, 5)),
        ..StoredCard::default()
    };
    // As the form sends it: the date field empty, the rate after the intro still filled.
    let columns = raw(&[("apr", "0"), ("after_intro_apr", "22.9")])
        .columns(Some(&stored))
        .unwrap();

    assert_eq!(columns.apr, some("22.9"));
    assert_eq!(columns.after_intro_apr, None);
    assert_eq!(columns.intro_apr_expires_on, None);
}

#[test]
fn clearing_the_end_date_with_a_step_up_rate_that_is_not_a_number_is_refused() {
    let stored = StoredCard {
        intro_apr_expires_on: Some(date(2027, 1, 5)),
        ..StoredCard::default()
    };
    for rate in ["bad", "0x1A", "-5", "100000000"] {
        let result = raw(&[("apr", "1.99"), ("after_intro_apr", rate)]).columns(Some(&stored));
        assert!(result.is_err(), "{rate} should be refused");
    }
    let columns = raw(&[("apr", "1.99"), ("after_intro_apr", "24.5")])
        .columns(Some(&stored))
        .unwrap();
    assert_eq!(columns.apr, some("24.5"));

    let zero = raw(&[("apr", "1.99"), ("after_intro_apr", "0")])
        .columns(Some(&stored))
        .unwrap();
    assert_eq!(zero.apr, some("0"));
    assert_eq!(zero.after_intro_apr, None);
}

#[test]
fn an_intro_end_date_that_is_not_a_real_date_is_invalid() {
    let message = refused(&[
        ("apr", "0"),
        ("after_intro_apr", "22.9"),
        ("intro_apr_expires_on", "2027-02-30"),
    ]);
    assert!(
        message.contains("Intro apr expires on is invalid"),
        "{message}"
    );

    let stored = StoredCard {
        intro_apr_expires_on: Some(date(2027, 1, 5)),
        ..StoredCard::default()
    };
    let result = raw(&[
        ("apr", "0"),
        ("after_intro_apr", "22.9"),
        ("intro_apr_expires_on", "not-a-date"),
    ])
    .columns(Some(&stored));
    assert!(
        result.unwrap_err().contains("is invalid"),
        "an end date that is not a date does not end the intro"
    );
}

#[test]
fn clearing_the_intros_end_date_and_its_rate_after_keeps_the_apr() {
    let stored = StoredCard {
        intro_apr_expires_on: Some(date(2027, 1, 5)),
        ..StoredCard::default()
    };
    let columns = raw(&[("apr", "0")]).columns(Some(&stored)).unwrap();

    assert_eq!(columns.apr, some("0"));
    assert_eq!(columns.after_intro_apr, None);
}

#[test]
fn a_due_offset_counts_days_from_the_close_and_wins_over_a_due_day() {
    let mut card = card();
    card.close_day = Some(13);
    card.due_day = None;
    card.due_days_after_close = Some(14);
    let cycle = card.cycle().unwrap();
    assert_eq!(
        cycle.payment_due_date_for(date(2026, 7, 15)),
        Some(date(2026, 7, 29))
    );
    assert_eq!(
        cycle.payment_due_date_for(date(2026, 1, 31)),
        Some(date(2026, 2, 14))
    );
    // A holiday does not move it: Bankwest's 11 Dec 2025 statement falls due 25 Dec.
    assert_eq!(
        cycle.payment_due_date_for(date(2025, 12, 11)),
        Some(date(2025, 12, 25))
    );

    card.due_day = Some(27);
    assert_eq!(
        card.cycle()
            .unwrap()
            .payment_due_date_for(date(2026, 7, 15)),
        Some(date(2026, 7, 29))
    );

    card.due_days_after_close = None;
    assert_eq!(
        card.cycle()
            .unwrap()
            .payment_due_date_for(date(2026, 7, 15)),
        Some(date(2026, 7, 27))
    );
}

#[test]
fn the_due_offset_is_1_to_60_days() {
    for days in ["1", "60"] {
        assert!(
            raw(&[("due_days_after_close", days)]).columns(None).is_ok(),
            "{days}"
        );
    }
    assert!(raw(&[]).columns(None).is_ok());
    for days in ["0", "61"] {
        assert!(
            refused(&[("due_days_after_close", days)]).starts_with("Due days after close"),
            "{days}"
        );
    }
}

#[test]
fn a_percentage_minimum_truncates_to_the_cent_as_the_bank_prints_it() {
    let mut card = card();
    card.minimum_payment_percent = some("2");
    card.minimum_payment_floor = some("20");

    for (balance, minimum) in [
        ("1813.38", "36.26"),
        ("1159.90", "23.19"),
        ("1405.14", "28.10"),
        ("1086.24", "21.72"),
        ("3728.24", "74.56"),
        ("1097.76", "21.95"),
        ("3158.41", "63.16"),
        ("2242.12", "44.84"),
    ] {
        assert_eq!(
            card.minimum_payment_for(some(balance), false),
            some(minimum),
            "on {balance}"
        );
    }
}

#[test]
fn the_floor_applies_below_it_and_a_balance_under_the_floor_is_the_minimum() {
    let mut card = card();
    card.minimum_payment_percent = some("2");
    card.minimum_payment_floor = some("20");

    assert_eq!(card.minimum_payment_for(some("500"), false), some("20"));
    assert_eq!(card.minimum_payment_for(some("15"), false), some("15"));
}

#[test]
fn no_minimum_is_due_on_a_zero_credit_or_unknown_balance() {
    let mut card = card();
    card.minimum_payment_percent = some("2");
    card.minimum_payment_floor = some("20");

    assert_eq!(card.minimum_payment_for(some("0"), false), None);
    assert_eq!(card.minimum_payment_for(some("-50"), false), None);
    assert_eq!(card.minimum_payment_for(None, false), None);
}

#[test]
fn without_a_percentage_the_fixed_minimum_is_used_exactly_as_before() {
    let mut card = card();
    assert_eq!(
        card.minimum_payment_for(some("2242.12"), false),
        some("100")
    );

    card.minimum_payment = None;
    assert_eq!(card.minimum_payment_for(some("2242.12"), false), None);
}

#[test]
fn a_zero_percent_minimum_with_no_floor_is_no_minimum_and_with_a_floor_is_the_floor() {
    let mut card = card();
    card.minimum_payment_percent = some("0");
    assert_eq!(card.minimum_payment_for(some("500"), false), None);
    assert!(!card.percentage_minimum());

    card.minimum_payment_floor = some("20");
    assert_eq!(card.minimum_payment_for(some("500"), false), some("20"));
    assert!(card.percentage_minimum());
}

#[test]
fn the_banks_reported_minimum_takes_the_percentages_place_under_the_same_cap() {
    let mut card = card();
    card.minimum_payment_percent = some("2");
    card.minimum_payment_floor = some("20");
    card.minimum_payment = some("120");

    assert_eq!(card.minimum_payment_for(some("2242.12"), true), some("120"));
    // Capped at the statement balance, and standing on its own when the balance is unknown.
    assert_eq!(card.minimum_payment_for(some("80"), true), some("80"));
    assert_eq!(card.minimum_payment_for(None, true), some("120"));
    // A zero minimum from the bank is none.
    card.minimum_payment = some("0");
    assert_eq!(card.minimum_payment_for(some("2242.12"), true), None);
    assert_eq!(card.minimum_payment_for(None, true), None);
}

#[test]
fn the_minimum_percentage_is_0_to_100() {
    for percent in ["0", "100"] {
        assert!(
            raw(&[("minimum_payment_percent", percent)])
                .columns(None)
                .is_ok(),
            "{percent}"
        );
    }
    for percent in ["-0.01", "100.01"] {
        assert!(
            refused(&[("minimum_payment_percent", percent)]).starts_with("Minimum payment percent"),
            "{percent}"
        );
    }
}

#[test]
fn the_minimum_floor_and_minimum_payment_are_not_negative_and_fit_their_columns() {
    for name in ["minimum_payment_floor", "minimum_payment"] {
        for value in ["0", "99999999.99"] {
            assert!(
                raw(&[(name, value)]).columns(None).is_ok(),
                "{name} {value}"
            );
        }
        for value in ["-0.01", "100000000"] {
            assert!(
                raw(&[(name, value)]).columns(None).is_err(),
                "{name} {value}"
            );
        }
    }
}

#[test]
fn an_existing_card_with_a_negative_minimum_still_saves_other_changes() {
    let stored = StoredCard {
        minimum_payment: some("-5"),
        minimum_payment_floor: some("-5"),
        ..StoredCard::default()
    };
    // The form sends the stored values back with the edit; only a changed one is checked.
    let unchanged = raw(&[
        ("minimum_payment", "-5"),
        ("minimum_payment_floor", "-5"),
        ("minimum_payment_percent", "2"),
    ])
    .columns(Some(&stored));
    assert!(unchanged.is_ok());

    let changed =
        raw(&[("minimum_payment", "-6"), ("minimum_payment_floor", "-5")]).columns(Some(&stored));
    assert!(changed.is_err());
}

#[test]
fn grace_applies_only_with_an_apr_above_zero_today_or_by_the_next_close() {
    use feat_accounts::credit_card_statement::{Status, Summary, grace_applies};
    let today = date(2026, 10, 16);
    let summary = Summary {
        balance: some("1200"),
        remaining: some("1200"),
        charges: None,
        credits: None,
        payments_applied: None,
        accrued: None,
        adjustments: None,
        statement_gap: None,
        due_date: Some(date(2026, 10, 26)),
        last_due_date: Some(date(2026, 10, 26)),
        next_close: Some(date(2026, 11, 10)),
        status: Some(Status::Unpaid),
        scheduled_payment: None,
        estimated_interest: some("5"),
        residual_interest: false,
        daily_rate: None,
        minimum: None,
        minimum_from_bank: false,
        next_due_date: None,
        forecast: None,
        earlier_bill: false,
        earlier_bill_remaining: None,
        interest_awaiting_sync: false,
    };
    let mut card = card();
    assert!(grace_applies(&card, &summary, today));

    // A zero APR now, with a step-up rate by the next close, still promises grace.
    card.apr = some("0");
    assert!(!grace_applies(&card, &summary, today));
    card.after_intro_apr = some("22.9");
    card.intro_apr_expires_on = Some(date(2026, 11, 1));
    assert!(grace_applies(&card, &summary, today));

    let mut residual = summary.clone();
    residual.residual_interest = true;
    assert!(!grace_applies(&card, &residual, today));
    let mut unknown = summary.clone();
    unknown.estimated_interest = None;
    assert!(!grace_applies(&card, &unknown, today));
    let mut late = summary.clone();
    late.due_date = Some(date(2026, 10, 15));
    late.last_due_date = Some(date(2026, 10, 15));
    assert!(!grace_applies(&card, &late, today));
    let mut paid = summary;
    paid.remaining = some("0");
    assert!(!grace_applies(&card, &paid, today));
}

#[test]
fn a_statement_is_partly_paid_only_while_some_but_not_all_of_it_remains() {
    use feat_accounts::credit_card_statement::Summary;
    let mut summary = Summary {
        balance: some("1000"),
        remaining: some("400"),
        charges: None,
        credits: None,
        payments_applied: None,
        accrued: None,
        adjustments: None,
        statement_gap: None,
        due_date: None,
        last_due_date: None,
        next_close: None,
        status: None,
        scheduled_payment: None,
        estimated_interest: None,
        residual_interest: false,
        daily_rate: None,
        minimum: None,
        minimum_from_bank: false,
        next_due_date: None,
        forecast: None,
        earlier_bill: false,
        earlier_bill_remaining: None,
        interest_awaiting_sync: false,
    };
    assert!(summary.partly_paid());
    summary.remaining = some("1000");
    assert!(!summary.partly_paid());
    summary.remaining = some("0");
    assert!(!summary.partly_paid());
    summary.remaining = None;
    assert!(!summary.partly_paid());
    summary.remaining = some("400");
    summary.balance = None;
    assert!(!summary.partly_paid());
}
