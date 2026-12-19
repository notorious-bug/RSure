//! Sure's `test/models/credit_card_test.rb` cases for cards synced from a provider: the balance
//! update that replaces the gap against a printed statement, the closed bill of a linked card, and
//! the minimum Plaid reports for a statement.

mod common;

use common::card_book::{Book, date, dec, some};

/// A card that closes on the 10th, due the 26th, at 12%.
async fn card_at_12() -> Book {
    let book = Book::new(10, 26, Some("100"), "USD", date(2026, 10, 16)).await;
    book.set("apr = 12").await;
    book
}

/// A linked card at 12% that owed 200 at its opening, with an uploaded 10 Oct statement that
/// printed 1,200.
async fn linked_card_with_printed_gap(opening_on: chrono::NaiveDate) -> Book {
    let book = card_at_12().await;
    book.link_provider("PlaidAccount").await;
    book.anchor("opening_anchor", opening_on, "200").await;
    book.stored_statement(date(2026, 10, 10), Some("1200"))
        .await;
    book
}

#[tokio::test]
async fn a_balance_update_to_a_different_figure_is_charged_as_it_stands() {
    let book = card_at_12().await;
    book.charge(date(2026, 9, 20), "200").await;
    book.stored_statement(date(2026, 10, 10), Some("1200"))
        .await;
    book.balance_update(date(2026, 10, 12), "1300").await;

    // (1,200 + 1,300 x 5) x 12% / 365 = 2.53
    assert_eq!(
        book.summary(date(2026, 10, 16)).await.estimated_interest,
        some("2.53")
    );
}

#[tokio::test]
async fn a_balance_update_on_the_cycles_first_day_replaces_the_gap_for_the_whole_cycle() {
    let book = card_at_12().await;
    book.charge(date(2026, 9, 20), "200").await;
    book.stored_statement(date(2026, 10, 10), Some("1200"))
        .await;
    book.balance_update(date(2026, 10, 11), "1200").await;

    assert_eq!(
        book.summary(date(2026, 10, 16)).await.estimated_interest,
        some("2.37")
    );
}

#[tokio::test]
async fn a_balance_update_after_the_day_measured_or_before_the_close_leaves_the_gap_as_it_was() {
    let later = card_at_12().await;
    later.charge(date(2026, 9, 20), "200").await;
    later
        .stored_statement(date(2026, 10, 10), Some("1200"))
        .await;
    later.balance_update(date(2026, 10, 20), "1200").await;
    let summary = later.summary(date(2026, 10, 16)).await;
    assert_eq!(summary.statement_gap, some("1000"));
    assert_eq!(summary.estimated_interest, some("2.37"));

    let earlier = card_at_12().await;
    earlier.charge(date(2026, 9, 20), "200").await;
    earlier.balance_update(date(2026, 10, 5), "1200").await;
    earlier
        .stored_statement(date(2026, 10, 10), Some("1200"))
        .await;
    let summary = earlier.summary(date(2026, 10, 16)).await;
    assert_eq!(summary.statement_gap, some("0"));
    assert_eq!(summary.estimated_interest, some("2.37"));
}

#[tokio::test]
async fn a_cycle_accrues_on_a_printed_bill_the_records_do_not_fully_hold() {
    let book = card_at_12().await;
    book.charge(date(2026, 9, 20), "200").await;
    book.stored_statement(date(2026, 10, 10), Some("1200"))
        .await;

    // The records hold 200; the printed bill is 1,200, charged over 11-16 Oct: 1,200 x 6 x 12% / 365.
    assert_eq!(
        book.summary(date(2026, 10, 16)).await.estimated_interest,
        some("2.37")
    );
}

#[tokio::test]
async fn a_cycle_accrues_on_a_printed_bill_below_what_the_records_hold() {
    let book = card_at_12().await;
    book.charge(date(2026, 9, 20), "1500").await;
    book.stored_statement(date(2026, 10, 10), Some("1200"))
        .await;

    let summary = book.summary(date(2026, 10, 16)).await;
    assert_eq!(summary.statement_gap, some("-300"));
    assert_eq!(summary.estimated_interest, some("2.37"));
}

