//! Sure's `test/models/credit_card_test.rb` statement-ledger cases: what was owed at the last close,
//! what has been charged since, the payments that settled the bill, the summary the Overview tab
//! reads, and the interest estimate. The date rules are in `credit_card_model.rs`.

mod common;

use common::card_book::{Book, date, dec, some};
use feat_accounts::credit_card_statement::{self as statement, Card, Status};
use uuid::Uuid;

#[tokio::test]
async fn the_amount_the_next_payment_is_made_on_is_the_statement_already_closed() {
    let book = Book::new(10, 26, Some("100"), "USD", date(2026, 10, 16)).await;
    let as_of = date(2026, 10, 16);

    book.charge(date(2026, 9, 20), "300").await;
    book.charge(date(2026, 10, 12), "40").await;
    book.charge(date(2026, 10, 14), "60").await;

    // The 300 statement is due on the 26th of this month, which is the payment the cardholder is
    // being asked about. The 40 and 60 land on the statement that closes on the 10th of November.
    assert_eq!(book.last_close_balance(as_of).await, some("300"));
    assert_eq!(book.summary(as_of).await.accrued, some("100"));
}

#[tokio::test]
async fn a_partly_paid_statement_keeps_its_due_date_until_it_is_paid_in_full() {
    let book = Book::new(10, 26, Some("100"), "USD", date(2026, 10, 27)).await;
    book.charge(date(2026, 9, 20), "300").await;
    book.charge(date(2026, 10, 20), "-100").await;

    let as_of = date(2026, 10, 27);
    assert_eq!(
        statement::next_payment_due_date(&book.app.db, &book.card, as_of)
            .await
            .unwrap(),
        Some(date(2026, 10, 26))
    );
    assert_eq!(
        statement::days_until_due(&book.app.db, &book.card, as_of)
            .await
            .unwrap(),
        Some(-1)
    );
}

#[tokio::test]
async fn an_unpaid_passed_due_date_stays_overdue_rather_than_giving_way() {
    let book = Book::new(10, 26, Some("100"), "USD", date(2026, 10, 27)).await;
    book.charge(date(2026, 9, 20), "300").await;

    // The statement that closed on 10 October came to $300 and nothing has paid it: the 26th
    // passing does not make the debt go away.
    let as_of = date(2026, 10, 27);
    assert_eq!(
        statement::next_payment_due_date(&book.app.db, &book.card, as_of)
            .await
            .unwrap(),
        Some(date(2026, 10, 26))
    );
    assert_eq!(
        statement::days_until_due(&book.app.db, &book.card, as_of)
            .await
            .unwrap(),
        Some(-1)
    );
}

#[tokio::test]
async fn a_settled_statement_gives_way_to_the_following_one_once_its_due_date_passes() {
    let book = Book::new(10, 26, Some("100"), "USD", date(2026, 10, 27)).await;
    book.charge(date(2026, 9, 20), "300").await;
    // Paid after the statement closed but before it fell due.
    book.charge(date(2026, 10, 20), "-300").await;

    let as_of = date(2026, 10, 27);
    assert_eq!(
        statement::next_payment_due_date(&book.app.db, &book.card, as_of)
            .await
            .unwrap(),
        Some(date(2026, 11, 26))
    );
    assert_eq!(
        statement::days_until_due(&book.app.db, &book.card, as_of)
            .await
            .unwrap(),
        Some(30)
    );
}

#[tokio::test]
async fn the_last_statement_balance_is_everything_owed_through_the_close() {
    let as_of = date(2026, 10, 16);
    let book = Book::new(25, 5, Some("100"), "USD", as_of).await;

    // The statement that closed on 25 September bills the debt carried in plus this cycle's
    // activity: $1,999 from before the window, $100 charged in it, less the $40 paid in it.
    book.charge(date(2026, 9, 10), "100").await;
    book.charge(date(2026, 8, 20), "999").await;
    book.charge(date(2026, 8, 25), "1000").await;
    book.charge(date(2026, 9, 20), "-40").await;
    // Charges after the close belong to the statement still building, not this one.
    book.charge(date(2026, 9, 26), "500").await;

    assert_eq!(book.last_close_balance(as_of).await, some("2059"));
    assert_eq!(
        statement::summary(&book.app.db, &book.card, as_of)
            .await
            .unwrap()
            .unwrap()
            .remaining,
        some("2059")
    );
}

