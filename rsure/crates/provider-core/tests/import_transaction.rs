//! Ports of the `Account::ProviderImportAdapter#import_transaction` tests in
//! `test/models/account/provider_import_adapter_test.rb`. Each test keeps Sure's name in snake_case.
//! Test 14 (query counting) is not ported.

#[path = "common/transaction_helpers.rs"]
mod transaction_helpers;

use kernel::models::TransactionKind;
use kernel::test_support::identify;
use provider_core::import_adapter::{ImportError, ImportTransaction};
use rust_decimal_macros::dec;
use transaction_helpers::*;

fn invalid_message(error: ImportError) -> String {
    match error {
        ImportError::Invalid(message) => message,
        other => panic!("expected an invalid argument, got {other:?}"),
    }
}

#[tokio::test]
async fn imports_transaction_with_all_parameters() {
    let db = fixture_db().await;
    let account_id = identify("depository");
    let mut adapter = adapter(&db, "depository").await;
    let before = entry_count(&db, account_id).await;

    let entry = import(
        &db,
        &mut adapter,
        ImportTransaction::new(
            "plaid_test_123",
            dec!(100.50),
            "USD",
            today(),
            "Test Transaction",
            "plaid",
        ),
    )
    .await
    .unwrap();

    assert_eq!(before + 1, entry_count(&db, account_id).await);
    assert_eq!(dec!(100.50), entry.amount);
    assert_eq!(Some("USD".to_string()), entry.currency);
    assert_eq!(Some(today()), entry.date);
    assert_eq!("Test Transaction", entry.name);
}

#[tokio::test]
async fn imports_transaction_with_minimal_parameters() {
    let db = fixture_db().await;
    let account_id = identify("depository");
    let mut adapter = adapter(&db, "depository").await;
    let before = entry_count(&db, account_id).await;

    let entry = import(
        &db,
        &mut adapter,
        ImportTransaction::new(
            "simplefin_abc",
            dec!(50.00),
            "USD",
            today(),
            "Simple Transaction",
            "simplefin",
        ),
    )
    .await
    .unwrap();

    assert_eq!(before + 1, entry_count(&db, account_id).await);
    assert_eq!(dec!(50.00), entry.amount);
    assert_eq!(Some("simplefin_abc".to_string()), entry.external_id);
    assert_eq!(Some("simplefin".to_string()), entry.source);
    let transaction = transaction_of(&db, &entry).await;
    assert_eq!(None, transaction.category_id);
    assert_eq!(None, transaction.merchant_id);
}

#[tokio::test]
async fn applies_an_explicit_provider_kind_on_a_depository_account() {
    let db = fixture_db().await;
    let mut adapter = adapter(&db, "depository").await;

    let entry = import(
        &db,
        &mut adapter,
        ImportTransaction::new(
            "up_transfer_1",
            dec!(-50.00),
            "USD",
            today(),
            "Transfer to Savings",
            "up",
        )
        .with_kind(TransactionKind::FundsMovement),
    )
    .await
    .unwrap();

    assert_eq!(
        TransactionKind::FundsMovement,
        transaction_of(&db, &entry).await.kind
    );
}

#[tokio::test]
async fn account_type_kind_takes_precedence_over_an_explicit_provider_kind() {
    let db = fixture_db().await;
    let mut loan_adapter = adapter(&db, "loan").await;

    let entry = import(
        &db,
        &mut loan_adapter,
        ImportTransaction::new(
            "up_loan_repayment_1",
            dec!(-200.00),
            "USD",
            today(),
            "Home Loan Repayment",
            "up",
        )
        .with_kind(TransactionKind::FundsMovement),
    )
    .await
    .unwrap();

    assert_eq!(
        TransactionKind::LoanPayment,
        transaction_of(&db, &entry).await.kind,
        "a repayment on a Loan account must stay loan_payment, not the provider's funds_movement"
    );
}

#[tokio::test]
async fn re_importing_a_matched_loan_payment_leg_keeps_the_kinds_its_transfer_set() {
    let db = fixture_db().await;
    let family = dylan_family();
    let mut loan_adapter = adapter(&db, "loan").await;
    let mut checking_adapter = adapter(&db, "depository").await;

    let loan_entry = import(
        &db,
        &mut loan_adapter,
        ImportTransaction::new(
            "plaid_loan_inflow_1",
            dec!(-200.00),
            "USD",
            days_ago(0),
            "Loan Repayment Received",
            "plaid",
        ),
    )
    .await
    .unwrap();
    let checking_entry = import(
        &db,
        &mut checking_adapter,
        ImportTransaction::new(
            "plaid_checking_outflow_1",
            dec!(200.00),
            "USD",
            days_ago(0),
            "Loan Repayment",
            "plaid",
        ),
    )
    .await
    .unwrap();

    auto_match_transfers(&db, family).await;

    let loan_tx = transaction_of(&db, &loan_entry).await;
    let checking_tx = transaction_of(&db, &checking_entry).await;
    let transfer = transfer_of(&db, loan_tx.id).await;
    assert!(
        transfer.is_some(),
        "expected the two legs to be auto-matched"
    );
    confirm_transfer(&db, transfer.unwrap()).await;
    assert_eq!(
        TransactionKind::FundsMovement,
        transaction(&db, loan_tx.id).await.kind
    );
    assert_eq!(
        TransactionKind::LoanPayment,
        transaction(&db, checking_tx.id).await.kind
    );

    // The next sync of the loan account sees a negative amount on a Loan and would classify the
    // leg as loan_payment again, which makes budgets and reports count the same repayment as an
    // expense on both legs.
    import(
        &db,
        &mut loan_adapter,
        ImportTransaction::new(
            "plaid_loan_inflow_1",
            dec!(-200.00),
            "USD",
            days_ago(0),
            "Loan Repayment Received",
            "plaid",
        ),
    )
    .await
    .unwrap();

    assert_eq!(
        TransactionKind::FundsMovement,
        transaction(&db, loan_tx.id).await.kind
    );
    assert_eq!(
        TransactionKind::LoanPayment,
        transaction(&db, checking_tx.id).await.kind
    );
}

