//! Sure's `test/models/credit_card_test.rb` cases for uploaded statements: the close they date, the
//! balance they print against what the records hold (the statement gap), and the forecast of the
//! statement now building.

mod common;

use common::card_book::{Book, date, dec, some};
use feat_accounts::credit_card_statement as statement;

async fn card(close: u32, due: u32) -> Book {
    Book::new(close, due, Some("100"), "USD", date(2026, 12, 31)).await
}

#[tokio::test]
async fn an_uploaded_statements_close_replaces_the_fixed_close_day_and_its_printed_balance_the_summed_one()
 {
    let book = card(13, 27).await;
    for (on, amount) in [
        (date(2026, 7, 1), "1000"),
        (date(2026, 7, 14), "100"),
        (date(2026, 7, 15), "200"),
        (date(2026, 7, 16), "50"),
    ] {
        book.charge(on, amount).await;
    }
    book.stored_statement(date(2026, 7, 15), Some("2242.12"))
        .await;

    let as_of = date(2026, 7, 20);
    assert_eq!(book.cycle().await.last_close(as_of), date(2026, 7, 15));
    // The entries through 15 Jul sum to 1,300 and through 13 Jul to 1,000.
    assert_eq!(
        statement::last_statement_balance(&book.app.db, &book.fresh().await, as_of)
            .await
            .unwrap(),
        some("2242.12")
    );

    let summary = book.summary(as_of).await;
    assert_eq!(summary.balance, some("2242.12"));
    assert_eq!(
        summary.charges,
        some("50"),
        "the open cycle starts on 16 Jul"
    );
    assert_eq!(
        summary.accrued,
        some("50"),
        "the printed bill's gap is not open-cycle activity"
    );
    assert_eq!(summary.adjustments, some("0"));
    assert_eq!(
        summary.statement_gap,
        some("942.12"),
        "printed 2,242.12 against 1,300 in the records"
    );
}

#[tokio::test]
async fn a_printed_balance_with_no_entries_or_balance_records_behind_it_leaves_the_interest_unknown()
 {
    let book = Book::interest(13, Some(27)).await;
    let as_of = date(2026, 7, 20);

    let nothing = book
        .cycle_interest(date(2026, 7, 13), as_of, None)
        .await
        .unwrap();
    assert_eq!(
        nothing.to_as_of,
        dec("0"),
        "nothing owed and nothing printed"
    );

    book.stored_statement(date(2026, 7, 15), Some("1200")).await;

    assert!(
        book.cycle_interest(date(2026, 7, 15), as_of, None)
            .await
            .is_none()
    );
    assert_eq!(book.summary(as_of).await.estimated_interest, None);
    assert_eq!(book.summary(as_of).await.forecast, None);
}

#[tokio::test]
async fn a_printed_balance_with_balance_records_only_after_the_cycles_first_day_leaves_the_interest_unknown()
 {
    let book = Book::interest(13, Some(27)).await;
    book.charge(date(2026, 7, 18), "100").await;
    let as_of = date(2026, 7, 20);

    assert!(
        book.cycle_interest(date(2026, 7, 15), as_of, None)
            .await
            .is_some(),
        "nothing printed: the days before the charge owed nothing"
    );

    book.stored_statement(date(2026, 7, 15), Some("1200")).await;
    assert!(
        book.cycle_interest(date(2026, 7, 15), as_of, None)
            .await
            .is_none()
    );

    let from_first_day = Book::interest(13, Some(27)).await;
    from_first_day.charge(date(2026, 7, 17), "100").await;
    from_first_day
        .stored_statement(date(2026, 7, 15), Some("1200"))
        .await;
    assert!(
        from_first_day
            .cycle_interest(date(2026, 7, 15), as_of, None)
            .await
            .is_some(),
        "the opening record on the first day covers every day"
    );
}

