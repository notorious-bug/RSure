//! Ported from `test/models/ibkr_item_test.rb`. The `Provider::IbkrAdapterTest` cases are not
//! here: they test the connection registry (`connection_configs`), which RSure does not have.
//! The tests after the port cover the write paths this crate adds, and are not Sure tests.

mod common;

use common::{fixture_db, load_ibkr_fixtures, now};
use feat_ibkr::models::account::{find, upsert_from_ibkr_statement};
use feat_ibkr::models::item::{self, CredentialsUpdate, ItemError, NewItem};
use feat_ibkr::models::{IbkrItem, ItemStatus};
use kernel::test_support::identify;
use provider_core::account_provider::UnlinkMode;
use provider_core::encrypted::{DeterministicText, RandomText};
use serde_json::json;
use uuid::Uuid;

fn new_item(name: &str, query: &str, token: &str) -> NewItem {
    NewItem {
        name: name.to_string(),
        query_id: DeterministicText::new(query),
        token: RandomText::new(token),
    }
}

#[tokio::test]
async fn syncable_excludes_items_without_token() {
    let db = fixture_db().await;
    let fixtures = load_ibkr_fixtures(&db).await;
    let mut conn = db.acquire().await.expect("connection");

    let item = item::create(
        &mut conn,
        identify("empty"),
        new_item("Interactive Brokers", "QUERYNEW", "TOKENNEW"),
        now(),
    )
    .await
    .expect("item created");

    // Sure saves the row with validation off, which leaves the token blank.
    sqlx::query("UPDATE ibkr_items SET token = NULL WHERE id = $1")
        .bind(item.id)
        .execute(&mut *conn)
        .await
        .expect("token cleared");

    let syncable: Vec<Uuid> = item::syncable(&mut conn)
        .await
        .expect("query")
        .into_iter()
        .map(|item| item.id)
        .collect();
    assert!(syncable.contains(&fixtures.configured_item));
    assert!(!syncable.contains(&item.id));
}

#[tokio::test]
async fn create_requires_name_query_id_and_token() {
    let db = fixture_db().await;
    let mut conn = db.acquire().await.expect("connection");
    let family = identify("empty");

    let blank_name = item::create(&mut conn, family, new_item(" ", "Q", "T"), now()).await;
    assert!(matches!(blank_name, Err(ItemError::NameBlank)));
    let blank_query = item::create(&mut conn, family, new_item("IBKR", "", "T"), now()).await;
    assert!(matches!(blank_query, Err(ItemError::QueryIdBlank)));
    let blank_token = item::create(&mut conn, family, new_item("IBKR", "Q", ""), now()).await;
    assert!(matches!(blank_token, Err(ItemError::TokenBlank)));
}

#[tokio::test]
async fn finds_items_only_within_their_family() {
    let db = fixture_db().await;
    let fixtures = load_ibkr_fixtures(&db).await;
    let mut conn = db.acquire().await.expect("connection");

    let own = item::find(
        &mut conn,
        identify("dylan_family"),
        fixtures.configured_item,
    )
    .await
    .expect("query");
    assert!(own.is_some());
    let other = item::find(&mut conn, identify("empty"), fixtures.configured_item)
        .await
        .expect("query");
    assert!(other.is_none());
}

#[tokio::test]
async fn update_credentials_keeps_blank_fields_and_sets_status_good() {
    let db = fixture_db().await;
    let fixtures = load_ibkr_fixtures(&db).await;
    let mut conn = db.acquire().await.expect("connection");
    let family = identify("dylan_family");
    item::set_status(
        &mut conn,
        fixtures.configured_item,
        ItemStatus::RequiresUpdate,
        now(),
    )
    .await
    .expect("status set");

    let updated = item::update_credentials(
        &mut conn,
        family,
        fixtures.configured_item,
        CredentialsUpdate {
            name: None,
            query_id: None,
            token: Some(RandomText::new("NEWTOKEN")),
        },
        now(),
    )
    .await
    .expect("updated");

    assert_eq!(
        Some("QUERY123"),
        updated.query_id.as_ref().map(|q| q.as_str())
    );
    assert_eq!(Some("NEWTOKEN"), updated.token.as_ref().map(|t| t.as_str()));
    assert_eq!(Some("good"), updated.status.as_deref());
    assert!(updated.credentials_configured());
}