#[tokio::test]
async fn a_provider_balance_after_the_close_replaces_the_printed_gap_on_a_linked_card() {
    let book = linked_card_with_printed_gap(date(2026, 10, 10)).await;
    book.anchor("current_anchor", date(2026, 10, 12), "1200")
        .await;
    book.reverse_materialize().await;

    assert_eq!(
        book.end_balances(date(2026, 10, 10), date(2026, 10, 12))
            .await,
        vec![dec("200"), dec("1200"), dec("1200")]
    );
    // Every day after the close already holds the printed bill: 1,200 x 6 days x 12% / 365.
    let summary = book.summary(date(2026, 10, 16)).await;
    assert_eq!(summary.statement_gap, some("1000"));
    assert_eq!(summary.estimated_interest, some("2.37"));
}

#[tokio::test]
async fn a_provider_balance_from_before_the_close_leaves_the_printed_gap_on_a_linked_card() {
    let book = linked_card_with_printed_gap(date(2026, 9, 20)).await;
    book.anchor("current_anchor", date(2026, 10, 8), "200")
        .await;
    book.reverse_materialize().await;

    let summary = book.summary(date(2026, 10, 16)).await;
    assert_eq!(summary.statement_gap, some("1000"));
    assert_eq!(summary.estimated_interest, some("2.37"));
}

#[tokio::test]
async fn a_linked_cards_closed_bill_with_no_earlier_entry_is_read_from_its_balance_record() {
    let book = Book::new(10, 26, Some("100"), "USD", date(2026, 10, 16)).await;
    book.link_provider("PlaidAccount").await;
    book.anchor("opening_anchor", date(2026, 9, 1), "300").await;
    book.anchor("current_anchor", date(2026, 10, 16), "300")
        .await;
    book.reverse_materialize().await;

    // No entry at all, but a balance record at the close says 300 was owed.
    assert_eq!(book.summary(date(2026, 10, 16)).await.balance, some("300"));
}

#[tokio::test]
async fn a_linked_cards_closed_bill_with_no_earlier_entry_or_record_is_unknown() {
    let book = Book::new(10, 26, Some("100"), "USD", date(2026, 10, 16)).await;
    book.link_provider("PlaidAccount").await;

    assert_eq!(book.summary(date(2026, 10, 16)).await.balance, None);
}

#[tokio::test]
async fn an_unknown_closed_bill_keeps_its_due_date_until_it_passes() {
    let book = Book::new(10, 26, Some("100"), "USD", date(2026, 10, 16)).await;
    book.link_provider("PlaidAccount").await;

    let before = book.summary(date(2026, 10, 20)).await;
    assert_eq!(before.due_date, Some(date(2026, 10, 26)));
    // Once it has passed nothing says there was a bill to leave unpaid.
    let after = book.summary(date(2026, 10, 27)).await;
    assert_eq!(after.due_date, None);
}

#[tokio::test]
async fn a_known_closed_bill_with_payments_that_cannot_be_read_keeps_its_passed_due_date() {
    let book = Book::new(10, 26, Some("100"), "USD", date(2026, 12, 31)).await;
    book.charge(date(2026, 9, 20), "300").await;
    book.entry(date(2026, 10, 12), "-100", "EUR", "Transaction")
        .await;

    let summary = book.summary(date(2026, 10, 28)).await;
    assert_eq!(summary.balance, some("300"));
    assert_eq!(summary.remaining, None);
    assert_eq!(summary.due_date, Some(date(2026, 10, 26)));
}

#[tokio::test]
async fn on_a_plaid_synced_card_the_minimum_plaid_reported_wins_over_the_percentage() {
    let book = Book::new(13, 27, None, "USD", date(2026, 12, 31)).await;
    book.set("minimum_payment_percent = 2, minimum_payment_floor = 20")
        .await;
    book.stored_statement(date(2026, 7, 15), Some("2242.12"))
        .await;
    let as_of = date(2026, 7, 20);

    assert_eq!(book.summary(as_of).await.minimum, some("44.84"));

    book.link_provider("PlaidAccount").await;
    book.report_plaid_minimum("120", Some(date(2026, 7, 16)))
        .await;

    let summary = book.summary(as_of).await;
    assert_eq!(summary.minimum, some("120"));
    assert!(summary.minimum_from_bank);
}

