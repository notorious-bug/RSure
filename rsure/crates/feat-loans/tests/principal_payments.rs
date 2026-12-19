//! Port of Sure's `test/models/loan/principal_payments_test.rb`: the replay of a loan's ledger into
//! the principal and interest each payment paid.
mod common;

use chrono::Duration;
use common::*;
use engine_balances::cache::{SyncCache, SyncCacheOptions};
use engine_balances::facts::AccountFacts;
use feat_loans::engine::amortization_schedule::AmortizationSchedule;
use feat_loans::engine::principal_payments::{Change, PrincipalPayments};
use kernel::db::Db;
use kernel::money::round;
use rust_decimal::Decimal;
use serde_json::json;
use uuid::Uuid;

/// Sure's `OPENING_DATE`.
fn opening_date() -> chrono::NaiveDate {
    date(2026, 1, 1)
}

/// Sure's `PAYMENT_DATE`.
fn payment_date() -> chrono::NaiveDate {
    date(2026, 2, 1)
}

/// `Loan::PrincipalPayments.for(account.loan, entries: Balance::SyncCache.new(account).entries)`,
/// read as of `today` (Sure's `travel_to` moves it). Expects the loan to be replayed.
async fn principal_payments_on(
    db: &Db,
    account: Uuid,
    today: chrono::NaiveDate,
) -> PrincipalPayments {
    replay_or_nil_on(db, account, today)
        .await
        .expect("the loan is replayed")
}

async fn principal_payments(db: &Db, account: Uuid) -> PrincipalPayments {
    principal_payments_on(db, account, today()).await
}

/// The same replay, for the tests that expect the loan to be left alone.
async fn replay_or_nil(db: &Db, account: Uuid) -> Option<PrincipalPayments> {
    replay_or_nil_on(db, account, today()).await
}

async fn replay_or_nil_on(
    db: &Db,
    account: Uuid,
    today: chrono::NaiveDate,
) -> Option<PrincipalPayments> {
    let loan = feat_loans::store::load_for_account(db, empty_family(), account, today)
        .await
        .expect("the loan loads")
        .expect("the account is a loan");
    replay_loan(db, &loan, account, today).await
}

/// `Loan::PrincipalPayments.for(loan, entries: Balance::SyncCache.new(account).entries)` for a loan
/// the caller has read.
async fn replay_loan(
    db: &Db,
    loan: &feat_loans::loan::Loan,
    account: Uuid,
    today: chrono::NaiveDate,
) -> Option<PrincipalPayments> {
    let facts = AccountFacts::load(db, account, today)
        .await
        .expect("the account facts load");
    let cache = SyncCache::load(db, &facts, today, SyncCacheOptions::default())
        .await
        .expect("the sync cache loads");
    PrincipalPayments::for_loan(db, loan, cache.entries())
        .await
        .expect("the payments replay")
}

/// `payments.change_for(date)`: Sure's reader raises on a nil change, so a missing change fails.
fn change_on(payments: &PrincipalPayments, date: chrono::NaiveDate) -> &Change {
    payments.change_for(date).expect("a change on that date")
}

/// `account.loan.amortization_schedule`.
async fn schedule_of(db: &Db, account: Uuid) -> AmortizationSchedule {
    load_loan(db, empty_family(), account)
        .await
        .amortization_schedule()
        .expect("the loan amortises")
}

/// `account.loan.insurance.premium_for(number).amount.amount`.
async fn premium_of(db: &Db, account: Uuid, number: usize) -> Decimal {
    load_loan(db, empty_family(), account)
        .await
        .insurance()
        .expect("the loan has a premium")
        .premium_for(number)
        .expect("the instalment has a premium")
        .amount
        .amount()
}

/// `account.entries.create!(name: "Payment", date:, amount:, currency:, entryable: Transaction.new)`.
async fn payment_entry(
    db: &Db,
    account: Uuid,
    name: &str,
    date: chrono::NaiveDate,
    amount: Decimal,
) {
    create_transaction(db, account, name, date, amount, "USD").await;
}

/// Sure: test/models/loan/principal_payments_test.rb: "an unlinked payment pays interest before principal"
#[tokio::test]
async fn an_unlinked_payment_pays_interest_before_principal() {
    let db = fixture_db().await;
    let account = create_loan_account(
        &db,
        "USD",
        &[
            opening_anchor(opening_date(), dec("20000")),
            txn(payment_date(), dec("-2000")),
        ],
        &LoanAttrs::ledger_defaults(),
    )
    .await;

    let payments = principal_payments(&db, account).await;
    let change = change_on(&payments, payment_date());

    assert_eq!(dec("1800"), change.principal_paid);
    assert_eq!(dec("200"), change.interest_paid);
    assert_eq!(dec("0"), change.principal_added);
    assert_eq!(dec("-1800"), change.net());
}

/// Sure: test/models/loan/principal_payments_test.rb: "a payment below accrued interest does not reduce principal"
#[tokio::test]
async fn a_payment_below_accrued_interest_does_not_reduce_principal() {
    let db = fixture_db().await;
    let account = create_loan_account(
        &db,
        "USD",
        &[
            opening_anchor(opening_date(), dec("20000")),
            txn(payment_date(), dec("-100")),
        ],
        &LoanAttrs::ledger_defaults(),
    )
    .await;

    let payments = principal_payments(&db, account).await;
    let change = change_on(&payments, payment_date());

    assert_eq!(dec("0"), change.principal_paid);
    assert_eq!(dec("100"), change.interest_paid);
    assert_eq!(dec("0"), change.net());
}

