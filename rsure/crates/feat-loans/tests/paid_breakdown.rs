//! Port of Sure's `test/models/loan/paid_breakdown_test.rb`: what a loan has repaid so far, split into
//! principal and interest.
mod common;

use chrono::NaiveDate;
use common::*;
use feat_loans::engine::paid_breakdown::{PaidBreakdown, Ratios};
use feat_loans::loan::Loan;
use kernel::db::Db;
use kernel::money::Money;
use rust_decimal::Decimal;

/// Sure's `OPENING_DATE`.
fn opening_date() -> NaiveDate {
    date(2026, 1, 1)
}

/// Sure's `PAYMENT_DATE`.
fn payment_date() -> NaiveDate {
    date(2026, 2, 1)
}

/// `account.loan.paid_breakdown(as_of:)`, expecting a breakdown.
async fn paid(db: &Db, account: uuid::Uuid, as_of: NaiveDate) -> PaidBreakdown {
    load_loan(db, empty_family(), account)
        .await
        .paid_breakdown(db, as_of, today())
        .await
        .expect("the paid breakdown loads")
        .expect("the loan has a paid breakdown")
}

/// `account.loan.amortization_schedule`.
async fn schedule_of(
    db: &Db,
    account: uuid::Uuid,
) -> feat_loans::engine::amortization_schedule::AmortizationSchedule {
    load_loan(db, empty_family(), account)
        .await
        .amortization_schedule()
        .expect("the loan amortises")
}

/// `DebugLogEntry.count`.
async fn debug_log_entry_count(db: &Db) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM debug_log_entries")
        .fetch_one(db)
        .await
        .expect("the debug log count")
}

/// Sure: test/models/loan/paid_breakdown_test.rb: "sums the ledger's principal and interest"
#[tokio::test]
async fn sums_the_ledger_s_principal_and_interest() {
    let db = fixture_db().await;
    let attrs = LoanAttrs {
        initial_balance: Some(dec("12000")),
        term_months: Some(12),
        ..LoanAttrs::ledger_defaults()
    };
    let account = create_loan_account(
        &db,
        "USD",
        &[
            opening_anchor(opening_date(), dec("12000")),
            txn(payment_date(), dec("-1066.19")),
        ],
        &attrs,
    )
    .await;
    enable_preview_features_for_family(&db, empty_family()).await;

    let paid = paid(&db, account, payment_date()).await;

    assert_eq!(Money::new(dec("946.19"), "USD"), paid.principal());
    assert_eq!(Money::new(dec("120"), "USD"), paid.interest());
    assert_eq!(Money::new(dec("1066.19"), "USD"), paid.total());
    let ratios = paid.ratios();
    assert!((1.0 - (ratios.principal + ratios.interest)).abs() <= 0.0001);
    assert!(!paid.estimated_interest());
}

