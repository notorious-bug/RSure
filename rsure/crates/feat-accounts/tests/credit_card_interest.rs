//! Sure's `test/models/credit_card_test.rb` cases for the interest an open statement cycle accrues,
//! the grace a paid statement gives, and the earlier statement a long due offset keeps open.

mod common;

use common::card_book::{Book, date, dec, some};
use feat_accounts::credit_card_interest::Grace;
use feat_accounts::credit_card_statement::Status;

fn to(book_interest: Option<rust_decimal::Decimal>) -> Option<rust_decimal::Decimal> {
    book_interest
}

#[tokio::test]
async fn cycle_interest_charges_the_daily_rate_the_overview_shows() {
    let book = Book::interest(10, Some(26)).await;
    book.charge(date(2026, 8, 20), "1000").await;
    book.set("apr = 36.5").await;

    // 1,000 over 11 Sep-10 Oct: 1,000 x 30 x 0.1% = 30.00; the 18% APR would give 14.79.
    assert_eq!(
        book.interest_to(date(2026, 9, 10), date(2026, 10, 10))
            .await,
        some("30")
    );
}

#[tokio::test]
async fn cycle_interest_rounds_once_when_the_daily_rate_repeats() {
    let book = Book::interest(10, Some(26)).await;
    book.set("apr = 19.02, day_count_convention = 'actual_360'")
        .await;
    book.charge(date(2026, 8, 20), "100").await;

    // 100 x 30 days x 19.02% / 360 = 1.585 exactly, so 1.59; truncating the daily rate first would
    // leave 1.58499... and round to 1.58.
    assert_eq!(
        book.interest_to(date(2026, 9, 10), date(2026, 10, 10))
            .await,
        some("1.59")
    );
}

#[tokio::test]
async fn cycle_interest_charges_each_days_balance_a_payment_from_the_day_after_it_posts() {
    let book = Book::interest(10, Some(26)).await;
    book.charge(date(2026, 8, 20), "1000").await;
    book.charge(date(2026, 9, 20), "-500").await;

    // 1,000 over 11-20 Sep (the payment day included), 500 over 21 Sep-10 Oct:
    // (1,000 x 10 + 500 x 20) x 0.18 / 365 = 9.863.
    assert_eq!(
        book.interest_to(date(2026, 9, 10), date(2026, 10, 10))
            .await,
        some("9.86")
    );
}

#[tokio::test]
async fn cycle_interest_follows_the_number_of_days_in_each_cycle() {
    let book = Book::interest(31, Some(25)).await;
    book.charge(date(2025, 12, 15), "1000").await;

    assert_eq!(
        book.interest_to(date(2026, 1, 31), date(2026, 2, 28)).await,
        some("13.81")
    );
    assert_eq!(
        book.interest_to(date(2026, 8, 31), date(2026, 9, 30)).await,
        some("14.79")
    );
    assert_eq!(
        book.interest_to(date(2026, 9, 30), date(2026, 10, 31))
            .await,
        some("15.29")
    );
}

#[tokio::test]
async fn cycle_interest_stops_at_the_cycles_close() {
    let book = Book::interest(31, Some(25)).await;
    book.charge(date(2025, 12, 15), "1000").await;

    assert_eq!(
        book.interest_to(date(2026, 8, 31), date(2026, 10, 20))
            .await,
        some("14.79")
    );
}

#[tokio::test]
async fn a_past_cycles_interest_stops_at_the_uploaded_statement_that_closed_it() {
    let cases = [
        (date(2026, 7, 15), "9.86"),
        (date(2026, 7, 10), "8.22"),
        (date(2026, 7, 17), "10.52"),
        (date(2026, 7, 18), "9.21"),
        (date(2026, 7, 9), "7.89"),
        (date(2026, 7, 8), "9.21"),
    ];
    for (next_close, expected) in cases {
        let book = Book::interest(13, Some(27)).await;
        book.set("apr = 12").await;
        book.charge(date(2026, 5, 20), "1000").await;
        book.stored_statement(date(2026, 6, 15), Some("1000")).await;
        book.stored_statement(next_close, Some("1000")).await;

        let interest = book
            .cycle_interest(
                date(2026, 6, 15),
                date(2026, 7, 20),
                Some(date(2026, 8, 13)),
            )
            .await
            .expect("the cycle's interest is known");

        assert_eq!(
            Some(interest.to_as_of),
            some(expected),
            "next statement closing {next_close}"
        );
        assert_eq!(
            Some(interest.to_accrue_to),
            some(expected),
            "the forecast stops at the same close ({next_close})"
        );
    }
}