/// Sure: test/models/loan/principal_payments_test.rb: "a payment above interest reduces principal by the excess"
#[tokio::test]
async fn a_payment_above_interest_reduces_principal_by_the_excess() {
    let db = fixture_db().await;
    let account = create_loan_account(
        &db,
        "USD",
        &[
            opening_anchor(opening_date(), dec("20000")),
            txn(payment_date(), dec("-5000")),
        ],
        &LoanAttrs::ledger_defaults(),
    )
    .await;

    let payments = principal_payments(&db, account).await;
    let change = change_on(&payments, payment_date());

    assert_eq!(dec("4800"), change.principal_paid);
    assert_eq!(dec("200"), change.interest_paid);
}

/// Sure: test/models/loan/principal_payments_test.rb: "later payments accrue interest on the reduced principal"
#[tokio::test]
async fn later_payments_accrue_interest_on_the_reduced_principal() {
    let db = fixture_db().await;
    let account = create_loan_account(
        &db,
        "USD",
        &[
            opening_anchor(opening_date(), dec("20000")),
            txn(payment_date(), dec("-10000")),
            txn(date(2026, 3, 2), dec("-2000")),
        ],
        &LoanAttrs::ledger_defaults(),
    )
    .await;

    let payments = principal_payments(&db, account).await;

    assert_eq!(
        dec("9800"),
        change_on(&payments, payment_date()).principal_paid
    );
    assert_eq!(
        dec("1898"),
        change_on(&payments, date(2026, 3, 2)).principal_paid
    );
    assert_eq!(
        dec("102"),
        change_on(&payments, date(2026, 3, 2)).interest_paid
    );
}

/// Sure: test/models/loan/principal_payments_test.rb: "unpaid interest carries into the next payment"
#[tokio::test]
async fn unpaid_interest_carries_into_the_next_payment() {
    let db = fixture_db().await;
    let account = create_loan_account(
        &db,
        "USD",
        &[
            opening_anchor(opening_date(), dec("20000")),
            txn(payment_date(), dec("-100")),
            txn(date(2026, 3, 2), dec("-2000")),
        ],
        &LoanAttrs::ledger_defaults(),
    )
    .await;

    let payments = principal_payments(&db, account).await;

    assert_eq!(
        dec("0"),
        change_on(&payments, payment_date()).principal_paid
    );
    assert_eq!(
        dec("100"),
        change_on(&payments, payment_date()).interest_paid
    );
    assert_eq!(
        dec("1700"),
        change_on(&payments, date(2026, 3, 2)).principal_paid
    );
    assert_eq!(
        dec("300"),
        change_on(&payments, date(2026, 3, 2)).interest_paid
    );
}

/// Sure: test/models/loan/principal_payments_test.rb: "uses the loan's day-count convention"
#[tokio::test]
async fn uses_the_loan_s_day_count_convention() {
    let db = fixture_db().await;
    let attrs = LoanAttrs {
        day_count_convention: "actual_365".to_string(),
        ..LoanAttrs::ledger_defaults()
    };
    let account = create_loan_account(
        &db,
        "USD",
        &[
            opening_anchor(opening_date(), dec("20000")),
            txn(payment_date(), dec("-2000")),
        ],
        &attrs,
    )
    .await;

    let payments = principal_payments(&db, account).await;
    let change = change_on(&payments, payment_date());

    assert_eq!(dec("203.84"), change.interest_paid);
    assert_eq!(dec("1796.16"), change.principal_paid);
}

/// Sure: test/models/loan/principal_payments_test.rb: "a positive line adds principal instead of paying interest"
#[tokio::test]
async fn a_positive_line_adds_principal_instead_of_paying_interest() {
    let db = fixture_db().await;
    let attrs = LoanAttrs {
        term_months: Some(12),
        initial_balance: Some(dec("12000")),
        ..LoanAttrs::ledger_defaults()
    };
    let account = create_loan_account(
        &db,
        "USD",
        &[
            opening_anchor(opening_date(), dec("12000")),
            txn(payment_date(), dec("100")),
            txn(payment_date(), dec("-1066.19")),
        ],
        &attrs,
    )
    .await;

    let payments = principal_payments(&db, account).await;
    let change = change_on(&payments, payment_date());

    assert_eq!(
        dec("100"),
        change.principal_added,
        "a positive row is a charge or a refund, never interest"
    );
    assert_eq!(dec("120"), change.interest_paid);
    assert_eq!(dec("946.19"), change.principal_paid);
}

/// Sure: test/models/loan/principal_payments_test.rb: "a refund raises the balance and does not become interest"
#[tokio::test]
async fn a_refund_raises_the_balance_and_does_not_become_interest() {
    let db = fixture_db().await;
    let attrs = LoanAttrs {
        term_months: Some(12),
        initial_balance: Some(dec("12000")),
        ..LoanAttrs::ledger_defaults()
    };
    let account = create_loan_account(
        &db,
        "USD",
        &[
            opening_anchor(opening_date(), dec("12000")),
            txn(payment_date(), dec("-1066.19")),
            txn(date(2026, 2, 15), dec("500")),
            txn(date(2026, 3, 1), dec("-1066.19")),
        ],
        &attrs,
    )
    .await;

    let payments = principal_payments(&db, account).await;
    let refund = change_on(&payments, date(2026, 2, 15));
    let next_payment = change_on(&payments, date(2026, 3, 1));

    assert_eq!(dec("500"), refund.principal_added);
    assert_eq!(dec("0"), refund.interest_paid);
    assert_eq!(
        dec("110.54"),
        next_payment.interest_paid,
        "the next period charges interest on the period's opening principal, not the refund"
    );
    assert_eq!(dec("955.65"), next_payment.principal_paid);
}