#[tokio::test]
async fn a_printed_zero_balance_after_a_carried_statement_accrues_nothing() {
    let book = Book::interest(13, Some(27)).await;
    book.stored_statement(date(2026, 6, 15), Some("1200")).await;
    book.stored_statement(date(2026, 7, 15), Some("0")).await;

    let interest = book
        .cycle_interest(date(2026, 7, 15), date(2026, 7, 20), None)
        .await
        .unwrap();
    assert_eq!(interest.to_as_of, dec("0"));
}

#[tokio::test]
async fn a_balance_update_in_the_open_cycle_is_measured_from_the_records_not_the_printed_bill() {
    let book = card(13, 27).await;
    book.charge(date(2026, 7, 1), "1000").await;
    book.charge(date(2026, 7, 15), "300").await;
    book.charge(date(2026, 7, 16), "50").await;
    book.stored_statement(date(2026, 7, 15), Some("2242.12"))
        .await;
    // The records go from 1,350 to 1,450.
    book.balance_update(date(2026, 7, 18), "1450").await;

    let summary = book.summary(date(2026, 7, 20)).await;
    assert_eq!(summary.adjustments, some("100"));
    assert_eq!(summary.accrued, some("150"));
    assert_eq!(summary.statement_gap, some("942.12"));
}

#[tokio::test]
async fn without_a_printed_balance_there_is_no_gap_between_the_bill_and_the_records() {
    let book = card(13, 27).await;
    book.charge(date(2026, 7, 1), "1000").await;
    book.stored_statement(date(2026, 7, 15), None).await;

    let summary = book.summary(date(2026, 7, 20)).await;
    assert_eq!(summary.balance, some("1000"));
    assert_eq!(summary.statement_gap, some("0"));
}

#[tokio::test]
async fn without_a_balance_record_at_the_close_the_printed_bill_stands_and_the_open_cycle_is_unknown()
 {
    let book = card(13, 27).await;
    book.charge(date(2026, 7, 1), "1000").await;
    book.charge(date(2026, 7, 18), "50").await;
    sqlx::query("DELETE FROM balances WHERE account_id = $1 AND date <= '2026-07-15'")
        .bind(book.card.account_id)
        .execute(&*book.app.db)
        .await
        .unwrap();
    book.stored_statement(date(2026, 7, 15), Some("2242.12"))
        .await;

    let summary = book.summary(date(2026, 7, 20)).await;
    assert_eq!(summary.balance, some("2242.12"));
    assert_eq!(summary.adjustments, None);
    assert_eq!(summary.accrued, None);
    assert_eq!(summary.statement_gap, None);
}

#[tokio::test]
async fn an_entry_that_cannot_be_added_up_before_the_close_leaves_the_printed_bill_standing() {
    let book = card(13, 27).await;
    book.entry(date(2026, 7, 1), "100", "EUR", "Transaction")
        .await;
    book.charge(date(2026, 7, 18), "50").await;
    book.stored_statement(date(2026, 7, 15), Some("2242.12"))
        .await;

    let summary = book.summary(date(2026, 7, 20)).await;
    assert_eq!(summary.balance, some("2242.12"));
    assert_eq!(summary.adjustments, None);
    assert_eq!(summary.statement_gap, None);
}

#[tokio::test]
async fn since_the_last_statement_counts_from_the_day_after_the_uploaded_close() {
    let book = card(13, 27).await;
    book.charge(date(2026, 7, 1), "2000").await;
    book.charge(date(2026, 7, 15), "242.12").await;
    book.charge(date(2026, 7, 16), "50").await;
    book.stored_statement(date(2026, 7, 15), Some("2242.12"))
        .await;

    // From the fixed close (13 Jul) it would be 292.12.
    assert_eq!(book.summary(date(2026, 7, 20)).await.accrued, some("50"));
}

