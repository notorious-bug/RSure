//! Ported from `test/models/account_ibkr_creation_test.rb`.

mod common;

use common::{fixture_db, insert_ibkr_account, load_ibkr_fixtures};
use feat_ibkr::models::IbkrAccount;
use feat_ibkr::models::account::{create_from_ibkr_account, find};
use feat_ibkr::models::item::find as find_item;
use kernel::test_support::identify;
use uuid::Uuid;

async fn account_row(db: &kernel::db::Db, id: Uuid) -> (String, String, String, Uuid) {
    sqlx::query_as("SELECT name, currency, accountable_type, family_id FROM accounts WHERE id = $1")
        .bind(id)
        .fetch_one(db)
        .await
        .expect("account row")
}

#[tokio::test]
async fn uses_interactive_brokers_account_id_as_part_of_the_default_name() {
    let db = fixture_db().await;
    let fixtures = load_ibkr_fixtures(&db).await;
    let mut conn = db.acquire().await.expect("connection");
    let family = identify("dylan_family");
    let item = find_item(&mut conn, family, fixtures.configured_item)
        .await
        .expect("query")
        .expect("item");
    let ibkr_account: IbkrAccount = find(&mut conn, family, fixtures.main_account)
        .await
        .expect("query")
        .expect("ibkr account");

    let account_id = create_from_ibkr_account(&mut conn, &item, &ibkr_account, common::now())
        .await
        .expect("account created");

    let (name, currency, accountable_type, _) = account_row(&db, account_id).await;
    assert_eq!("Interactive Brokers (U1234567)", name);
    assert_eq!("Investment", accountable_type);
    assert_eq!("CHF", currency);
}

#[tokio::test]
async fn falls_back_to_provider_name_when_ibkr_account_id_is_missing() {
    let db = fixture_db().await;
    let fixtures = load_ibkr_fixtures(&db).await;
    let family = identify("empty");
    let ibkr_account_uuid = insert_ibkr_account(
        &db,
        fixtures.empty_item,
        None,
        "Imported IBKR Account",
        "USD",
    )
    .await;
    let mut conn = db.acquire().await.expect("connection");
    let item = find_item(&mut conn, family, fixtures.empty_item)
        .await
        .expect("query")
        .expect("item");
    let ibkr_account = find(&mut conn, family, ibkr_account_uuid)
        .await
        .expect("query")
        .expect("ibkr account");

    let account_id = create_from_ibkr_account(&mut conn, &item, &ibkr_account, common::now())
        .await
        .expect("account created");

    let (name, _, _, account_family) = account_row(&db, account_id).await;
    assert_eq!("Interactive Brokers", name);
    assert_eq!(family, account_family);
}