/// Sure: test/models/loan/principal_payments_test.rb: "a late principal-only transfer pays the period it missed"
#[tokio::test]
async fn a_late_principal_only_transfer_pays_the_period_it_missed() {
    let db = fixture_db().await;
    let attrs = LoanAttrs {
        term_months: Some(12),
        initial_balance: Some(dec("12000")),
        principal_only_transfers: true,
        ..LoanAttrs::ledger_defaults()
    };
    let account = create_loan_account(
        &db,
        "USD",
        &[opening_anchor(opening_date(), dec("12000"))],
        &attrs,
    )
    .await;
    let schedule = schedule_of(&db, account).await;
    let instalment = schedule.payments()[0].clone();

    create_linked_loan_payment(
        &db,
        account,
        instalment.principal.amount(),
        instalment.date + Duration::days(4),
    )
    .await;

    let payments = principal_payments(&db, account).await;
    let change = change_on(&payments, instalment.date + Duration::days(4));

    assert_eq!(dec("946.19"), change.principal_paid);
    assert_eq!(dec("120"), change.interest_paid);
}

/// Sure: test/models/loan/principal_payments_test.rb: "an early full payment pays the coming period's interest"
#[tokio::test]
async fn an_early_full_payment_pays_the_coming_period_s_interest() {
    let db = fixture_db().await;
    let attrs = LoanAttrs {
        term_months: Some(12),
        initial_balance: Some(dec("12000")),
        ..LoanAttrs::ledger_defaults()
    };
    let account = create_loan_account(
        &db,
        "USD",
        &[opening_anchor(opening_date(), dec("12000"))],
        &attrs,
    )
    .await;
    let schedule = schedule_of(&db, account).await;
    let instalment = schedule.payments()[0].clone();

    payment_entry(
        &db,
        account,
        "Payment",
        instalment.date - Duration::days(10),
        -instalment.payment.amount(),
    )
    .await;

    let payments = principal_payments(&db, account).await;
    let change = change_on(&payments, instalment.date - Duration::days(10));

    assert_eq!(dec("946.19"), change.principal_paid);
    assert_eq!(dec("120"), change.interest_paid);
}

/// Sure: test/models/loan/principal_payments_test.rb: "a payment above the remaining principal leaves a credit"
#[tokio::test]
async fn a_payment_above_the_remaining_principal_leaves_a_credit() {
    let db = fixture_db().await;
    let attrs = LoanAttrs {
        term_months: Some(12),
        initial_balance: Some(dec("12000")),
        ..LoanAttrs::ledger_defaults()
    };
    let account = create_loan_account(
        &db,
        "USD",
        &[
            opening_anchor(opening_date(), dec("12000")),
            txn(payment_date(), dec("-20000")),
        ],
        &attrs,
    )
    .await;

    let payments = principal_payments(&db, account).await;
    let change = change_on(&payments, payment_date());

    assert_eq!(dec("19880"), change.principal_paid);
    assert_eq!(dec("120"), change.interest_paid);
    assert_eq!(dec("-19880"), change.net());
    assert_eq!(dec("-7880"), dec("12000") + change.net());
}

/// Sure: test/models/loan/principal_payments_test.rb: "a linked transfer is a payment, not interest"
#[tokio::test]
async fn a_linked_transfer_is_a_payment_not_interest() {
    let db = fixture_db().await;
    let account = create_loan_account(
        &db,
        "USD",
        &[opening_anchor(opening_date(), dec("20000"))],
        &LoanAttrs::ledger_defaults(),
    )
    .await;

    create_linked_loan_payment(&db, account, dec("2000"), payment_date()).await;

    let payments = principal_payments(&db, account).await;
    let change = change_on(&payments, payment_date());

    assert_eq!(
        dec("1800"),
        change.principal_paid,
        "a transfer that is not the scheduled principal is split"
    );
    assert_eq!(dec("200"), change.interest_paid);
}

/// Sure: test/models/loan/principal_payments_test.rb: "a linked transfer equal to the scheduled principal is a full payment without the opt-in"
#[tokio::test]
async fn a_linked_transfer_equal_to_the_scheduled_principal_is_a_full_payment_without_the_opt_in() {
    let db = fixture_db().await;
    let attrs = LoanAttrs {
        term_months: Some(12),
        initial_balance: Some(dec("12000")),
        ..LoanAttrs::ledger_defaults()
    };
    let account = create_loan_account(
        &db,
        "USD",
        &[opening_anchor(opening_date(), dec("12000"))],
        &attrs,
    )
    .await;
    let schedule = schedule_of(&db, account).await;
    let instalment = schedule.payments()[0].clone();

    create_linked_loan_payment(&db, account, instalment.principal.amount(), instalment.date).await;

    let payments = principal_payments(&db, account).await;
    let change = change_on(&payments, instalment.date);

    assert_eq!(
        dec("826.19"),
        change.principal_paid,
        "without the opt-in the transfer pays the period's interest first"
    );
    assert_eq!(dec("120"), change.interest_paid);
}