#[tokio::test]
async fn a_minimum_typed_by_hand_on_a_plaid_linked_card_does_not_override_the_percentage() {
    let book = Book::new(13, 27, None, "USD", date(2026, 12, 31)).await;
    book.set("minimum_payment_percent = 2, minimum_payment_floor = 20")
        .await;
    book.stored_statement(date(2026, 7, 15), Some("2242.12"))
        .await;
    book.link_provider("PlaidAccount").await;
    book.report_plaid_minimum("120", Some(date(2026, 7, 16)))
        .await;
    // The cardholder then typed a different figure.
    book.set("minimum_payment = 90").await;

    let summary = book.summary(date(2026, 7, 20)).await;
    assert_eq!(summary.minimum, some("44.84"));
    assert!(!summary.minimum_from_bank);
}

#[tokio::test]
async fn a_card_no_longer_linked_to_plaid_uses_the_percentage() {
    let book = Book::new(13, 27, None, "USD", date(2026, 12, 31)).await;
    book.set("minimum_payment_percent = 2, minimum_payment_floor = 20")
        .await;
    book.stored_statement(date(2026, 7, 15), Some("2242.12"))
        .await;
    book.report_plaid_minimum("120", Some(date(2026, 7, 16)))
        .await;

    assert_eq!(book.summary(date(2026, 7, 20)).await.minimum, some("44.84"));
}

#[tokio::test]
async fn a_minimum_plaid_reported_for_an_earlier_or_later_statement_gives_way_to_the_percentage() {
    let book = Book::new(13, 27, None, "USD", date(2026, 12, 31)).await;
    book.set("minimum_payment_percent = 2, minimum_payment_floor = 20")
        .await;
    book.stored_statement(date(2026, 7, 15), Some("2242.12"))
        .await;
    book.link_provider("PlaidAccount").await;
    let as_of = date(2026, 7, 20);

    // The 15 Jul statement is dated from 11 Jul (the later of its close and the fixed 13th, less 4
    // days) to before 9 Aug (the next fixed close, less 4 days).
    book.report_plaid_minimum("120", Some(date(2026, 6, 15)))
        .await;
    assert_eq!(
        book.summary(as_of).await.minimum,
        some("44.84"),
        "an earlier statement's"
    );

    book.report_plaid_minimum("120", Some(date(2026, 8, 20)))
        .await;
    assert_eq!(
        book.summary(as_of).await.minimum,
        some("44.84"),
        "a later statement's"
    );

    book.report_plaid_minimum("120", Some(date(2026, 7, 10)))
        .await;
    assert_eq!(
        book.summary(as_of).await.minimum,
        some("44.84"),
        "the day before its window"
    );

    book.report_plaid_minimum("120", Some(date(2026, 7, 11)))
        .await;
    assert_eq!(
        book.summary(as_of).await.minimum,
        some("120"),
        "the first day of its window"
    );
}

#[tokio::test]
async fn a_plaid_minimum_without_a_readable_statement_date_gives_way_to_the_percentage() {
    let book = Book::new(13, 27, None, "USD", date(2026, 12, 31)).await;
    book.set("minimum_payment_percent = 2, minimum_payment_floor = 20")
        .await;
    book.stored_statement(date(2026, 7, 15), Some("2242.12"))
        .await;
    book.link_provider("PlaidAccount").await;
    book.report_plaid_minimum("120", None).await;

    assert_eq!(book.summary(date(2026, 7, 20)).await.minimum, some("44.84"));
}

#[tokio::test]
async fn plaids_minimum_is_capped_at_the_statement_balance_and_a_zero_minimum_is_none() {
    let book = Book::new(13, 27, None, "USD", date(2026, 12, 31)).await;
    book.set("minimum_payment_percent = 2, minimum_payment_floor = 20")
        .await;
    book.stored_statement(date(2026, 7, 15), Some("80")).await;
    book.link_provider("PlaidAccount").await;
    book.report_plaid_minimum("120", Some(date(2026, 7, 16)))
        .await;
    assert_eq!(book.summary(date(2026, 7, 20)).await.minimum, some("80"));

    book.report_plaid_minimum("0", Some(date(2026, 7, 16)))
        .await;
    assert_eq!(book.summary(date(2026, 7, 20)).await.minimum, None);
}
