//! Sure: test/models/loan/default_convention_baseline_test.rb
//!
//! The default convention must charge exactly what the engine charged before day-count conventions
//! existed, on every path that reaches the simulator. Each expected digest was captured from the engine
//! before the convention existed; the figures are hashed as Ruby's `inspect` renders them, so a default
//! that moved by a cent on any row fails here.

mod common;

use chrono::NaiveDate;
use common::{
    LoanAttrs, create_loan_account_with, create_valuation, date, dec, dylan_family, fixture_db,
    load_loan,
};
use feat_loans::engine::amortization_schedule::Payment;
use feat_loans::engine::payoff_projection::PayoffProjection;
use feat_loans::engine::simulation_result::PaymentRow;
use feat_loans::engine::simulator::{PaymentAmount, Simulator, SimulatorParams};
use kernel::db::Db;
use kernel::money::round;
use rust_decimal::Decimal;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use uuid::Uuid;

/// Sure's `AS_OF`.
fn as_of() -> NaiveDate {
    date(2027, 1, 15)
}

/// Sure's `START`.
fn start() -> NaiveDate {
    date(2026, 1, 1)
}

/// The digest of each scenario's `inspect`ed figures, captured before day-count conventions existed.
const EXPECTED: [(&str, &str); 9] = [
    (
        "fixed_360",
        "579580c8f4df4a01fd6b316d80bdfe097e966afb0d7796d244392679d6e901d2",
    ),
    (
        "straddle_reamortize",
        "9e61e14f16ee016da4b4089d01af1c9e4db4108f8fdb115612f1eb2f0bc1a58e",
    ),
    (
        "on_payment_date",
        "f035430d4e3eaec3053a37325c80bb55b171cf8dbfd58f20700b1d8e58b2fadd",
    ),
    (
        "hold",
        "12397dbaaa26b929587379965730b592947f394c8e1b1339bc3f8f3127d893e7",
    ),
    (
        "loan_schedule",
        "5026346a0b7ad4b3b832a09db1566efcc109d776cc6b5b270121245c06887eb1",
    ),
    (
        "projection_on_contract",
        "8e3a7b3abc0155a01546489433d0390d895eb1f29b69094a4b2b2709468fe218",
    ),
    (
        "projection_ahead",
        "dee43f46f7da315bfc9a8f2d7bfb9200e20122337930f6fd7259dff9534651e7",
    ),
    (
        "projection_behind",
        "407c0810c113d44f61fc0a9c1e0dda76f2e330c1f97609ebfcaae34f549f931c",
    ),
    (
        "totals",
        "dea5348c982598b060dd2951f650251b38ffa6498308f1a8ccdbae6f527c558b",
    ),
];

/// Sure: test/models/loan/default_convention_baseline_test.rb: "a fixed-rate loan charges what it charged before, over its whole term"
#[test]
fn a_fixed_rate_loan_charges_what_it_charged_before_over_its_whole_term() {
    check("fixed_360", &simulate(|_| dec("6"), 360, None));
}

/// Sure: test/models/loan/default_convention_baseline_test.rb: "a rate change inside a period sizes and charges what it did before"
#[test]
fn a_rate_change_inside_a_period_sizes_and_charges_what_it_did_before() {
    check(
        "straddle_reamortize",
        &simulate(
            |on| {
                if on < date(2026, 6, 15) {
                    dec("6")
                } else {
                    dec("8")
                }
            },
            120,
            None,
        ),
    );
}

/// Sure: test/models/loan/default_convention_baseline_test.rb: "a rate change on a payment date sizes and charges what it did before"
#[test]
fn a_rate_change_on_a_payment_date_sizes_and_charges_what_it_did_before() {
    check(
        "on_payment_date",
        &simulate(
            |on| {
                if on < date(2026, 6, 1) {
                    dec("6")
                } else {
                    dec("8")
                }
            },
            120,
            None,
        ),
    );
}

/// Sure: test/models/loan/default_convention_baseline_test.rb: "a held payment through a rate change charges what it did before"
#[test]
fn a_held_payment_through_a_rate_change_charges_what_it_did_before() {
    check(
        "hold",
        &simulate(
            |on| {
                if on < date(2026, 6, 15) {
                    dec("6")
                } else {
                    dec("8")
                }
            },
            120,
            Some("hold"),
        ),
    );
}

/// Sure: test/models/loan/default_convention_baseline_test.rb: "a stored loan's schedule is what it was before"
#[tokio::test]
async fn a_stored_loan_s_schedule_is_what_it_was_before() {
    let db = fixture_db().await;
    let account = build_loan(&db, &[(date(2026, 6, 15), "8.0")], None, None).await;
    let loan = load_loan(&db, dylan_family(), account).await;
    let schedule = loan.amortization_schedule().expect("the loan amortises");

    let rows: Vec<String> = schedule
        .payments()
        .iter()
        .map(|payment| inspect_str(&canonical_payment(payment)))
        .collect();
    check("loan_schedule", &inspect_array(rows));
}