/// Sure: test/models/loan/principal_payments_test.rb: "a linked transfer is principal-only when the loan opts in"
#[tokio::test]
async fn a_linked_transfer_is_principal_only_when_the_loan_opts_in() {
    let db = fixture_db().await;
    let attrs = LoanAttrs {
        term_months: Some(12),
        initial_balance: Some(dec("12000")),
        principal_only_transfers: true,
        ..LoanAttrs::ledger_defaults()
    };
    let account = create_loan_account(
        &db,
        "USD",
        &[opening_anchor(opening_date(), dec("12000"))],
        &attrs,
    )
    .await;
    let schedule = schedule_of(&db, account).await;
    let instalment = schedule.payments()[0].clone();

    create_linked_loan_payment(
        &db,
        account,
        instalment.principal.amount() - dec("0.01"),
        instalment.date,
    )
    .await;

    let payments = principal_payments(&db, account).await;
    let change = change_on(&payments, instalment.date);

    assert_eq!(
        dec("946.18"),
        change.principal_paid,
        "a cent away from the scheduled principal is still principal-only"
    );
    assert_eq!(
        dec("120"),
        change.interest_paid,
        "the interest was paid as a separate expense"
    );
}

/// Sure: test/models/loan/principal_payments_test.rb: "a linked full EMI is split into interest and principal"
#[tokio::test]
async fn a_linked_full_emi_is_split_into_interest_and_principal() {
    let db = fixture_db().await;
    let attrs = LoanAttrs {
        term_months: Some(12),
        initial_balance: Some(dec("12000")),
        ..LoanAttrs::ledger_defaults()
    };
    let account = create_loan_account(
        &db,
        "USD",
        &[opening_anchor(opening_date(), dec("12000"))],
        &attrs,
    )
    .await;
    let schedule = schedule_of(&db, account).await;
    let instalment = schedule.payments()[0].clone();

    create_linked_loan_payment(&db, account, instalment.payment.amount(), instalment.date).await;

    let payments = principal_payments(&db, account).await;
    let change = change_on(&payments, instalment.date);

    assert_eq!(dec("946.19"), change.principal_paid);
    assert_eq!(dec("120"), change.interest_paid);
}

/// Sure: test/models/loan/principal_payments_test.rb: "paying the scheduled EMI matches the schedule row for row"
#[tokio::test]
async fn paying_the_scheduled_emi_matches_the_schedule_row_for_row() {
    let db = fixture_db().await;
    let attrs = LoanAttrs {
        term_months: Some(12),
        initial_balance: Some(dec("12000")),
        ..LoanAttrs::ledger_defaults()
    };
    let account = create_loan_account(
        &db,
        "USD",
        &[opening_anchor(opening_date(), dec("12000"))],
        &attrs,
    )
    .await;
    let schedule = schedule_of(&db, account).await;
    let instalments = schedule.payments()[..3].to_vec();

    for instalment in &instalments {
        payment_entry(
            &db,
            account,
            "Payment",
            instalment.date,
            -instalment.payment.amount(),
        )
        .await;
    }

    let payments = principal_payments(&db, account).await;
    let principal_paid: Decimal = payments
        .changes()
        .values()
        .map(|change| change.principal_paid)
        .sum();
    let interest_paid: Decimal = payments
        .changes()
        .values()
        .map(|change| change.interest_paid)
        .sum();

    assert_eq!(
        instalments
            .iter()
            .map(|payment| payment.principal.amount())
            .sum::<Decimal>(),
        principal_paid
    );
    assert_eq!(
        instalments
            .iter()
            .map(|payment| payment.interest.amount())
            .sum::<Decimal>(),
        interest_paid
    );
    assert_eq!(
        instalments
            .last()
            .expect("three instalments")
            .ending_balance
            .amount(),
        dec("12000") - principal_paid
    );
}

/// Sure: test/models/loan/principal_payments_test.rb: "an unlinked redraw raises principal for later interest"
#[tokio::test]
async fn an_unlinked_redraw_raises_principal_for_later_interest() {
    let db = fixture_db().await;
    let attrs = LoanAttrs {
        term_months: Some(12),
        initial_balance: Some(dec("12000")),
        ..LoanAttrs::ledger_defaults()
    };
    let account = create_loan_account(
        &db,
        "USD",
        &[
            opening_anchor(opening_date(), dec("12000")),
            txn(payment_date(), dec("-1066.19")),
            txn(date(2026, 2, 15), dec("5000")),
            txn(date(2026, 3, 1), dec("-2000")),
        ],
        &attrs,
    )
    .await;

    let payments = principal_payments(&db, account).await;

    assert_eq!(
        dec("5000"),
        change_on(&payments, date(2026, 2, 15)).principal_added
    );
    assert_eq!(
        dec("0"),
        change_on(&payments, date(2026, 2, 15)).interest_paid
    );
    assert_eq!(
        dec("110.54"),
        change_on(&payments, date(2026, 3, 1)).interest_paid
    );
    assert_eq!(
        dec("1889.46"),
        change_on(&payments, date(2026, 3, 1)).principal_paid
    );
}

