//! Ported from `test/models/ibkr_item/syncer_test.rb`, with tests for the sync's hook surface: the
//! syncable scope, the balance override and the stats and statuses of the item sync.

mod common;

#[allow(dead_code)]
#[path = "common/history_helpers.rs"]
mod history_helpers;
#[path = "common/syncer_helpers.rs"]
mod syncer_helpers;

use chrono::Utc;
use feat_ibkr::flex::FlexError;
use feat_ibkr::models::account::ensure_account_provider;
use feat_ibkr::models::item::{self, NewItem};
use feat_ibkr::syncer;
use history_helpers::{
    balance_on, create_ibkr_account, create_investment_account, d, dec, seed_balance,
};
use kernel::AppState;
use kernel::db::Db;
use kernel::hooks::BalanceOverrideRequest;
use kernel::test_support::{app_state, identify};
use provider_core::encrypted::{DeterministicText, RandomText};
use serde_json::json;
use syncer_helpers::{
    ScriptedSource, account_syncs, flex_statement, ibkr_account_count, item_status,
    item_sync_request, pending_account_setup, sync_stats,
};
use uuid::Uuid;

use common::{fixture_db, load_ibkr_fixtures, now};

fn state(db: &Db) -> AppState {
    app_state(db)
}

/// The ids of the fixture item's own family and of the empty family.
fn dylan_family() -> Uuid {
    identify("dylan_family")
}

#[tokio::test]
async fn perform_sync_records_a_single_auth_error_when_credentials_are_missing() {
    let db = fixture_db().await;
    let fixtures = load_ibkr_fixtures(&db).await;
    sqlx::query("UPDATE ibkr_items SET token = NULL WHERE id = $1")
        .bind(fixtures.configured_item)
        .execute(&*db)
        .await
        .expect("token cleared");
    let request = item_sync_request(&db, dylan_family(), fixtures.configured_item).await;
    let sync_id = request.sync_id;

    let error = syncer::perform_sync_with(&state(&db), request, |_| {
        Ok::<_, FlexError>(ScriptedSource::xml(String::new()))
    })
    .await
    .expect_err("missing credentials fail the sync");

    assert_eq!(error.to_string(), "IBKR credentials are missing.");
    assert_eq!(
        item_status(&db, fixtures.configured_item).await,
        "requires_update"
    );

    let stats = sync_stats(&db, sync_id).await;
    assert_eq!(stats["total_errors"], 1);
    assert_eq!(
        stats["errors"],
        json!([{ "message": "IBKR credentials are missing.", "category": "auth_error" }])
    );
}

#[tokio::test]
async fn syncable_ids_filters_like_the_syncable_scope() {
    let db = fixture_db().await;
    let fixtures = load_ibkr_fixtures(&db).await;
    let mut conn = db.acquire().await.expect("connection");

    let no_token = item::create(
        &mut conn,
        dylan_family(),
        NewItem {
            name: "No token".into(),
            query_id: DeterministicText::new("QUERYNOTOKEN"),
            token: RandomText::new("TOKENNOTOKEN"),
        },
        now(),
    )
    .await
    .expect("item created");
    sqlx::query("UPDATE ibkr_items SET token = NULL WHERE id = $1")
        .bind(no_token.id)
        .execute(&mut *conn)
        .await
        .expect("token cleared");

    let deleting = item::create(
        &mut conn,
        dylan_family(),
        NewItem {
            name: "Deleting".into(),
            query_id: DeterministicText::new("QUERYDELETING"),
            token: RandomText::new("TOKENDELETING"),
        },
        now(),
    )
    .await
    .expect("item created");
    sqlx::query("UPDATE ibkr_items SET scheduled_for_deletion = true WHERE id = $1")
        .bind(deleting.id)
        .execute(&mut *conn)
        .await
        .expect("flag set");
    drop(conn);

    let ids = syncer::syncable_ids(&state(&db), dylan_family())
        .await
        .expect("lists");
    assert_eq!(ids, vec![fixtures.configured_item]);

    let empty = syncer::syncable_ids(&state(&db), identify("empty"))
        .await
        .expect("lists");
    assert_eq!(empty, vec![fixtures.empty_item]);
}