#[tokio::test]
async fn a_broker_deposit_labelled_as_a_contribution_keeps_no_category_once_matched_as_a_plain_transfer_leg()
 {
    let db = fixture_db().await;
    let family = dylan_family();
    let mut broker = adapter(&db, "investment").await;
    let deposit = || {
        ImportTransaction::new(
            "broker_deposit_1",
            dec!(-250.00),
            "USD",
            today(),
            "Deposit",
            "plaid",
        )
        .with_investment_activity_label("Contribution")
    };

    let broker_entry = import(&db, &mut broker, deposit()).await.unwrap();
    let broker_tx = transaction_of(&db, &broker_entry).await;
    assert_eq!(
        Some(investment_contributions_category(&db, family).await),
        broker_tx.category_id
    );

    let checking = insert_manual_entry(
        &db,
        ManualEntry {
            account_id: identify("depository"),
            date: today(),
            amount: dec!(250),
            currency: "USD",
            name: "To broker",
            created_at: None,
            parent_entry_id: None,
            import_id: None,
        },
    )
    .await;
    let checking_tx = transaction_of(&db, &checking).await;
    let transfer = create_pending_transfer(&db, broker_tx.id, checking_tx.id, dec!(250)).await;
    confirm_transfer(&db, transfer).await;

    let broker_tx = transaction(&db, broker_tx.id).await;
    assert_eq!(TransactionKind::FundsMovement, broker_tx.kind);
    assert_eq!(None, broker_tx.category_id);

    import(&db, &mut broker, deposit()).await.unwrap();

    let broker_tx = transaction(&db, broker_tx.id).await;
    assert_eq!(TransactionKind::FundsMovement, broker_tx.kind);
    assert_eq!(None, broker_tx.category_id);
}

#[tokio::test]
async fn a_deposit_labelled_as_a_contribution_on_a_bank_account_stays_a_standard_inflow() {
    let db = fixture_db().await;
    let mut adapter = adapter(&db, "depository").await;

    let entry = import(
        &db,
        &mut adapter,
        ImportTransaction::new(
            "snaptrade_chequing_deposit_1",
            dec!(-1500.00),
            "USD",
            today(),
            "Payroll deposit",
            "snaptrade",
        )
        .with_investment_activity_label("Contribution"),
    )
    .await
    .unwrap();

    let transaction = transaction_of(&db, &entry).await;
    assert_eq!(TransactionKind::Standard, transaction.kind);
    assert_eq!(None, transaction.category_id);
}

#[tokio::test]
async fn re_importing_a_contribution_the_user_turned_into_a_plain_transfer_keeps_that_choice() {
    let db = fixture_db().await;
    let mut adapter = adapter(&db, "depository").await;
    let checking_entry = import(
        &db,
        &mut adapter,
        ImportTransaction::new(
            "plaid_checking_to_broker",
            dec!(300.00),
            "USD",
            today(),
            "To broker",
            "plaid",
        ),
    )
    .await
    .unwrap();
    let broker = insert_manual_entry(
        &db,
        ManualEntry {
            account_id: identify("investment"),
            date: today(),
            amount: dec!(-300),
            currency: "USD",
            name: "From checking",
            created_at: None,
            parent_entry_id: None,
            import_id: None,
        },
    )
    .await;
    let checking_tx = transaction_of(&db, &checking_entry).await;
    let broker_tx = transaction_of(&db, &broker).await;
    let transfer = create_pending_transfer(&db, broker_tx.id, checking_tx.id, dec!(300)).await;
    confirm_transfer(&db, transfer).await;
    update_investment_contribution(&db, transfer, false).await;

    // A provider kind hint makes the adapter re-derive the leg from its transfer.
    import(
        &db,
        &mut adapter,
        ImportTransaction::new(
            "plaid_checking_to_broker",
            dec!(300.00),
            "USD",
            today(),
            "To broker",
            "plaid",
        )
        .with_kind(TransactionKind::Standard),
    )
    .await
    .unwrap();

    assert_eq!(
        TransactionKind::FundsMovement,
        transaction(&db, checking_tx.id).await.kind
    );
}

#[tokio::test]
async fn re_importing_an_unconfirmed_auto_matched_leg_does_not_give_it_a_transfer_kind() {
    let db = fixture_db().await;
    let family = dylan_family();
    let mut loan_adapter = adapter(&db, "loan").await;
    let mut checking_adapter = adapter(&db, "depository").await;
    import(
        &db,
        &mut loan_adapter,
        ImportTransaction::new(
            "plaid_loan_inflow_pending",
            dec!(-200.00),
            "USD",
            today(),
            "Loan Repayment Received",
            "plaid",
        ),
    )
    .await
    .unwrap();
    let checking_entry = import(
        &db,
        &mut checking_adapter,
        ImportTransaction::new(
            "plaid_checking_outflow_pending",
            dec!(200.00),
            "USD",
            today(),
            "Loan Repayment",
            "plaid",
        ),
    )
    .await
    .unwrap();

    auto_match_transfers(&db, family).await;
    let checking_tx = transaction_of(&db, &checking_entry).await;
    let transfer = transfer_of(&db, checking_tx.id).await;
    assert!(
        transfer.is_some(),
        "expected the two legs to be auto-matched"
    );
    assert!(is_pending(transfer_status(&db, transfer.unwrap()).await));

    import(
        &db,
        &mut checking_adapter,
        ImportTransaction::new(
            "plaid_checking_outflow_pending",
            dec!(200.00),
            "USD",
            today(),
            "Loan Repayment",
            "plaid",
        )
        .with_kind(TransactionKind::FundsMovement),
    )
    .await
    .unwrap();

    let checking_tx = transaction(&db, checking_tx.id).await;
    assert_eq!(TransactionKind::FundsMovement, checking_tx.kind);
    assert_ne!(TransactionKind::LoanPayment, checking_tx.kind);
}