#[tokio::test]
async fn a_past_cycles_interest_keeps_the_fixed_close_until_the_next_statement_has_closed() {
    let book = Book::interest(13, Some(27)).await;
    book.set("apr = 12").await;
    book.charge(date(2026, 5, 20), "1000").await;
    book.stored_statement(date(2026, 6, 15), Some("1000")).await;
    book.stored_statement(date(2026, 7, 16), Some("1000")).await;

    assert_eq!(
        book.interest_to(date(2026, 6, 15), date(2026, 7, 15)).await,
        some("9.21")
    );
    assert_eq!(
        book.interest_to(date(2026, 6, 15), date(2026, 7, 16)).await,
        some("10.19")
    );
    assert_eq!(
        book.interest_to(date(2026, 6, 15), date(2026, 7, 12)).await,
        some("8.88")
    );
}

#[tokio::test]
async fn a_purchase_accrues_from_the_day_it_posts() {
    let book = Book::interest(31, Some(25)).await;
    book.charge(date(2026, 8, 15), "500").await;
    book.charge(date(2026, 9, 15), "1000").await;

    // 500 x 30 + 1,000 x 16 (15-30 Sep) = 31,000 balance-days.
    assert_eq!(
        book.interest_to(date(2026, 8, 31), date(2026, 9, 30)).await,
        some("15.29")
    );
}

#[tokio::test]
async fn a_day_in_credit_charges_nothing_instead_of_offsetting_other_days() {
    let book = Book::interest(31, Some(25)).await;
    book.charge(date(2026, 8, 15), "1000").await;
    book.charge(date(2026, 9, 28), "-1500").await;

    // 1,000 x 28 days, then two days 500 in credit that count as zero: 13.81, not 13.32.
    assert_eq!(
        book.interest_to(date(2026, 8, 31), date(2026, 9, 30)).await,
        some("13.81")
    );

    // A later charge gives those days records of their own, still in credit.
    book.charge(date(2026, 9, 30), "100").await;
    assert_eq!(
        book.interest_to(date(2026, 8, 31), date(2026, 9, 30)).await,
        some("13.81")
    );
}

#[tokio::test]
async fn new_purchases_accrue_nothing_when_the_last_statement_was_paid_in_full_on_its_due_date() {
    let book = Book::interest(31, Some(25)).await;
    book.charge(date(2026, 8, 15), "1000").await;
    book.charge(date(2026, 9, 5), "200").await;
    book.charge(date(2026, 9, 25), "-1000").await;

    let interest = book
        .cycle_interest(date(2026, 8, 31), date(2026, 9, 30), None)
        .await
        .unwrap();
    assert_eq!(interest.to_as_of, dec("0"));
    assert_eq!(interest.grace, Some(Grace::Grace));
}

#[tokio::test]
async fn a_statement_paid_in_full_a_day_late_leaves_the_whole_cycle_accruing() {
    let book = Book::interest(31, Some(25)).await;
    book.charge(date(2026, 8, 15), "1000").await;
    book.charge(date(2026, 9, 5), "200").await;
    book.charge(date(2026, 9, 26), "-1000").await;

    // 1,000 x 4 + 1,200 x 22 (5-26 Sep) + 200 x 4 = 31,200 balance-days.
    assert_eq!(
        book.interest_to(date(2026, 8, 31), date(2026, 9, 30)).await,
        some("15.39")
    );
}

