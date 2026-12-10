//! Port of Sure's `test/controllers/transfers_controller_test.rb`.
//!
//! Skipped, with the reason per test:
//! - Permission tests (`cannot edit a match when only the ... account is accessible`,
//!   `update tags requires annotate permission`, `confirming requires write permission`,
//!   `a request denied on either leg takes no row lock`, `switching ... requires write permission`):
//!   single-user RSure drops the account role and share checks.
//! - Rejection redraw tests (`rejecting a pending match ... redraws ... in place`, and the
//!   `reloads the page` / `redraws only the rows` / `rows redrawn on an account page` /
//!   `view_ctx` / `account page's reject button` group): they replace entry rows with
//!   `entries/_entry`, a WS-11 partial this crate cannot render yet. RSure always reloads.
//! - `can reject/unlink a match when only one side is accessible`, `show leaves out the name of a
//!   side whose account the user cannot see`: account visibility is dropped.
//! - `exchange_rate endpoint ...` (7 tests): the endpoint is not one of WS-14's routes.
//! - Wise sync tests (`rejects a link the Wise sync makes`, `removing a Wise link ...`): provider sync.
//! - `mark_as_recurring ...` (6 tests) and the `recurring` part of the show page: WS-23.
//! - `update leaves the amount of a transfer whose leg is a split part`: splits are out of scope.
//! - `a category re-chosen ...` and `a different category chosen ... keeps the AI's suggestion`:
//!   AI enrichment (`DataEnrichment`) is out of scope.
//! - `an edit of a transfer gone by its lock ...`, `a deadlock ...` (2 tests), `rejecting a transfer
//!   gone by its lock ...`, `a record missing inside a transfer edit ...`, `handles a genuine
//!   concurrent double-submit ...`, `a RecordNotUnique with no matching transfer ...`: they stub
//!   ActiveRecord internals (`lock!`, `reject!`, `save!`) that have no Rust seam.

mod common_c;

use axum::http::Method;
use common_c::*;
use feat_transfers::auto_match;
use feat_transfers::candidates;
use feat_transfers::model;
use kernel::db::Db;
use kernel::test_support::capture_sql;
use rust_decimal::Decimal;

/// How many transactions of a transfer are its fees.
async fn fee_count(db: &Db, transfer: uuid::Uuid) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM transactions WHERE transfer_id = $1")
        .bind(transfer)
        .fetch_one(db)
        .await
        .expect("fees counted")
}

/// The form fields `transfer[...]` of a plain transfer from one account to another.
fn transfer_form(from: &str, to: &str, amount: &str, extra: &[(&str, &str)]) -> String {
    let date = today().to_string();
    let mut pairs: Vec<(&str, &str)> = vec![
        ("transfer[from_account_id]", from),
        ("transfer[to_account_id]", to),
        ("transfer[date]", &date),
        ("transfer[amount]", amount),
    ];
    pairs.extend_from_slice(extra);
    form(&pairs)
}

/// The UUID of a fixture account.
fn account(name: &str) -> String {
    label(name).to_string()
}

/// The newest transfer of the family, with its legs.
async fn newest_transfer(app: &SignedIn) -> Legs {
    let row: (uuid::Uuid, uuid::Uuid, uuid::Uuid) = sqlx::query_as(
        "SELECT id, inflow_transaction_id, outflow_transaction_id FROM transfers \
         ORDER BY created_at DESC, id DESC LIMIT 1",
    )
    .fetch_one(&*app.db)
    .await
    .expect("a transfer exists");
    Legs {
        transfer: row.0,
        inflow: row.1,
        outflow: row.2,
    }
}

/// A EUR account of the fixture family, as `family.accounts.create!` makes it.
async fn insert_currency_account(app: &SignedIn, name: &str, currency: &str) -> uuid::Uuid {
    sqlx::query_scalar(
        "INSERT INTO accounts (family_id, name, balance, currency, accountable_type, created_at, updated_at) \
         VALUES ($1, $2, 1000, $3, 'Depository', (now() AT TIME ZONE 'utc'), (now() AT TIME ZONE 'utc')) \
         RETURNING id",
    )
    .bind(dylan_family())
    .bind(name)
    .bind(currency)
    .fetch_one(&*app.db)
    .await
    .expect("account inserted")
}

/// Sets an account's status (`accounts(:depository).update!(status: "disabled")`).
async fn set_account_status(app: &SignedIn, account_id: uuid::Uuid, status: &str) {
    sqlx::query("UPDATE accounts SET status = $2 WHERE id = $1")
        .bind(account_id)
        .bind(status)
        .execute(&*app.db)
        .await
        .expect("status updated");
}

