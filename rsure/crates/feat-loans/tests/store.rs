//! The loan reader over Sure's fixtures (`accounts(:loan)` with `loans(:one)`).
mod common;

use common::*;
use kernel::test_support::identify;
use rust_decimal::Decimal;

#[tokio::test]
async fn loads_the_fixture_loan_with_its_account_facts() {
    let db = fixture_db().await;

    let loan = load_loan(&db, dylan_family(), identify("loan")).await;

    assert_eq!(loan.interest_rate, Some(dec("3.5")));
    assert_eq!(loan.term_months, Some(360));
    assert_eq!(loan.rate_type.as_deref(), Some("fixed"));
    assert_eq!(loan.day_count_convention, "thirty_360");
    let account = loan.account.expect("the loan has an account");
    assert_eq!(account.currency, "USD");
    assert_eq!(account.balance, Some(Decimal::from(500_000)));
}

#[tokio::test]
async fn a_memory_loan_reads_what_was_borrowed_from_its_balance() {
    let attrs = LoanAttrs {
        interest_rate: Some(dec("3.5")),
        term_months: Some(360),
        rate_type: Some("fixed".to_string()),
        ..LoanAttrs::default()
    };

    let loan = memory_loan("USD", Decimal::from(500_000), &attrs);

    assert_eq!(
        loan.original_balance().unwrap().amount(),
        Decimal::from(500_000)
    );
    assert!(loan.is_amortizable());
}