#[tokio::test]
async fn a_provider_transfer_hint_does_not_overwrite_the_kind_of_a_matched_payment_leg() {
    let db = fixture_db().await;
    let family = dylan_family();
    let mut loan_adapter = adapter(&db, "loan").await;
    let mut checking_adapter = adapter(&db, "depository").await;
    import(
        &db,
        &mut loan_adapter,
        ImportTransaction::new(
            "up_loan_inflow_1",
            dec!(-150.00),
            "USD",
            today(),
            "Loan Repayment Received",
            "up",
        ),
    )
    .await
    .unwrap();
    let checking_entry = import(
        &db,
        &mut checking_adapter,
        ImportTransaction::new(
            "up_checking_outflow_1",
            dec!(150.00),
            "USD",
            today(),
            "Loan Repayment",
            "up",
        ),
    )
    .await
    .unwrap();

    auto_match_transfers(&db, family).await;
    let checking_tx = transaction_of(&db, &checking_entry).await;
    let transfer = transfer_of(&db, checking_tx.id).await;
    assert!(
        transfer.is_some(),
        "expected the two legs to be auto-matched"
    );
    confirm_transfer(&db, transfer.unwrap()).await;
    assert_eq!(
        TransactionKind::LoanPayment,
        transaction(&db, checking_tx.id).await.kind
    );

    // Up flags the outgoing leg as an internal transfer (transferAccount).
    import(
        &db,
        &mut checking_adapter,
        ImportTransaction::new(
            "up_checking_outflow_1",
            dec!(150.00),
            "USD",
            today(),
            "Loan Repayment",
            "up",
        )
        .with_kind(TransactionKind::FundsMovement),
    )
    .await
    .unwrap();

    assert_eq!(
        TransactionKind::LoanPayment,
        transaction(&db, checking_tx.id).await.kind
    );
}

#[tokio::test]
async fn re_importing_a_matched_leg_repairs_a_kind_an_earlier_sync_overwrote() {
    let db = fixture_db().await;
    let family = dylan_family();
    let mut loan_adapter = adapter(&db, "loan").await;
    let mut checking_adapter = adapter(&db, "depository").await;
    let loan_entry = import(
        &db,
        &mut loan_adapter,
        ImportTransaction::new(
            "plaid_loan_inflow_legacy",
            dec!(-300.00),
            "USD",
            today(),
            "Loan Repayment Received",
            "plaid",
        ),
    )
    .await
    .unwrap();
    import(
        &db,
        &mut checking_adapter,
        ImportTransaction::new(
            "plaid_checking_outflow_legacy",
            dec!(300.00),
            "USD",
            today(),
            "Loan Repayment",
            "plaid",
        ),
    )
    .await
    .unwrap();
    auto_match_transfers(&db, family).await;
    let loan_tx = transaction_of(&db, &loan_entry).await;
    let transfer = transfer_of(&db, loan_tx.id).await;
    assert!(
        transfer.is_some(),
        "expected the two legs to be auto-matched"
    );
    confirm_transfer(&db, transfer.unwrap()).await;

    // State left behind by syncs before the fix: the matched inflow was turned back into loan_payment.
    set_transaction_kind(&db, loan_tx.id, "loan_payment").await;

    import(
        &db,
        &mut loan_adapter,
        ImportTransaction::new(
            "plaid_loan_inflow_legacy",
            dec!(-300.00),
            "USD",
            today(),
            "Loan Repayment Received",
            "plaid",
        ),
    )
    .await
    .unwrap();

    assert_eq!(
        TransactionKind::FundsMovement,
        transaction(&db, loan_tx.id).await.kind
    );
}

#[tokio::test]
async fn a_rejected_match_takes_the_account_kind_again_on_re_import() {
    let db = fixture_db().await;
    let family = dylan_family();
    let mut loan_adapter = adapter(&db, "loan").await;
    let mut checking_adapter = adapter(&db, "depository").await;
    let loan_entry = import(
        &db,
        &mut loan_adapter,
        ImportTransaction::new(
            "plaid_loan_inflow_rejected",
            dec!(-120.00),
            "USD",
            today(),
            "Loan Repayment Received",
            "plaid",
        ),
    )
    .await
    .unwrap();
    import(
        &db,
        &mut checking_adapter,
        ImportTransaction::new(
            "plaid_checking_outflow_rejected",
            dec!(120.00),
            "USD",
            today(),
            "Loan Repayment",
            "plaid",
        ),
    )
    .await
    .unwrap();
    auto_match_transfers(&db, family).await;
    let loan_tx = transaction_of(&db, &loan_entry).await;
    reject_transfer(&db, transfer_of(&db, loan_tx.id).await.unwrap()).await;

    import(
        &db,
        &mut loan_adapter,
        ImportTransaction::new(
            "plaid_loan_inflow_rejected",
            dec!(-120.00),
            "USD",
            today(),
            "Loan Repayment Received",
            "plaid",
        ),
    )
    .await
    .unwrap();

    assert_eq!(None, transfer_of(&db, loan_tx.id).await);
    assert_eq!(
        TransactionKind::LoanPayment,
        transaction(&db, loan_tx.id).await.kind
    );
}