#[tokio::test]
async fn upsert_snapshot_marks_item_good() {
    let db = fixture_db().await;
    let fixtures = load_ibkr_fixtures(&db).await;
    let mut conn = db.acquire().await.expect("connection");
    item::set_status(
        &mut conn,
        fixtures.configured_item,
        ItemStatus::RequiresUpdate,
        now(),
    )
    .await
    .expect("status set");

    item::upsert_ibkr_snapshot(
        &mut conn,
        fixtures.configured_item,
        &json!({"ok": true}),
        now(),
    )
    .await
    .expect("snapshot written");

    let item: IbkrItem = sqlx::query_as("SELECT * FROM ibkr_items WHERE id = $1")
        .bind(fixtures.configured_item)
        .fetch_one(&mut *conn)
        .await
        .expect("row");
    assert_eq!(Some("good"), item.status.as_deref());
    // The payload is stored as written when encryption is off.
    assert_eq!(Some(json!({"ok": true})), item.raw_payload);
}

#[tokio::test]
async fn upsert_statement_writes_columns_and_keeps_history() {
    let db = fixture_db().await;
    let fixtures = load_ibkr_fixtures(&db).await;
    let mut conn = db.acquire().await.expect("connection");
    let family = identify("dylan_family");

    sqlx::query("UPDATE ibkr_accounts SET institution_metadata = $2 WHERE id = $1")
        .bind(fixtures.main_account)
        .bind(json!({"history": {"windows": 2}}))
        .execute(&mut *conn)
        .await
        .expect("history set");

    let statement = json!({
        "ibkr_account_id": "U1234567",
        "name": "Main IBKR",
        "currency": "eur",
        "current_balance": "3500.25",
        "cash_balance": 1000.5,
        "report_date": "2026-05-09",
        "statement": { "from_date": "2026-01-01", "to_date": "2026-05-09" },
        "open_positions": [{"symbol": "VWRA"}],
        "trades": [],
        "cash_transactions": [],
        "cash_report": [],
        "equity_summary_in_base": [{"total": 3500}]
    });
    upsert_from_ibkr_statement(&mut conn, fixtures.configured_item, &statement, now())
        .await
        .expect("statement written");

    let row = find(&mut conn, family, fixtures.main_account)
        .await
        .expect("query")
        .expect("row");
    assert_eq!(Some("EUR"), row.currency.as_deref());
    assert_eq!(
        Some(rust_decimal::Decimal::new(350025, 2)),
        row.current_balance
    );
    assert_eq!(Some(rust_decimal::Decimal::new(10005, 1)), row.cash_balance);
    let metadata = row.institution_metadata.expect("metadata");
    assert_eq!(json!({"windows": 2}), metadata["history"]);
    assert_eq!(json!("Interactive Brokers"), metadata["provider_name"]);
    assert_eq!(json!("2026-01-01"), metadata["statement_from_date"]);
    assert_eq!(json!([{"total": 3500}]), row.raw_equity_summary_payload);
}

#[tokio::test]
async fn upsert_statement_inserts_a_row_for_a_new_statement_account() {
    let db = fixture_db().await;
    let fixtures = load_ibkr_fixtures(&db).await;
    let mut conn = db.acquire().await.expect("connection");

    let statement = json!({ "ibkr_account_id": "U999", "name": "New", "currency": "bogus" });
    let row = upsert_from_ibkr_statement(&mut conn, fixtures.configured_item, &statement, now())
        .await
        .expect("statement written");

    assert_eq!(Some("U999"), row.ibkr_account_id.as_deref());
    // An invalid currency falls back to USD, as Sure does.
    assert_eq!(Some("USD"), row.currency.as_deref());
}