#[tokio::test]
async fn an_uploaded_close_on_the_day_itself_counts_one_after_it_does_not() {
    let book = card(13, 27).await;
    book.stored_statement(date(2026, 6, 12), Some("900")).await;
    book.stored_statement(date(2026, 7, 15), Some("2242.12"))
        .await;
    let cycle = book.cycle().await;

    assert_eq!(cycle.last_close(date(2026, 7, 15)), date(2026, 7, 15));
    // Not yet closed on 14 Jul: the fixed close, not June's statement.
    assert_eq!(cycle.last_close(date(2026, 7, 14)), date(2026, 7, 13));
}

#[tokio::test]
async fn a_statement_from_an_earlier_cycle_does_not_stand_in_for_the_current_one() {
    let book = card(13, 27).await;
    book.stored_statement(date(2026, 7, 15), Some("2242.12"))
        .await;

    assert_eq!(
        book.cycle().await.last_close(date(2026, 8, 14)),
        date(2026, 8, 13)
    );
}

#[tokio::test]
async fn a_close_before_the_fixed_day_is_found_before_the_fixed_day_arrives() {
    let book = card(13, 27).await;
    book.stored_statement(date(2025, 12, 11), Some("1159.90"))
        .await;

    assert_eq!(
        book.cycle().await.last_close(date(2025, 12, 12)),
        date(2025, 12, 11)
    );
}

#[tokio::test]
async fn an_uploaded_close_counts_up_to_4_days_either_side_of_the_fixed_day_not_5() {
    let as_of = date(2026, 6, 20);
    for (end, expected) in [
        (date(2026, 6, 9), date(2026, 6, 9)),
        (date(2026, 6, 17), date(2026, 6, 17)),
        (date(2026, 6, 8), date(2026, 6, 13)),
        (date(2026, 6, 18), date(2026, 6, 13)),
    ] {
        let book = card(13, 27).await;
        book.stored_statement(end, Some("900")).await;
        assert_eq!(
            book.cycle().await.last_close(as_of),
            expected,
            "a statement closing {end}"
        );
    }
    let book = card(13, 27).await;
    book.stored_statement(date(2026, 6, 9), Some("900")).await;
    assert_eq!(
        book.cycle().await.previous_close(as_of),
        date(2026, 5, 13),
        "the window before a close 4 days early ends the day before it opens"
    );
}

#[tokio::test]
async fn a_statement_too_early_for_its_cycle_does_not_close_it_twice() {
    let book = card(13, 27).await;
    book.stored_statement(date(2026, 8, 8), Some("900")).await;
    let cycle = book.cycle().await;

    assert_eq!(cycle.last_close(date(2026, 8, 10)), date(2026, 7, 13));
    assert_eq!(cycle.last_close(date(2026, 8, 13)), date(2026, 8, 13));
    assert_eq!(cycle.previous_close(date(2026, 8, 13)), date(2026, 7, 13));
}

#[tokio::test]
async fn a_close_found_early_stays_that_cycles_close_once_the_fixed_day_passes() {
    let book = card(13, 27).await;
    book.stored_statement(date(2026, 7, 12), Some("900")).await;
    book.stored_statement(date(2026, 8, 10), Some("950")).await;
    let cycle = book.cycle().await;

    assert_eq!(cycle.last_close(date(2026, 8, 11)), date(2026, 8, 10));
    assert_eq!(cycle.last_close(date(2026, 9, 5)), date(2026, 8, 10));
    assert_eq!(cycle.previous_close(date(2026, 8, 20)), date(2026, 7, 12));
}

#[tokio::test]
async fn a_cycle_has_one_close_so_a_second_statement_in_its_window_is_not_the_previous_close() {
    let as_of = date(2026, 7, 20);
    let book = card(13, 27).await;
    book.stored_statement(date(2026, 6, 12), Some("900")).await;
    book.stored_statement(date(2026, 7, 10), Some("1000")).await;
    book.stored_statement(date(2026, 7, 11), Some("1000")).await;
    let cycle = book.cycle().await;
    assert_eq!(cycle.last_close(as_of), date(2026, 7, 11));
    assert_eq!(cycle.previous_close(as_of), date(2026, 6, 12));

    let book = card(13, 27).await;
    book.stored_statement(date(2026, 6, 12), Some("900")).await;
    book.stored_statement(date(2026, 7, 10), Some("1000")).await;
    book.stored_statement(date(2026, 7, 15), Some("1000")).await;
    let cycle = book.cycle().await;
    assert_eq!(cycle.last_close(as_of), date(2026, 7, 15));
    assert_eq!(cycle.previous_close(as_of), date(2026, 6, 12));
}