/// Sure: test/models/loan/principal_payments_test.rb: "a linked drawdown increases principal for later interest"
#[tokio::test]
async fn a_linked_drawdown_increases_principal_for_later_interest() {
    let db = fixture_db().await;
    let attrs = LoanAttrs {
        subtype: Some("line_of_credit".to_string()),
        ..LoanAttrs::ledger_defaults()
    };
    let account = create_loan_account(
        &db,
        "USD",
        &[
            opening_anchor(opening_date(), dec("20000")),
            txn(payment_date(), dec("-200")),
        ],
        &attrs,
    )
    .await;

    create_linked_loan_drawdown(&db, account, dec("5000"), payment_date()).await;
    payment_entry(&db, account, "Payment", date(2026, 3, 2), dec("-2000")).await;

    let payments = principal_payments(&db, account).await;

    assert_eq!(
        dec("5000"),
        change_on(&payments, payment_date()).principal_added
    );
    assert_eq!(
        dec("0"),
        change_on(&payments, payment_date()).principal_paid
    );
    assert_eq!(
        dec("1750"),
        change_on(&payments, date(2026, 3, 2)).principal_paid
    );
    assert_eq!(
        dec("250"),
        change_on(&payments, date(2026, 3, 2)).interest_paid
    );
}

/// Sure: test/models/loan/principal_payments_test.rb: "a reconciliation resets principal and clears carried interest"
#[tokio::test]
async fn a_reconciliation_resets_principal_and_clears_carried_interest() {
    let db = fixture_db().await;
    let account = create_loan_account(
        &db,
        "USD",
        &[
            opening_anchor(opening_date(), dec("20000")),
            txn(payment_date(), dec("-100")),
            reconciliation(date(2026, 2, 15), dec("19000")),
            txn(date(2026, 3, 2), dec("-2000")),
        ],
        &LoanAttrs::ledger_defaults(),
    )
    .await;

    let payments = principal_payments(&db, account).await;

    assert_eq!(dec("0"), change_on(&payments, date(2026, 2, 15)).net());
    assert_eq!(
        dec("1898.67"),
        change_on(&payments, date(2026, 3, 2)).principal_paid,
        "interest on the reconciliation balance for the 16-day 30/360 stub"
    );
    assert_eq!(
        dec("101.33"),
        change_on(&payments, date(2026, 3, 2)).interest_paid
    );
}

/// Sure: test/models/loan/principal_payments_test.rb: "a payment on a reconciliation day is counted and the reset applies to later interest"
#[tokio::test]
async fn a_payment_on_a_reconciliation_day_is_counted_and_the_reset_applies_to_later_interest() {
    let db = fixture_db().await;
    let account = create_loan_account(
        &db,
        "USD",
        &[
            opening_anchor(opening_date(), dec("20000")),
            reconciliation(payment_date(), dec("18000")),
            txn(payment_date(), dec("-2000")),
            txn(date(2026, 3, 1), dec("-2000")),
        ],
        &LoanAttrs::ledger_defaults(),
    )
    .await;

    let payments = principal_payments(&db, account).await;
    let reset_day = change_on(&payments, payment_date());
    let next_day = change_on(&payments, date(2026, 3, 1));

    assert_eq!(dec("1800"), reset_day.principal_paid);
    assert_eq!(dec("200"), reset_day.interest_paid);
    assert_eq!(
        dec("1820"),
        next_day.principal_paid,
        "interest accrues on the reconciliation balance"
    );
    assert_eq!(dec("180"), next_day.interest_paid);
}

/// Sure: test/models/loan/principal_payments_test.rb: "an insurance premium never reduces principal"
#[tokio::test]
async fn an_insurance_premium_never_reduces_principal() {
    let db = fixture_db().await;
    let attrs = LoanAttrs {
        term_months: Some(12),
        initial_balance: Some(dec("12000")),
        insurance_rate: Some(dec("1.2")),
        insurance_rate_type: Some("level_term".to_string()),
        ..LoanAttrs::ledger_defaults()
    };
    let account = create_loan_account(
        &db,
        "USD",
        &[opening_anchor(opening_date(), dec("12000"))],
        &attrs,
    )
    .await;
    let schedule = schedule_of(&db, account).await;
    let instalment = schedule.payments()[0].clone();
    let premium = premium_of(&db, account, instalment.number).await;

    payment_entry(
        &db,
        account,
        "Payment",
        instalment.date,
        -(instalment.payment.amount() + premium),
    )
    .await;

    let payments = principal_payments(&db, account).await;
    let change = change_on(&payments, instalment.date);

    assert_eq!(dec("946.19"), change.principal_paid);
    assert_eq!(dec("120"), change.interest_paid);
}

/// Sure: test/models/loan/principal_payments_test.rb: "an underpaid insurance premium does not reduce principal"
#[tokio::test]
async fn an_underpaid_insurance_premium_does_not_reduce_principal() {
    let db = fixture_db().await;
    let attrs = LoanAttrs {
        term_months: Some(12),
        initial_balance: Some(dec("12000")),
        insurance_rate: Some(dec("1.2")),
        insurance_rate_type: Some("level_term".to_string()),
        ..LoanAttrs::ledger_defaults()
    };
    let account = create_loan_account(
        &db,
        "USD",
        &[opening_anchor(opening_date(), dec("12000"))],
        &attrs,
    )
    .await;
    let schedule = schedule_of(&db, account).await;
    let instalment = schedule.payments()[0].clone();
    let premium = premium_of(&db, account, instalment.number).await;

    payment_entry(
        &db,
        account,
        "Payment",
        instalment.date,
        -(instalment.payment.amount() + premium - dec("6.19")),
    )
    .await;

    let payments = principal_payments(&db, account).await;
    let change = change_on(&payments, instalment.date);

    assert_eq!(
        dec("940"),
        change.principal_paid,
        "the unpaid part of the premium comes out of principal, not the whole premium"
    );
    assert_eq!(dec("120"), change.interest_paid);
}

