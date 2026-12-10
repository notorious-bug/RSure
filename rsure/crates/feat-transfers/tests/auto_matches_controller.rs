//! Port of Sure's `test/controllers/auto_matches_controller_test.rb`.
//!
//! Skipped (single user, so Sure's role and sharing checks have nothing to check):
//! - "index excludes matches where the outflow account is private to another family member".
//! - "update_settings is refused for a member and keeps pending suggestions".
//! - "update_settings is refused for a guest".
//! - "index renders the toggle read-only for a member".
//!
//! Partly ported: "bulk update skips a match that was resolved after the list was loaded" cannot stub
//! `pending?` between the list and the lock, so it checks the other half of that rule: a match already
//! resolved when the bulk request arrives is left alone.

mod common_d;

use axum::http::{Method, StatusCode};
use chrono::Months;
use common_d::*;
use rust_decimal::Decimal;

fn row_selector(transfer: Uuid) -> String {
    format!("tr#transfer_{transfer}")
}

/// The outflow, inflow and the transfer the family's auto matching creates for them today.
async fn auto_matched_pair(
    app: &SignedIn,
    outflow_account: &str,
    inflow_account: &str,
) -> (Leg, Leg, Uuid) {
    let db = &app.db;
    let outflow = create_transaction(
        db,
        label(outflow_account),
        Decimal::from(500),
        today(),
        "Transaction",
        "standard",
    )
    .await;
    let inflow = create_transaction(
        db,
        label(inflow_account),
        Decimal::from(-500),
        today(),
        "Transaction",
        "standard",
    )
    .await;
    auto_match_transfers(db, dylan_family()).await;
    let transfer = transfer_of(db, outflow.transaction)
        .await
        .expect("auto matched");
    (outflow, inflow, transfer)
}

#[tokio::test]
async fn index_lists_pending_auto_matched_transfers_for_the_family() {
    let app = SignedIn::admin().await;
    let (_, _, transfer) = auto_matched_pair(&app, "depository", "credit_card").await;

    let response = app.get("/auto_matches").await;

    assert_eq!(status(&response), StatusCode::OK);
    assert_eq!(count_in(&body(response).await, &row_selector(transfer)), 1);
}

#[tokio::test]
async fn index_page_snapshot() {
    let app = SignedIn::admin().await;
    auto_matched_pair(&app, "depository", "credit_card").await;

    let html = body(app.get("/auto_matches").await).await;

    insta::assert_snapshot!(redact_volatile(&html));
}

#[tokio::test]
async fn index_does_not_include_transfers_already_confirmed() {
    let app = SignedIn::admin().await;
    let (_, _, transfer) = auto_matched_pair(&app, "depository", "credit_card").await;
    confirm_transfer(&app.db, transfer).await;

    let response = app.get("/auto_matches").await;

    assert_eq!(status(&response), StatusCode::OK);
    assert_eq!(count_in(&body(response).await, &row_selector(transfer)), 0);
}

#[tokio::test]
async fn index_shows_the_year_of_a_past_year_match_and_how_far_apart_its_legs_are() {
    let app = SignedIn::admin().await;
    let db = &app.db;
    let two_years_ago = today().checked_sub_months(Months::new(24)).expect("a date");
    let outflow = create_transaction(
        db,
        label("depository"),
        Decimal::from(500),
        two_years_ago,
        "Transaction",
        "standard",
    )
    .await;
    create_transaction(
        db,
        label("credit_card"),
        Decimal::from(-500),
        two_years_ago + chrono::Duration::days(3),
        "Transaction",
        "standard",
    )
    .await;
    auto_match_transfers(db, dylan_family()).await;
    let transfer = transfer_of(db, outflow.transaction)
        .await
        .expect("auto matched");

    let response = app.get("/auto_matches").await;

    assert_eq!(status(&response), StatusCode::OK);
    let html = body(response).await;
    let row = texts_in(&html, &row_selector(transfer)).join(" ");
    let short_with_year = kernel::i18n::l_date(two_years_ago, "short_with_year");
    assert!(
        row.contains(&short_with_year),
        "row shows {short_with_year}: {row}"
    );
    let days_apart = kernel::i18n::t_with(
        "auto_matches.table.days_apart",
        &[("count", &3 as &dyn std::fmt::Display)],
    );
    assert!(row.contains(&days_apart), "row shows {days_apart}: {row}");
}