#[tokio::test]
async fn the_balance_since_the_last_close_counts_only_what_has_been_charged_since() {
    let as_of = date(2026, 10, 16);
    let book = Book::new(25, 5, Some("100"), "USD", as_of).await;

    book.charge(date(2026, 9, 10), "100").await;
    book.charge(date(2026, 9, 26), "500").await;
    book.charge(date(2026, 10, 3), "20").await;

    let summary = book.summary(as_of).await;
    assert_eq!(summary.accrued, some("520"));
    assert_eq!(summary.balance, some("100"));
}

#[tokio::test]
async fn a_charge_on_the_close_day_lands_on_the_statement_that_closes_that_day() {
    let as_of = date(2026, 10, 16);
    let book = Book::new(25, 5, Some("100"), "USD", as_of).await;

    book.charge(date(2026, 9, 25), "70").await;

    let summary = book.summary(as_of).await;
    assert_eq!(summary.balance, some("70"));
    assert_eq!(summary.accrued, some("0"));
}

#[tokio::test]
async fn a_card_with_no_entries_in_the_window_has_a_zero_statement_not_an_unknown_one() {
    let as_of = date(2026, 10, 16);
    let book = Book::new(25, 5, Some("100"), "USD", as_of).await;

    let summary = book.summary(as_of).await;
    assert_eq!(summary.balance, some("0"));
    assert_eq!(summary.accrued, some("0"));
}

#[tokio::test]
async fn pending_entries_and_split_parents_stay_out_of_the_statement_as_they_do_of_the_balance() {
    let as_of = date(2026, 10, 16);
    let book = Book::new(25, 5, Some("100"), "USD", as_of).await;

    book.charge(date(2026, 9, 10), "100").await;

    let pending = book.charge(date(2026, 9, 11), "500").await;
    sqlx::query(
        "UPDATE transactions SET extra = '{\"plaid\": {\"pending\": true}}' \
         WHERE id = (SELECT entryable_id FROM entries WHERE id = $1)",
    )
    .bind(pending)
    .execute(&*book.app.db)
    .await
    .unwrap();

    // A split parent is replaced by its children, so the 300 stays in the statement once and the
    // parent row itself never counts.
    let parent = book.charge(date(2026, 9, 12), "300").await;
    for portion in ["200", "100"] {
        let transaction = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO transactions (id, created_at, updated_at) VALUES ($1, now(), now())",
        )
        .bind(transaction)
        .execute(&*book.app.db)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO entries (id, account_id, amount, currency, date, name, entryable_type, \
                 entryable_id, parent_entry_id, created_at, updated_at) \
             VALUES ($1, $2, $3, 'USD', $4, 'Split portion', 'Transaction', $5, $6, now(), now())",
        )
        .bind(Uuid::new_v4())
        .bind(book.card.account_id)
        .bind(dec(portion))
        .bind(date(2026, 9, 12))
        .bind(transaction)
        .bind(parent)
        .execute(&*book.app.db)
        .await
        .unwrap();
    }
    book.materialize().await;

    assert_eq!(book.last_close_balance(as_of).await, some("400"));
}