/// Sure: test/models/loan/principal_payments_test.rb: "two half payments cover the insurance premium once"
#[tokio::test]
async fn two_half_payments_cover_the_insurance_premium_once() {
    let db = fixture_db().await;
    let attrs = LoanAttrs {
        term_months: Some(12),
        initial_balance: Some(dec("12000")),
        insurance_rate: Some(dec("1.2")),
        insurance_rate_type: Some("level_term".to_string()),
        ..LoanAttrs::ledger_defaults()
    };
    let account = create_loan_account(
        &db,
        "USD",
        &[opening_anchor(opening_date(), dec("12000"))],
        &attrs,
    )
    .await;
    let schedule = schedule_of(&db, account).await;
    let instalment = schedule.payments()[0].clone();
    let premium = premium_of(&db, account, instalment.number).await;
    let total = instalment.payment.amount() + premium;
    let first_half = round(total / Decimal::from(2), 2);
    let second_half = total - first_half;

    payment_entry(&db, account, "Payment 1", instalment.date, -first_half).await;
    payment_entry(&db, account, "Payment 2", instalment.date, -second_half).await;

    let payments = principal_payments(&db, account).await;
    let change = change_on(&payments, instalment.date);

    assert_eq!(dec("946.19"), change.principal_paid);
    assert_eq!(dec("120"), change.interest_paid);
}

/// Sure: test/models/loan/principal_payments_test.rb: "a deferred period charge is not lost after a late payment"
#[tokio::test]
async fn a_deferred_period_charge_is_not_lost_after_a_late_payment() {
    let db = fixture_db().await;
    let attrs = LoanAttrs {
        term_months: Some(12),
        initial_balance: Some(dec("12000")),
        ..LoanAttrs::ledger_defaults()
    };
    let account = create_loan_account(
        &db,
        "USD",
        &[
            opening_anchor(opening_date(), dec("12000")),
            txn(date(2026, 3, 15), dec("-1066.19")),
            txn(date(2026, 4, 1), dec("-1066.19")),
        ],
        &attrs,
    )
    .await;

    let payments = principal_payments(&db, account).await;

    assert_eq!(
        dec("240"),
        change_on(&payments, date(2026, 3, 15)).interest_paid,
        "two missed instalments carry 240 of interest"
    );
    assert_eq!(
        dec("826.19"),
        change_on(&payments, date(2026, 3, 15)).principal_paid
    );
    assert_eq!(
        dec("120"),
        change_on(&payments, date(2026, 4, 1)).interest_paid,
        "the deferred period is still charged on the next due date"
    );
    assert_eq!(
        dec("946.19"),
        change_on(&payments, date(2026, 4, 1)).principal_paid
    );
}

/// Sure: test/models/loan/principal_payments_test.rb: "a payment two days late still matches the schedule for the whole term"
#[tokio::test]
async fn a_payment_two_days_late_still_matches_the_schedule_for_the_whole_term() {
    let db = fixture_db().await;
    let attrs = LoanAttrs {
        term_months: Some(12),
        initial_balance: Some(dec("12000")),
        ..LoanAttrs::ledger_defaults()
    };
    let account = create_loan_account(
        &db,
        "USD",
        &[opening_anchor(opening_date(), dec("12000"))],
        &attrs,
    )
    .await;
    let schedule = schedule_of(&db, account).await;
    // SyncCache excludes future entries; replay after the final payment is due.
    let today = schedule.payments().last().expect("a schedule").date + Duration::days(2);

    for instalment in schedule.payments() {
        payment_entry(
            &db,
            account,
            "Payment",
            instalment.date + Duration::days(2),
            -instalment.payment.amount(),
        )
        .await;
    }

    let payments = principal_payments_on(&db, account, today).await;
    let total_principal: Decimal = payments
        .changes()
        .values()
        .map(|change| change.principal_paid)
        .sum();
    let total_interest: Decimal = payments
        .changes()
        .values()
        .map(|change| change.interest_paid)
        .sum();

    assert_eq!(
        schedule
            .payments()
            .iter()
            .map(|instalment| instalment.interest.amount())
            .sum::<Decimal>(),
        total_interest
    );
    assert_eq!(dec("12000"), total_principal);
}

/// Sure: test/models/loan/principal_payments_test.rb: "an instalment paid in two parts inside the grace window charges the period once"
#[tokio::test]
async fn an_instalment_paid_in_two_parts_inside_the_grace_window_charges_the_period_once() {
    let db = fixture_db().await;
    let attrs = LoanAttrs {
        term_months: Some(12),
        initial_balance: Some(dec("12000")),
        ..LoanAttrs::ledger_defaults()
    };
    let account = create_loan_account(
        &db,
        "USD",
        &[
            opening_anchor(opening_date(), dec("12000")),
            txn(date(2026, 2, 1), dec("-600")),
            txn(date(2026, 2, 2), dec("-466.19")),
            txn(date(2026, 3, 1), dec("-1066.19")),
        ],
        &attrs,
    )
    .await;

    let payments = principal_payments(&db, account).await;

    assert_eq!(
        dec("120"),
        change_on(&payments, date(2026, 2, 1)).interest_paid
    );
    assert_eq!(
        dec("480"),
        change_on(&payments, date(2026, 2, 1)).principal_paid
    );
    assert_eq!(
        dec("0"),
        change_on(&payments, date(2026, 2, 2)).interest_paid,
        "the second part must not pay the next period in advance"
    );
    assert_eq!(
        dec("466.19"),
        change_on(&payments, date(2026, 2, 2)).principal_paid
    );
    assert_eq!(
        dec("110.54"),
        change_on(&payments, date(2026, 3, 1)).interest_paid
    );
    assert_eq!(
        dec("955.65"),
        change_on(&payments, date(2026, 3, 1)).principal_paid
    );
}