#[tokio::test]
async fn a_due_day_on_the_close_day_leaves_the_cycle_accruing() {
    let book = Book::interest(28, Some(28)).await;
    book.charge(date(2026, 9, 15), "500").await;
    book.charge(date(2026, 10, 1), "-500").await;

    // Due 28 September, so the 1 October payment is late: 500 x 3 (29 Sep-1 Oct) x 0.18 / 365.
    let summary = book.summary(date(2026, 10, 27)).await;
    assert_eq!(summary.last_due_date, Some(date(2026, 9, 28)));
    assert_eq!(summary.estimated_interest, some("0.74"));
    assert!(!summary.residual_interest);
}

#[tokio::test]
async fn a_cycle_after_a_carried_statement_still_accrues_when_the_next_statement_is_paid_in_full() {
    let book = Book::interest(31, Some(25)).await;
    book.charge(date(2026, 8, 15), "1000").await;
    book.charge(date(2026, 9, 20), "-400").await;
    book.charge(date(2026, 10, 20), "-600").await;

    // August's 1,000 was not paid by 25 September, so the October cycle has no grace even though
    // September's 600 was paid in full on 20 October: 600 x 20 x 0.18 / 365 = 5.92.
    let interest = book
        .cycle_interest(date(2026, 9, 30), date(2026, 10, 31), None)
        .await
        .unwrap();
    assert_eq!(interest.to_as_of, dec("5.92"));
    assert_eq!(interest.grace, Some(Grace::Residual));
}

#[tokio::test]
async fn a_cycle_accrues_nothing_when_the_last_two_statements_were_paid_in_full() {
    let book = Book::interest(31, Some(25)).await;
    book.charge(date(2026, 8, 15), "1000").await;
    book.charge(date(2026, 9, 20), "-1000").await;
    book.charge(date(2026, 9, 22), "600").await;
    book.charge(date(2026, 10, 20), "-600").await;

    assert_eq!(
        book.interest_to(date(2026, 9, 30), date(2026, 10, 31))
            .await,
        some("0")
    );
}

#[tokio::test]
async fn a_cycle_accrues_nothing_when_the_earlier_statement_cannot_be_read() {
    let book = Book::interest(31, Some(25)).await;
    book.charge(date(2026, 7, 15), "1000").await;
    book.charge(date(2026, 8, 20), "-1000").await;
    book.charge(date(2026, 8, 22), "600").await;
    book.charge(date(2026, 9, 20), "-600").await;
    sqlx::query("DELETE FROM balances WHERE account_id = $1 AND date <= '2026-07-31'")
        .bind(book.card.account_id)
        .execute(&*book.app.db)
        .await
        .unwrap();

    // No balance record covers July's close, so that statement is unreadable; August was paid in
    // full by its due date, so the cycle keeps its grace.
    assert_eq!(
        book.interest_to(date(2026, 8, 31), date(2026, 9, 30)).await,
        some("0")
    );
}

#[tokio::test]
async fn the_statement_summary_flags_interest_that_accrues_only_for_an_earlier_carried_statement() {
    let book = Book::interest(31, Some(25)).await;
    book.charge(date(2026, 8, 15), "1000").await;
    book.charge(date(2026, 9, 20), "-400").await;
    book.charge(date(2026, 10, 20), "-600").await;

    let summary = book.summary(date(2026, 10, 30)).await;
    assert_eq!(summary.estimated_interest, some("5.92"));
    assert!(summary.residual_interest);

    // Read before September's statement is paid, August's carried balance still charges the cycle
    // however September is paid.
    let summary = book.summary(date(2026, 10, 10)).await;
    assert!(summary.estimated_interest.unwrap() > dec("0"));
    assert!(summary.residual_interest);
}

#[tokio::test]
async fn the_statement_summary_does_not_flag_a_cycle_in_grace() {
    let book = Book::interest(31, Some(25)).await;
    book.charge(date(2026, 8, 15), "1000").await;
    book.charge(date(2026, 9, 20), "-1000").await;
    book.charge(date(2026, 9, 22), "600").await;
    book.charge(date(2026, 10, 20), "-600").await;

    let summary = book.summary(date(2026, 10, 30)).await;
    assert_eq!(summary.estimated_interest, some("0"));
    assert!(!summary.residual_interest);

    // Before September is paid the cycle accrues, but paying it in full removes that.
    let summary = book.summary(date(2026, 10, 10)).await;
    assert!(summary.estimated_interest.unwrap() > dec("0"));
    assert!(!summary.residual_interest);
}