/// Confirms a pending transfer as Sure's `transfer.confirm!` does.
async fn confirm(app: &SignedIn, transfer: uuid::Uuid) {
    let mut conn = app.db.acquire().await.expect("connection");
    model::confirm(&mut conn, transfer)
        .await
        .expect("transfer confirmed");
}

#[tokio::test]
async fn should_get_new() {
    let app = SignedIn::admin().await;

    let response = app.get("/transfers/new").await;

    assert_eq!(status(&response), axum::http::StatusCode::OK);
}

#[tokio::test]
async fn excludes_disabled_accounts_from_the_new_transfer_form() {
    let app = SignedIn::admin().await;
    let disabled = label("depository");
    set_account_status(&app, disabled, "disabled").await;

    let response = app.get("/transfers/new").await;

    assert_eq!(status(&response), axum::http::StatusCode::OK);
    let html = body(response).await;
    assert_eq!(count(&html, &format!("[data-value='{disabled}']")), 0);
    assert!(count(&html, &format!("[data-value='{}']", label("credit_card"))) > 0);
}

#[tokio::test]
async fn can_create_transfers() {
    let app = SignedIn::admin().await;
    let before = row_count(&app.db, "transfers").await;

    let response = app
        .send(
            Method::POST,
            "/transfers",
            &transfer_form(
                &account("depository"),
                &account("credit_card"),
                "100",
                &[("transfer[name]", "Test Transfer")],
            ),
        )
        .await;

    assert_eq!(status(&response), axum::http::StatusCode::FOUND);
    assert_eq!(location(&response), "/transactions");
    assert_eq!(row_count(&app.db, "transfers").await, before + 1);
}

#[tokio::test]
async fn resubmitting_the_same_idempotency_key_does_not_create_a_duplicate_transfer() {
    let app = SignedIn::admin().await;
    let key = uuid::Uuid::new_v4().to_string();
    let fields = transfer_form(
        &account("depository"),
        &account("credit_card"),
        "100",
        &[("transfer[idempotency_key]", &key)],
    );

    let first = app.send(Method::POST, "/transfers", &fields).await;
    assert_eq!(status(&first), axum::http::StatusCode::FOUND);
    let transfers = row_count(&app.db, "transfers").await;
    let entries = row_count(&app.db, "entries").await;

    let second = app.send(Method::POST, "/transfers", &fields).await;

    assert_eq!(row_count(&app.db, "transfers").await, transfers);
    assert_eq!(row_count(&app.db, "entries").await, entries);
    assert_eq!(location(&second), "/transactions");
}

#[tokio::test]
async fn the_idempotency_key_does_not_mark_either_leg_as_provider_linked() {
    let app = SignedIn::admin().await;
    let key = uuid::Uuid::new_v4().to_string();

    app.send(
        Method::POST,
        "/transfers",
        &transfer_form(
            &account("depository"),
            &account("credit_card"),
            "100",
            &[
                ("transfer[source_fee_amount]", "3"),
                ("transfer[idempotency_key]", &key),
            ],
        ),
    )
    .await;

    let legs = newest_transfer(&app).await;
    let fee: uuid::Uuid = sqlx::query_scalar("SELECT id FROM transactions WHERE transfer_id = $1")
        .bind(legs.transfer)
        .fetch_one(&*app.db)
        .await
        .expect("fee transaction");
    for transaction in [legs.outflow, legs.inflow, fee] {
        let (external_id, source): (Option<String>, Option<String>) = sqlx::query_as(
            "SELECT external_id, source FROM entries WHERE entryable_type = 'Transaction' AND entryable_id = $1",
        )
        .bind(transaction)
        .fetch_one(&*app.db)
        .await
        .expect("entry");
        assert!(external_id.is_none());
        assert!(source.is_none());
    }
}

#[tokio::test]
async fn each_leg_gets_a_distinct_idempotency_key_so_fee_legs_dont_collide_with_their_primary_leg()
{
    let app = SignedIn::admin().await;

    app.send(
        Method::POST,
        "/transfers",
        &transfer_form(
            &account("depository"),
            &account("credit_card"),
            "100",
            &[
                ("transfer[source_fee_amount]", "2"),
                ("transfer[destination_fee_amount]", "3"),
                (
                    "transfer[idempotency_key]",
                    &uuid::Uuid::new_v4().to_string(),
                ),
            ],
        ),
    )
    .await;

    let legs = newest_transfer(&app).await;
    let fees: Vec<uuid::Uuid> =
        sqlx::query_scalar("SELECT id FROM transactions WHERE transfer_id = $1")
            .bind(legs.transfer)
            .fetch_all(&*app.db)
            .await
            .expect("fees");
    let mut keys = vec![
        entry_idempotency_key(&app.db, legs.outflow).await,
        entry_idempotency_key(&app.db, legs.inflow).await,
    ];
    for fee in fees {
        keys.push(entry_idempotency_key(&app.db, fee).await);
    }
    let present: Vec<String> = keys.into_iter().flatten().collect();
    assert_eq!(present.len(), 4);
    let mut unique = present.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(unique.len(), present.len());
}