#[tokio::test]
async fn balance_override_runs_historical_sync_only_for_ibkr_linked_accounts() {
    let db = fixture_db().await;
    let family = identify("empty");
    let payload = json!([
        { "report_date": "2026-05-07", "total": "3201.00" },
        { "report_date": "2026-05-08", "total": "3351.00" }
    ]);

    let linked_account = create_investment_account(&db, "Linked", "CHF").await;
    let linked_ibkr = create_ibkr_account(&db, "CHF", payload.clone()).await;
    let mut conn = db.acquire().await.expect("connection");
    ensure_account_provider(&mut conn, linked_ibkr.id, Some(linked_account), now())
        .await
        .expect("linked");
    drop(conn);
    seed_balance(
        &db,
        linked_account,
        d(2026, 5, 8),
        dec("3100.00"),
        dec("1000.50"),
        "CHF",
    )
    .await;

    let unlinked_account = create_investment_account(&db, "Unlinked", "CHF").await;
    let _unlinked_ibkr = create_ibkr_account(&db, "CHF", payload).await;
    seed_balance(
        &db,
        unlinked_account,
        d(2026, 5, 8),
        dec("3100.00"),
        dec("1000.50"),
        "CHF",
    )
    .await;

    let override_for = |account_id| BalanceOverrideRequest {
        family_id: family,
        account_id,
        sync_id: Uuid::new_v4(),
        today: Utc::now().date_naive(),
    };

    syncer::apply_balance_override(&state(&db), override_for(unlinked_account))
        .await
        .expect("unlinked account is a no-op");
    let (unlinked_total, _, _, _) = balance_on(&db, unlinked_account, d(2026, 5, 8), "CHF")
        .await
        .expect("seeded balance");
    assert_eq!(unlinked_total, Some(dec("3100.00")));

    syncer::apply_balance_override(&state(&db), override_for(linked_account))
        .await
        .expect("linked account is overridden");
    let (linked_total, _, _, _) = balance_on(&db, linked_account, d(2026, 5, 8), "CHF")
        .await
        .expect("balance");
    assert_eq!(linked_total, Some(dec("3351.00")));
}

#[tokio::test]
async fn bad_credentials_set_requires_update_and_record_auth_error() {
    let db = fixture_db().await;
    let fixtures = load_ibkr_fixtures(&db).await;
    let request = item_sync_request(&db, dylan_family(), fixtures.configured_item).await;
    let sync_id = request.sync_id;

    let error = syncer::perform_sync_with(&state(&db), request, |_| {
        Ok::<_, FlexError>(ScriptedSource::failing(FlexError::Authentication(
            "Invalid token".into(),
        )))
    })
    .await
    .expect_err("refused credentials fail the sync");

    assert_eq!(error.to_string(), "Invalid token");
    assert_eq!(
        item_status(&db, fixtures.configured_item).await,
        "requires_update"
    );
    let stats = sync_stats(&db, sync_id).await;
    assert_eq!(stats["total_errors"], 1);
    assert_eq!(stats["errors"][0]["category"], "auth_error");
}

#[tokio::test]
async fn other_failures_record_sync_error_and_keep_the_item_status() {
    let db = fixture_db().await;
    let fixtures = load_ibkr_fixtures(&db).await;
    let request = item_sync_request(&db, dylan_family(), fixtures.configured_item).await;
    let sync_id = request.sync_id;

    let error = syncer::perform_sync_with(&state(&db), request, |_| {
        Ok::<_, FlexError>(ScriptedSource::failing(FlexError::Api {
            message: "Statement is not ready".into(),
            status_code: None,
            error_code: Some("1019".into()),
        }))
    })
    .await
    .expect_err("a download failure fails the sync");

    assert_eq!(error.to_string(), "Statement is not ready");
    assert_eq!(item_status(&db, fixtures.configured_item).await, "good");
    let stats = sync_stats(&db, sync_id).await;
    assert_eq!(stats["errors"][0]["category"], "sync_error");
}

#[tokio::test]
async fn perform_sync_imports_statement_and_records_setup_stats() {
    let db = fixture_db().await;
    let fixtures = load_ibkr_fixtures(&db).await;
    let request = item_sync_request(&db, dylan_family(), fixtures.configured_item).await;
    let sync_id = request.sync_id;
    let accounts_before = ibkr_account_count(&db, fixtures.configured_item).await;

    syncer::perform_sync_with(&state(&db), request, |_| {
        Ok::<_, FlexError>(ScriptedSource::xml(flex_statement()))
    })
    .await
    .expect("the sync succeeds");

    assert_eq!(item_status(&db, fixtures.configured_item).await, "good");
    // No statement account is linked yet, so the item still needs its account setup.
    assert!(pending_account_setup(&db, fixtures.configured_item).await);

    let total = ibkr_account_count(&db, fixtures.configured_item).await;
    assert!(total >= accounts_before);
    let stats = sync_stats(&db, sync_id).await;
    assert_eq!(stats["total_accounts"], total);
    assert_eq!(stats["linked_accounts"], 0);
    assert_eq!(stats["unlinked_accounts"], total);
    assert_eq!(stats["total_errors"], 0);
    assert_eq!(stats["import_started"], true);
}