/// Sure: test/models/loan/principal_payments_test.rb: "a rate change takes effect from the period that opens on the new rate"
#[tokio::test]
async fn a_rate_change_takes_effect_from_the_period_that_opens_on_the_new_rate() {
    let db = fixture_db().await;
    let attrs = LoanAttrs {
        term_months: Some(12),
        initial_balance: Some(dec("12000")),
        rate_type: Some("variable".to_string()),
        variable_rate_schedule: json!({ "2026-02-15": "24.0" }),
        ..LoanAttrs::ledger_defaults()
    };
    let account = create_loan_account(
        &db,
        "USD",
        &[
            opening_anchor(opening_date(), dec("12000")),
            txn(date(2026, 4, 1), dec("-2000")),
        ],
        &attrs,
    )
    .await;

    let payments = principal_payments(&db, account).await;
    let change = change_on(&payments, date(2026, 4, 1));

    assert_eq!(
        dec("480"),
        change.interest_paid,
        "Jan and Feb charge 12%, then the period opening 1 March charges 24%"
    );
    assert_eq!(dec("1520"), change.principal_paid);
}

/// Sure: test/models/loan/principal_payments_test.rb: "a loan whose opening anchor differs from its initial balance is left alone"
#[tokio::test]
async fn a_loan_whose_opening_anchor_differs_from_its_initial_balance_is_left_alone() {
    let db = fixture_db().await;
    let attrs = LoanAttrs {
        term_months: Some(12),
        initial_balance: Some(dec("12000")),
        ..LoanAttrs::ledger_defaults()
    };
    let account = create_loan_account(
        &db,
        "USD",
        &[opening_anchor(opening_date(), dec("19999"))],
        &attrs,
    )
    .await;

    assert!(replay_or_nil(&db, account).await.is_none());
}

/// Sure: test/models/loan/principal_payments_test.rb: "paying the schedule for the full term ends at zero"
#[tokio::test]
async fn paying_the_schedule_for_the_full_term_ends_at_zero() {
    let db = fixture_db().await;
    let attrs = LoanAttrs {
        term_months: Some(12),
        initial_balance: Some(dec("12000")),
        ..LoanAttrs::ledger_defaults()
    };
    let account = create_loan_account(
        &db,
        "USD",
        &[opening_anchor(opening_date(), dec("12000"))],
        &attrs,
    )
    .await;
    let schedule = schedule_of(&db, account).await;
    // SyncCache excludes future entries; replay after the final payment is due.
    let today = schedule.payments().last().expect("a schedule").date;

    for instalment in schedule.payments() {
        payment_entry(
            &db,
            account,
            "Payment",
            instalment.date,
            -instalment.payment.amount(),
        )
        .await;
    }

    let payments = principal_payments_on(&db, account, today).await;
    let total_principal: Decimal = payments
        .changes()
        .values()
        .map(|change| change.principal_paid)
        .sum();
    let total_interest: Decimal = payments
        .changes()
        .values()
        .map(|change| change.interest_paid)
        .sum();

    assert_eq!(dec("12000"), total_principal);
    assert_eq!(
        schedule
            .payments()
            .iter()
            .map(|instalment| instalment.interest.amount())
            .sum::<Decimal>(),
        total_interest
    );
    assert_eq!(dec("0"), dec("12000") - total_principal);
}

/// Sure: test/models/loan/principal_payments_test.rb: "a loan whose anchor is not its origination is left alone"
#[tokio::test]
async fn a_loan_whose_anchor_is_not_its_origination_is_left_alone() {
    let db = fixture_db().await;
    let attrs = LoanAttrs {
        start_date: Some(date(2025, 1, 1)),
        ..LoanAttrs::ledger_defaults()
    };
    let account = create_loan_account(
        &db,
        "USD",
        &[opening_anchor(opening_date(), dec("20000"))],
        &attrs,
    )
    .await;

    assert!(replay_or_nil(&db, account).await.is_none());
}

/// Sure: test/models/loan/principal_payments_test.rb: "a loan without an opening anchor is left alone"
#[tokio::test]
async fn a_loan_without_an_opening_anchor_is_left_alone() {
    let db = fixture_db().await;
    let account = create_loan_account(
        &db,
        "USD",
        &[current_anchor(today(), dec("20000"))],
        &LoanAttrs::ledger_defaults(),
    )
    .await;

    assert!(replay_or_nil(&db, account).await.is_none());
}

/// Sure: test/models/loan/principal_payments_test.rb: "a loan without terms is left alone"
#[tokio::test]
async fn a_loan_without_terms_is_left_alone() {
    let db = fixture_db().await;
    let account = create_loan_account(
        &db,
        "USD",
        &[opening_anchor(opening_date(), dec("20000"))],
        &LoanAttrs::default(),
    )
    .await;

    assert!(replay_or_nil(&db, account).await.is_none());
}

