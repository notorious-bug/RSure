//! Sure's `test/models/credit_card_test.rb`: the debt read from the available credit, the statement
//! cycle's close and due dates, and the statement-cycle validation. The statement ledger (balances,
//! charges and payments in each cycle) is not ported with these; see the workstream plan.

mod common;

use axum::http::{Method, StatusCode};
use chrono::NaiveDate;
use common::{SignedIn, body};
use feat_accounts::credit_card_cycle::{cycle, debt_from_available_credit};
use rust_decimal::Decimal;
use std::str::FromStr;
use uuid::Uuid;

fn date(year: i32, month: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(year, month, day).unwrap()
}

/// The fixture credit card's account id.
async fn credit_card_account(app: &SignedIn) -> Uuid {
    sqlx::query_scalar("SELECT id FROM accounts WHERE family_id = $1 AND name = 'Credit Card'")
        .bind(common::family_id())
        .fetch_one(&*app.db)
        .await
        .unwrap()
}

fn dec(text: &str) -> Decimal {
    Decimal::from_str(text).unwrap()
}

#[test]
fn debt_from_available_credit_is_the_limit_minus_the_reported_amount() {
    assert_eq!(
        debt_from_available_credit(Some(dec("5000")), dec("4983.83"), false),
        Some(dec("16.17"))
    );
}

#[test]
fn an_overpayment_stays_a_credit_balance_unless_clamped() {
    assert_eq!(
        debt_from_available_credit(Some(dec("5000")), dec("5020"), false),
        Some(dec("-20"))
    );
    assert_eq!(
        debt_from_available_credit(Some(dec("5000")), dec("5020"), true),
        Some(Decimal::ZERO)
    );
}

#[test]
fn the_debt_is_unknown_without_a_positive_limit() {
    assert_eq!(debt_from_available_credit(None, dec("10"), true), None);
    assert_eq!(
        debt_from_available_credit(Some(dec("0")), dec("10"), true),
        None
    );
}