/// Sure: test/models/loan/paid_breakdown_test.rb: "a linked principal-only transfer counts the interest paid separately"
#[tokio::test]
async fn a_linked_principal_only_transfer_counts_the_interest_paid_separately() {
    let db = fixture_db().await;
    let attrs = LoanAttrs {
        initial_balance: Some(dec("12000")),
        term_months: Some(12),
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
    enable_preview_features_for_family(&db, empty_family()).await;
    let instalment = schedule_of(&db, account).await.payments()[0].clone();

    create_linked_loan_payment(&db, account, instalment.principal.amount(), instalment.date).await;

    let paid = paid(&db, account, instalment.date).await;

    assert_eq!(instalment.principal, paid.principal());
    assert_eq!(instalment.interest, paid.interest());
    assert_eq!(instalment.payment, paid.total());
}

/// Sure: test/models/loan/paid_breakdown_test.rb: "stops at the requested date"
#[tokio::test]
async fn stops_at_the_requested_date() {
    let db = fixture_db().await;
    let attrs = LoanAttrs {
        initial_balance: Some(dec("12000")),
        term_months: Some(12),
        ..LoanAttrs::ledger_defaults()
    };
    let account = create_loan_account(
        &db,
        "USD",
        &[
            opening_anchor(opening_date(), dec("12000")),
            txn(payment_date(), dec("-1066.19")),
            txn(date(2026, 3, 1), dec("-1066.19")),
        ],
        &attrs,
    )
    .await;
    enable_preview_features_for_family(&db, empty_family()).await;

    let paid = paid(&db, account, payment_date()).await;

    assert_eq!(Money::new(dec("946.19"), "USD"), paid.principal());
    assert_eq!(Money::new(dec("120"), "USD"), paid.interest());
}

/// Sure: test/models/loan/paid_breakdown_test.rb: "falls back to the current anchor when there is no opening anchor"
#[tokio::test]
async fn falls_back_to_the_current_anchor_when_there_is_no_opening_anchor() {
    let db = fixture_db().await;
    let attrs = LoanAttrs {
        initial_balance: Some(dec("12000")),
        term_months: Some(12),
        ..LoanAttrs::ledger_defaults()
    };
    let account = create_loan_account(
        &db,
        "USD",
        &[current_anchor(today(), dec("11053.81"))],
        &attrs,
    )
    .await;
    enable_preview_features_for_family(&db, empty_family()).await;
    let scheduled_interest: Decimal = schedule_of(&db, account)
        .await
        .payments()
        .iter()
        .filter(|payment| payment.date <= today())
        .map(|payment| payment.interest.amount())
        .sum();

    let paid = paid(&db, account, today()).await;

    assert_eq!(Money::new(dec("946.19"), "USD"), paid.principal());
    assert_eq!(Money::new(scheduled_interest, "USD"), paid.interest());
    assert!(paid.estimated_interest());
}

/// Sure: test/models/loan/paid_breakdown_test.rb: "uses a current anchor on or before a historical reference date"
#[tokio::test]
async fn uses_a_current_anchor_on_or_before_a_historical_reference_date() {
    let db = fixture_db().await;
    let attrs = LoanAttrs {
        initial_balance: Some(dec("12000")),
        term_months: Some(12),
        ..LoanAttrs::ledger_defaults()
    };
    let account = create_loan_account(
        &db,
        "USD",
        &[current_anchor(date(2026, 1, 15), dec("11000"))],
        &attrs,
    )
    .await;
    enable_preview_features_for_family(&db, empty_family()).await;

    let paid = paid(&db, account, date(2026, 2, 15)).await;

    assert_eq!(Money::new(dec("1000"), "USD"), paid.principal());
}

/// Sure: test/models/loan/paid_breakdown_test.rb: "falls back to the latest recorded balance on or before the reference date"
#[tokio::test]
async fn falls_back_to_the_latest_recorded_balance_on_or_before_the_reference_date() {
    let db = fixture_db().await;
    let attrs = LoanAttrs {
        initial_balance: Some(dec("12000")),
        term_months: Some(12),
        ..LoanAttrs::ledger_defaults()
    };
    let account = create_loan_account(&db, "USD", &[], &attrs).await;
    enable_preview_features_for_family(&db, empty_family()).await;
    insert_balance(&db, account, date(2026, 1, 31), dec("11000"), "USD").await;
    insert_balance(&db, account, date(2026, 3, 31), dec("9000"), "USD").await;

    let paid = paid(&db, account, date(2026, 2, 15)).await;

    assert_eq!(Money::new(dec("1000"), "USD"), paid.principal());
}

/// Sure: test/models/loan/paid_breakdown_test.rb: "falls back to zero principal when no balance is recorded"
#[tokio::test]
async fn falls_back_to_zero_principal_when_no_balance_is_recorded() {
    let db = fixture_db().await;
    let attrs = LoanAttrs {
        initial_balance: Some(dec("12000")),
        term_months: Some(12),
        ..LoanAttrs::ledger_defaults()
    };
    let account = create_loan_account(&db, "USD", &[], &attrs).await;
    enable_preview_features_for_family(&db, empty_family()).await;

    let paid = paid(&db, account, date(2026, 2, 15)).await;

    assert_eq!(Money::new(dec("0"), "USD"), paid.principal());
}

/// Sure: test/models/loan/paid_breakdown_test.rb: "clamps principal at zero when the balance exceeds what was borrowed"
#[tokio::test]
async fn clamps_principal_at_zero_when_the_balance_exceeds_what_was_borrowed() {
    let db = fixture_db().await;
    let attrs = LoanAttrs {
        initial_balance: Some(dec("12000")),
        term_months: Some(12),
        ..LoanAttrs::ledger_defaults()
    };
    let account = create_loan_account(&db, "USD", &[], &attrs).await;
    enable_preview_features_for_family(&db, empty_family()).await;
    insert_balance(&db, account, date(2026, 1, 31), dec("15000"), "USD").await;

    let paid = paid(&db, account, date(2026, 2, 15)).await;

    assert_eq!(Money::new(dec("0"), "USD"), paid.principal());
}

/// Sure: test/models/loan/paid_breakdown_test.rb: "has no paid breakdown without an account"
#[tokio::test]
async fn has_no_paid_breakdown_without_an_account() {
    let db = fixture_db().await;
    let loan = Loan {
        interest_rate: Some(dec("12")),
        term_months: Some(12),
        rate_type: Some("fixed".to_string()),
        start_date: Some(opening_date()),
        initial_balance: Some(dec("12000")),
        ..Loan::default()
    };

    let paid = loan
        .paid_breakdown(&db, payment_date(), today())
        .await
        .expect("the paid breakdown loads");

    assert!(paid.is_none());
}

/// Sure: test/models/loan/paid_breakdown_test.rb: "a new loan reports zero paid"
#[tokio::test]
async fn a_new_loan_reports_zero_paid() {
    let db = fixture_db().await;
    let attrs = LoanAttrs {
        initial_balance: Some(dec("12000")),
        term_months: Some(12),
        ..LoanAttrs::ledger_defaults()
    };
    let account = create_loan_account(
        &db,
        "USD",
        &[opening_anchor(opening_date(), dec("12000"))],
        &attrs,
    )
    .await;
    enable_preview_features_for_family(&db, empty_family()).await;

    let paid = paid(&db, account, opening_date()).await;

    assert_eq!(Money::new(dec("0"), "USD"), paid.principal());
    assert_eq!(Money::new(dec("0"), "USD"), paid.interest());
    assert_eq!(Money::new(dec("0"), "USD"), paid.total());
    assert_eq!(
        Ratios {
            principal: 0.0,
            interest: 0.0
        },
        paid.ratios()
    );
}

/// Sure: test/models/loan/paid_breakdown_test.rb: "a drawdown does not count as principal paid"
#[tokio::test]
async fn a_drawdown_does_not_count_as_principal_paid() {
    let db = fixture_db().await;
    let attrs = LoanAttrs {
        initial_balance: Some(dec("12000")),
        term_months: Some(12),
        ..LoanAttrs::ledger_defaults()
    };
    let account = create_loan_account(
        &db,
        "USD",
        &[
            opening_anchor(opening_date(), dec("12000")),
            txn(payment_date(), dec("-1066.19")),
            txn(date(2026, 2, 10), dec("5000")),
        ],
        &attrs,
    )
    .await;
    enable_preview_features_for_family(&db, empty_family()).await;

    let paid = paid(&db, account, date(2026, 2, 10)).await;

    assert_eq!(Money::new(dec("946.19"), "USD"), paid.principal());
    assert_eq!(Money::new(dec("120"), "USD"), paid.interest());
}

/// Sure: test/models/loan/paid_breakdown_test.rb: "has no paid breakdown when preview is off"
#[tokio::test]
async fn has_no_paid_breakdown_when_preview_is_off() {
    let db = fixture_db().await;
    let attrs = LoanAttrs {
        initial_balance: Some(dec("12000")),
        term_months: Some(12),
        ..LoanAttrs::ledger_defaults()
    };
    let account = create_loan_account(
        &db,
        "USD",
        &[
            opening_anchor(opening_date(), dec("12000")),
            txn(payment_date(), dec("-1066.19")),
        ],
        &attrs,
    )
    .await;

    let paid = load_loan(&db, empty_family(), account)
        .await
        .paid_breakdown(&db, payment_date(), today())
        .await
        .expect("the paid breakdown loads");

    assert!(paid.is_none());
}

/// Sure: test/models/loan/paid_breakdown_test.rb: "has no paid breakdown without terms"
#[tokio::test]
async fn has_no_paid_breakdown_without_terms() {
    let db = fixture_db().await;
    let account = create_loan_account(
        &db,
        "USD",
        &[opening_anchor(opening_date(), dec("12000"))],
        &LoanAttrs::default(),
    )
    .await;
    enable_preview_features_for_family(&db, empty_family()).await;

    let paid = load_loan(&db, empty_family(), account)
        .await
        .paid_breakdown(&db, payment_date(), today())
        .await
        .expect("the paid breakdown loads");

    assert!(paid.is_none());
}

/// Sure: test/models/loan/paid_breakdown_test.rb: "marks the breakdown incomplete when a payment cannot be converted"
#[tokio::test]
async fn marks_the_breakdown_incomplete_when_a_payment_cannot_be_converted() {
    let db = fixture_db().await;
    let attrs = LoanAttrs {
        initial_balance: Some(dec("12000")),
        term_months: Some(12),
        ..LoanAttrs::ledger_defaults()
    };
    let account = create_loan_account(
        &db,
        "USD",
        &[
            opening_anchor(opening_date(), dec("12000")),
            txn(payment_date(), dec("-1066.19")),
        ],
        &attrs,
    )
    .await;
    enable_preview_features_for_family(&db, empty_family()).await;
    create_transaction(
        &db,
        account,
        "EUR payment",
        payment_date(),
        dec("-100"),
        "EUR",
    )
    .await;

    let paid = paid(&db, account, payment_date()).await;

    assert!(paid.incomplete());
    assert!(!paid.estimated_interest());
    assert_eq!(Money::new(dec("946.19"), "USD"), paid.principal());
}

/// Sure: test/models/loan/paid_breakdown_test.rb: "is complete when every entry converts"
#[tokio::test]
async fn is_complete_when_every_entry_converts() {
    let db = fixture_db().await;
    let attrs = LoanAttrs {
        initial_balance: Some(dec("12000")),
        term_months: Some(12),
        ..LoanAttrs::ledger_defaults()
    };
    let account = create_loan_account(
        &db,
        "USD",
        &[
            opening_anchor(opening_date(), dec("12000")),
            txn(payment_date(), dec("-1066.19")),
        ],
        &attrs,
    )
    .await;
    enable_preview_features_for_family(&db, empty_family()).await;

    let paid = paid(&db, account, payment_date()).await;

    assert!(!paid.incomplete());
}

/// Sure: test/models/loan/paid_breakdown_test.rb: "the paid breakdown does not write missing-rate diagnostics"
#[tokio::test]
async fn the_paid_breakdown_does_not_write_missing_rate_diagnostics() {
    let db = fixture_db().await;
    let attrs = LoanAttrs {
        initial_balance: Some(dec("12000")),
        term_months: Some(12),
        ..LoanAttrs::ledger_defaults()
    };
    let account = create_loan_account(
        &db,
        "USD",
        &[opening_anchor(opening_date(), dec("12000"))],
        &attrs,
    )
    .await;
    enable_preview_features_for_family(&db, empty_family()).await;
    create_transaction(
        &db,
        account,
        "EUR transaction",
        payment_date(),
        dec("100"),
        "EUR",
    )
    .await;

    let before = debug_log_entry_count(&db).await;
    let _total = paid(&db, account, payment_date()).await.total();
    let after = debug_log_entry_count(&db).await;

    assert_eq!(before, after);
}