/// Sure: test/models/loan/principal_payments_test.rb: "a provider loan is left alone"
#[tokio::test]
async fn a_provider_loan_is_left_alone() {
    let db = fixture_db().await;
    let account = create_loan_account(
        &db,
        "USD",
        &[opening_anchor(opening_date(), dec("20000"))],
        &LoanAttrs::ledger_defaults(),
    )
    .await;
    let mut loan = feat_loans::store::load_for_account(&db, empty_family(), account, today())
        .await
        .expect("the loan loads")
        .expect("the account is a loan");
    assert!(
        replay_loan(&db, &loan, account, today()).await.is_some(),
        "precondition: the manual loan is replayed"
    );

    // `Account.any_instance.stubs(:manual?).returns(false)`
    loan.account
        .as_mut()
        .expect("the loan has an account")
        .manual = false;

    assert!(replay_loan(&db, &loan, account, today()).await.is_none());
}

/// Sure: test/models/loan/principal_payments_test.rb: "a reconciliation after an early payment takes the days after it out of that payment's interest"
#[tokio::test]
async fn a_reconciliation_after_an_early_payment_takes_the_days_after_it_out_of_that_payments_interest()
 {
    let db = fixture_db().await;
    let attrs = LoanAttrs {
        term_months: Some(12),
        initial_balance: Some(dec("12000")),
        ..LoanAttrs::ledger_defaults()
    };
    let account = create_loan_account(
        &db,
        "USD",
        &[
            opening_anchor(opening_date(), dec("12000")),
            txn(date(2026, 2, 1), dec("-1066.19")),
            txn(date(2026, 3, 1), dec("-1066.19")),
            txn(date(2026, 3, 10), dec("-500")),
            reconciliation(date(2026, 3, 16), dec("9000")),
            txn(date(2026, 4, 1), dec("-1066.19")),
        ],
        &attrs,
    )
    .await;

    let payments = principal_payments(&db, account).await;

    // The payment after the grace days pays March's 100.98 in advance. The reconciliation charges
    // 16 March to 1 April again on 9,000, so the payment keeps only the 15 30/360 days before it
    // on 10,098.16.
    let early = change_on(&payments, date(2026, 3, 10));
    assert_eq!(dec("50.49"), early.interest_paid);
    assert_eq!(dec("449.51"), early.principal_paid);
    let april = change_on(&payments, date(2026, 4, 1));
    assert_eq!(dec("45"), april.interest_paid);
    assert_eq!(dec("1021.19"), april.principal_paid);
}

/// Sure: test/models/loan/principal_payments_test.rb: "an early payment below the period's charge still keeps the days before a reconciliation"
#[tokio::test]
async fn an_early_payment_below_the_periods_charge_still_keeps_the_days_before_a_reconciliation() {
    let db = fixture_db().await;
    let attrs = LoanAttrs {
        term_months: Some(12),
        initial_balance: Some(dec("12000")),
        ..LoanAttrs::ledger_defaults()
    };
    let account = create_loan_account(
        &db,
        "USD",
        &[
            opening_anchor(opening_date(), dec("12000")),
            txn(date(2026, 2, 1), dec("-1066.19")),
            txn(date(2026, 3, 1), dec("-1066.19")),
            txn(date(2026, 3, 10), dec("-80")),
            reconciliation(date(2026, 3, 16), dec("9000")),
        ],
        &attrs,
    )
    .await;

    let payments = principal_payments(&db, account).await;
    let change = change_on(&payments, date(2026, 3, 10));

    assert_eq!(
        dec("50.49"),
        change.interest_paid,
        "the payment keeps the days before the reconciliation"
    );
    assert_eq!(dec("29.51"), change.principal_paid);
}

/// Sure: test/models/loan/principal_payments_test.rb: "a principal-only transfer before a reconciliation keeps its principal"
#[tokio::test]
async fn a_principal_only_transfer_before_a_reconciliation_keeps_its_principal() {
    let db = fixture_db().await;
    let attrs = LoanAttrs {
        term_months: Some(12),
        initial_balance: Some(dec("12000")),
        principal_only_transfers: true,
        ..LoanAttrs::ledger_defaults()
    };
    let account = create_loan_account(
        &db,
        "USD",
        &[
            opening_anchor(opening_date(), dec("12000")),
            reconciliation(date(2026, 1, 16), dec("11000")),
        ],
        &attrs,
    )
    .await;
    create_linked_loan_payment(&db, account, dec("500"), date(2026, 1, 10)).await;

    let payments = principal_payments(&db, account).await;
    let change = change_on(&payments, date(2026, 1, 10));

    assert_eq!(dec("60"), change.interest_paid);
    assert_eq!(dec("500"), change.principal_paid);
}

/// Sure: test/models/loan/principal_payments_test.rb: "a reconciliation after the last due date leaves the interest of a late payment alone"
#[tokio::test]
async fn a_reconciliation_after_the_last_due_date_leaves_the_interest_of_a_late_payment_alone() {
    let db = fixture_db().await;
    let attrs = LoanAttrs {
        term_months: Some(12),
        initial_balance: Some(dec("12000")),
        ..LoanAttrs::ledger_defaults()
    };
    let account = create_loan_account(
        &db,
        "USD",
        &[
            opening_anchor(opening_date(), dec("12000")),
            txn(date(2027, 1, 10), dec("-5000")),
            reconciliation(date(2027, 1, 16), dec("8000")),
        ],
        &attrs,
    )
    .await;

    let payments = principal_payments_on(&db, account, date(2027, 1, 20)).await;
    let change = change_on(&payments, date(2027, 1, 10));

    // Twelve unpaid periods of 120 each. No period is open after the last due date, so there is no
    // early interest to give back.
    assert_eq!(dec("1440"), change.interest_paid);
    assert_eq!(dec("3560"), change.principal_paid);
}