#[tokio::test]
async fn a_printed_statement_is_the_close_over_a_later_one_without_a_balance_in_the_same_window() {
    let book = card(13, 27).await;
    book.charge(date(2026, 7, 1), "2000").await;
    book.stored_statement(date(2026, 7, 10), Some("1000")).await;
    book.stored_statement(date(2026, 7, 11), None).await;

    let as_of = date(2026, 7, 20);
    assert_eq!(book.cycle().await.last_close(as_of), date(2026, 7, 10));
    assert_eq!(book.summary(as_of).await.balance, some("1000"));
}

#[tokio::test]
async fn the_previous_close_is_the_uploaded_statement_before_the_last_one() {
    let book = card(13, 27).await;
    book.stored_statement(date(2026, 6, 12), Some("900")).await;
    book.stored_statement(date(2026, 7, 15), Some("2242.12"))
        .await;
    let cycle = book.cycle().await;

    let as_of = date(2026, 7, 20);
    assert_eq!(cycle.previous_close(as_of), date(2026, 6, 12));
    assert_eq!(
        cycle.next_close(as_of),
        date(2026, 8, 13),
        "the next close is still forecast from the fixed day"
    );
}

#[tokio::test]
async fn a_close_found_early_in_the_month_before_is_still_its_own_cycles_close() {
    let book = Book::interest(2, Some(25)).await;
    book.charge(date(2026, 1, 15), "1000").await;
    book.stored_statement(date(2026, 1, 30), Some("1000")).await;

    let summary = book.summary(date(2026, 2, 10)).await;
    assert_eq!(
        summary.next_close,
        Some(date(2026, 3, 2)),
        "30 Jan closed the 2 Feb cycle"
    );
    assert_eq!(summary.last_due_date, Some(date(2026, 2, 25)));
    // 1,000 over 31 Jan-10 Feb: 1,000 x 11 x 0.18 / 365 = 5.425.
    assert_eq!(summary.estimated_interest, some("5.42"));
}

#[tokio::test]
async fn a_close_found_early_reads_the_earlier_statements_payment_through_its_own_cycle() {
    let book = Book::interest(2, None).await;
    book.set("due_days_after_close = 45").await;
    book.charge(date(2025, 12, 15), "1000").await;
    book.stored_statement(date(2026, 1, 30), Some("1000")).await;
    // Pays the 2 Jan statement before its 16 Feb due date, after the 2 Feb fixed close.
    book.charge(date(2026, 2, 10), "-1000").await;

    let summary = book.summary(date(2026, 2, 12)).await;
    assert_eq!(summary.estimated_interest, some("0"));
    assert!(
        !summary.residual_interest,
        "30 Jan closed the 2 Feb cycle, which runs to 2 Mar"
    );
}

#[tokio::test]
async fn a_close_found_late_in_the_month_after_is_still_its_own_cycles_close() {
    let book = Book::interest(30, Some(20)).await;
    book.charge(date(2026, 1, 15), "1000").await;
    book.stored_statement(date(2026, 2, 3), Some("1000")).await;
    let cycle = book.cycle().await;

    assert_eq!(cycle.last_close(date(2026, 2, 5)), date(2026, 2, 3));
    assert_eq!(
        cycle.next_close(date(2026, 2, 5)),
        date(2026, 2, 28),
        "3 Feb closed the 30 Jan cycle"
    );
    assert_eq!(
        cycle.payment_due_date_for(date(2026, 2, 3)),
        Some(date(2026, 2, 20))
    );
    // 1,000 over 4-28 Feb: 1,000 x 25 x 0.18 / 365 = 12.329.
    assert_eq!(
        book.interest_to(date(2026, 2, 3), date(2026, 3, 10)).await,
        some("12.33")
    );
}