#[tokio::test]
async fn cycle_interest_is_unknown_without_an_apr() {
    let book = Book::interest(31, Some(25)).await;
    book.set("apr = NULL").await;
    book.charge(date(2026, 8, 15), "1000").await;

    assert_eq!(
        book.interest_to(date(2026, 8, 31), date(2026, 9, 30)).await,
        None
    );
}

#[tokio::test]
async fn cycle_interest_is_unknown_when_the_cycle_holds_an_entry_in_another_currency() {
    let book = Book::interest(31, Some(25)).await;
    book.charge(date(2026, 8, 15), "1000").await;
    book.entry(date(2026, 9, 10), "50", "EUR", "Transaction")
        .await;

    assert_eq!(
        book.interest_to(date(2026, 8, 31), date(2026, 9, 30)).await,
        None
    );
}

#[tokio::test]
async fn cycle_interest_is_unknown_when_an_entry_in_the_cycle_is_newer_than_the_balance_records() {
    let book = Book::interest(31, Some(25)).await;
    book.charge(date(2026, 8, 15), "1000").await;
    sqlx::query("DELETE FROM balances WHERE account_id = $1 AND date > '2026-09-10'")
        .bind(book.card.account_id)
        .execute(&*book.app.db)
        .await
        .unwrap();
    book.entry_without_records(date(2026, 9, 20), "100").await;

    assert_eq!(
        book.interest_to(date(2026, 8, 31), date(2026, 9, 30)).await,
        None
    );
}

#[tokio::test]
async fn an_actual_360_card_divides_the_apr_by_360_days() {
    let book = Book::interest(31, Some(25)).await;
    book.set("day_count_convention = 'actual_360'").await;
    book.charge(date(2026, 8, 15), "1000").await;

    // 1,000 x 30 days x 18% / 360 = 15.00.
    assert_eq!(
        book.interest_to(date(2026, 8, 31), date(2026, 9, 30)).await,
        some("15")
    );
}

#[tokio::test]
async fn a_balance_update_that_lowers_the_balance_counts_from_its_own_day() {
    let book = Book::interest(31, Some(25)).await;
    book.charge(date(2026, 8, 15), "1000").await;
    book.balance_update(date(2026, 9, 11), "400").await;

    // 1,000 x 10 days (1-10 Sep), then 400 x 20 days: 18,000 balance-days x 0.18 / 365 = 8.88.
    assert_eq!(
        book.interest_to(date(2026, 8, 31), date(2026, 9, 30)).await,
        some("8.88")
    );
}

#[tokio::test]
async fn an_unpaid_statements_deadline_stays_the_next_one_after_a_later_close_with_a_long_due_offset()
 {
    let book = Book::interest(10, None).await;
    book.set("due_days_after_close = 45").await;
    book.charge(date(2026, 9, 1), "100").await;

    // The 10 Sep statement is due 25 Oct; the 10 Oct statement is due 24 Nov.
    let as_of = date(2026, 10, 12);
    assert_eq!(book.next_due(as_of).await, Some(date(2026, 10, 25)));

    let summary = book.summary(as_of).await;
    assert_eq!(summary.due_date, Some(date(2026, 10, 25)));
    assert_eq!(summary.last_due_date, Some(date(2026, 11, 24)));
    assert!(
        !summary.residual_interest,
        "September's bill is still within its grace period"
    );
    assert_eq!(summary.earlier_bill_remaining, some("100"));
}