#[tokio::test]
async fn a_balance_update_after_an_unknown_closed_balance_does_not_invent_an_adjustment_from_mixed_currencies()
 {
    let as_of = date(2026, 10, 16);
    let book = Book::new(25, 5, Some("100"), "USD", as_of).await;

    book.entry(date(2026, 9, 11), "100", "EUR", "Transaction")
        .await;
    book.charge(date(2026, 10, 1), "50").await;
    book.balance_update(date(2026, 10, 10), "200").await;

    let summary = book.summary(as_of).await;
    assert_eq!(summary.balance, None);
    assert_eq!(summary.charges, some("50"));
    assert_eq!(summary.adjustments, some("0"));
    assert_eq!(summary.accrued, some("50"));
}

#[tokio::test]
async fn a_card_with_entries_in_another_currency_reports_no_statement_rather_than_a_wrong_one() {
    let as_of = date(2026, 10, 16);
    let book = Book::new(25, 5, Some("100"), "USD", as_of).await;

    book.charge(date(2026, 9, 10), "100").await;
    let foreign = book
        .entry(date(2026, 9, 11), "500", "EUR", "Transaction")
        .await;

    let summary = book.summary(as_of).await;
    assert_eq!(summary.balance, None);
    assert_eq!(summary.accrued, some("0"));

    sqlx::query("DELETE FROM entries WHERE id = $1")
        .bind(foreign)
        .execute(&*book.app.db)
        .await
        .unwrap();
    book.materialize().await;
    assert_eq!(book.last_close_balance(as_of).await, some("100"));
}

#[tokio::test]
async fn an_entry_with_no_currency_reports_no_statement_rather_than_a_partial_one() {
    let as_of = date(2026, 10, 16);
    let book = Book::new(25, 5, Some("100"), "USD", as_of).await;

    book.charge(date(2026, 9, 10), "100").await;
    let before_close = book.charge(date(2026, 9, 11), "500").await;
    let after_close = book.charge(date(2026, 9, 26), "250").await;
    sqlx::query("UPDATE entries SET currency = NULL WHERE id = ANY($1)")
        .bind(vec![before_close, after_close])
        .execute(&*book.app.db)
        .await
        .unwrap();

    // An entry with no currency is one we cannot add up. Without the refusal it would drop out of
    // the sum and the Overview would quote a partial total as the whole statement.
    let summary = book.summary(as_of).await;
    assert_eq!(summary.balance, None);
    assert_eq!(summary.accrued, None);
}