#[tokio::test]
async fn another_accounts_statement_and_a_failed_upload_are_not_this_cards_bill() {
    let book = card(13, 27).await;
    book.charge(date(2026, 7, 1), "1000").await;
    let other = card(13, 27).await;
    other
        .stored_statement(date(2026, 7, 15), Some("2242.12"))
        .await;
    book.stored_statement_with(date(2026, 7, 14), Some("2000"), Some("USD"), "failed", None)
        .await;

    let as_of = date(2026, 7, 20);
    assert_eq!(book.cycle().await.last_close(as_of), date(2026, 7, 13));
    assert_eq!(book.summary(as_of).await.balance, some("1000"));
}

#[tokio::test]
async fn a_statement_in_another_currency_moves_neither_the_close_nor_the_balance() {
    let book = card(13, 27).await;
    book.charge(date(2026, 7, 1), "1000").await;
    book.stored_statement_with(
        date(2026, 7, 15),
        Some("2242.12"),
        Some("EUR"),
        "stored",
        None,
    )
    .await;
    book.stored_statement_with(date(2026, 7, 13), Some("1500"), Some("EUR"), "stored", None)
        .await;

    let as_of = date(2026, 7, 20);
    assert_eq!(book.cycle().await.last_close(as_of), date(2026, 7, 13));
    assert_eq!(
        book.summary(as_of).await.balance,
        some("1000"),
        "the records, not the EUR bill"
    );

    book.stored_statement_with(date(2026, 7, 14), Some("1100"), None, "stored", None)
        .await;
    assert_eq!(
        book.cycle().await.last_close(as_of),
        date(2026, 7, 14),
        "no currency is the card's own"
    );
    assert_eq!(book.summary(as_of).await.balance, some("1100"));
}

#[tokio::test]
async fn a_statement_with_a_blank_currency_is_the_cards_own() {
    let book = card(13, 27).await;
    book.charge(date(2026, 7, 1), "1000").await;
    book.stored_statement_with(date(2026, 7, 15), Some("1100"), Some(""), "stored", None)
        .await;

    let as_of = date(2026, 7, 20);
    assert_eq!(book.cycle().await.last_close(as_of), date(2026, 7, 15));
    assert_eq!(book.summary(as_of).await.balance, some("1100"));
}

#[tokio::test]
async fn grace_on_the_next_cycle_reads_the_printed_balance_too() {
    let book = card(13, 27).await;
    book.charge(date(2026, 7, 1), "1000").await;
    let close = date(2026, 7, 15);

    let accrued = book
        .cycle_interest(close, date(2026, 7, 20), None)
        .await
        .unwrap();
    assert!(
        accrued.to_as_of > dec("0"),
        "the ledger's 1,000 unpaid at the close accrues"
    );

    book.stored_statement(close, Some("0")).await;
    let waived = book
        .cycle_interest(close, date(2026, 7, 20), None)
        .await
        .unwrap();
    assert_eq!(waived.to_as_of, dec("0"));
}

#[tokio::test]
async fn a_statement_without_a_printed_balance_closes_the_cycle_and_the_balance_is_summed_as_before()
 {
    let book = card(13, 27).await;
    book.charge(date(2026, 7, 1), "1000").await;
    book.charge(date(2026, 7, 14), "100").await;
    book.charge(date(2026, 7, 15), "200").await;
    book.stored_statement(date(2026, 7, 15), None).await;

    assert_eq!(book.summary(date(2026, 7, 20)).await.balance, some("1300"));
}