#[tokio::test]
async fn an_unmatched_provider_leg_still_takes_the_provider_kind_on_re_import() {
    let db = fixture_db().await;
    let mut adapter = adapter(&db, "depository").await;
    let entry = import(
        &db,
        &mut adapter,
        ImportTransaction::new(
            "up_unmatched_1",
            dec!(-40.00),
            "USD",
            today(),
            "Round Up",
            "up",
        ),
    )
    .await
    .unwrap();
    assert_eq!(
        TransactionKind::Standard,
        transaction_of(&db, &entry).await.kind
    );

    import(
        &db,
        &mut adapter,
        ImportTransaction::new(
            "up_unmatched_1",
            dec!(-40.00),
            "USD",
            today(),
            "Round Up",
            "up",
        )
        .with_kind(TransactionKind::FundsMovement),
    )
    .await
    .unwrap();

    assert_eq!(
        TransactionKind::FundsMovement,
        transaction(&db, transaction_of(&db, &entry).await.id)
            .await
            .kind
    );
}

#[tokio::test]
async fn updates_existing_transaction_instead_of_creating_duplicate() {
    let db = fixture_db().await;
    let account_id = identify("depository");
    let mut adapter = adapter(&db, "depository").await;
    let entry = import(
        &db,
        &mut adapter,
        ImportTransaction::new(
            "plaid_duplicate_test",
            dec!(100.00),
            "USD",
            today(),
            "Original Name",
            "plaid",
        ),
    )
    .await
    .unwrap();

    let before = entry_count(&db, account_id).await;
    let updated = import(
        &db,
        &mut adapter,
        ImportTransaction::new(
            "plaid_duplicate_test",
            dec!(200.00),
            "USD",
            today(),
            "Updated Name",
            "plaid",
        ),
    )
    .await
    .unwrap();

    assert_eq!(before, entry_count(&db, account_id).await);
    assert_eq!(entry.id, updated.id);
    assert_eq!(dec!(200.00), updated.amount);
    assert_eq!("Updated Name", updated.name);
}

#[tokio::test]
async fn keeps_a_locked_date_and_amount_on_re_import() {
    let db = fixture_db().await;
    let mut adapter = adapter(&db, "depository").await;
    let entry = import(
        &db,
        &mut adapter,
        ImportTransaction::new(
            "plaid_locked_financials",
            dec!(100.00),
            "USD",
            days_ago(3),
            "Original Name",
            "plaid",
        ),
    )
    .await
    .unwrap();

    // A user edit that locks the fields without marking the entry user_modified, as
    // PATCH /api/v1/transactions/:id does when user_modified is not sent.
    set_entry_and_lock(
        &db,
        entry.id,
        EntryFields {
            date: Some(days_ago(1)),
            amount: Some(dec!(80.00)),
            ..Default::default()
        },
        &["date", "amount"],
    )
    .await;
    assert!(!entry_row_user_modified(&db, entry.id).await);

    let updated = import(
        &db,
        &mut adapter,
        ImportTransaction::new(
            "plaid_locked_financials",
            dec!(100.00),
            "EUR",
            days_ago(3),
            "Provider Name",
            "plaid",
        ),
    )
    .await
    .unwrap();

    assert_eq!(entry.id, updated.id);
    let stored = entry_row(&db, updated.id).await;
    assert_eq!(Some(days_ago(1)), stored.date);
    assert_eq!(dec!(80.00), stored.amount);
    assert_eq!(Some("USD".to_string()), stored.currency);
    assert_eq!("Provider Name", stored.name);
}

#[tokio::test]
async fn classifies_a_re_imported_loan_entry_by_its_locked_amount_not_the_providers() {
    let db = fixture_db().await;
    let mut loan_adapter = adapter(&db, "loan").await;
    let entry = import(
        &db,
        &mut loan_adapter,
        ImportTransaction::new(
            "plaid_loan_locked_amount",
            dec!(-200.00),
            "USD",
            today(),
            "Loan Repayment",
            "plaid",
        ),
    )
    .await
    .unwrap();
    assert_eq!(
        TransactionKind::LoanPayment,
        transaction_of(&db, &entry).await.kind
    );

    set_entry_and_lock(
        &db,
        entry.id,
        EntryFields {
            amount: Some(dec!(50.00)),
            ..Default::default()
        },
        &["amount"],
    )
    .await;
    set_transaction_kind(&db, transaction_of(&db, &entry).await.id, "standard").await;

    import(
        &db,
        &mut loan_adapter,
        ImportTransaction::new(
            "plaid_loan_locked_amount",
            dec!(-200.00),
            "USD",
            today(),
            "Loan Repayment",
            "plaid",
        ),
    )
    .await
    .unwrap();

    let stored = entry_row(&db, entry.id).await;
    assert_eq!(dec!(50.00), stored.amount);
    assert_eq!(
        TransactionKind::Standard,
        transaction_of(&db, &stored).await.kind
    );
}

