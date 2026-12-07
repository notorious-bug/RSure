//! `kernel::models`: row structs, enums, delegated types and family-scoped finders,
//! observed against Sure's fixtures. Expected values are the fixture files' literals.

use chrono::NaiveDate;
use kernel::models::*;
use kernel::test_support::{self, TestDb, identify};
use rust_decimal_macros::dec;

fn now() -> chrono::NaiveDateTime {
    NaiveDate::from_ymd_opt(2026, 12, 7)
        .unwrap()
        .and_hms_opt(10, 30, 0)
        .unwrap()
}

async fn fixture_db() -> TestDb {
    let db = test_support::test_db().await;
    test_support::fixtures_at(&db, now()).await.unwrap();
    db
}

#[tokio::test]
async fn family_find_returns_the_family_or_nothing() {
    let db = fixture_db().await;

    let family = Family::find(&db, identify("dylan_family"))
        .await
        .unwrap()
        .unwrap();

    assert_eq!(family.name.as_deref(), Some("The Dylan Family"));
    assert!(
        Family::find(&db, uuid::Uuid::nil())
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn accounts_are_scoped_to_their_family() {
    let db = fixture_db().await;
    let dylan = identify("dylan_family");
    let other = identify("empty");

    assert_eq!(Account::for_family(&db, dylan).await.unwrap().len(), 10);
    assert!(Account::for_family(&db, other).await.unwrap().is_empty());
    assert!(
        Account::find(&db, other, identify("depository"))
            .await
            .unwrap()
            .is_none()
    );

    let account = Account::find(&db, dylan, identify("depository"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(account.name.as_deref(), Some("Checking Account"));
    assert_eq!(account.balance, Some(dec!(5000)));
    assert_eq!(account.currency.as_deref(), Some("USD"));
    assert_eq!(account.status, Some(AccountStatus::Active));
    assert_eq!(account.classification, Some(Classification::Asset));
    assert_eq!(account.owner_id, Some(identify("family_admin")));
}

#[tokio::test]
async fn an_account_delegates_to_its_accountable() {
    let db = fixture_db().await;
    let dylan = identify("dylan_family");
    let account = |label: &'static str| {
        let db = &db;
        async move {
            Account::find(db, dylan, identify(label))
                .await
                .unwrap()
                .unwrap()
                .accountable(db)
                .await
                .unwrap()
        }
    };

    let Accountable::CreditCard(card) = account("credit_card").await else {
        panic!("credit_card is not a CreditCard")
    };
    assert_eq!(card.apr, Some(dec!(18.99)));
    assert_eq!(card.available_credit, Some(dec!(5000)));

    let Accountable::Loan(loan) = account("loan").await else {
        panic!("loan is not a Loan")
    };
    assert_eq!(loan.interest_rate, Some(dec!(3.5)));
    assert_eq!(loan.term_months, Some(360));
    assert_eq!(loan.rate_type.as_deref(), Some("fixed"));

    let Accountable::Depository(connected) = account("connected").await else {
        panic!("connected is not a Depository")
    };
    assert_eq!(connected.id, identify("two"));
    assert_eq!(connected.subtype.as_deref(), Some("checking"));

    let Accountable::Property(property) = account("property").await else {
        panic!("property is not a Property")
    };
    assert_eq!(property.year_built, Some(2002));
    assert_eq!(property.area_unit.as_deref(), Some("sqft"));
}

#[tokio::test]
async fn an_accountable_type_outside_v1_is_an_error_not_a_guess() {
    let db = fixture_db().await;
    let crypto = Account::find(&db, identify("dylan_family"), identify("crypto"))
        .await
        .unwrap()
        .unwrap();

    let error = crypto.accountable(&db).await.unwrap_err();

    assert!(error.to_string().contains("Crypto"), "{error}");
}

#[tokio::test]
async fn an_entry_delegates_to_its_entryable() {
    let db = fixture_db().await;
    let dylan = identify("dylan_family");
    let entry = |label: &'static str| {
        let db = &db;
        async move {
            Entry::find(db, dylan, identify(label))
                .await
                .unwrap()
                .unwrap()
        }
    };

    let starbucks = entry("transaction").await;
    assert_eq!(starbucks.name, "Starbucks");
    assert_eq!(starbucks.amount, dec!(10));
    assert_eq!(starbucks.date, NaiveDate::from_ymd_opt(2026, 12, 6));
    let Entryable::Transaction(transaction) = starbucks.entryable(&db).await.unwrap() else {
        panic!("not a Transaction")
    };
    assert_eq!(transaction.category_id, Some(identify("food_and_drink")));
    assert_eq!(transaction.merchant_id, Some(identify("amazon")));
    assert_eq!(transaction.kind, TransactionKind::Standard);

    let Entryable::Valuation(valuation) = entry("valuation").await.entryable(&db).await.unwrap()
    else {
        panic!("not a Valuation")
    };
    assert_eq!(valuation.kind, ValuationKind::Reconciliation);

    let Entryable::Trade(trade) = entry("trade").await.entryable(&db).await.unwrap() else {
        panic!("not a Trade")
    };
    assert_eq!(trade.qty, Some(dec!(10)));
    assert_eq!(trade.price, Some(dec!(214)));
    assert_eq!(trade.security_id, identify("aapl"));
    assert_eq!(trade.investment_activity_label.as_deref(), Some("Buy"));
}

#[tokio::test]
async fn a_transaction_kind_sure_does_not_define_reads_as_unknown() {
    let db = fixture_db().await;
    let dylan = identify("dylan_family");

    // The fixtures hold `payment` and `transfer`, neither of which is in Sure's enum.
    let out = Transaction::find(&db, dylan, identify("transfer_out"))
        .await
        .unwrap()
        .unwrap();
    let inflow = Transaction::find(&db, dylan, identify("transfer_in"))
        .await
        .unwrap()
        .unwrap();

    assert_eq!(out.kind, TransactionKind::Unknown);
    assert_eq!(inflow.kind, TransactionKind::Unknown);
}

#[tokio::test]
async fn entries_are_scoped_through_their_account() {
    let db = fixture_db().await;

    assert_eq!(
        Entry::for_family(&db, identify("dylan_family"))
            .await
            .unwrap()
            .len(),
        5
    );
    assert!(
        Entry::for_family(&db, identify("empty"))
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        Entry::find(&db, identify("empty"), identify("transaction"))
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        Transaction::find(&db, identify("empty"), identify("one"))
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn users_and_other_family_owned_rows_are_scoped_to_their_family() {
    let db = fixture_db().await;
    let dylan = identify("dylan_family");
    let empty = identify("empty");

    let users = User::for_family(&db, dylan).await.unwrap();
    assert_eq!(users.len(), 2);
    assert!(
        User::find(&db, empty, identify("family_admin"))
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(Category::for_family(&db, dylan).await.unwrap().len(), 4);
    assert_eq!(Tag::for_family(&db, dylan).await.unwrap().len(), 3);
    assert_eq!(Budget::for_family(&db, dylan).await.unwrap().len(), 1);
    assert_eq!(
        RecurringTransaction::for_family(&db, dylan)
            .await
            .unwrap()
            .len(),
        2
    );
    assert!(Tag::for_family(&db, empty).await.unwrap().is_empty());
}

#[tokio::test]
async fn every_in_scope_fixture_row_decodes_into_its_struct() {
    let db = fixture_db().await;

    macro_rules! decode {
        ($($ty:ty => $table:literal : $count:expr),+ $(,)?) => {$(
            let rows: Vec<$ty> = sqlx::query_as(concat!("SELECT * FROM ", $table))
                .fetch_all(&*db)
                .await
                .unwrap_or_else(|e| panic!("{}: {e}", $table));
            assert_eq!(rows.len(), $count, "{}", $table);
        )+};
    }

    decode! {
        Family => "families": 3, User => "users": 10, Session => "sessions": 1,
        Setting => "settings": 0, SyncRecord => "syncs": 3, Account => "accounts": 10,
        Depository => "depositories": 2, CreditCard => "credit_cards": 1,
        Investment => "investments": 1, Property => "properties": 2, Vehicle => "vehicles": 1,
        Loan => "loans": 1, OtherAsset => "other_assets": 1, OtherLiability => "other_liabilities": 1,
        Address => "addresses": 1, Balance => "balances": 2, Entry => "entries": 5,
        Transaction => "transactions": 3, Valuation => "valuations": 1, Trade => "trades": 1,
        Transfer => "transfers": 1, RejectedTransfer => "rejected_transfers": 0,
        Category => "categories": 4, Tag => "tags": 3, Tagging => "taggings": 2,
        Merchant => "merchants": 3,
        FamilyMerchantAssociation => "family_merchant_associations": 0,
        Budget => "budgets": 1, BudgetCategory => "budget_categories": 0,
        RecurringTransaction => "recurring_transactions": 2,
        RecurrenceRule => "recurrence_rules": 0, RecurringOccurrence => "recurring_occurrences": 0,
        RecurringAllocation => "recurring_allocations": 0,
        RecurringMatchRejection => "recurring_match_rejections": 0,
        RecurringPriceChange => "recurring_price_changes": 0, Security => "securities": 2,
        SecurityPrice => "security_prices": 2, SecuritySplit => "security_splits": 0,
        Holding => "holdings": 2, HoldingLot => "holding_lots": 0,
        HoldingLotDisposal => "holding_lot_disposals": 0, ExchangeRate => "exchange_rates": 2,
        ExchangeRatePair => "exchange_rate_pairs": 2,
    }
}