#[tokio::test]
async fn the_earlier_bills_own_amount_is_what_is_due_by_its_deadline() {
    let book = Book::interest(10, None).await;
    book.set("due_days_after_close = 45").await;
    book.charge(date(2026, 9, 1), "100").await;
    book.charge(date(2026, 9, 20), "50").await;
    book.charge(date(2026, 10, 5), "-30").await;

    let summary = book.summary(date(2026, 10, 12)).await;
    assert_eq!(summary.due_date, Some(date(2026, 10, 25)));
    assert_eq!(summary.remaining, some("120"));
    assert_eq!(summary.earlier_bill_remaining, some("70"));
}

#[tokio::test]
async fn a_paid_earlier_statement_gives_way_to_the_last_statements_deadline() {
    let book = Book::interest(10, None).await;
    book.set("due_days_after_close = 45").await;
    book.charge(date(2026, 9, 1), "100").await;
    book.charge(date(2026, 10, 5), "-100").await;
    book.charge(date(2026, 10, 6), "40").await;

    let as_of = date(2026, 10, 12);
    assert_eq!(book.next_due(as_of).await, Some(date(2026, 11, 24)));
    let summary = book.summary(as_of).await;
    assert_eq!(summary.due_date, Some(date(2026, 11, 24)));
    assert_eq!(summary.earlier_bill_remaining, None);
}

#[tokio::test]
async fn an_earlier_statement_unpaid_past_its_deadline_stays_the_next_deadline_and_charges_residual_interest()
 {
    let book = Book::interest(10, None).await;
    book.set("due_days_after_close = 45").await;
    book.charge(date(2026, 9, 1), "100").await;

    let as_of = date(2026, 10, 26);
    assert_eq!(book.next_due(as_of).await, Some(date(2026, 10, 25)));
    let summary = book.summary(as_of).await;
    assert_eq!(summary.due_date, Some(date(2026, 10, 25)));
    assert!(summary.residual_interest);
}

#[tokio::test]
async fn an_earlier_statement_unpaid_past_its_deadline_makes_the_bill_overdue() {
    let book = Book::interest(10, None).await;
    book.set("due_days_after_close = 45").await;
    book.charge(date(2026, 9, 1), "100").await;

    // Due 25 Oct: still payable that day, overdue from the next.
    let on_due_date = book.summary(date(2026, 10, 25)).await;
    assert_eq!(on_due_date.status, Some(Status::Unpaid));

    let day_after = book.summary(date(2026, 10, 26)).await;
    assert_eq!(day_after.due_date, Some(date(2026, 10, 25)));
    assert_eq!(day_after.last_due_date, Some(date(2026, 11, 24)));
    assert_eq!(day_after.status, Some(Status::Overdue));
}

#[tokio::test]
async fn an_earlier_statement_unpaid_past_its_deadline_stays_overdue_after_the_following_close() {
    let book = Book::interest(10, None).await;
    book.set("due_days_after_close = 45").await;
    book.charge(date(2026, 9, 1), "100").await;

    for (as_of, deadline) in [
        (date(2026, 11, 9), date(2026, 10, 25)),
        (date(2026, 11, 10), date(2026, 10, 25)),
        (date(2026, 12, 10), date(2026, 11, 24)),
    ] {
        assert_eq!(
            book.next_due(as_of).await,
            Some(deadline),
            "deadline on {as_of}"
        );
        let summary = book.summary(as_of).await;
        assert_eq!(summary.due_date, Some(deadline), "due date on {as_of}");
        assert_eq!(summary.status, Some(Status::Overdue), "status on {as_of}");
        assert_eq!(
            summary.earlier_bill_remaining,
            some("100"),
            "earlier bill on {as_of}"
        );
    }
}

#[tokio::test]
async fn an_overdue_earlier_statement_decides_the_status_when_the_latest_one_is_covered() {
    let book = Book::interest(10, None).await;
    book.set("due_days_after_close = 45").await;
    book.stored_statement(date(2026, 9, 10), Some("1000")).await;
    book.stored_statement(date(2026, 10, 10), Some("100")).await;
    book.charge(date(2026, 10, 20), "-200").await;

    let summary = book.summary(date(2026, 10, 26)).await;

    assert_eq!(summary.earlier_bill_remaining, some("800"));
    assert_eq!(summary.due_date, Some(date(2026, 10, 25)));
    assert_eq!(summary.status, Some(Status::Overdue));

    // Before the earlier bill's deadline it is partly paid.
    let before = book.summary(date(2026, 10, 24)).await;
    assert_eq!(before.earlier_bill_remaining, some("800"));
    assert_eq!(before.status, Some(Status::Partial));
}

