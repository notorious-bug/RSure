//! Sure's `test/models/credit_card_test.rb` statement-ledger cases: what was owed at the last close,
//! what has been charged since, the payments that settled the bill, the summary the Overview tab
//! reads, and the interest estimate. The date rules are in `credit_card_model.rs`.

mod common;

use chrono::NaiveDate;
use common::SignedIn;
use engine_balances::calc::Strategy;
use engine_balances::materializer::Materializer;
use feat_accounts::credit_card_statement::{self as statement, Card, Status, Summary};
use kernel::test_support::identify;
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

/// A card with its own account in the fixture family, and the entries and balance records a test
/// adds to it. Sure's `statement_card` helper, with `today` as the family's date for the balances.
struct Book {
    app: SignedIn,
    card: Card,
    today: NaiveDate,
}

impl Book {
    async fn new(
        close: u32,
        due: u32,
        minimum: Option<&str>,
        currency: &str,
        today: NaiveDate,
    ) -> Self {
        let app = SignedIn::new().await;
        let family = common::family_id();
        let card_id = Uuid::new_v4();
        let account = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO credit_cards (id, statement_close_day, due_day, minimum_payment, apr, \
                 available_credit, created_at, updated_at) \
             VALUES ($1, $2, $3, $4, 18.99, 5000, now(), now())",
        )
        .bind(card_id)
        .bind(close as i32)
        .bind(due as i32)
        .bind(minimum.map(dec))
        .execute(&*app.db)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO accounts (id, family_id, owner_id, accountable_id, accountable_type, name, \
                 currency, balance, cash_balance, status, created_at, updated_at) \
             VALUES ($1, $2, (SELECT id FROM users WHERE family_id = $2 ORDER BY created_at LIMIT 1), \
                 $3, 'CreditCard', 'Statement Cycle Card', $4, 0, 0, 'active', now(), now())",
        )
        .bind(account)
        .bind(family)
        .bind(card_id)
        .bind(currency)
        .execute(&*app.db)
        .await
        .unwrap();
        let card = Card::load(&app.db, account, family).await.unwrap().unwrap();
        Self { app, card, today }
    }

    /// The card's apr, when the test wants one other than the 18.99 the card is built with.
    async fn set_apr(&self, apr: Option<&str>) {
        sqlx::query(
            "UPDATE credit_cards SET apr = $2 WHERE id = (SELECT accountable_id FROM accounts WHERE id = $1)",
        )
        .bind(self.card.account_id)
        .bind(apr.map(dec))
        .execute(&*self.app.db)
        .await
        .unwrap();
    }

    async fn set_minimum(&self, minimum: Option<&str>) {
        sqlx::query(
            "UPDATE credit_cards SET minimum_payment = $2 WHERE id = (SELECT accountable_id FROM accounts WHERE id = $1)",
        )
        .bind(self.card.account_id)
        .bind(minimum.map(dec))
        .execute(&*self.app.db)
        .await
        .unwrap();
    }

    /// Sure's `charge`: a transaction on the card (positive is a charge, negative a payment),
    /// then the balance records are rebuilt. Returns the entry's id.
    async fn charge(&self, on: NaiveDate, amount: &str) -> Uuid {
        self.entry(on, amount, &self.card.currency, "Transaction")
            .await
    }

    /// An entry in any currency, added without rebuilding the balances.
    async fn entry(&self, on: NaiveDate, amount: &str, currency: &str, kind: &str) -> Uuid {
        let entryable_id = Uuid::new_v4();
        if kind == "Transaction" {
            sqlx::query(
                "INSERT INTO transactions (id, created_at, updated_at) VALUES ($1, now(), now())",
            )
            .bind(entryable_id)
            .execute(&*self.app.db)
            .await
            .unwrap();
        } else {
            sqlx::query("INSERT INTO valuations (id, kind, created_at, updated_at) VALUES ($1, 'reconciliation', now(), now())")
                .bind(entryable_id)
                .execute(&*self.app.db)
                .await
                .unwrap();
        }
        let entry_id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO entries (id, account_id, amount, currency, date, name, entryable_type, \
                 entryable_id, created_at, updated_at) \
             VALUES ($1, $2, $3, $4, $5, 'Statement test entry', $6, $7, now(), now())",
        )
        .bind(entry_id)
        .bind(self.card.account_id)
        .bind(dec(amount))
        .bind(currency)
        .bind(on)
        .bind(kind)
        .bind(entryable_id)
        .execute(&*self.app.db)
        .await
        .unwrap();
        self.materialize().await;
        entry_id
    }

    /// Sure's `balance_update`: a reconciliation that states the balance owed on that date.
    async fn balance_update(&self, on: NaiveDate, balance: &str) {
        self.entry(on, balance, &self.card.currency, "Valuation")
            .await;
    }

    /// The balance records the account header and the statement read, as sync builds them.
    async fn materialize(&self) {
        Materializer::new(self.card.account_id, Strategy::Forward, self.today)
            .materialize_balances(&self.app.db)
            .await
            .unwrap();
    }

    /// The statement as the card stands now, since a test may change its rates after it is built.
    async fn summary(&self, as_of: NaiveDate) -> Summary {
        let card = Card::load(&self.app.db, self.card.account_id, self.card.family_id)
            .await
            .unwrap()
            .unwrap();
        statement::summary(&self.app.db, &card, as_of)
            .await
            .unwrap()
            .expect("the card has a statement cycle")
    }

    async fn last_close_balance(&self, as_of: NaiveDate) -> Option<Decimal> {
        self.summary(as_of).await.balance
    }

    /// Sure's `scheduled_payment_series`: a recurring transfer into the card from the fixture
    /// depository, with its occurrences.
    async fn scheduled_series(&self, next_expected: NaiveDate, occurrences: &[NaiveDate]) -> Uuid {
        let series = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO recurring_transactions (id, family_id, account_id, destination_account_id, \
                 name, amount, currency, status, bill_type, manual, dedup_scope, expected_day_of_month, \
                 last_occurrence_date, next_expected_date, created_at, updated_at) \
             VALUES ($1, $2, $3, $4, 'Card payment', 100, 'USD', 'active', 'transfer', true, $5, 1, \
                 $6, $7, now(), now())",
        )
        .bind(series)
        .bind(common::family_id())
        .bind(identify("depository"))
        .bind(self.card.account_id)
        .bind(format!("card-payment-{series}"))
        .bind(next_expected - chrono::Duration::days(30))
        .bind(next_expected)
        .execute(&*self.app.db)
        .await
        .unwrap();
        for due in occurrences {
            sqlx::query(
                "INSERT INTO recurring_occurrences (id, recurring_transaction_id, family_id, currency, \
                     due_on, original_due_on, status, created_at, updated_at) \
                 VALUES (gen_random_uuid(), $1, $2, 'USD', $3, $3, 'scheduled', now(), now())",
            )
            .bind(series)
            .bind(common::family_id())
            .bind(due)
            .execute(&*self.app.db)
            .await
            .unwrap();
        }
        series
    }
}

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
#[ignore = "ignored: materializing a foreign-currency entry deadlocks in engine-balances (the materializer holds the account row lock in a transaction while its debug-log insert waits on it); see the WS-10 report"]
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
#[ignore = "ignored: materializing a foreign-currency entry deadlocks in engine-balances (the materializer holds the account row lock in a transaction while its debug-log insert waits on it); see the WS-10 report"]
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
async fn the_statement_summary_estimates_monthly_interest_on_the_remaining_balance() {
    let as_of = date(2026, 10, 16);
    let book = Book::new(10, 26, Some("100"), "USD", as_of).await;
    book.set_apr(Some("12")).await;
    book.charge(date(2026, 9, 20), "1200").await;

    let summary = book.summary(as_of).await;

    assert_eq!(summary.estimated_interest, some("12"));
    assert_eq!(summary.monthly_rate, some("1"));
}

#[tokio::test]
async fn the_statement_summary_rounds_interest_to_the_account_currency_precision() {
    let as_of = date(2026, 10, 16);
    let book = Book::new(10, 26, Some("100"), "KWD", as_of).await;
    book.set_apr(Some("12")).await;
    book.charge(date(2026, 9, 20), "0.40").await;

    let summary = book.summary(as_of).await;

    assert_eq!(summary.estimated_interest, some("0.004"));
}

#[tokio::test]
async fn the_statement_summary_reports_no_interest_on_a_zero_remaining_balance() {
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
}

#[tokio::test]
#[ignore = "ignored: materializing a foreign-currency entry deadlocks in engine-balances (the materializer holds the account row lock in a transaction while its debug-log insert waits on it); see the WS-10 report"]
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