#[tokio::test]
async fn updates_an_unlocked_amount_while_keeping_a_locked_date() {
    let db = fixture_db().await;
    let mut adapter = adapter(&db, "depository").await;
    let entry = import(
        &db,
        &mut adapter,
        ImportTransaction::new(
            "plaid_locked_date_only",
            dec!(100.00),
            "USD",
            days_ago(3),
            "Original Name",
            "plaid",
        ),
    )
    .await
    .unwrap();

    set_entry_and_lock(
        &db,
        entry.id,
        EntryFields {
            date: Some(days_ago(1)),
            ..Default::default()
        },
        &["date"],
    )
    .await;

    let updated = import(
        &db,
        &mut adapter,
        ImportTransaction::new(
            "plaid_locked_date_only",
            dec!(120.00),
            "USD",
            days_ago(3),
            "Original Name",
            "plaid",
        ),
    )
    .await
    .unwrap();

    let stored = entry_row(&db, updated.id).await;
    assert_eq!(Some(days_ago(1)), stored.date);
    assert_eq!(dec!(120.00), stored.amount);
}

#[tokio::test]
async fn allows_same_external_id_from_different_sources_without_collision() {
    let db = fixture_db().await;
    let account_id = identify("depository");
    let mut adapter = adapter(&db, "depository").await;
    let simplefin_entry = import(
        &db,
        &mut adapter,
        ImportTransaction::new(
            "transaction_123",
            dec!(100.00),
            "USD",
            today(),
            "SimpleFin Transaction",
            "simplefin",
        ),
    )
    .await
    .unwrap();

    let before = entry_count(&db, account_id).await;
    let plaid_entry = import(
        &db,
        &mut adapter,
        ImportTransaction::new(
            "transaction_123",
            dec!(200.00),
            "USD",
            today(),
            "Plaid Transaction",
            "plaid",
        ),
    )
    .await
    .unwrap();

    assert_eq!(before + 1, entry_count(&db, account_id).await);
    assert_ne!(simplefin_entry.id, plaid_entry.id);
    assert_eq!(Some("simplefin".to_string()), simplefin_entry.source);
    assert_eq!(Some("plaid".to_string()), plaid_entry.source);
    assert_eq!(
        Some("transaction_123".to_string()),
        simplefin_entry.external_id
    );
    assert_eq!(Some("transaction_123".to_string()), plaid_entry.external_id);
}

#[tokio::test]
async fn raises_error_when_external_id_is_missing() {
    let db = fixture_db().await;
    let mut adapter = adapter(&db, "depository").await;

    let error = import(
        &db,
        &mut adapter,
        ImportTransaction::new("", dec!(100.00), "USD", today(), "Test", "plaid"),
    )
    .await
    .unwrap_err();

    assert_eq!("external_id is required", invalid_message(error));
}

#[tokio::test]
async fn raises_error_when_source_is_missing() {
    let db = fixture_db().await;
    let mut adapter = adapter(&db, "depository").await;

    let error = import(
        &db,
        &mut adapter,
        ImportTransaction::new("test_123", dec!(100.00), "USD", today(), "Test", ""),
    )
    .await
    .unwrap_err();

    assert_eq!("source is required", invalid_message(error));
}

#[tokio::test]
async fn raises_error_when_external_id_collision_occurs_across_different_entryable_types_for_transaction()
 {
    let db = fixture_db().await;
    let investment = identify("investment");
    let mut adapter = adapter(&db, "investment").await;
    insert_trade_entry(&db, investment, identify("aapl"), "collision_test", "plaid").await;

    let error = import(
        &db,
        &mut adapter,
        ImportTransaction::new(
            "collision_test",
            dec!(100.00),
            "USD",
            today(),
            "Test Transaction",
            "plaid",
        ),
    )
    .await
    .unwrap_err();

    let message = invalid_message(error);
    assert!(
        message.contains("Entry with external_id")
            && message.contains("already exists with different entryable type"),
        "unexpected message: {message}"
    );
}

#[tokio::test]
async fn claims_manual_transaction_when_provider_syncs_matching_transaction() {
    let db = fixture_db().await;
    let account_id = identify("depository");
    let manual = insert_manual_entry(
        &db,
        ManualEntry {
            account_id,
            date: today(),
            amount: dec!(42.50),
            currency: "USD",
            name: "Coffee Shop",
            created_at: None,
            parent_entry_id: None,
            import_id: None,
        },
    )
    .await;
    assert_eq!(None, manual.external_id);
    assert_eq!(None, manual.source);

    let mut adapter = adapter(&db, "depository").await;
    let before = entry_count(&db, account_id).await;
    let entry = import(
        &db,
        &mut adapter,
        ImportTransaction::new(
            "lunchflow_12345",
            dec!(42.50),
            "USD",
            today(),
            "Coffee Shop - Lunchflow",
            "lunchflow",
        ),
    )
    .await
    .unwrap();

    assert_eq!(before, entry_count(&db, account_id).await);
    assert_eq!(manual.id, entry.id);
    assert_eq!(Some("lunchflow_12345".to_string()), entry.external_id);
    assert_eq!(Some("lunchflow".to_string()), entry.source);
    assert_eq!("Coffee Shop - Lunchflow", entry.name);
}