#[tokio::test]
async fn an_earlier_bill_whose_payments_cannot_be_read_is_held_with_its_amount_unknown() {
    let book = Book::interest(10, None).await;
    book.set("due_days_after_close = 45").await;
    book.stored_statement(date(2026, 9, 10), Some("1000")).await;
    book.stored_statement(date(2026, 10, 10), Some("100")).await;
    book.entry(date(2026, 9, 20), "-1", "EUR", "Transaction")
        .await;
    book.charge(date(2026, 10, 20), "-200").await;

    let summary = book.summary(date(2026, 10, 26)).await;

    assert_eq!(summary.due_date, Some(date(2026, 10, 25)));
    assert_eq!(summary.remaining, some("0"));
    assert!(summary.earlier_bill);
    assert_eq!(summary.earlier_bill_remaining, None);
    assert!(summary.earlier_bill_unknown());
}

#[tokio::test]
async fn an_earlier_bill_whose_balance_cannot_be_added_up_keeps_its_deadline_until_it_passes() {
    let book = Book::interest(10, None).await;
    book.set("due_days_after_close = 45").await;
    book.charge(date(2026, 8, 31), "100").await;
    book.entry(date(2026, 9, 10), "110", "EUR", "Transaction")
        .await;

    let as_of = date(2026, 10, 25);
    assert_eq!(book.next_due(as_of).await, Some(date(2026, 10, 25)));
    let summary = book.summary(as_of).await;
    assert_eq!(summary.due_date, Some(date(2026, 10, 25)));
    assert!(summary.earlier_bill);
    assert_eq!(summary.earlier_bill_remaining, None);
    assert!(summary.earlier_bill_unknown());
    assert_eq!(summary.status, None);

    // Once its deadline has passed nothing says a bill is left unpaid, so it gives way.
    let after = date(2026, 10, 26);
    assert_eq!(book.next_due(after).await, Some(date(2026, 11, 24)));
    let summary = book.summary(after).await;
    assert_eq!(summary.due_date, Some(date(2026, 11, 24)));
    assert!(!summary.earlier_bill);
    assert!(
        !summary.residual_interest,
        "a statement that cannot be read is not counted as carried"
    );
}

#[tokio::test]
async fn an_earlier_bill_with_a_printed_balance_keeps_its_amount_beside_a_foreign_charge() {
    let book = Book::interest(10, None).await;
    book.set("due_days_after_close = 45").await;
    book.charge(date(2026, 8, 31), "100").await;
    book.entry(date(2026, 9, 10), "110", "EUR", "Transaction")
        .await;
    book.stored_statement(date(2026, 9, 10), Some("210")).await;

    let summary = book.summary(date(2026, 10, 26)).await;
    assert_eq!(summary.earlier_bill_remaining, some("210"));
    assert_eq!(summary.status, Some(Status::Overdue));
}

#[tokio::test]
async fn with_a_60_day_offset_the_oldest_unpaid_statement_sets_the_deadline() {
    let book = Book::interest(10, None).await;
    book.set("due_days_after_close = 60").await;
    book.charge(date(2026, 8, 1), "100").await;

    // The 10 Aug statement is due 9 Oct; the 10 Sep one 9 Nov; the 10 Oct one 9 Dec.
    let as_of = date(2026, 10, 12);
    assert_eq!(book.next_due(as_of).await, Some(date(2026, 10, 9)));
    let summary = book.summary(as_of).await;
    assert_eq!(summary.due_date, Some(date(2026, 10, 9)));
    assert_eq!(summary.status, Some(Status::Overdue));
    assert!(summary.residual_interest);
}