#[tokio::test]
async fn perform_sync_schedules_linked_account_sync_under_this_sync() {
    let db = fixture_db().await;
    let fixtures = load_ibkr_fixtures(&db).await;
    let account_id = create_investment_account(&db, "IBKR Brokerage", "CHF").await;
    sqlx::query("UPDATE accounts SET family_id = $2 WHERE id = $1")
        .bind(account_id)
        .bind(dylan_family())
        .execute(&*db)
        .await
        .expect("account moved to the item's family");
    let mut conn = db.acquire().await.expect("connection");
    ensure_account_provider(&mut conn, fixtures.main_account, Some(account_id), now())
        .await
        .expect("linked");
    drop(conn);

    let mut request = item_sync_request(&db, dylan_family(), fixtures.configured_item).await;
    let sync_id = request.sync_id;
    request.window_end = Some(today_plus_one());

    syncer::perform_sync_with(&state(&db), request, |_| {
        Ok::<_, FlexError>(ScriptedSource::xml(flex_statement()))
    })
    .await
    .expect("the sync succeeds even when processing an account fails");

    // The processor requested the account sync first, with the whole history; scheduling joins
    // that sync and adopts it, and an unbounded window stays unbounded (Sure's `sync_later`).
    let syncs = account_syncs(&db, account_id).await;
    assert_eq!(syncs.len(), 1);
    assert_eq!(syncs[0], (Some(sync_id), None));

    let stats = sync_stats(&db, sync_id).await;
    assert_eq!(stats["linked_accounts"], 1);
    assert_eq!(stats["total_errors"], 0);
}

fn today_plus_one() -> chrono::NaiveDate {
    syncer_helpers::today().succ_opt().expect("valid date")
}

#[tokio::test]
async fn destroying_an_item_deletes_its_accounts_links_and_syncs_and_keeps_the_account() {
    let db = fixture_db().await;
    let fixtures = load_ibkr_fixtures(&db).await;
    let account_id = create_investment_account(&db, "IBKR Brokerage", "CHF").await;
    let mut conn = db.acquire().await.expect("connection");
    ensure_account_provider(&mut conn, fixtures.main_account, Some(account_id), now())
        .await
        .expect("linked");
    drop(conn);
    item_sync_request(&db, dylan_family(), fixtures.configured_item).await;

    syncer::destroy_item(&db, fixtures.configured_item).await;

    let counts: (i64, i64, i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT COUNT(*) FROM ibkr_items WHERE id = $1), \
                (SELECT COUNT(*) FROM ibkr_accounts WHERE ibkr_item_id = $1), \
                (SELECT COUNT(*) FROM account_providers WHERE account_id = $2), \
                (SELECT COUNT(*) FROM syncs WHERE syncable_type = 'IbkrItem' AND syncable_id = $1), \
                (SELECT COUNT(*) FROM accounts WHERE id = $2)",
    )
    .bind(fixtures.configured_item)
    .bind(account_id)
    .fetch_one(&*db)
    .await
    .expect("counts");
    assert_eq!(counts, (0, 0, 0, 0, 1));
}

#[tokio::test]
async fn daily_job_requests_a_sync_of_each_syncable_item() {
    let db = fixture_db().await;
    let fixtures = load_ibkr_fixtures(&db).await;

    let expected = {
        let mut conn = db.acquire().await.expect("connection");
        item::syncable(&mut conn).await.expect("syncable").len()
    };
    let requested = syncer::request_daily_syncs(&db).await.expect("requested");
    assert!(requested >= 1);
    assert_eq!(requested, expected);

    let syncs: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM syncs WHERE syncable_type = 'IbkrItem' AND syncable_id = $1",
    )
    .bind(fixtures.configured_item)
    .fetch_one(&*db)
    .await
    .expect("count");
    assert_eq!(syncs, 1);
}

#[test]
fn daily_sync_is_registered_in_the_cron_list() {
    let mut registry = kernel::jobs::Registry::default();
    syncer::register_jobs(&mut registry);
    assert!(
        registry
            .crons()
            .iter()
            .any(|entry| entry.job == syncer::DAILY_SYNC_JOB)
    );
}
