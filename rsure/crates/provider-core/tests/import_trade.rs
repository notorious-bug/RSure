//! Port of the trade tests in test/models/account/provider_import_adapter_test.rb (Sure tests 32–35,
//! 63, 64 and 66). Each test keeps Sure's setup, values and assertions, in Sure's order.

mod common;

use common::holding_helpers::*;
use kernel::db::Db;
use kernel::models::{Entry, Trade};
use provider_core::import_adapter::{ImportAdapter, ImportError, ImportTrade};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use uuid::Uuid;

/// The arguments of a trade import from a plain provider, on `date` in USD.
fn trade_args(
    security_id: Uuid,
    quantity: Decimal,
    price: Decimal,
    amount: Decimal,
    date: chrono::NaiveDate,
) -> ImportTrade {
    ImportTrade {
        security_id,
        quantity,
        price,
        amount,
        currency: "USD".into(),
        date,
        name: None,
        external_id: None,
        source: "plaid".into(),
        activity_label: None,
        exchange_rate: None,
        fee: None,
    }
}

/// `import_trade` in its own transaction, which it commits.
async fn import_trade(
    db: &Db,
    adapter: &mut ImportAdapter,
    args: ImportTrade,
) -> Result<Entry, ImportError> {
    let mut tx = db.begin().await.unwrap();
    let entry = adapter.import_trade(&mut tx, args, now()).await?;
    tx.commit().await.unwrap();
    Ok(entry)
}

/// `entry.entryable`: the trade behind an entry.
async fn trade_of(db: &Db, entry: &Entry) -> Trade {
    sqlx::query_as("SELECT * FROM trades WHERE id = $1")
        .bind(entry.entryable_id.unwrap())
        .fetch_one(db)
        .await
        .unwrap()
}

async fn entry_count(db: &Db, account_id: Uuid) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM entries WHERE account_id = $1")
        .bind(account_id)
        .fetch_one(db)
        .await
        .unwrap()
}

/// Sure: "imports trade with all parameters"
#[tokio::test]
async fn imports_trade_with_all_parameters() {
    let db = fixture_db().await;
    let investment = investment_account(&db).await;
    let mut adapter = ImportAdapter::new(investment.clone());
    let aapl = label("aapl");

    let before = entry_count(&db, investment.id).await;
    let entry = import_trade(
        &db,
        &mut adapter,
        ImportTrade {
            fee: Some(dec!(4.95)),
            ..trade_args(aapl, dec!(5), dec!(150.00), dec!(754.95), today())
        },
    )
    .await
    .unwrap();

    assert_eq!(entry_count(&db, investment.id).await, before + 1);
    let trade = trade_of(&db, &entry).await;
    assert_eq!(trade.qty, Some(dec!(5)));
    assert_eq!(trade.price, Some(dec!(150.00)));
    assert_eq!(trade.fee, dec!(4.95));
    assert_eq!(entry.amount, dec!(754.95));
    assert!(
        entry.name.contains("Buy") && entry.name.contains('5') && entry.name.contains("shares")
    );
}

/// Sure: "imports trade with provider exchange rate"
#[tokio::test]
async fn imports_trade_with_provider_exchange_rate() {
    let db = fixture_db().await;
    let investment = investment_account(&db).await;
    let mut adapter = ImportAdapter::new(investment.clone());
    let aapl = label("aapl");

    let entry = import_trade(
        &db,
        &mut adapter,
        ImportTrade {
            exchange_rate: Some(dec!(0.91)),
            ..trade_args(aapl, dec!(5), dec!(150.00), dec!(750.00), today())
        },
    )
    .await
    .unwrap();

    let trade = trade_of(&db, &entry).await;
    assert_eq!(trade.extra["exchange_rate"].as_f64(), Some(0.91));
}