#[tokio::test]
async fn never_claims_a_part_of_a_split_entry_for_a_matching_provider_transaction() {
    let db = fixture_db().await;
    let account_id = identify("depository");
    let parent = insert_manual_entry(
        &db,
        ManualEntry {
            account_id,
            date: today(),
            amount: dec!(37.50),
            currency: "USD",
            name: "Market",
            created_at: None,
            parent_entry_id: None,
            import_id: None,
        },
    )
    .await;
    // The split's child: a share of the parent's movement.
    let household = insert_manual_entry(
        &db,
        ManualEntry {
            account_id,
            date: today(),
            amount: dec!(12.50),
            currency: "USD",
            name: "Household",
            created_at: None,
            parent_entry_id: Some(parent.id),
            import_id: None,
        },
    )
    .await;

    let mut adapter = adapter(&db, "depository").await;
    let before = entry_count(&db, account_id).await;
    let entry = import(
        &db,
        &mut adapter,
        ImportTransaction::new(
            "lunchflow_678",
            dec!(12.50),
            "USD",
            today(),
            "Hardware store",
            "lunchflow",
        ),
    )
    .await
    .unwrap();

    assert_eq!(before + 1, entry_count(&db, account_id).await);
    assert_ne!(household.id, entry.id);
    let stored = entry_row(&db, household.id).await;
    assert_eq!(
        (None, None, "Household".to_string(), Some(parent.id)),
        (
            stored.external_id,
            stored.source,
            stored.name,
            stored.parent_entry_id
        )
    );
}

#[tokio::test]
async fn claims_csv_imported_transaction_when_provider_syncs_matching_transaction() {
    let db = fixture_db().await;
    let account_id = identify("depository");
    let import_id = insert_complete_import(&db, dylan_family()).await;
    let csv_entry = insert_manual_entry(
        &db,
        ManualEntry {
            account_id,
            date: days_ago(1),
            amount: dec!(125.00),
            currency: "USD",
            name: "Grocery Store",
            created_at: None,
            parent_entry_id: None,
            import_id: Some(import_id),
        },
    )
    .await;
    assert_eq!(None, csv_entry.external_id);
    assert_eq!(None, csv_entry.source);
    assert_eq!(Some(import_id), csv_entry.import_id);

    let mut adapter = adapter(&db, "depository").await;
    let before = entry_count(&db, account_id).await;
    let entry = import(
        &db,
        &mut adapter,
        ImportTransaction::new(
            "plaid_csv_match",
            dec!(125.00),
            "USD",
            days_ago(1),
            "Grocery Store - Plaid",
            "plaid",
        ),
    )
    .await
    .unwrap();

    assert_eq!(before, entry_count(&db, account_id).await);
    assert_eq!(csv_entry.id, entry.id);
    assert_eq!(Some("plaid_csv_match".to_string()), entry.external_id);
    assert_eq!(Some("plaid".to_string()), entry.source);
    assert_eq!(
        Some(import_id),
        entry.import_id,
        "should preserve the import_id"
    );
}

#[tokio::test]
async fn does_not_claim_transaction_when_date_does_not_match() {
    let db = fixture_db().await;
    let account_id = identify("depository");
    let manual = insert_manual_entry(
        &db,
        ManualEntry {
            account_id,
            date: days_ago(5),
            amount: dec!(50.00),
            currency: "USD",
            name: "Restaurant",
            created_at: None,
            parent_entry_id: None,
            import_id: None,
        },
    )
    .await;

    let mut adapter = adapter(&db, "depository").await;
    let before = entry_count(&db, account_id).await;
    let entry = import(
        &db,
        &mut adapter,
        ImportTransaction::new(
            "lunchflow_different_date",
            dec!(50.00),
            "USD",
            today(),
            "Restaurant",
            "lunchflow",
        ),
    )
    .await
    .unwrap();

    assert_eq!(before + 1, entry_count(&db, account_id).await);
    assert_ne!(manual.id, entry.id);
}

#[tokio::test]
async fn does_not_claim_transaction_when_amount_does_not_match() {
    let db = fixture_db().await;
    let account_id = identify("depository");
    let manual = insert_manual_entry(
        &db,
        ManualEntry {
            account_id,
            date: today(),
            amount: dec!(50.00),
            currency: "USD",
            name: "Restaurant",
            created_at: None,
            parent_entry_id: None,
            import_id: None,
        },
    )
    .await;

    let mut adapter = adapter(&db, "depository").await;
    let before = entry_count(&db, account_id).await;
    let entry = import(
        &db,
        &mut adapter,
        ImportTransaction::new(
            "lunchflow_different_amount",
            dec!(51.00),
            "USD",
            today(),
            "Restaurant",
            "lunchflow",
        ),
    )
    .await
    .unwrap();

    assert_eq!(before + 1, entry_count(&db, account_id).await);
    assert_ne!(manual.id, entry.id);
}

#[tokio::test]
async fn does_not_claim_transaction_when_currency_does_not_match() {
    let db = fixture_db().await;
    let account_id = identify("depository");
    let manual = insert_manual_entry(
        &db,
        ManualEntry {
            account_id,
            date: today(),
            amount: dec!(50.00),
            currency: "EUR",
            name: "Restaurant",
            created_at: None,
            parent_entry_id: None,
            import_id: None,
        },
    )
    .await;

    let mut adapter = adapter(&db, "depository").await;
    let before = entry_count(&db, account_id).await;
    let entry = import(
        &db,
        &mut adapter,
        ImportTransaction::new(
            "lunchflow_different_currency",
            dec!(50.00),
            "USD",
            today(),
            "Restaurant",
            "lunchflow",
        ),
    )
    .await
    .unwrap();

    assert_eq!(before + 1, entry_count(&db, account_id).await);
    assert_ne!(manual.id, entry.id);
}