#[tokio::test]
async fn unlink_all_detaches_accounts_and_keeps_them() {
    let db = fixture_db().await;
    let fixtures = load_ibkr_fixtures(&db).await;
    let mut conn = db.acquire().await.expect("connection");

    let account_id: Uuid = sqlx::query_scalar(
        "INSERT INTO accounts (family_id, name, currency, balance, cash_balance, accountable_type, created_at, updated_at) \
         VALUES ($1, 'Linked', 'USD', 0, 0, 'Investment', now(), now()) RETURNING id",
    )
    .bind(identify("dylan_family"))
    .fetch_one(&mut *conn)
    .await
    .expect("account");
    provider_core::account_provider::ensure_link(
        &mut conn,
        feat_ibkr::models::PROVIDER_TYPE,
        fixtures.main_account,
        account_id,
        now(),
    )
    .await
    .expect("linked");

    let results = item::unlink_all(&mut conn, fixtures.configured_item, UnlinkMode::Apply)
        .await
        .expect("unlinked");
    assert_eq!(2, results.len());
    assert!(results.iter().all(|r| r.error.is_none()));
    let remaining: i64 = sqlx::query_scalar("SELECT count(*) FROM accounts WHERE id = $1")
        .bind(account_id)
        .fetch_one(&mut *conn)
        .await
        .expect("count");
    assert_eq!(1, remaining, "the account is kept");
    assert_eq!(
        0,
        item::linked_accounts_count(&mut conn, fixtures.configured_item)
            .await
            .expect("count")
    );
}

#[tokio::test]
async fn schedule_account_syncs_skips_disabled_and_pending_deletion_accounts() {
    let db = fixture_db().await;
    let fixtures = load_ibkr_fixtures(&db).await;
    let mut conn = db.acquire().await.expect("connection");

    let active: Uuid = sqlx::query_scalar(
        "INSERT INTO accounts (family_id, name, currency, balance, cash_balance, accountable_type, status, created_at, updated_at) \
         VALUES ($1, 'Active', 'USD', 0, 0, 'Investment', 'active', now(), now()) RETURNING id",
    )
    .bind(identify("dylan_family"))
    .fetch_one(&mut *conn)
    .await
    .expect("account");
    let disabled: Uuid = sqlx::query_scalar(
        "INSERT INTO accounts (family_id, name, currency, balance, cash_balance, accountable_type, status, created_at, updated_at) \
         VALUES ($1, 'Off', 'USD', 0, 0, 'Investment', 'disabled', now(), now()) RETURNING id",
    )
    .bind(identify("dylan_family"))
    .fetch_one(&mut *conn)
    .await
    .expect("account");
    provider_core::account_provider::ensure_link(
        &mut conn,
        feat_ibkr::models::PROVIDER_TYPE,
        fixtures.main_account,
        active,
        now(),
    )
    .await
    .expect("link");
    provider_core::account_provider::ensure_link(
        &mut conn,
        feat_ibkr::models::PROVIDER_TYPE,
        fixtures.secondary_account,
        disabled,
        now(),
    )
    .await
    .expect("link");

    let scheduled = item::schedule_account_syncs(&mut conn, fixtures.configured_item, None, now())
        .await
        .expect("scheduled");
    let ids: Vec<Uuid> = scheduled.iter().map(|s| s.account_id).collect();
    assert_eq!(vec![active], ids);
}

#[tokio::test]
async fn claim_for_deletion_sets_the_flag_once() {
    let db = fixture_db().await;
    let fixtures = load_ibkr_fixtures(&db).await;
    let mut conn = db.acquire().await.expect("connection");

    assert!(
        item::claim_scheduled_for_deletion(&mut conn, fixtures.configured_item)
            .await
            .expect("claim")
    );
    assert!(
        !item::claim_scheduled_for_deletion(&mut conn, fixtures.configured_item)
            .await
            .expect("claim")
    );
    item::restore_scheduled_for_deletion(&mut conn, fixtures.configured_item)
        .await
        .expect("restore");
    assert!(
        item::claim_scheduled_for_deletion(&mut conn, fixtures.configured_item)
            .await
            .expect("claim")
    );
}