/// Sure: "preserves existing trade fee when reimport omits it"
/// (So user-entered fees aren't erased by syncing from providers that don't report fees.)
#[tokio::test]
async fn preserves_existing_trade_fee_when_reimport_omits_it() {
    let db = fixture_db().await;
    let investment = investment_account(&db).await;
    let mut adapter = ImportAdapter::new(investment.clone());
    let aapl = label("aapl");

    let entry = import_trade(
        &db,
        &mut adapter,
        ImportTrade {
            external_id: Some("plaid_trade_fee_preserved".into()),
            fee: Some(dec!(4.95)),
            ..trade_args(aapl, dec!(5), dec!(150.00), dec!(754.95), today())
        },
    )
    .await
    .unwrap();

    let updated_entry = import_trade(
        &db,
        &mut adapter,
        ImportTrade {
            external_id: Some("plaid_trade_fee_preserved".into()),
            ..trade_args(aapl, dec!(5), dec!(150.00), dec!(754.95), today())
        },
    )
    .await
    .unwrap();

    assert_eq!(entry.id, updated_entry.id);
    assert_eq!(trade_of(&db, &updated_entry).await.fee, dec!(4.95));
}

/// Sure: "raises error when security is missing for trade import"
///
/// As for holdings, a security id that matches no row stands in for a nil security.
#[tokio::test]
async fn raises_error_when_security_is_missing_for_trade_import() {
    let db = fixture_db().await;
    let investment = investment_account(&db).await;
    let mut adapter = ImportAdapter::new(investment);

    let error = import_trade(
        &db,
        &mut adapter,
        trade_args(Uuid::nil(), dec!(5), dec!(100), dec!(500), today()),
    )
    .await
    .unwrap_err();
    assert!(matches!(&error, ImportError::Invalid(message) if message == "security is required"));
}

/// Sure: "updates existing trade attributes instead of keeping stale data"
#[tokio::test]
async fn updates_existing_trade_attributes_instead_of_keeping_stale_data() {
    let db = fixture_db().await;
    let investment = investment_account(&db).await;
    let mut adapter = ImportAdapter::new(investment.clone());
    let aapl = label("aapl");
    let msft = label("msft");

    let entry = import_trade(
        &db,
        &mut adapter,
        ImportTrade {
            external_id: Some("plaid_trade_123".into()),
            ..trade_args(aapl, dec!(5), dec!(150.00), dec!(750.00), today())
        },
    )
    .await
    .unwrap();

    let before = entry_count(&db, investment.id).await;
    let updated_entry = import_trade(
        &db,
        &mut adapter,
        ImportTrade {
            external_id: Some("plaid_trade_123".into()),
            exchange_rate: Some(dec!(0.95)),
            ..trade_args(msft, dec!(10), dec!(200.00), dec!(2000.00), today())
        },
    )
    .await
    .unwrap();

    assert_eq!(entry_count(&db, investment.id).await, before);
    assert_eq!(entry.id, updated_entry.id);
    let trade = trade_of(&db, &updated_entry).await;
    assert_eq!(trade.security_id, msft);
    assert_eq!(trade.qty, Some(dec!(10)));
    assert_eq!(trade.price, Some(dec!(200.00)));
    assert_eq!(trade.currency.as_deref(), Some("USD"));
    assert_eq!(trade.extra["exchange_rate"].as_f64(), Some(0.95));
    assert_eq!(updated_entry.amount, dec!(2000.00));
}

/// Sure: "preserves existing exchange rate when reimport omits it"
#[tokio::test]
async fn preserves_existing_exchange_rate_when_reimport_omits_it() {
    let db = fixture_db().await;
    let investment = investment_account(&db).await;
    let mut adapter = ImportAdapter::new(investment.clone());
    let aapl = label("aapl");

    let entry = import_trade(
        &db,
        &mut adapter,
        ImportTrade {
            external_id: Some("plaid_trade_exchange_rate_preserved".into()),
            exchange_rate: Some(dec!(0.95)),
            ..trade_args(aapl, dec!(5), dec!(150.00), dec!(750.00), today())
        },
    )
    .await
    .unwrap();

    let before = entry_count(&db, investment.id).await;
    let updated_entry = import_trade(
        &db,
        &mut adapter,
        ImportTrade {
            external_id: Some("plaid_trade_exchange_rate_preserved".into()),
            ..trade_args(aapl, dec!(10), dec!(200.00), dec!(2000.00), today())
        },
    )
    .await
    .unwrap();

    assert_eq!(entry_count(&db, investment.id).await, before);
    assert_eq!(entry.id, updated_entry.id);
    assert_eq!(
        trade_of(&db, &updated_entry).await.extra["exchange_rate"].as_f64(),
        Some(0.95)
    );
}