/// Sure: test/models/loan/default_convention_baseline_test.rb: "a projection on contract, ahead of it and behind it is what it was before"
#[tokio::test]
async fn a_projection_on_contract_ahead_of_it_and_behind_it_is_what_it_was_before() {
    let db = fixture_db().await;
    for (position, offset) in [
        ("on_contract", dec("0")),
        ("ahead", dec("-25000")),
        ("behind", dec("5000")),
    ] {
        let account = build_loan(&db, &[], None, None).await;
        let loan = load_loan(&db, dylan_family(), account).await;
        let scheduled = loan
            .amortization_schedule()
            .expect("the loan amortises")
            .payments()
            .iter()
            .rev()
            .find(|payment| payment.date <= as_of())
            .expect("a payment falls on or before the date")
            .ending_balance
            .amount();
        set_balance(&db, account, scheduled + offset).await;

        let loan = load_loan(&db, dylan_family(), account).await;
        let projection = loan
            .payoff_projection(as_of(), None, "monthly")
            .expect("the projection runs");
        check(
            &format!("projection_{position}"),
            &projection_figures(&projection),
        );
    }
}

/// Sure: test/models/loan/default_convention_baseline_test.rb: "a loan's total cost and decreasing-life insurance are what they were before"
#[tokio::test]
async fn a_loan_s_total_cost_and_decreasing_life_insurance_are_what_they_were_before() {
    let db = fixture_db().await;
    let account = build_loan(&db, &[], Some("1.2"), Some("decreasing_life")).await;
    let loan = load_loan(&db, dylan_family(), account).await;

    check(
        "totals",
        &inspect_array([
            inspect_str(&money_to_s(
                loan.total_cost().expect("the loan has a schedule").amount(),
            )),
            inspect_str(&money_to_s(loan.total_insurance().amount())),
        ]),
    );
}

/// Sure's `simulate`: the simulator run over `periods` monthly payments on 300,000 from origination.
fn simulate<F>(rate_for: F, periods: i64, payment_strategy: Option<&str>) -> String
where
    F: Fn(NaiveDate) -> Decimal,
{
    let payment_schedule: Vec<NaiveDate> = (1..=periods)
        .map(|number| plus_months(start(), number))
        .collect();
    let result = Simulator::new(SimulatorParams {
        starting_balance: dec("300000"),
        accrual_start_date: start(),
        payment_schedule,
        accrual_rate_for: Box::new(rate_for),
        currency_precision: 2,
        re_amortisation_events: None,
        payment_strategy,
        payment_amount: PaymentAmount::None,
        settle_at_schedule_end: true,
        day_count_convention: None,
    })
    .expect("the simulator accepts the schedule")
    .run()
    .expect("the simulator runs");

    inspect_array([
        inspect_array(
            result
                .payments
                .iter()
                .map(|row| inspect_str(&canonical_row(row))),
        ),
        inspect_bool(result.converged()),
        inspect_str(&bigdecimal_to_s(result.balloon_amount)),
    ])
}

/// The figures a projection's scenario is hashed by: every row, the payoff date, the total interest,
/// whether it converged, and the balloon.
fn projection_figures(projection: &PayoffProjection<'_>) -> String {
    inspect_array([
        inspect_array(
            projection
                .payments()
                .iter()
                .map(|row| inspect_str(&canonical_row(row))),
        ),
        match projection.payoff_date() {
            Some(payoff) => inspect_str(&payoff.to_string()),
            None => "nil".to_string(),
        },
        inspect_str(&money_to_s(projection.total_interest().amount())),
        inspect_bool(projection.converged()),
        inspect_str(&money_to_s(projection.balloon_amount().amount())),
    ])
}

/// `Loan.create!` of a mortgage at 6% over 360 months, with its opening valuation of 300,000 on
/// origination. The rate type is variable when rate changes are recorded.
async fn build_loan(
    db: &Db,
    rate_changes: &[(NaiveDate, &str)],
    insurance_rate: Option<&str>,
    insurance_rate_type: Option<&str>,
) -> Uuid {
    let mut schedule = Map::new();
    for (effective, rate) in rate_changes {
        schedule.insert(effective.to_string(), Value::String(rate.to_string()));
    }
    let attrs = LoanAttrs {
        subtype: Some("mortgage".to_string()),
        interest_rate: Some(dec("6")),
        term_months: Some(360),
        rate_type: Some(
            if rate_changes.is_empty() {
                "fixed"
            } else {
                "variable"
            }
            .to_string(),
        ),
        start_date: Some(start()),
        insurance_rate: insurance_rate.map(dec),
        insurance_rate_type: insurance_rate_type.map(str::to_string),
        variable_rate_schedule: Value::Object(schedule),
        ..LoanAttrs::default()
    };
    let account = create_loan_account_with(
        db,
        dylan_family(),
        &format!("Baseline {}", Uuid::new_v4()),
        "USD",
        dec("300000"),
        &attrs,
    )
    .await;
    create_valuation(
        db,
        account,
        "Opening balance",
        start(),
        dec("300000"),
        "USD",
        "opening_anchor",
    )
    .await;
    account
}