#[tokio::test]
async fn of_two_statements_for_one_close_the_one_with_a_balance_wins_then_the_latest_upload() {
    let book = card(13, 27).await;
    let day = |d| {
        chrono::NaiveDate::from_ymd_opt(2026, 7, d)
            .unwrap()
            .and_hms_opt(12, 0, 0)
            .unwrap()
    };
    book.stored_statement_with(
        date(2026, 7, 15),
        Some("2242.12"),
        Some("USD"),
        "stored",
        Some(day(1)),
    )
    .await;
    book.stored_statement_with(date(2026, 7, 15), None, Some("USD"), "stored", Some(day(2)))
        .await;
    let as_of = date(2026, 7, 20);
    assert_eq!(book.summary(as_of).await.balance, some("2242.12"));

    book.stored_statement_with(
        date(2026, 7, 15),
        Some("2300"),
        Some("USD"),
        "stored",
        Some(day(3)),
    )
    .await;
    assert_eq!(book.summary(as_of).await.balance, some("2300"));
}

#[tokio::test]
async fn an_uploaded_statement_does_not_make_a_cycle_for_a_card_without_a_close_day() {
    let book = card(13, 27).await;
    book.set("statement_close_day = NULL").await;
    book.stored_statement(date(2026, 7, 15), Some("1000")).await;

    assert!(book.fresh().await.cycle().is_none());
    assert!(
        statement::summary(&book.app.db, &book.fresh().await, date(2026, 7, 20))
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn the_forecast_carries_the_unpaid_bill_the_new_charges_and_the_cycles_interest() {
    let book = Book::interest(10, Some(26)).await;
    book.set("apr = 12").await;
    book.charge(date(2026, 9, 20), "1200").await;
    book.charge(date(2026, 10, 12), "300").await;

    let summary = book.summary(date(2026, 10, 16)).await;
    // 1,200 unpaid + 300 charged + the interest through the 10 Nov close:
    // 1,200 x 12% / 365 x 6 + (1,500 x 12% / 365 x 25) - rated per day, as the cycle charges it.
    let interest = book
        .cycle_interest(
            date(2026, 10, 10),
            date(2026, 10, 16),
            Some(date(2026, 11, 10)),
        )
        .await
        .unwrap();
    assert_eq!(
        summary.forecast,
        Some(dec("1200") + dec("300") + interest.to_accrue_to)
    );
    assert_eq!(summary.next_due_date, Some(date(2026, 11, 26)));
}

#[tokio::test]
async fn a_bill_paid_in_full_leaves_only_the_new_charges_with_no_interest() {
    let book = Book::interest(10, Some(26)).await;
    book.charge(date(2026, 9, 20), "1200").await;
    book.charge(date(2026, 10, 12), "300").await;
    book.charge(date(2026, 10, 15), "-1200").await;

    let summary = book.summary(date(2026, 10, 16)).await;
    assert_eq!(summary.forecast, some("300"));
}

#[tokio::test]
async fn without_an_apr_the_forecast_adds_no_interest_and_without_a_due_rule_there_is_no_next_due_date()
 {
    let book = Book::interest(10, Some(26)).await;
    book.set("apr = NULL").await;
    book.charge(date(2026, 9, 20), "1200").await;
    book.charge(date(2026, 10, 12), "300").await;

    let summary = book.summary(date(2026, 10, 16)).await;
    assert_eq!(summary.forecast, some("1500"));

    book.set("due_day = NULL").await;
    assert_eq!(book.summary(date(2026, 10, 16)).await.next_due_date, None);
}

#[tokio::test]
async fn the_forecast_without_an_apr_is_unknown_while_a_backdated_entry_waits_for_its_sync() {
    let book = Book::interest(10, Some(26)).await;
    book.set("apr = NULL").await;
    book.charge(date(2026, 9, 20), "1200").await;
    book.sync("pending", Some(date(2026, 10, 12)), false).await;

    assert_eq!(book.summary(date(2026, 10, 16)).await.forecast, None);
}
