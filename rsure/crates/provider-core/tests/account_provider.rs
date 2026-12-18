//! Account links (`account_providers`), ported from `test/models/account_provider_test.rb` where the
//! behaviour applies to RSure, from `IbkrAccount#ensure_account_provider!`, and from the generic
//! `ProviderItem::Unlinking#unlink_all!` lifecycle tests (`test/support/provider_item_model_lifecycle_tests.rb`).
//!
//! Only IBKR provider rows exist here, so the "other provider type" links are rows of a provider type
//! with no table behind it. `account_providers.provider_id` is polymorphic and has no foreign key.

use chrono::{SubsecRound, Utc};
use kernel::db::Db;
use kernel::test_support::{self, TestDb, identify};
use provider_core::account_provider::{
    AccountProvider, LinkError, UnlinkMode, ensure_link, find_for_account, find_for_provider,
    unlink_all,
};
use rust_decimal::Decimal;
use uuid::Uuid;

const IBKR: &str = "IbkrAccount";

async fn fixture_db() -> TestDb {
    let db = test_support::test_db().await;
    test_support::fixtures(&db).await.expect("fixtures load");
    db
}

fn now() -> chrono::NaiveDateTime {
    Utc::now().naive_utc()
}

/// An `ibkr_items` row and an `ibkr_accounts` row in the family of `dylan_family`. Returns the
/// `ibkr_accounts` id, which is the provider id of an `IbkrAccount` link.
async fn insert_ibkr_account(db: &Db) -> Uuid {
    let now = now();
    let item: Uuid = sqlx::query_scalar(
        "INSERT INTO ibkr_items (family_id, created_at, updated_at) VALUES ($1, $2, $2) RETURNING id",
    )
    .bind(identify("dylan_family"))
    .bind(now)
    .fetch_one(db)
    .await
    .expect("ibkr item inserted");
    sqlx::query_scalar(
        "INSERT INTO ibkr_accounts (ibkr_item_id, created_at, updated_at) VALUES ($1, $2, $2) RETURNING id",
    )
    .bind(item)
    .bind(now)
    .fetch_one(db)
    .await
    .expect("ibkr account inserted")
}

async fn count_links(db: &Db, account_id: Uuid) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM account_providers WHERE account_id = $1")
        .bind(account_id)
        .fetch_one(db)
        .await
        .unwrap()
}

async fn link_count_for_provider(db: &Db, provider_id: Uuid) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM account_providers WHERE provider_id = $1")
        .bind(provider_id)
        .fetch_one(db)
        .await
        .unwrap()
}

async fn insert_holding(db: &Db, account_id: Uuid, link_id: Uuid) -> Uuid {
    let now = now();
    sqlx::query_scalar(
        "INSERT INTO holdings (account_id, account_provider_id, security_id, date, qty, price, amount, currency, \
           created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, 'USD', $8, $8) RETURNING id",
    )
    .bind(account_id)
    .bind(link_id)
    .bind(identify("aapl"))
    .bind(now.date())
    .bind(Decimal::from(1))
    .bind(Decimal::from(10))
    .bind(Decimal::from(10))
    .bind(now)
    .fetch_one(db)
    .await
    .expect("holding inserted")
}

async fn holding_link(db: &Db, holding_id: Uuid) -> Option<Uuid> {
    sqlx::query_scalar("SELECT account_provider_id FROM holdings WHERE id = $1")
        .bind(holding_id)
        .fetch_one(db)
        .await
        .unwrap()
}

async fn link_exists(db: &Db, link_id: Uuid) -> bool {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM account_providers WHERE id = $1)")
        .bind(link_id)
        .fetch_one(db)
        .await
        .unwrap()
}

async fn link(db: &Db, account_id: Uuid, provider_id: Uuid) -> Result<AccountProvider, LinkError> {
    let mut conn = db.acquire().await.unwrap();
    ensure_link(&mut conn, IBKR, provider_id, account_id, now()).await
}