#[tokio::test]
async fn the_minimum_payment_shortfall_reads_against_the_last_statement() {
    let as_of = date(2026, 10, 16);
    let book = Book::new(25, 5, Some("100"), "USD", as_of).await;

    book.charge(date(2026, 9, 10), "250").await;
    assert!(
        statement::minimum_payment_shortfall(&book.app.db, &book.card, as_of)
            .await
            .unwrap()
    );

    book.set_minimum(Some("500")).await;
    let card = Card::load(&book.app.db, book.card.account_id, book.card.family_id)
        .await
        .unwrap()
        .unwrap();
    assert!(
        !statement::minimum_payment_shortfall(&book.app.db, &card, as_of)
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn a_card_with_no_minimum_payment_recorded_is_not_in_shortfall() {
    let as_of = date(2026, 10, 16);
    let book = Book::new(25, 5, None, "USD", as_of).await;

    book.charge(date(2026, 9, 10), "250").await;

    assert!(
        !statement::minimum_payment_shortfall(&book.app.db, &book.card, as_of)
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn a_balance_update_before_the_close_replaces_the_running_total_instead_of_adding_to_it() {
    let as_of = date(2026, 10, 16);
    let book = Book::new(16, 6, Some("100"), "USD", as_of).await;

    book.balance_update(date(2025, 1, 1), "200").await;
    book.charge(date(2026, 9, 1), "600").await;
    book.balance_update(date(2026, 10, 1), "800").await;

    // The 800 already includes the 600 charged, so counting both would show 1,400 against 800.
    let summary = book.summary(as_of).await;
    assert_eq!(summary.balance, some("800"));
    assert_eq!(summary.accrued, some("0"));
}

#[tokio::test]
async fn a_balance_update_inside_the_open_cycle_is_its_own_adjustment_not_a_second_copy_of_the_charges()
 {
    let as_of = date(2026, 10, 30);
    let book = Book::new(16, 6, Some("100"), "USD", as_of).await;

    book.charge(date(2026, 10, 1), "800").await;
    book.charge(date(2026, 10, 20), "100").await;
    book.balance_update(date(2026, 10, 25), "1000").await;

    let summary = book.summary(as_of).await;
    assert_eq!(summary.balance, some("800"));
    assert_eq!(summary.remaining, some("800"));
    assert_eq!(summary.charges, some("100"));
    assert_eq!(summary.credits, some("0"));
    assert_eq!(summary.adjustments, some("100"));
    assert_eq!(summary.accrued, some("200"));
    assert_eq!(
        dec("1000"),
        summary.remaining.unwrap() + summary.accrued.unwrap()
    );
}

#[tokio::test]
async fn a_balance_update_and_a_payment_inside_the_open_cycle_still_add_up_to_the_debt() {
    let as_of = date(2026, 10, 30);
    let book = Book::new(16, 6, Some("100"), "USD", as_of).await;

    book.charge(date(2026, 10, 1), "800").await;
    book.charge(date(2026, 10, 20), "300").await;
    book.balance_update(date(2026, 10, 25), "1000").await;
    book.charge(date(2026, 10, 28), "-200").await;

    // The update drops the open cycle by 100 against what was charged. The payment settles the
    // closed bill first, so none of it reduces the open cycle.
    let summary = book.summary(as_of).await;
    assert_eq!(summary.balance, some("800"));
    assert_eq!(summary.remaining, some("600"));
    assert_eq!(summary.charges, some("300"));
    assert_eq!(summary.credits, some("-200"));
    assert_eq!(summary.adjustments, some("-100"));
    assert_eq!(summary.accrued, some("200"));
    assert_eq!(
        dec("800"),
        summary.remaining.unwrap() + summary.accrued.unwrap()
    );
}

#[tokio::test]
async fn an_opening_anchor_and_reconciliations_before_the_close_do_not_inflate_the_closed_statement()
 {
    let as_of = date(2026, 10, 16);
    let book = Book::new(16, 6, Some("100"), "USD", as_of).await;

    book.balance_update(date(2024, 4, 16), "100").await;
    book.charge(date(2026, 9, 1), "2789.51").await;
    book.balance_update(date(2026, 10, 12), "2892.54").await;

    let summary = book.summary(as_of).await;
    assert_eq!(summary.balance, some("2892.54"));
    assert_eq!(summary.accrued, some("0"));
}

#[tokio::test]
async fn the_statement_summary_reports_the_remaining_amount_and_partial_status() {
    let as_of = date(2026, 10, 16);
    let book = Book::new(10, 26, Some("100"), "USD", as_of).await;
    book.charge(date(2026, 9, 20), "300").await;
    book.charge(date(2026, 10, 12), "-100").await;

    let summary = book.summary(as_of).await;

    assert_eq!(summary.balance, some("300"));
    assert_eq!(summary.remaining, some("200"));
    assert_eq!(summary.charges, some("0"));
    assert_eq!(summary.credits, some("-100"));
    // The payment settles part of the closed bill, not the open cycle.
    assert_eq!(summary.accrued, some("0"));
    assert_eq!(summary.due_date, Some(date(2026, 10, 26)));
    assert_eq!(summary.last_due_date, Some(date(2026, 10, 26)));
    assert_eq!(summary.status, Some(Status::Partial));
}

#[tokio::test]
async fn post_close_payments_settle_the_closed_bill_first_and_only_the_surplus_reduces_new_charges()
{
    let as_of = date(2026, 10, 30);
    let book = Book::new(16, 6, Some("100"), "USD", as_of).await;
    book.charge(date(2026, 10, 1), "800").await;
    book.charge(date(2026, 10, 20), "300").await;
    book.charge(date(2026, 10, 25), "-1000").await;

    let summary = book.summary(as_of).await;

    assert_eq!(summary.balance, some("800"));
    assert_eq!(summary.remaining, some("0"));
    assert_eq!(summary.status, Some(Status::Paid));
    assert_eq!(summary.accrued, some("100"));
    assert_eq!(
        statement::summary(&book.app.db, &book.card, as_of)
            .await
            .unwrap()
            .unwrap()
            .accrued,
        some("100")
    );
}

#[tokio::test]
async fn the_payments_applied_line_is_only_the_surplus_that_reduced_the_open_cycle() {
    let as_of = date(2026, 10, 30);
    let book = Book::new(16, 6, Some("100"), "USD", as_of).await;
    book.charge(date(2026, 10, 1), "800").await;
    book.charge(date(2026, 10, 20), "300").await;
    book.charge(date(2026, 10, 25), "-1000").await;

    let summary = book.summary(as_of).await;

    assert_eq!(summary.payments_applied, some("200"));
    assert_eq!(summary.accrued, some("100"));
}

#[tokio::test]
async fn the_statement_summary_marks_a_settled_statement_as_paid_and_moves_to_the_next_due_date() {
    let as_of = date(2026, 10, 27);
    let book = Book::new(10, 26, Some("100"), "USD", as_of).await;
    book.charge(date(2026, 9, 20), "300").await;
    book.charge(date(2026, 10, 20), "-300").await;

    let summary = book.summary(as_of).await;

    assert_eq!(summary.remaining, some("0"));
    assert_eq!(summary.status, Some(Status::Paid));
    assert_eq!(summary.due_date, Some(date(2026, 11, 26)));
    assert_eq!(summary.last_due_date, Some(date(2026, 10, 26)));
}

#[tokio::test]
async fn the_statement_summary_keeps_an_unpaid_passed_bill_overdue() {
    let as_of = date(2026, 10, 27);
    let book = Book::new(10, 26, Some("100"), "USD", as_of).await;
    book.charge(date(2026, 9, 20), "300").await;

    let summary = book.summary(as_of).await;

    assert_eq!(summary.remaining, some("300"));
    assert_eq!(summary.status, Some(Status::Overdue));
    assert_eq!(summary.due_date, Some(date(2026, 10, 26)));
}

#[tokio::test]
async fn a_closed_statement_that_is_a_credit_stays_a_credit_rather_than_being_shown_as_zero() {
    let as_of = date(2026, 10, 16);
    let book = Book::new(10, 26, Some("100"), "USD", as_of).await;
    book.charge(date(2026, 9, 20), "-100").await;

    let summary = book.summary(as_of).await;

    assert_eq!(summary.balance, some("-100"));
    assert_eq!(summary.remaining, some("-100"));
    assert_eq!(summary.accrued, some("0"));
    assert_eq!(summary.status, Some(Status::NoBalance));
}

#[tokio::test]
async fn the_statement_summary_reports_no_balance_when_the_statement_is_zero() {
    let as_of = date(2026, 10, 16);
    let book = Book::new(10, 26, Some("100"), "USD", as_of).await;

    let summary = book.summary(as_of).await;

    assert_eq!(summary.balance, some("0"));
    assert_eq!(summary.remaining, some("0"));
    assert_eq!(summary.status, Some(Status::NoBalance));
}

#[tokio::test]
async fn the_statement_summary_surfaces_an_overdue_open_payment_instead_of_the_stale_hint() {
    let as_of = date(2026, 10, 16);
    let book = Book::new(10, 26, Some("100"), "USD", as_of).await;
    // The series' hint is 45 days old and has passed; its open occurrence is a later one.
    let stale = date(2026, 9, 1);
    let open_due = date(2026, 9, 20);
    let series = book.scheduled_series(stale, &[open_due]).await;

    let summary = book.summary(as_of).await;
    let scheduled = summary
        .scheduled_payment
        .expect("the open payment is surfaced");

    assert_eq!(scheduled.series_id, series);
    assert_eq!(scheduled.due_date, open_due);
    assert!(scheduled.due_date > stale);
    assert!(scheduled.due_date < as_of);
}

#[tokio::test]
async fn the_statement_summary_shows_the_interest_the_open_cycle_has_accrued_so_far() {
    let as_of = date(2026, 10, 16);
    let book = Book::new(10, 26, Some("100"), "USD", as_of).await;
    book.set_apr(Some("12")).await;
    book.charge(date(2026, 9, 20), "1200").await;

    let summary = book.summary(as_of).await;

    // Six days of the cycle (the 11th to the 16th) at 1200 * 12% / 365 a day.
    assert_eq!(summary.estimated_interest, some("2.37"));
    assert!(!summary.residual_interest);
}

#[tokio::test]
async fn the_daily_rate_divides_the_apr_by_the_cards_interest_basis_days() {
    let as_of = date(2026, 10, 16);
    let book = Book::new(10, 26, Some("100"), "USD", as_of).await;
    book.set_apr(Some("36.5")).await;
    assert_eq!(book.summary(as_of).await.daily_rate, some("0.1"));

    sqlx::query("UPDATE credit_cards SET day_count_convention = 'actual_360' WHERE id = (SELECT accountable_id FROM accounts WHERE id = $1)")
        .bind(book.card.account_id)
        .execute(&*book.app.db)
        .await
        .unwrap();
    book.set_apr(Some("36")).await;
    assert_eq!(book.summary(as_of).await.daily_rate, some("0.1"));
}

#[tokio::test]
async fn cycle_interest_rounds_to_the_account_currency_precision() {
    let as_of = date(2026, 10, 16);
    let book = Book::new(10, 26, Some("100"), "KWD", as_of).await;
    book.set_apr(Some("12")).await;
    book.charge(date(2026, 9, 20), "0.40").await;

    let summary = book.summary(as_of).await;

    // 6 days * 0.40 * 12% / 365, rounded to the dinar's three places.
    assert_eq!(summary.estimated_interest, some("0.001"));
}

#[tokio::test]
async fn the_statement_summary_reports_no_interest_on_a_zero_balance() {
    let as_of = date(2026, 10, 16);
    let book = Book::new(10, 26, Some("100"), "USD", as_of).await;
    book.set_apr(Some("12")).await;

    let summary = book.summary(as_of).await;

    assert_eq!(summary.estimated_interest, some("0"));
}

#[tokio::test]
async fn the_statement_summary_has_no_interest_estimate_without_an_apr() {
    let as_of = date(2026, 10, 16);
    let book = Book::new(10, 26, Some("100"), "USD", as_of).await;
    book.set_apr(None).await;
    book.charge(date(2026, 9, 20), "1200").await;

    let summary = book.summary(as_of).await;

    assert_eq!(summary.estimated_interest, None);
    assert_eq!(summary.daily_rate, None);
}

#[tokio::test]
async fn the_statement_summary_refuses_a_remaining_amount_it_cannot_total() {
    let as_of = date(2026, 10, 16);
    let book = Book::new(10, 26, Some("100"), "USD", as_of).await;
    book.charge(date(2026, 9, 20), "300").await;
    let foreign = book
        .entry(date(2026, 10, 12), "-100", "EUR", "Transaction")
        .await;

    let summary = book.summary(as_of).await;

    assert_eq!(summary.remaining, None);
    assert_eq!(summary.status, None);
    assert_eq!(summary.charges, None);
    assert_eq!(summary.credits, None);
    assert_eq!(summary.accrued, None);
    let still_there: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM entries WHERE id = $1)")
            .bind(foreign)
            .fetch_one(&*book.app.db)
            .await
            .unwrap();
    assert!(still_there);
}