#[tokio::test]
async fn statement_cycle_days_are_bounded_to_a_real_day_of_the_month() {
    // Sure validates both days from 1 to 31. The Rust form reports the close day through the
    // controller, so this is checked end to end.
    let app = SignedIn::new().await;
    let id = credit_card_account(&app).await;
    let accountable: Uuid = sqlx::query_scalar("SELECT accountable_id FROM accounts WHERE id = $1")
        .bind(id)
        .fetch_one(&*app.db)
        .await
        .unwrap();
    let patch = |close: u32, due: u32| {
        format!(
            "account[name]=Credit+Card&account[balance]=1000&account[currency]=USD\
             &account[accountable_attributes][id]={accountable}\
             &account[accountable_attributes][statement_close_day]={close}\
             &account[accountable_attributes][due_day]={due}"
        )
    };

    for close in [0, 32] {
        let response = app
            .send(
                Method::PATCH,
                &format!("/credit_cards/{id}"),
                &patch(close, 5),
            )
            .await;
        assert_eq!(
            response.status(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "close {close}"
        );
        assert!(body(response).await.contains("Statement close day"));
    }

    let response = app
        .send(
            Method::PATCH,
            &format!("/credit_cards/{id}"),
            &patch(31, 31),
        )
        .await;
    assert_eq!(response.status(), StatusCode::FOUND);
}

#[test]
fn a_close_day_alone_is_a_cycle() {
    assert!(cycle(Some(25), None).is_some());
}

#[test]
fn a_card_with_no_close_day_has_no_cycle_dates() {
    assert!(cycle(None, Some(5)).is_none());
}

#[test]
fn a_close_day_without_a_due_day_still_closes_but_never_falls_due() {
    let card = cycle(Some(25), None).unwrap();
    let as_of = date(2026, 10, 16);

    assert_eq!(card.next_close(as_of), date(2026, 10, 25));
    assert_eq!(card.next_payment_due_date(as_of, true), None);
    assert_eq!(card.days_until_due(as_of, true), None);
}

#[test]
fn the_last_close_is_the_close_already_past_and_today_counts_as_closed() {
    let card = cycle(Some(25), Some(5)).unwrap();

    assert_eq!(card.last_close(date(2026, 10, 16)), date(2026, 9, 25));
    assert_eq!(card.last_close(date(2026, 10, 25)), date(2026, 10, 25));
    assert_eq!(card.last_close(date(2026, 10, 24)), date(2026, 9, 25));
}

#[test]
fn the_previous_close_is_one_cycle_back_and_the_next_one_is_one_cycle_on() {
    let card = cycle(Some(25), Some(5)).unwrap();

    assert_eq!(card.previous_close(date(2026, 10, 16)), date(2026, 8, 25));
    assert_eq!(card.next_close(date(2026, 10, 16)), date(2026, 10, 25));
    assert_eq!(card.next_close(date(2026, 10, 25)), date(2026, 11, 25));
}

#[test]
fn a_close_day_past_the_month_end_clamps_to_the_last_day_of_that_month() {
    let card = cycle(Some(31), Some(20)).unwrap();

    assert_eq!(card.last_close(date(2026, 11, 3)), date(2026, 10, 31));
    assert_eq!(card.next_close(date(2026, 11, 3)), date(2026, 11, 30));
    assert_eq!(card.last_close(date(2028, 3, 1)), date(2028, 2, 29));
    assert_eq!(card.last_close(date(2027, 3, 1)), date(2027, 2, 28));
}

#[test]
fn a_due_day_after_the_close_day_falls_in_the_following_month() {
    let card = cycle(Some(25), Some(5)).unwrap();
    let as_of = date(2026, 10, 16);

    assert_eq!(
        card.next_payment_due_date(as_of, true),
        Some(date(2026, 11, 5))
    );
    assert_eq!(card.days_until_due(as_of, true), Some(20));
}

#[test]
fn a_card_closing_early_in_the_month_is_due_later_in_the_same_month() {
    let card = cycle(Some(10), Some(26)).unwrap();
    let as_of = date(2026, 10, 16);

    assert_eq!(card.last_close(as_of), date(2026, 10, 10));
    assert_eq!(
        card.next_payment_due_date(as_of, true),
        Some(date(2026, 10, 26))
    );
    assert_eq!(card.days_until_due(as_of, true), Some(10));
}

#[test]
fn a_card_is_still_due_today_on_the_due_date_itself() {
    let card = cycle(Some(10), Some(26)).unwrap();
    let as_of = date(2026, 10, 26);

    assert_eq!(
        card.next_payment_due_date(as_of, true),
        Some(date(2026, 10, 26))
    );
    assert_eq!(card.days_until_due(as_of, true), Some(0));
}

#[test]
fn a_passed_due_date_gives_way_to_the_following_statement() {
    let card = cycle(Some(10), Some(26)).unwrap();
    let as_of = date(2026, 10, 27);

    assert_eq!(
        card.next_payment_due_date(as_of, true),
        Some(date(2026, 11, 26))
    );
    assert_eq!(card.days_until_due(as_of, true), Some(30));
}

#[test]
fn a_due_day_later_in_the_same_month_is_due_this_month() {
    let card = cycle(Some(5), Some(25)).unwrap();
    let as_of = date(2026, 10, 16);

    assert_eq!(
        card.next_payment_due_date(as_of, true),
        Some(date(2026, 10, 25))
    );
    assert_eq!(card.days_until_due(as_of, true), Some(9));
}

#[test]
fn a_due_day_landing_on_the_close_day_is_left_alone() {
    let card = cycle(Some(15), Some(15)).unwrap();

    assert_eq!(
        card.payment_due_date_for(date(2026, 10, 15)),
        Some(date(2026, 10, 15))
    );
    assert_eq!(
        card.next_payment_due_date(date(2026, 10, 16), true),
        Some(date(2026, 11, 15))
    );
}

#[test]
fn a_due_day_earlier_than_the_close_day_wraps_even_when_clamping_collapses_both_onto_one_day() {
    let card = cycle(Some(31), Some(28)).unwrap();
    let as_of = date(2026, 3, 1);

    assert_eq!(card.last_close(as_of), date(2026, 2, 28));
    assert_eq!(
        card.payment_due_date_for(date(2026, 2, 28)),
        Some(date(2026, 3, 28))
    );
    assert_eq!(
        card.next_payment_due_date(as_of, true),
        Some(date(2026, 3, 28))
    );
}

#[test]
fn an_unpaid_passed_due_date_stays_overdue_rather_than_giving_way() {
    // Whether the bill is settled comes from the ledger; here it is passed in as unpaid.
    let card = cycle(Some(10), Some(26)).unwrap();
    let as_of = date(2026, 10, 27);

    assert_eq!(
        card.next_payment_due_date(as_of, false),
        Some(date(2026, 10, 26))
    );
    assert_eq!(card.days_until_due(as_of, false), Some(-1));
}

#[test]
fn a_settled_statement_gives_way_to_the_following_one_once_its_due_date_passes() {
    let card = cycle(Some(10), Some(26)).unwrap();
    let as_of = date(2026, 10, 27);

    assert_eq!(
        card.next_payment_due_date(as_of, true),
        Some(date(2026, 11, 26))
    );
    assert_eq!(card.days_until_due(as_of, true), Some(30));
}