#[tokio::test]
async fn allows_an_account_to_have_multiple_different_provider_types() {
    let db = fixture_db().await;
    let account = identify("depository");
    let ibkr = insert_ibkr_account(&db).await;

    link(&db, account, ibkr).await.unwrap();
    let mut conn = db.acquire().await.unwrap();
    ensure_link(
        &mut conn,
        "SimplefinAccount",
        Uuid::new_v4(),
        account,
        now(),
    )
    .await
    .unwrap();

    assert_eq!(count_links(&db, account).await, 2);
    assert!(
        find_for_account(&mut conn, account, IBKR)
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        find_for_account(&mut conn, account, "SimplefinAccount")
            .await
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn prevents_duplicate_provider_type_for_same_account() {
    let db = fixture_db().await;
    let account = identify("depository");
    link(&db, account, insert_ibkr_account(&db).await)
        .await
        .unwrap();

    let second = link(&db, account, insert_ibkr_account(&db).await).await;

    assert!(
        matches!(second, Err(LinkError::AccountAlreadyLinked { ref provider_type, account_id })
            if provider_type == IBKR && account_id == account),
        "{second:?}"
    );
    assert_eq!(count_links(&db, account).await, 1);
}

#[tokio::test]
async fn prevents_same_provider_account_from_linking_to_multiple_accounts() {
    // Sure's validation rejects the second link. `ensure_link` moves the one link instead, as
    // `ensure_account_provider!` does, so the provider account keeps exactly one link.
    let db = fixture_db().await;
    let provider = insert_ibkr_account(&db).await;
    link(&db, identify("depository"), provider).await.unwrap();

    let moved = link(&db, identify("investment"), provider).await.unwrap();

    assert_eq!(moved.account_id, identify("investment"));
    assert_eq!(link_count_for_provider(&db, provider).await, 1);
    assert_eq!(count_links(&db, identify("depository")).await, 0);
}

#[tokio::test]
async fn the_database_rejects_a_second_link_for_one_provider_account() {
    let db = fixture_db().await;
    let provider = insert_ibkr_account(&db).await;
    link(&db, identify("depository"), provider).await.unwrap();

    let raw = sqlx::query(
        "INSERT INTO account_providers (account_id, provider_type, provider_id, created_at, updated_at) \
         VALUES ($1, $2, $3, now(), now())",
    )
    .bind(identify("investment"))
    .bind(IBKR)
    .bind(provider)
    .execute(&*db)
    .await;

    assert!(raw.is_err());
}

#[tokio::test]
async fn moving_a_link_onto_an_account_with_another_link_is_refused() {
    let db = fixture_db().await;
    let provider = insert_ibkr_account(&db).await;
    link(&db, identify("depository"), provider).await.unwrap();
    link(&db, identify("investment"), insert_ibkr_account(&db).await)
        .await
        .unwrap();

    let moved = link(&db, identify("investment"), provider).await;

    assert!(
        matches!(moved, Err(LinkError::AccountAlreadyLinked { .. })),
        "{moved:?}"
    );
    let still = sqlx::query_scalar::<_, Uuid>(
        "SELECT account_id FROM account_providers WHERE provider_id = $1",
    )
    .bind(provider)
    .fetch_one(&*db)
    .await
    .unwrap();
    assert_eq!(still, identify("depository"));
}

#[tokio::test]
async fn ensure_link_returns_the_existing_link_for_the_same_account() {
    let db = fixture_db().await;
    let provider = insert_ibkr_account(&db).await;
    let first = link(&db, identify("depository"), provider).await.unwrap();

    let again = link(&db, identify("depository"), provider).await.unwrap();

    assert_eq!(again, first);
    assert_eq!(count_links(&db, identify("depository")).await, 1);
}

#[tokio::test]
async fn ensure_link_creates_a_link_with_both_timestamps_set() {
    let db = fixture_db().await;
    let provider = insert_ibkr_account(&db).await;
    let at = now().trunc_subsecs(6);
    let mut conn = db.acquire().await.unwrap();

    let created = ensure_link(&mut conn, IBKR, provider, identify("depository"), at)
        .await
        .unwrap();

    assert_eq!(created.provider_type, IBKR);
    assert_eq!(created.provider_id, provider);
    assert_eq!(created.created_at, at);
    assert_eq!(created.updated_at, at);
    assert_eq!(
        find_for_provider(&mut conn, IBKR, provider).await.unwrap(),
        Some(created)
    );
}

#[tokio::test]
async fn destroying_account_provider_does_not_destroy_provider_account() {
    // Sure's test destroys the link directly. Here the link goes through `unlink_all`, the path that
    // removes links, and the provider account row must remain.
    let db = fixture_db().await;
    let provider = insert_ibkr_account(&db).await;
    let link_row = link(&db, identify("depository"), provider).await.unwrap();

    unlink_all(
        &mut db.acquire().await.unwrap(),
        IBKR,
        &[provider],
        UnlinkMode::Apply,
    )
    .await;

    assert!(!link_exists(&db, link_row.id).await);
    let remaining: i64 = sqlx::query_scalar("SELECT count(*) FROM ibkr_accounts WHERE id = $1")
        .bind(provider)
        .fetch_one(&*db)
        .await
        .unwrap();
    assert_eq!(remaining, 1);
}

#[tokio::test]
async fn unlinking_removes_the_links_and_detaches_their_holdings() {
    let db = fixture_db().await;
    let account = identify("depository");
    let provider = insert_ibkr_account(&db).await;
    let link_row = link(&db, account, provider).await.unwrap();
    let holding = insert_holding(&db, account, link_row.id).await;
    let other_provider = insert_ibkr_account(&db).await;
    let other_account = identify("investment");
    let other_link = link(&db, other_account, other_provider).await.unwrap();

    let results = unlink_all(
        &mut db.acquire().await.unwrap(),
        IBKR,
        &[provider],
        UnlinkMode::Apply,
    )
    .await;

    assert!(!link_exists(&db, link_row.id).await);
    assert_eq!(holding_link(&db, holding).await, None);
    let kept: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM accounts WHERE id = $1)")
        .bind(account)
        .fetch_one(&*db)
        .await
        .unwrap();
    assert!(kept, "the account survives unlinking");
    assert!(
        link_exists(&db, other_link.id).await,
        "another provider's link must survive"
    );
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].provider_account_id, provider);
    assert_eq!(results[0].provider_link_ids, vec![link_row.id]);
    assert_eq!(results[0].error, None);
}

