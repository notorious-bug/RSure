//! Ported from `test/models/ibkr_item_importer_test.rb`.

mod common;

#[path = "common/importer_helpers.rs"]
mod importer_helpers;

use std::str::FromStr;

use common::{fixture_db, now};
use feat_ibkr::flex::FlexError;
use feat_ibkr::importer::{ImportError, Importer, ProcessorActivities};
use feat_ibkr::models::account::find_by_statement_account;
use feat_ibkr::models::item::{self, NewItem};
use importer_helpers::{CURRENT, FakeFlex, Reply, history_clock};
use kernel::test_support::identify;
use provider_core::encrypted::{DeterministicText, EncryptedJson, RandomText};
use rust_decimal::Decimal;

const FLEX_STATEMENT: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../test/fixtures/files/ibkr/flex_statement.xml"
);

fn fixture() -> String {
    std::fs::read_to_string(FLEX_STATEMENT).expect("the flex_statement.xml fixture is readable")
}

#[tokio::test]
async fn imports_accounts_from_parsed_flex_statement() {
    let db = fixture_db().await;
    let mut conn = db.acquire().await.expect("connection");
    let item = item::create(
        &mut conn,
        identify("empty"),
        NewItem {
            name: "Interactive Brokers".into(),
            query_id: DeterministicText::new("QUERY123"),
            token: RandomText::new("TOKEN123"),
        },
        now(),
    )
    .await
    .expect("item created");
    drop(conn);

    let provider = FakeFlex::new([(CURRENT, Reply::Xml(fixture()))]);
    let clock = history_clock();
    let before = ibkr_account_count(&db, item.id).await;

    let result = Importer::new(&db, &item, &provider, &ProcessorActivities, &clock)
        .import()
        .await
        .expect("import succeeds");

    assert_eq!(ibkr_account_count(&db, item.id).await - before, 2);
    assert!(result.success);
    assert_eq!(result.accounts_imported, 2);

    let mut conn = db.acquire().await.expect("connection");
    let primary = find_by_statement_account(&mut conn, item.id, "U1234567")
        .await
        .expect("query")
        .expect("primary account");
    assert_eq!(primary.currency.as_deref(), Some("CHF"));
    assert_eq!(
        primary.current_balance,
        Some(Decimal::from_str("3351.0").expect("decimal"))
    );
    let equity = EncryptedJson::from_column(&primary.raw_equity_summary_payload);
    assert_eq!(equity.as_array().map(Vec::len), Some(2));
    let holdings =
        EncryptedJson::from_column(primary.raw_holdings_payload.as_ref().expect("holdings"));
    assert_eq!(holdings.as_array().map(Vec::len), Some(1));
    let activities =
        EncryptedJson::from_column(primary.raw_activities_payload.as_ref().expect("activities"));
    assert_eq!(activities["trades"].as_array().map(Vec::len), Some(2));
    assert_eq!(
        activities["cash_transactions"].as_array().map(Vec::len),
        Some(3)
    );
}

#[tokio::test]
async fn raises_parse_error_for_malformed_flex_statement_xml() {
    let db = fixture_db().await;
    let mut conn = db.acquire().await.expect("connection");
    let item = item::create(
        &mut conn,
        identify("empty"),
        NewItem {
            name: "Interactive Brokers".into(),
            query_id: DeterministicText::new("QUERY123"),
            token: RandomText::new("TOKEN123"),
        },
        now(),
    )
    .await
    .expect("item created");
    drop(conn);

    let provider = FakeFlex::new([(
        CURRENT,
        Reply::Xml("<FlexQueryResponse><FlexStatement>".into()),
    )]);
    let clock = history_clock();

    let error = Importer::new(&db, &item, &provider, &ProcessorActivities, &clock)
        .import()
        .await
        .expect_err("a malformed statement fails the import");

    assert!(matches!(error, ImportError::Parse(_)));
    assert!(error.to_string().contains("Invalid IBKR Flex XML"));
}

#[tokio::test]
async fn download_errors_propagate_to_the_caller() {
    let db = fixture_db().await;
    let mut conn = db.acquire().await.expect("connection");
    let item = item::create(
        &mut conn,
        identify("empty"),
        NewItem {
            name: "Interactive Brokers".into(),
            query_id: DeterministicText::new("QUERY123"),
            token: RandomText::new("TOKEN123"),
        },
        now(),
    )
    .await
    .expect("item created");
    drop(conn);

    let provider = FakeFlex::new([(
        CURRENT,
        Reply::Error(FlexError::Authentication("Invalid token".into())),
    )]);
    let clock = history_clock();

    let error = Importer::new(&db, &item, &provider, &ProcessorActivities, &clock)
        .import()
        .await
        .expect_err("a credentials error reaches the caller");

    assert!(matches!(
        error,
        ImportError::Flex(FlexError::Authentication(_))
    ));
}

async fn ibkr_account_count(db: &kernel::db::Db, item_id: uuid::Uuid) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM ibkr_accounts WHERE ibkr_item_id = $1")
        .bind(item_id)
        .fetch_one(db)
        .await
        .expect("count")
}