#[tokio::test]
async fn index_does_not_nest_the_per_row_confirm_reject_forms_inside_the_bulk_select_form() {
    let app = SignedIn::admin().await;
    let (_, _, transfer) = auto_matched_pair(&app, "depository", "credit_card").await;

    let html = body(app.get("/auto_matches").await).await;

    assert_eq!(
        count_in(&html, "form[action='/auto_matches/bulk_update']"),
        1
    );
    assert_eq!(
        count_in(&html, "form[action='/auto_matches/bulk_update'] form"),
        0
    );
    assert_eq!(
        count_in(&html, &format!("{} form", row_selector(transfer))),
        2
    );
    let actions = attr_all_in(&html, &format!("{} form", row_selector(transfer)), "action");
    assert!(
        actions
            .iter()
            .all(|action| action.starts_with(&format!("/transfers/{transfer}")))
    );
}

#[tokio::test]
async fn update_settings_disables_auto_match() {
    let app = SignedIn::admin().await;

    let response = app
        .send(
            Method::PATCH,
            "/auto_matches/update_settings",
            &form(&[("auto_match_transfers_disabled", "true")]),
        )
        .await;

    assert_eq!(status(&response), StatusCode::FOUND);
    assert_eq!(location(&response), "/auto_matches");
    assert!(auto_match_disabled(&app.db, dylan_family()).await);
}

#[tokio::test]
async fn update_settings_keeps_auto_match_on_when_cleaning_up_a_suggestion_fails() {
    let app = SignedIn::admin().await;
    let db: &kernel::db::Db = &app.db;
    auto_matched_pair(&app, "depository", "credit_card").await;
    // Refuses every delete of a transfer, as a failed cleanup would.
    sqlx::query(
        "CREATE FUNCTION refuse_transfer_delete() RETURNS trigger AS $$ \
         BEGIN RAISE EXCEPTION 'boom'; END; $$ LANGUAGE plpgsql",
    )
    .execute(db)
    .await
    .expect("function created");
    sqlx::query(
        "CREATE TRIGGER refuse_transfer_delete BEFORE DELETE ON transfers \
         FOR EACH ROW EXECUTE FUNCTION refuse_transfer_delete()",
    )
    .execute(db)
    .await
    .expect("trigger created");

    let response = app
        .send(
            Method::PATCH,
            "/auto_matches/update_settings",
            &form(&[("auto_match_transfers_disabled", "true")]),
        )
        .await;

    assert_eq!(status(&response), StatusCode::INTERNAL_SERVER_ERROR);
    assert!(
        !auto_match_disabled(db, dylan_family()).await,
        "the toggle and the cleanup commit together"
    );
}

#[tokio::test]
async fn bulk_update_notices_use_the_polish_few_form() {
    kernel::i18n::ensure_loaded();
    assert_eq!(
        kernel::i18n::t_in_with(
            "pl",
            "auto_matches.bulk_update.bulk_confirmed",
            &[("count", &2 as &dyn std::fmt::Display)]
        ),
        "Potwierdzono 2 przelewy"
    );
    assert_eq!(
        kernel::i18n::t_in_with(
            "pl",
            "auto_matches.bulk_update.bulk_rejected",
            &[("count", &3 as &dyn std::fmt::Display)]
        ),
        "Odrzucono 3 przelewy"
    );
}

#[tokio::test]
async fn bulk_update_confirms_the_selected_matches_and_applies_their_transfer_kinds() {
    let app = SignedIn::admin().await;
    let (outflow, inflow, transfer) = auto_matched_pair(&app, "depository", "credit_card").await;

    let response = app
        .send(
            Method::PATCH,
            "/auto_matches/bulk_update",
            &form(&[
                ("status", "confirmed"),
                ("transfer_ids[]", &transfer.to_string()),
            ]),
        )
        .await;

    assert_eq!(status(&response), StatusCode::FOUND);
    assert_eq!(location(&response), "/auto_matches");
    assert_eq!(transfer_status(&app.db, transfer).await, "confirmed");
    assert_eq!(kind_of(&app.db, outflow.transaction).await, "cc_payment");
    assert_eq!(kind_of(&app.db, inflow.transaction).await, "funds_movement");
}

#[tokio::test]
async fn bulk_update_rejects_the_selected_matches() {
    let app = SignedIn::admin().await;
    let (outflow, inflow, transfer) = auto_matched_pair(&app, "depository", "credit_card").await;

    app.send(
        Method::PATCH,
        "/auto_matches/bulk_update",
        &form(&[
            ("status", "rejected"),
            ("transfer_ids[]", &transfer.to_string()),
        ]),
    )
    .await;

    assert!(!transfer_exists(&app.db, transfer).await);
    assert!(rejection_exists(&app.db, inflow.transaction, outflow.transaction).await);
}