#[tokio::test]
async fn does_not_claim_transaction_that_already_has_external_id_from_different_provider() {
    let db = fixture_db().await;
    let account_id = identify("depository");
    let mut adapter = adapter(&db, "depository").await;
    let simplefin_entry = import(
        &db,
        &mut adapter,
        ImportTransaction::new(
            "simplefin_123",
            dec!(30.00),
            "USD",
            today(),
            "Gas Station",
            "simplefin",
        ),
    )
    .await
    .unwrap();

    let before = entry_count(&db, account_id).await;
    let entry = import(
        &db,
        &mut adapter,
        ImportTransaction::new(
            "lunchflow_gas",
            dec!(30.00),
            "USD",
            today(),
            "Gas Station",
            "lunchflow",
        ),
    )
    .await
    .unwrap();

    assert_eq!(before + 1, entry_count(&db, account_id).await);
    assert_ne!(simplefin_entry.id, entry.id);
    assert_eq!(Some("lunchflow".to_string()), entry.source);
    assert_eq!(
        Some("simplefin".to_string()),
        entry_row(&db, simplefin_entry.id).await.source
    );
}

#[tokio::test]
async fn claims_oldest_matching_manual_transaction_when_multiple_exist() {
    let db = fixture_db().await;
    let account_id = identify("depository");
    let older = insert_manual_entry(
        &db,
        ManualEntry {
            account_id,
            date: today(),
            amount: dec!(20.00),
            currency: "USD",
            name: "Parking - Old",
            created_at: Some(hours_ago(2)),
            parent_entry_id: None,
            import_id: None,
        },
    )
    .await;
    let newer = insert_manual_entry(
        &db,
        ManualEntry {
            account_id,
            date: today(),
            amount: dec!(20.00),
            currency: "USD",
            name: "Parking - New",
            created_at: Some(hours_ago(1)),
            parent_entry_id: None,
            import_id: None,
        },
    )
    .await;

    let mut adapter = adapter(&db, "depository").await;
    let before = entry_count(&db, account_id).await;
    let entry = import(
        &db,
        &mut adapter,
        ImportTransaction::new(
            "lunchflow_parking",
            dec!(20.00),
            "USD",
            today(),
            "Parking - Provider",
            "lunchflow",
        ),
    )
    .await
    .unwrap();

    assert_eq!(before, entry_count(&db, account_id).await);
    assert_eq!(older.id, entry.id);
    assert_eq!(Some("lunchflow_parking".to_string()), entry.external_id);
    assert_eq!(None, entry_row(&db, newer.id).await.external_id);
}

#[tokio::test]
async fn claims_a_transaction_entered_ahead_of_time_when_the_provider_books_it_a_few_days_off() {
    let db = fixture_db().await;
    let account_id = identify("depository");
    let scheduled = create_user_entered_transaction(
        &db,
        account_id,
        days_ago(2),
        dec!(200),
        "Gas bill",
        Some(days_ago_time(10)),
    )
    .await;

    let mut adapter = adapter(&db, "depository").await;
    let before = entry_count(&db, account_id).await;
    let entry = import(
        &db,
        &mut adapter,
        ImportTransaction::new(
            "enable_banking_gas",
            dec!(200),
            "USD",
            today(),
            "PRLV GAZ",
            "enable_banking",
        ),
    )
    .await
    .unwrap();

    assert_eq!(before, entry_count(&db, account_id).await);
    assert_eq!(scheduled.id, entry.id);
    assert_eq!(Some("enable_banking_gas".to_string()), entry.external_id);
    assert_eq!(
        Some(today()),
        entry.date,
        "moves to the day the provider booked it"
    );
    assert_eq!("Gas bill", entry.name, "keeps the user's own name");
}

#[tokio::test]
async fn does_not_claim_a_transaction_entered_ahead_of_time_outside_the_matching_window() {
    let db = fixture_db().await;
    let account_id = identify("depository");
    let scheduled = create_user_entered_transaction(
        &db,
        account_id,
        days_ago(10),
        dec!(200),
        "Gas bill",
        Some(days_ago_time(20)),
    )
    .await;

    let mut adapter = adapter(&db, "depository").await;
    let before = entry_count(&db, account_id).await;
    let entry = import(
        &db,
        &mut adapter,
        ImportTransaction::new(
            "enable_banking_gas_late",
            dec!(200),
            "USD",
            today(),
            "PRLV GAZ",
            "enable_banking",
        ),
    )
    .await
    .unwrap();

    assert_eq!(before + 1, entry_count(&db, account_id).await);
    assert_ne!(scheduled.id, entry.id);
}

#[tokio::test]
async fn preserves_transaction_tags_when_re_importing_existing_transaction() {
    let db = fixture_db().await;
    let family = dylan_family();
    let mut adapter = adapter(&db, "depository").await;
    let tag = create_tag(&db, family, "Salary").await;

    let entry = import(
        &db,
        &mut adapter,
        ImportTransaction::new(
            "plaid_tag_test",
            dec!(1000.00),
            "USD",
            today(),
            "Paycheck",
            "plaid",
        ),
    )
    .await
    .unwrap();

    let transaction_id = transaction_of(&db, &entry).await.id;
    tag_transaction(&db, tag, transaction_id).await;
    assert_eq!(vec![tag], tags_of(&db, transaction_id).await);

    let before = entry_count(&db, identify("depository")).await;
    let updated = import(
        &db,
        &mut adapter,
        ImportTransaction::new(
            "plaid_tag_test",
            dec!(1000.00),
            "USD",
            today(),
            "Updated Paycheck Name",
            "plaid",
        ),
    )
    .await
    .unwrap();

    assert_eq!(before, entry_count(&db, identify("depository")).await);
    assert_eq!(entry.id, updated.id);
    assert_eq!(
        vec![tag],
        tags_of(&db, transaction_of(&db, &updated).await.id).await
    );
}