#[tokio::test]
async fn a_dry_run_reports_links_without_removing_them() {
    let db = fixture_db().await;
    let account = identify("depository");
    let provider = insert_ibkr_account(&db).await;
    let link_row = link(&db, account, provider).await.unwrap();
    let holding = insert_holding(&db, account, link_row.id).await;

    let results = unlink_all(
        &mut db.acquire().await.unwrap(),
        IBKR,
        &[provider],
        UnlinkMode::DryRun,
    )
    .await;

    assert!(link_exists(&db, link_row.id).await);
    assert_eq!(holding_link(&db, holding).await, Some(link_row.id));
    assert_eq!(results[0].provider_link_ids, vec![link_row.id]);
}

#[tokio::test]
async fn a_failing_provider_account_is_recorded_and_the_rest_are_unlinked() {
    // A trigger that refuses to detach a holding stands in for a failure in the middle of the first
    // provider account's unlink. Its savepoint must roll back, so its link and holding stay, and the
    // second provider account is still unlinked.
    let db = fixture_db().await;
    sqlx::raw_sql(
        "CREATE FUNCTION rsure_test_refuse_detach() RETURNS trigger LANGUAGE plpgsql AS $$ \
         BEGIN \
           IF NEW.account_provider_id IS NULL AND OLD.account_provider_id IS NOT NULL THEN \
             RAISE EXCEPTION 'holding is locked'; \
           END IF; \
           RETURN NEW; \
         END $$; \
         CREATE TRIGGER rsure_test_refuse_detach BEFORE UPDATE ON holdings \
           FOR EACH ROW EXECUTE FUNCTION rsure_test_refuse_detach();",
    )
    .execute(&*db)
    .await
    .unwrap();
    let account = identify("depository");
    let first = insert_ibkr_account(&db).await;
    let first_link = link(&db, account, first).await.unwrap();
    let holding = insert_holding(&db, account, first_link.id).await;
    let second = insert_ibkr_account(&db).await;
    let second_link = link(&db, identify("investment"), second).await.unwrap();

    let results = unlink_all(
        &mut db.acquire().await.unwrap(),
        IBKR,
        &[first, second],
        UnlinkMode::Apply,
    )
    .await;

    assert!(
        results[0]
            .error
            .as_deref()
            .is_some_and(|error| error.contains("holding is locked"))
    );
    assert_eq!(results[0].provider_link_ids, vec![first_link.id]);
    assert!(link_exists(&db, first_link.id).await);
    assert_eq!(holding_link(&db, holding).await, Some(first_link.id));
    assert_eq!(results[1].error, None);
    assert!(!link_exists(&db, second_link.id).await);
}

#[tokio::test]
async fn unlinking_an_unknown_provider_account_reports_no_links() {
    let db = fixture_db().await;
    let unknown = Uuid::new_v4();

    let results = unlink_all(
        &mut db.acquire().await.unwrap(),
        IBKR,
        &[unknown],
        UnlinkMode::Apply,
    )
    .await;

    assert_eq!(results.len(), 1);
    assert!(results[0].provider_link_ids.is_empty());
    assert_eq!(results[0].error, None);
}