/// Sure: "raises error when external_id collision occurs across different entryable types for trade"
#[tokio::test]
async fn raises_error_when_external_id_collision_occurs_across_different_entryable_types_for_trade()
{
    let db = fixture_db().await;
    let investment = investment_account(&db).await;
    let mut adapter = ImportAdapter::new(investment.clone());
    let aapl = label("aapl");

    // A transaction entry from the same source with the same external id (adapter.import_transaction
    // is not ported in this crate yet, so the row is written directly).
    let transaction_id = Uuid::new_v4();
    sqlx::query("INSERT INTO transactions (id, kind, created_at, updated_at) VALUES ($1, 'standard', now(), now())")
        .bind(transaction_id)
        .execute(&*db)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO entries (id, account_id, amount, currency, date, name, external_id, source, \
           entryable_type, entryable_id, created_at, updated_at) \
         VALUES ($1, $2, 100, 'USD', $3, 'Test Transaction', 'collision_test_2', 'plaid', 'Transaction', $4, now(), now())",
    )
    .bind(Uuid::new_v4())
    .bind(investment.id)
    .bind(today())
    .bind(transaction_id)
    .execute(&*db)
    .await
    .unwrap();

    let error = import_trade(
        &db,
        &mut adapter,
        ImportTrade {
            external_id: Some("collision_test_2".into()),
            ..trade_args(aapl, dec!(5), dec!(150.00), dec!(750.00), today())
        },
    )
    .await
    .unwrap_err();

    assert!(matches!(&error, ImportError::Invalid(message)
        if message.contains("already exists with different entryable type")));
}

/// Sure: "re-importing a trade keeps the label of a user-modified entry and relabels an untouched one"
#[tokio::test]
async fn re_importing_a_trade_keeps_the_label_of_a_user_modified_entry_and_relabels_an_untouched_one()
 {
    let db = fixture_db().await;
    let investment = investment_account(&db).await;
    let mut adapter = ImportAdapter::new(investment.clone());
    let aapl = label("aapl");
    let args = |external_id: &str| ImportTrade {
        external_id: Some(external_id.into()),
        activity_label: Some("Reinvestment".into()),
        ..trade_args(aapl, dec!(1), dec!(100), dec!(100), today())
    };

    let edited = import_trade(&db, &mut adapter, args("plaid_label_user"))
        .await
        .unwrap();
    let untouched = import_trade(&db, &mut adapter, args("plaid_label_sync"))
        .await
        .unwrap();
    for entry in [&edited, &untouched] {
        sqlx::query("UPDATE trades SET investment_activity_label = 'Buy' WHERE id = $1")
            .bind(entry.entryable_id.unwrap())
            .execute(&db as &Db)
            .await
            .unwrap();
    }
    sqlx::query("UPDATE entries SET user_modified = TRUE WHERE id = $1")
        .bind(edited.id)
        .execute(&db as &Db)
        .await
        .unwrap();

    import_trade(&db, &mut adapter, args("plaid_label_user"))
        .await
        .unwrap();
    import_trade(&db, &mut adapter, args("plaid_label_sync"))
        .await
        .unwrap();

    let labels = [
        trade_of(&db, &edited).await.investment_activity_label,
        trade_of(&db, &untouched).await.investment_activity_label,
    ];
    assert_eq!(
        [Some("Buy".to_string()), Some("Reinvestment".to_string())],
        labels
    );
}