#[tokio::test]
async fn bulk_update_skips_a_match_that_was_resolved_after_the_list_was_loaded() {
    let app = SignedIn::admin().await;
    let (_, _, transfer) = auto_matched_pair(&app, "depository", "credit_card").await;
    confirm_transfer(&app.db, transfer).await;

    let response = app
        .send(
            Method::PATCH,
            "/auto_matches/bulk_update",
            &form(&[
                ("status", "rejected"),
                ("transfer_ids[]", &transfer.to_string()),
            ]),
        )
        .await;

    assert_eq!(location(&response), "/auto_matches");
    assert!(transfer_exists(&app.db, transfer).await);
    assert_eq!(transfer_status(&app.db, transfer).await, "confirmed");
}

#[tokio::test]
async fn update_settings_re_enables_auto_match() {
    let app = SignedIn::admin().await;
    set_auto_match_disabled(&app.db, dylan_family(), true).await;

    let response = app
        .send(
            Method::PATCH,
            "/auto_matches/update_settings",
            &form(&[("auto_match_transfers_disabled", "false")]),
        )
        .await;

    assert_eq!(location(&response), "/auto_matches");
    assert!(!auto_match_disabled(&app.db, dylan_family()).await);
}

#[tokio::test]
async fn update_settings_enqueues_an_immediate_match_scan_when_re_enabling() {
    let app = SignedIn::admin().await;
    set_auto_match_disabled(&app.db, dylan_family(), true).await;

    app.send(
        Method::PATCH,
        "/auto_matches/update_settings",
        &form(&[("auto_match_transfers_disabled", "false")]),
    )
    .await;

    let jobs = enqueued_jobs(&app.db, "AutoMatchTransfersJob").await;
    assert_eq!(jobs.len(), 1);
    assert_eq!(
        jobs[0]["family_id"],
        serde_json::json!(dylan_family().to_string())
    );
}

#[tokio::test]
async fn update_settings_does_not_enqueue_a_match_scan_when_disabling() {
    let app = SignedIn::admin().await;

    app.send(
        Method::PATCH,
        "/auto_matches/update_settings",
        &form(&[("auto_match_transfers_disabled", "true")]),
    )
    .await;

    assert!(
        enqueued_jobs(&app.db, "AutoMatchTransfersJob")
            .await
            .is_empty()
    );
}

#[tokio::test]
async fn update_settings_does_not_enqueue_a_match_scan_when_the_setting_doesnt_change() {
    let app = SignedIn::admin().await;

    app.send(
        Method::PATCH,
        "/auto_matches/update_settings",
        &form(&[("auto_match_transfers_disabled", "false")]),
    )
    .await;

    assert!(
        enqueued_jobs(&app.db, "AutoMatchTransfersJob")
            .await
            .is_empty()
    );
}

#[tokio::test]
async fn update_settings_disabling_destroys_genuine_pending_auto_matches_but_preserves_imported_pending_transfers_with_a_kind_already_set()
 {
    let app = SignedIn::admin().await;
    let db = &app.db;
    let (genuine_outflow, _, genuine_transfer) =
        auto_matched_pair(&app, "depository", "credit_card").await;
    assert_eq!(transfer_status(db, genuine_transfer).await, "pending");

    let imported_outflow = create_transaction(
        db,
        label("depository"),
        Decimal::from(700),
        today(),
        "Transaction",
        "investment_contribution",
    )
    .await;
    let imported_inflow = create_transaction(
        db,
        label("credit_card"),
        Decimal::from(-700),
        today(),
        "Transaction",
        "funds_movement",
    )
    .await;
    let imported = pending_transfer(
        db,
        imported_inflow.transaction,
        imported_outflow.transaction,
        Decimal::from(700),
    )
    .await;

    app.send(
        Method::PATCH,
        "/auto_matches/update_settings",
        &form(&[("auto_match_transfers_disabled", "true")]),
    )
    .await;

    assert!(!transfer_exists(db, genuine_transfer).await);
    assert!(transfer_exists(db, imported).await);
    assert_eq!(
        kind_of(db, imported_outflow.transaction).await,
        "investment_contribution"
    );
    assert_eq!(
        kind_of(db, imported_inflow.transaction).await,
        "funds_movement"
    );
    let _ = genuine_outflow;
}