#[tokio::test]
async fn reusing_a_key_for_a_genuinely_different_request_does_not_silently_return_the_old_transfer()
{
    let app = SignedIn::admin().await;
    let key = uuid::Uuid::new_v4().to_string();
    let first = transfer_form(
        &account("depository"),
        &account("credit_card"),
        "100",
        &[("transfer[idempotency_key]", &key)],
    );
    assert_eq!(
        status(&app.send(Method::POST, "/transfers", &first).await),
        axum::http::StatusCode::FOUND
    );
    let transfers = row_count(&app.db, "transfers").await;

    let changed = transfer_form(
        &account("depository"),
        &account("other_liability"),
        "100",
        &[("transfer[idempotency_key]", &key)],
    );
    let response = app.send(Method::POST, "/transfers", &changed).await;

    assert_eq!(
        status(&response),
        axum::http::StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(row_count(&app.db, "transfers").await, transfers);
}

#[tokio::test]
async fn reusing_a_key_with_a_different_fee_does_not_silently_return_the_old_transfer() {
    let app = SignedIn::admin().await;
    let key = uuid::Uuid::new_v4().to_string();
    let first = transfer_form(
        &account("depository"),
        &account("credit_card"),
        "100",
        &[("transfer[idempotency_key]", &key)],
    );
    app.send(Method::POST, "/transfers", &first).await;
    let transfers = row_count(&app.db, "transfers").await;
    let entries = row_count(&app.db, "entries").await;

    let with_fee = transfer_form(
        &account("depository"),
        &account("credit_card"),
        "100",
        &[
            ("transfer[idempotency_key]", &key),
            ("transfer[source_fee_amount]", "5"),
        ],
    );
    let response = app.send(Method::POST, "/transfers", &with_fee).await;

    assert_eq!(
        status(&response),
        axum::http::StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(row_count(&app.db, "transfers").await, transfers);
    assert_eq!(row_count(&app.db, "entries").await, entries);
}

#[tokio::test]
async fn reusing_a_key_with_a_different_exchange_rate_does_not_silently_return_the_old_transfer() {
    let app = SignedIn::admin().await;
    let eur = insert_currency_account(&app, "EUR Account", "EUR").await;
    let key = uuid::Uuid::new_v4().to_string();
    let first = transfer_form(
        &account("depository"),
        &eur.to_string(),
        "100",
        &[
            ("transfer[exchange_rate]", "0.9"),
            ("transfer[idempotency_key]", &key),
        ],
    );
    assert_eq!(
        status(&app.send(Method::POST, "/transfers", &first).await),
        axum::http::StatusCode::FOUND
    );
    let transfers = row_count(&app.db, "transfers").await;

    let other_rate = transfer_form(
        &account("depository"),
        &eur.to_string(),
        "100",
        &[
            ("transfer[exchange_rate]", "0.5"),
            ("transfer[idempotency_key]", &key),
        ],
    );
    let response = app.send(Method::POST, "/transfers", &other_rate).await;

    assert_eq!(
        status(&response),
        axum::http::StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(row_count(&app.db, "transfers").await, transfers);
}

#[tokio::test]
async fn can_create_transfer_with_custom_exchange_rate() {
    let app = SignedIn::admin().await;
    let eur = insert_currency_account(&app, "EUR Account", "EUR").await;

    let response = app
        .send(
            Method::POST,
            "/transfers",
            &transfer_form(
                &account("depository"),
                &eur.to_string(),
                "100",
                &[("transfer[exchange_rate]", "0.92")],
            ),
        )
        .await;

    assert_eq!(status(&response), axum::http::StatusCode::FOUND);
    let legs = newest_transfer(&app).await;
    assert_eq!(
        entry_amount(&app.db, legs.outflow).await,
        Decimal::from(100)
    );
    assert_eq!(entry_amount(&app.db, legs.inflow).await, Decimal::from(-92));
}

#[tokio::test]
async fn cannot_create_transfer_when_exchange_rate_unavailable_and_no_custom_rate_provided() {
    let app = SignedIn::admin().await;
    // No stored rate for this pair in the fixtures.
    let jpy = insert_currency_account(&app, "JPY Account", "JPY").await;
    let before = row_count(&app.db, "transfers").await;

    let response = app
        .send(
            Method::POST,
            "/transfers",
            &transfer_form(&account("depository"), &jpy.to_string(), "100", &[]),
        )
        .await;

    assert_eq!(
        status(&response),
        axum::http::StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(row_count(&app.db, "transfers").await, before);
}

#[tokio::test]
async fn can_create_transfer_with_source_fee() {
    let app = SignedIn::admin().await;

    app.send(
        Method::POST,
        "/transfers",
        &transfer_form(
            &account("depository"),
            &account("credit_card"),
            "100",
            &[("transfer[source_fee_amount]", "3")],
        ),
    )
    .await;

    let legs = newest_transfer(&app).await;
    assert_eq!(
        entry_amount(&app.db, legs.outflow).await,
        Decimal::from(100)
    );
    assert_eq!(
        entry_amount(&app.db, legs.inflow).await,
        Decimal::from(-100)
    );
    let fees: Vec<uuid::Uuid> =
        sqlx::query_scalar("SELECT id FROM transactions WHERE transfer_id = $1")
            .bind(legs.transfer)
            .fetch_all(&*app.db)
            .await
            .expect("fees");
    assert_eq!(fees.len(), 1);
    assert_eq!(entry_amount(&app.db, fees[0]).await, Decimal::from(3));
    assert_eq!(transaction_kind(&app.db, fees[0]).await, "standard");
    let mut conn = app.db.acquire().await.expect("connection");
    let view = model::load(&mut conn, legs.transfer).await.expect("loaded");
    assert_eq!(view.derived_source_fee_amount(), Decimal::from(3));
    assert_eq!(view.derived_destination_fee_amount(), Decimal::ZERO);
    assert!(view.has_source_fee());
    assert!(!view.has_destination_fee());
}

#[tokio::test]
async fn can_create_transfer_with_destination_fee() {
    let app = SignedIn::admin().await;

    app.send(
        Method::POST,
        "/transfers",
        &transfer_form(
            &account("depository"),
            &account("credit_card"),
            "100",
            &[("transfer[destination_fee_amount]", "3")],
        ),
    )
    .await;

    let legs = newest_transfer(&app).await;
    let mut conn = app.db.acquire().await.expect("connection");
    let view = model::load(&mut conn, legs.transfer).await.expect("loaded");
    assert_eq!(view.derived_source_fee_amount(), Decimal::ZERO);
    assert_eq!(view.derived_destination_fee_amount(), Decimal::from(3));
    assert_eq!(view.fees.len(), 1);
    assert_eq!(view.fees[0].account.id, label("credit_card"));
    assert!(!view.has_source_fee());
    assert!(view.has_destination_fee());
}

#[tokio::test]
async fn can_create_transfer_with_both_source_and_destination_fees() {
    let app = SignedIn::admin().await;

    app.send(
        Method::POST,
        "/transfers",
        &transfer_form(
            &account("depository"),
            &account("credit_card"),
            "100",
            &[
                ("transfer[source_fee_amount]", "2"),
                ("transfer[destination_fee_amount]", "3"),
            ],
        ),
    )
    .await;

    let legs = newest_transfer(&app).await;
    let mut conn = app.db.acquire().await.expect("connection");
    let view = model::load(&mut conn, legs.transfer).await.expect("loaded");
    assert_eq!(view.amount_abs().amount(), Decimal::from(100));
    assert_eq!(view.fees.len(), 2);
    let source = view
        .fees
        .iter()
        .find(|fee| fee.account.id == label("depository"))
        .expect("source fee");
    let destination = view
        .fees
        .iter()
        .find(|fee| fee.account.id == label("credit_card"))
        .expect("destination fee");
    assert_eq!(source.entry.amount, Decimal::from(2));
    assert_eq!(destination.entry.amount, Decimal::from(3));
    assert!(view.has_fees());
}

#[tokio::test]
async fn derived_fee_methods_reflect_fee_transaction_entry_edits() {
    let app = SignedIn::admin().await;
    app.send(
        Method::POST,
        "/transfers",
        &transfer_form(
            &account("depository"),
            &account("credit_card"),
            "100",
            &[("transfer[source_fee_amount]", "3")],
        ),
    )
    .await;
    let legs = newest_transfer(&app).await;
    let fee: uuid::Uuid = sqlx::query_scalar("SELECT id FROM transactions WHERE transfer_id = $1")
        .bind(legs.transfer)
        .fetch_one(&*app.db)
        .await
        .expect("fee");

    sqlx::query(
        "UPDATE entries SET amount = 5 WHERE entryable_type = 'Transaction' AND entryable_id = $1",
    )
    .bind(fee)
    .execute(&*app.db)
    .await
    .expect("fee edited");

    let mut conn = app.db.acquire().await.expect("connection");
    let view = model::load(&mut conn, legs.transfer).await.expect("loaded");
    assert_eq!(view.derived_source_fee_amount(), Decimal::from(5));
    assert!(view.has_source_fee());
}

#[tokio::test]
async fn soft_deletes_transfer() {
    let app = SignedIn::admin().await;
    let before = row_count(&app.db, "transfers").await;

    let response = app
        .send(
            Method::DELETE,
            &format!("/transfers/{}", fixture_transfer()),
            "",
        )
        .await;

    assert_eq!(status(&response), axum::http::StatusCode::FOUND);
    assert_eq!(location(&response), "/transactions");
    assert_eq!(row_count(&app.db, "transfers").await, before - 1);
}

/// A depository outflow and a credit card inflow for the same amount, a day apart.
async fn matching_pair(app: &SignedIn) -> Legs {
    let outflow = insert_transaction(
        &app.db,
        label("depository"),
        Decimal::from_str_exact("432.10").expect("decimal"),
        today().pred_opt().expect("yesterday"),
        "Card payment",
        "standard",
    )
    .await;
    let inflow = insert_transaction(
        &app.db,
        label("credit_card"),
        Decimal::from_str_exact("-432.10").expect("decimal"),
        today(),
        "Card payment received",
        "standard",
    )
    .await;
    Legs {
        transfer: uuid::Uuid::nil(),
        inflow,
        outflow,
    }
}

async fn auto_match_family(app: &SignedIn) {
    auto_match::auto_match_transfers(
        &app.db,
        dylan_family(),
        None,
        candidates::exchange_rate_tolerance(),
    )
    .await
    .expect("auto match ran");
}

#[tokio::test]
async fn removing_a_confirmed_transfer_keeps_the_pair_out_of_the_next_auto_match() {
    let app = SignedIn::admin().await;
    let pair = matching_pair(&app).await;
    auto_match_family(&app).await;
    let transfer = newest_transfer(&app).await;
    assert!(transfer_exists_for(&app.db, pair.inflow, pair.outflow).await);
    confirm(&app, transfer.transfer).await;
    let transfers = row_count(&app.db, "transfers").await;
    let rejected = row_count(&app.db, "rejected_transfers").await;

    app.send(
        Method::DELETE,
        &format!("/transfers/{}", transfer.transfer),
        "",
    )
    .await;

    assert_eq!(row_count(&app.db, "transfers").await, transfers - 1);
    assert_eq!(row_count(&app.db, "rejected_transfers").await, rejected + 1);
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM rejected_transfers WHERE inflow_transaction_id = $1 AND outflow_transaction_id = $2)",
        )
        .bind(pair.inflow)
        .bind(pair.outflow)
        .fetch_one(&*app.db)
        .await
        .expect("rejected lookup")
    );
    auto_match_family(&app).await;
    assert_eq!(row_count(&app.db, "transfers").await, transfers - 1);
}

#[tokio::test]
async fn removing_a_transfer_keeps_both_transactions_and_deletes_its_fees() {
    let app = SignedIn::admin().await;
    let pair = matching_pair(&app).await;
    auto_match_family(&app).await;
    let transfer = newest_transfer(&app).await;
    let fee = insert_transaction(
        &app.db,
        label("depository"),
        Decimal::from(5),
        today(),
        "Transfer fee",
        "standard",
    )
    .await;
    sqlx::query("UPDATE transactions SET transfer_id = $2 WHERE id = $1")
        .bind(fee)
        .bind(transfer.transfer)
        .execute(&*app.db)
        .await
        .expect("fee attached");

    app.send(
        Method::DELETE,
        &format!("/transfers/{}", transfer.transfer),
        "",
    )
    .await;

    assert!(row_exists(&app.db, "transactions", pair.inflow).await);
    assert!(row_exists(&app.db, "transactions", pair.outflow).await);
    assert_eq!(
        entry_amount(&app.db, pair.inflow).await,
        Decimal::from_str_exact("-432.10").expect("decimal")
    );
    assert_eq!(
        entry_amount(&app.db, pair.outflow).await,
        Decimal::from_str_exact("432.10").expect("decimal")
    );
    assert!(!row_exists(&app.db, "transactions", fee).await);
}

#[tokio::test]
async fn removing_a_transfer_leaves_its_legs_free_to_auto_match_another_transaction() {
    let app = SignedIn::admin().await;
    let pair = matching_pair(&app).await;
    auto_match_family(&app).await;
    let transfer = newest_transfer(&app).await;
    app.send(
        Method::DELETE,
        &format!("/transfers/{}", transfer.transfer),
        "",
    )
    .await;
    let other_outflow = insert_transaction(
        &app.db,
        label("other_asset"),
        Decimal::from_str_exact("432.10").expect("decimal"),
        today(),
        "Sale",
        "standard",
    )
    .await;

    auto_match_family(&app).await;

    assert!(transfer_exists_for(&app.db, pair.inflow, other_outflow).await);
}

#[tokio::test]
async fn removing_a_transfer_locks_it_before_recording_the_rejection() {
    let app = SignedIn::admin().await;
    let transfer = fixture_transfer();

    let (_, queries) =
        capture_sql(app.send(Method::DELETE, &format!("/transfers/{transfer}"), "")).await;

    let lock = queries
        .iter()
        .position(|sql| sql.contains("FROM transfers") && sql.contains("FOR UPDATE"))
        .expect("the transfer is locked");
    let record = queries
        .iter()
        .position(|sql| sql.contains("INSERT INTO rejected_transfers"))
        .expect("the rejection is recorded");
    assert!(lock < record);
}

#[tokio::test]
async fn can_create_transfer_with_tags_on_both_sides() {
    let app = SignedIn::admin().await;
    let tag = label("one");

    app.send(
        Method::POST,
        "/transfers",
        &transfer_form(
            &account("depository"),
            &account("credit_card"),
            "100",
            &[("transfer[tag_ids][]", &tag.to_string())],
        ),
    )
    .await;

    let legs = newest_transfer(&app).await;
    assert_eq!(transaction_tag_ids(&app.db, legs.outflow).await, vec![tag]);
    assert_eq!(transaction_tag_ids(&app.db, legs.inflow).await, vec![tag]);
}

#[tokio::test]
async fn can_update_transfer_tags_on_both_sides() {
    let app = SignedIn::admin().await;
    let legs = fixture_legs();
    let tag = label("one");

    let response = app
        .send_json(
            Method::PATCH,
            &format!("/transfers/{}/tags", legs.transfer),
            &format!(r#"{{"tag_ids": ["{tag}"]}}"#),
        )
        .await;

    assert_eq!(status(&response), axum::http::StatusCode::OK);
    assert_eq!(transaction_tag_ids(&app.db, legs.outflow).await, vec![tag]);
    assert_eq!(transaction_tag_ids(&app.db, legs.inflow).await, vec![tag]);
    let json: serde_json::Value = serde_json::from_str(&body(response).await).expect("json");
    assert_eq!(json["tag_ids"], serde_json::json!([tag.to_string()]));
}

#[tokio::test]
async fn update_transfer_tags_ignores_tags_from_other_families() {
    let app = SignedIn::admin().await;
    let legs = fixture_legs();
    let family_tag = label("one");
    let other: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO tags (family_id, name, color, created_at, updated_at) \
         VALUES ($1, 'Foreign', '#000000', (now() AT TIME ZONE 'utc'), (now() AT TIME ZONE 'utc')) RETURNING id",
    )
    .bind(label("empty"))
    .fetch_one(&*app.db)
    .await
    .expect("foreign tag");

    let response = app
        .send_json(
            Method::PATCH,
            &format!("/transfers/{}/tags", legs.transfer),
            &format!(r#"{{"tag_ids": ["{family_tag}", "{other}"]}}"#),
        )
        .await;

    assert_eq!(status(&response), axum::http::StatusCode::OK);
    assert_eq!(
        transaction_tag_ids(&app.db, legs.outflow).await,
        vec![family_tag]
    );
    assert_eq!(
        transaction_tag_ids(&app.db, legs.inflow).await,
        vec![family_tag]
    );
}

#[tokio::test]
async fn can_clear_transfer_tags() {
    let app = SignedIn::admin().await;
    let legs = fixture_legs();
    let tag = label("one");
    for transaction in [legs.outflow, legs.inflow] {
        sqlx::query(
            "INSERT INTO taggings (tag_id, taggable_type, taggable_id, created_at, updated_at) \
             VALUES ($1, 'Transaction', $2, (now() AT TIME ZONE 'utc'), (now() AT TIME ZONE 'utc'))",
        )
        .bind(tag)
        .bind(transaction)
        .execute(&*app.db)
        .await
        .expect("tagged");
    }

    let response = app
        .send_json(
            Method::PATCH,
            &format!("/transfers/{}/tags", legs.transfer),
            r#"{"tag_ids": []}"#,
        )
        .await;

    assert_eq!(status(&response), axum::http::StatusCode::OK);
    assert!(transaction_tag_ids(&app.db, legs.outflow).await.is_empty());
    assert!(transaction_tag_ids(&app.db, legs.inflow).await.is_empty());
}

#[tokio::test]
async fn can_add_notes_to_transfer() {
    let app = SignedIn::admin().await;
    let legs = fixture_legs();

    let response = app
        .send(
            Method::PATCH,
            &format!("/transfers/{}", legs.transfer),
            &form(&[("transfer[notes]", "Test notes")]),
        )
        .await;

    assert_eq!(status(&response), axum::http::StatusCode::FOUND);
    assert_eq!(location(&response), "/transactions");
    let notes: Option<String> = sqlx::query_scalar("SELECT notes FROM transfers WHERE id = $1")
        .bind(legs.transfer)
        .fetch_one(&*app.db)
        .await
        .expect("transfer");
    assert_eq!(notes.as_deref(), Some("Test notes"));
    let page = body(app.get("/transfers/new").await).await;
    assert!(page.contains("Transfer updated"));
}

#[tokio::test]
async fn editing_a_transfer_locks_the_transfer_before_its_legs() {
    let app = SignedIn::admin().await;
    let legs = fixture_legs();

    let (_, queries) = capture_sql(app.send(
        Method::PATCH,
        &format!("/transfers/{}", legs.transfer),
        &form(&[
            (
                "transfer[category_id]",
                &label("food_and_drink").to_string(),
            ),
            ("transfer[notes]", "Rent"),
        ]),
    ))
    .await;

    let lock = queries
        .iter()
        .position(|sql| sql.contains("FOR UPDATE"))
        .expect("a row is locked");
    assert!(queries[lock].contains("FROM transfers"));
}

#[tokio::test]
async fn a_category_chosen_in_the_transfer_editor_is_locked_as_the_users() {
    let app = SignedIn::admin().await;
    let legs = fixture_legs();
    let category = label("food_and_drink");

    app.send(
        Method::PATCH,
        &format!("/transfers/{}", legs.transfer),
        &form(&[("transfer[category_id]", &category.to_string())]),
    )
    .await;

    assert_eq!(
        transaction_category(&app.db, legs.outflow).await,
        Some(category)
    );
    assert!(attribute_locked(&app.db, legs.outflow, "category_id").await);
}

#[tokio::test]
async fn confirming_a_transfer_keeps_the_outflow_category() {
    let app = SignedIn::admin().await;
    let legs = fixture_legs();
    let category = label("food_and_drink");
    sqlx::query("UPDATE transactions SET category_id = $2 WHERE id = $1")
        .bind(legs.outflow)
        .bind(category)
        .execute(&*app.db)
        .await
        .expect("category set");

    let response = app
        .send(
            Method::PATCH,
            &format!("/transfers/{}", legs.transfer),
            &form(&[("transfer[status]", "confirmed")]),
        )
        .await;

    assert_eq!(status(&response), axum::http::StatusCode::FOUND);
    assert_eq!(location(&response), "/transactions");
    let status: String = sqlx::query_scalar("SELECT status::text FROM transfers WHERE id = $1")
        .bind(legs.transfer)
        .fetch_one(&*app.db)
        .await
        .expect("transfer");
    assert_eq!(status, "confirmed");
    assert_eq!(
        transaction_category(&app.db, legs.outflow).await,
        Some(category)
    );
}

#[tokio::test]
async fn confirming_a_transfer_keeps_its_notes() {
    let app = SignedIn::admin().await;
    let legs = fixture_legs();
    sqlx::query("UPDATE transfers SET notes = 'Rent split' WHERE id = $1")
        .bind(legs.transfer)
        .execute(&*app.db)
        .await
        .expect("notes set");

    let response = app
        .send(
            Method::PATCH,
            &format!("/transfers/{}", legs.transfer),
            &form(&[("transfer[status]", "confirmed")]),
        )
        .await;

    assert_eq!(status(&response), axum::http::StatusCode::FOUND);
    let notes: Option<String> = sqlx::query_scalar("SELECT notes FROM transfers WHERE id = $1")
        .bind(legs.transfer)
        .fetch_one(&*app.db)
        .await
        .expect("transfer");
    assert_eq!(notes.as_deref(), Some("Rent split"));
}

#[tokio::test]
async fn handles_rejection_without_frozen_error() {
    let app = SignedIn::admin().await;
    let legs = fixture_legs();
    let before = row_count(&app.db, "transfers").await;

    let response = app
        .send(
            Method::PATCH,
            &format!("/transfers/{}", legs.transfer),
            &form(&[("transfer[status]", "rejected")]),
        )
        .await;

    assert_eq!(status(&response), axum::http::StatusCode::FOUND);
    assert_eq!(location(&response), "/transactions");
    assert_eq!(row_count(&app.db, "transfers").await, before - 1);
    assert!(!row_exists(&app.db, "transfers", legs.transfer).await);
}

#[tokio::test]
async fn show_names_each_sides_transaction_beside_its_amount() {
    let app = SignedIn::admin().await;
    let legs = fixture_legs();
    sqlx::query("UPDATE entries SET name = 'Card bill sent from checking' WHERE entryable_type = 'Transaction' AND entryable_id = $1")
        .bind(legs.outflow)
        .execute(&*app.db)
        .await
        .expect("renamed");
    sqlx::query("UPDATE entries SET name = 'Payment received, thank you' WHERE entryable_type = 'Transaction' AND entryable_id = $1")
        .bind(legs.inflow)
        .execute(&*app.db)
        .await
        .expect("renamed");

    let response = app.get(&format!("/transfers/{}", legs.transfer)).await;

    assert_eq!(status(&response), axum::http::StatusCode::OK);
    let html = body(response).await;
    assert!(html.contains("Card bill sent from checking"));
    assert!(html.contains("Payment received, thank you"));
}

#[tokio::test]
async fn show_offers_the_investment_contribution_switch_only_for_transfers_into_an_investment_account()
 {
    let app = SignedIn::admin().await;
    let contribution = pending_transfer(
        &app.db,
        label("depository"),
        label("investment"),
        Decimal::from(500),
    )
    .await;
    confirm(&app, contribution.transfer).await;
    let payment = pending_transfer(
        &app.db,
        label("depository"),
        label("credit_card"),
        Decimal::from(500),
    )
    .await;
    confirm(&app, payment.transfer).await;

    let html = body(
        app.get(&format!("/transfers/{}", contribution.transfer))
            .await,
    )
    .await;
    assert_eq!(
        count(
            &html,
            "input[type=checkbox][name='transfer[investment_contribution]'][checked]"
        ),
        1
    );

    let html = body(app.get(&format!("/transfers/{}", payment.transfer)).await).await;
    assert_eq!(
        count(&html, "input[name='transfer[investment_contribution]']"),
        0
    );
}

#[tokio::test]
async fn turning_off_the_investment_contribution_makes_a_plain_transfer_and_reloads_the_page() {
    let app = SignedIn::admin().await;
    let legs = pending_transfer(
        &app.db,
        label("depository"),
        label("investment"),
        Decimal::from(500),
    )
    .await;
    confirm(&app, legs.transfer).await;

    let response = app
        .send_with(
            Method::PATCH,
            &format!("/transfers/{}", legs.transfer),
            &form(&[("transfer[investment_contribution]", "0")]),
            &[
                ("accept", "text/vnd.turbo-stream.html"),
                ("referer", "/transactions"),
            ],
        )
        .await;

    assert_eq!(status(&response), axum::http::StatusCode::OK);
    assert!(body(response).await.contains(r#"action="redirect""#));
    assert_eq!(
        transaction_kind(&app.db, legs.outflow).await,
        "funds_movement"
    );
}

#[tokio::test]
async fn turning_the_investment_contribution_back_on_restores_it() {
    let app = SignedIn::admin().await;
    let legs = pending_transfer(
        &app.db,
        label("depository"),
        label("investment"),
        Decimal::from(500),
    )
    .await;
    confirm(&app, legs.transfer).await;
    {
        let mut conn = app.db.acquire().await.expect("connection");
        model::update_investment_contribution(&mut conn, legs.transfer, false)
            .await
            .expect("switched off");
    }

    let response = app
        .send(
            Method::PATCH,
            &format!("/transfers/{}", legs.transfer),
            &form(&[("transfer[investment_contribution]", "1")]),
        )
        .await;

    assert_eq!(status(&response), axum::http::StatusCode::FOUND);
    assert_eq!(location(&response), "/transactions");
    assert_eq!(
        transaction_kind(&app.db, legs.outflow).await,
        "investment_contribution"
    );
}

#[tokio::test]
async fn adding_a_fee_to_a_transfer_creates_exactly_one_fee_transaction() {
    let app = SignedIn::admin().await;
    let legs = fixture_legs();
    let before = fee_count(&app.db, legs.transfer).await;

    let response = app
        .send(
            Method::PATCH,
            &format!("/transfers/{}", legs.transfer),
            &form(&[("transfer[source_fee_amount]", "5")]),
        )
        .await;

    assert_eq!(status(&response), axum::http::StatusCode::FOUND);
    assert_eq!(location(&response), "/transactions");
    assert_eq!(fee_count(&app.db, legs.transfer).await, before + 1);
    let mut conn = app.db.acquire().await.expect("connection");
    let view = model::load(&mut conn, legs.transfer).await.expect("loaded");
    assert_eq!(view.derived_source_fee_amount(), Decimal::from(5));
}

#[tokio::test]
async fn a_transfer_update_locks_the_transfer_before_writing_any_transaction() {
    let app = SignedIn::admin().await;
    let legs = fixture_legs();

    let (_, queries) = capture_sql(app.send(
        Method::PATCH,
        &format!("/transfers/{}", legs.transfer),
        &form(&[("transfer[source_fee_amount]", "5")]),
    ))
    .await;

    let lock = queries
        .iter()
        .position(|sql| sql.contains("FROM transfers") && sql.contains("FOR UPDATE"))
        .expect("the transfer is locked");
    let write = queries
        .iter()
        .position(|sql| {
            let sql = sql.trim_start();
            sql.starts_with("INSERT INTO \"transactions\"")
                || sql.starts_with("INSERT INTO transactions")
                || sql.starts_with("UPDATE transactions")
                || sql.starts_with("UPDATE \"transactions\"")
        })
        .expect("the fee writes a transaction");
    assert!(lock < write);
}