#[tokio::test]
async fn refreshes_provider_metadata_on_a_user_modified_entry() {
    let db = fixture_db().await;
    let mut adapter = adapter(&db, "depository").await;
    let entry = import(
        &db,
        &mut adapter,
        ImportTransaction::new("user_mod_extra", dec!(12.0), "USD", today(), "Amazon", "plaid")
            .with_extra(serde_json::json!({ "plaid": { "payment_channel": "online", "payment_meta": { "payee": "Amazon" } } }))
            .with_replace_extra_namespaces(["plaid"]),
    )
    .await
    .unwrap();

    let transaction_id = transaction_of(&db, &entry).await.id;
    set_transaction_locks(&db, transaction_id, "category_id").await;
    mark_user_modified(&db, entry.id).await;

    import(
        &db,
        &mut adapter,
        ImportTransaction::new(
            "user_mod_extra",
            dec!(12.0),
            "USD",
            today(),
            "Amazon",
            "plaid",
        )
        .with_extra(serde_json::json!({ "plaid": { "payment_channel": "in store" } }))
        .with_replace_extra_namespaces(["plaid"]),
    )
    .await
    .unwrap();

    let plaid_extra = transaction(&db, transaction_id).await.extra["plaid"].clone();
    assert_eq!("in store", plaid_extra["payment_channel"]);
    assert!(
        plaid_extra.get("payment_meta").is_none(),
        "a dropped field must not survive on a user-modified entry"
    );
}

#[tokio::test]
async fn leaves_metadata_alone_on_an_entry_that_is_also_import_locked() {
    let db = fixture_db().await;
    let mut adapter = adapter(&db, "depository").await;
    let entry = import(
        &db,
        &mut adapter,
        ImportTransaction::new(
            "user_mod_import_locked",
            dec!(12.0),
            "USD",
            today(),
            "Amazon",
            "plaid",
        )
        .with_extra(serde_json::json!({ "plaid": { "payment_channel": "online" } }))
        .with_replace_extra_namespaces(["plaid"]),
    )
    .await
    .unwrap();

    set_import_locked(&db, entry.id).await;
    mark_user_modified(&db, entry.id).await;

    import(
        &db,
        &mut adapter,
        ImportTransaction::new(
            "user_mod_import_locked",
            dec!(12.0),
            "USD",
            today(),
            "Amazon",
            "plaid",
        )
        .with_extra(serde_json::json!({ "plaid": { "payment_channel": "in store" } }))
        .with_replace_extra_namespaces(["plaid"]),
    )
    .await
    .unwrap();

    let stored = transaction_of(&db, &entry_row(&db, entry.id).await).await;
    assert_eq!("online", stored.extra["plaid"]["payment_channel"]);
}

#[tokio::test]
async fn refreshing_a_protected_entry_leaves_user_owned_extra_keys_alone() {
    let db = fixture_db().await;
    let mut adapter = adapter(&db, "depository").await;
    let entry = import(
        &db,
        &mut adapter,
        ImportTransaction::new(
            "user_mod_exchange_rate",
            dec!(12.0),
            "EUR",
            today(),
            "Wise transfer",
            "wise",
        )
        .with_extra(serde_json::json!({ "exchange_rate": "1.05", "wise": { "status": "pending" } }))
        .with_replace_extra_namespaces(["wise"]),
    )
    .await
    .unwrap();

    // The user corrects the rate by hand, which protects the entry.
    let transaction_id = transaction_of(&db, &entry).await.id;
    set_extra_key(
        &db,
        transaction_id,
        "exchange_rate",
        serde_json::json!("1.23"),
    )
    .await;
    mark_user_modified(&db, entry.id).await;

    import(
        &db,
        &mut adapter,
        ImportTransaction::new("user_mod_exchange_rate", dec!(12.0), "EUR", today(), "Wise transfer", "wise")
            .with_extra(serde_json::json!({ "exchange_rate": "1.05", "wise": { "status": "outgoing_payment_sent" } }))
            .with_replace_extra_namespaces(["wise"]),
    )
    .await
    .unwrap();

    let refreshed = transaction(&db, transaction_id).await;
    assert_eq!(
        Some("1.23"),
        refreshed.extra["exchange_rate"].as_str(),
        "the provider must not overwrite a rate the user typed"
    );
    assert_eq!(
        Some("outgoing_payment_sent"),
        refreshed.extra["wise"]["status"].as_str(),
        "the provider's own namespace should still refresh"
    );
}

/// `Enrichable#enrich_attributes` logs an enrichment only for an entry that already existed.
async fn name_enrichments(
    db: &kernel::db::Db,
    entry_id: uuid::Uuid,
) -> Vec<(String, serde_json::Value)> {
    sqlx::query_as(
        "SELECT source, value FROM data_enrichments \
         WHERE enrichable_type = 'Entry' AND enrichable_id = $1 AND attribute_name = 'name'",
    )
    .bind(entry_id)
    .fetch_all(db)
    .await
    .unwrap()
}

#[tokio::test]
async fn logs_a_name_enrichment_only_when_an_existing_entry_is_renamed() {
    let db = fixture_db().await;
    let mut adapter = adapter(&db, "depository").await;
    let args = |name: &str| {
        ImportTransaction::new(
            "plaid_enrich_test",
            dec!(10.00),
            "USD",
            today(),
            name,
            "plaid",
        )
    };

    let created = import(&db, &mut adapter, args("Original Name"))
        .await
        .unwrap();
    assert!(name_enrichments(&db, created.id).await.is_empty());

    import(&db, &mut adapter, args("Renamed")).await.unwrap();
    assert_eq!(
        vec![("plaid".to_string(), serde_json::json!("Renamed"))],
        name_enrichments(&db, created.id).await
    );
}