#[tokio::test]
async fn without_a_due_day_a_payment_after_the_cycle_closed_does_not_restore_its_grace() {
    let book = Book::interest(31, None).await;
    book.set("due_day = NULL").await;
    book.charge(date(2026, 8, 15), "1000").await;
    book.charge(date(2026, 10, 5), "-1000").await;

    // With no due date the payments up to the end of the cycle decide: this one came after it.
    let interest = book
        .cycle_interest(date(2026, 8, 31), date(2026, 9, 30), None)
        .await
        .unwrap();
    assert_eq!(interest.grace, Some(Grace::Accruing));
}

#[tokio::test]
async fn a_manual_card_with_no_entry_by_the_close_owed_nothing_at_it() {
    let book = Book::interest(10, Some(26)).await;

    let summary = book.summary(date(2026, 10, 16)).await;
    assert_eq!(summary.balance, some("0"));
    assert_eq!(summary.status, Some(Status::NoBalance));
}

#[tokio::test]
async fn cycle_interest_is_unknown_while_a_backdated_entry_waits_for_its_sync() {
    let book = Book::interest(31, Some(25)).await;
    book.charge(date(2026, 8, 15), "1000").await;
    assert_eq!(
        book.interest_to(date(2026, 8, 31), date(2026, 9, 30)).await,
        some("14.79")
    );

    book.sync("pending", Some(date(2026, 9, 5)), false).await;

    assert_eq!(
        book.interest_to(date(2026, 8, 31), date(2026, 9, 30)).await,
        None
    );
    assert!(book.summary(date(2026, 9, 30)).await.interest_awaiting_sync);
}

#[tokio::test]
async fn cycle_interest_stays_known_while_a_sync_covers_only_days_after_the_cycles_last_day() {
    let book = Book::interest(31, Some(25)).await;
    book.charge(date(2026, 8, 15), "1000").await;
    book.sync("pending", Some(date(2026, 10, 2)), false).await;

    assert_eq!(
        book.interest_to(date(2026, 8, 31), date(2026, 9, 30)).await,
        some("14.79")
    );
}

#[tokio::test]
async fn cycle_interest_is_unknown_while_a_sync_starts_on_the_last_day_or_rebuilds_every_day() {
    let book = Book::interest(31, Some(25)).await;
    book.charge(date(2026, 8, 15), "1000").await;
    book.sync("syncing", Some(date(2026, 9, 30)), false).await;
    assert_eq!(
        book.interest_to(date(2026, 8, 31), date(2026, 9, 30)).await,
        None
    );

    let other = Book::interest(31, Some(25)).await;
    other.charge(date(2026, 8, 15), "1000").await;
    other.sync("pending", None, false).await;
    assert_eq!(
        other
            .interest_to(date(2026, 8, 31), date(2026, 9, 30))
            .await,
        None
    );
}

#[tokio::test]
async fn cycle_interest_ignores_a_sync_once_a_newer_one_has_completed_over_its_days() {
    let book = Book::interest(31, Some(25)).await;
    book.charge(date(2026, 8, 15), "1000").await;
    book.sync("failed", Some(date(2026, 9, 5)), false).await;
    assert_eq!(
        book.interest_to(date(2026, 8, 31), date(2026, 9, 30)).await,
        None
    );

    // A later sync that rebuilt from an earlier day covers it.
    book.sync("completed", Some(date(2026, 9, 1)), false).await;
    assert_eq!(
        book.interest_to(date(2026, 8, 31), date(2026, 9, 30)).await,
        some("14.79")
    );
}

#[tokio::test]
async fn cycle_interest_stays_unknown_when_a_newer_sync_rebuilt_only_later_days() {
    let book = Book::interest(31, Some(25)).await;
    book.charge(date(2026, 8, 15), "1000").await;
    book.sync("failed", Some(date(2026, 9, 5)), false).await;
    book.sync("completed", Some(date(2026, 9, 20)), false).await;

    assert_eq!(
        book.interest_to(date(2026, 8, 31), date(2026, 9, 30)).await,
        None
    );
}

#[tokio::test]
async fn the_unused_decimal_helper_keeps_its_meaning() {
    assert_eq!(to(some("1")), Some(dec("1")));
}