/// `loan.account.update!(balance: ...)`.
async fn set_balance(db: &Db, account: Uuid, balance: Decimal) {
    sqlx::query("UPDATE accounts SET balance = $1 WHERE id = $2")
        .bind(balance)
        .bind(account)
        .execute(db)
        .await
        .expect("the balance is set");
}

/// `date >> n`: n months on, clamped to the month end.
fn plus_months(from: NaiveDate, months: i64) -> NaiveDate {
    let months = u32::try_from(months).expect("a non-negative month count");
    from.checked_add_months(chrono::Months::new(months))
        .expect("a valid date")
}

/// Sure's `canonical_row`: every key in sorted order, BigDecimals in plain notation.
fn canonical_row(row: &PaymentRow) -> String {
    [
        ("beginning_balance", big_f(row.beginning_balance)),
        ("ending_balance", big_f(row.ending_balance)),
        ("interest_payment", big_f(row.interest_payment)),
        ("interest_rate", big_f(row.interest_rate)),
        ("payment_amount", big_f(row.payment_amount)),
        ("payment_date", row.payment_date.to_string()),
        ("payment_number", row.payment_number.to_string()),
        ("principal_payment", big_f(row.principal_payment)),
        ("sizing_rate", big_f(row.sizing_rate)),
    ]
    .iter()
    .map(|(key, value)| format!("{key}={value}"))
    .collect::<Vec<_>>()
    .join(";")
}

/// Sure's `canonical_payment`: a schedule row's `to_h` in sorted key order, Money as "amount CUR".
fn canonical_payment(payment: &Payment) -> String {
    [
        ("date", payment.date.to_string()),
        (
            "ending_balance",
            money_scalar(payment.ending_balance.amount()),
        ),
        ("interest", money_scalar(payment.interest.amount())),
        ("number", payment.number.to_string()),
        ("payment", money_scalar(payment.payment.amount())),
        ("principal", money_scalar(payment.principal.amount())),
    ]
    .iter()
    .map(|(key, value)| format!("{key}={value}"))
    .collect::<Vec<_>>()
    .join(";")
}

fn money_scalar(amount: Decimal) -> String {
    format!("{} USD", big_f(amount))
}

/// Ruby's `BigDecimal#to_s("F")`: plain notation, with at least one digit after the point.
fn big_f(value: Decimal) -> String {
    let normalized = value.normalize();
    if normalized.fract().is_zero() {
        format!("{}.0", normalized.trunc())
    } else {
        normalized.to_string()
    }
}

/// Ruby's `BigDecimal#to_s` with no argument: engineering notation, `0.<digits>e<exponent>`.
fn bigdecimal_to_s(value: Decimal) -> String {
    if value.is_zero() {
        return "0.0".to_string();
    }
    let normalized = value.normalize();
    let sign = if normalized.is_sign_negative() {
        "-"
    } else {
        ""
    };
    let text = normalized.abs().to_string();
    let (integer, fraction) = text.split_once('.').unwrap_or((text.as_str(), ""));
    let digits = format!("{integer}{fraction}");
    let significant = digits.trim_start_matches('0');
    let leading_zeros = digits.len() - significant.len();
    let exponent = integer.len() as i64 - leading_zeros as i64;
    format!("{sign}0.{}e{exponent}", significant.trim_end_matches('0'))
}

/// Sure's `Money#to_s` for a USD amount: the currency symbol, thousands separators and two places.
fn money_to_s(amount: Decimal) -> String {
    let rounded = round(amount, 2);
    let sign = if rounded.is_sign_negative() && !rounded.is_zero() {
        "-"
    } else {
        ""
    };
    let text = format!("{:.2}", rounded.abs());
    let (whole, cents) = text.split_once('.').expect("two decimal places");
    let mut grouped = String::new();
    for (index, digit) in whole.chars().enumerate() {
        if index > 0 && (whole.len() - index) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    format!("{sign}${grouped}.{cents}")
}

fn inspect_str(value: &str) -> String {
    format!("{value:?}")
}

fn inspect_bool(value: bool) -> String {
    value.to_string()
}

fn inspect_array(items: impl IntoIterator<Item = String>) -> String {
    format!("[{}]", items.into_iter().collect::<Vec<_>>().join(", "))
}

/// Sure's `check`: hashes the figures as Ruby's `inspect` renders them and compares the digest with the
/// captured one. `BASELINE_CAPTURE` prints the digests instead.
fn check(name: &str, figures: &str) {
    let digest: String = Sha256::digest(figures.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();

    if std::env::var_os("BASELINE_CAPTURE").is_some() {
        println!("BASELINE {name:?} => {digest:?},");
        return;
    }

    let expected = EXPECTED
        .iter()
        .find(|(key, _)| *key == name)
        .map(|(_, expected)| *expected);
    assert!(expected.is_some(), "no baseline captured for {name}");
    assert_eq!(
        expected,
        Some(digest.as_str()),
        "{name} no longer matches the engine before day-count conventions"
    );
}
