//! Port of Sure's `test/models/family/auto_transfer_matchable_test.rb`.
//!
//! Tests marked `#[ignore]` have no Rust counterpart: Ruby stubs and query instrumentation, Sure's
//! per-user write checks, provider adapters RSure does not register, and the principal-only loan
//! re-sync after matching, which `auto_match` does not do yet. Their bodies are empty.

mod common_b;

use common_b::*;
use feat_transfers::candidates::{
    self, CandidateOptions, DEFAULT_EXCHANGE_RATE_TOLERANCE, MANUAL_MATCH_EXCHANGE_RATE_TOLERANCE,
    parse_exchange_rate_tolerance,
};
use feat_transfers::matcher::Matcher;
use uuid::Uuid;

struct Accounts {
    depository: Uuid,
    credit_card: Uuid,
    loan: Uuid,
    other_asset: Uuid,
    investment: Uuid,
}

fn accounts() -> Accounts {
    Accounts {
        depository: label("depository"),
        credit_card: label("credit_card"),
        loan: label("loan"),
        other_asset: label("other_asset"),
        investment: label("investment"),
    }
}

/// `confirm_transfer!(from:, to:)`: a confirmed transfer 20 days ago, in SQL.
async fn confirm_transfer(db: &kernel::db::Db, from: Uuid, to: Uuid) -> Uuid {
    let outflow = tx(db, from, days_ago(20), "100").await;
    let inflow = tx(db, to, days_ago(20), "-100").await;
    insert_transfer(db, inflow.transaction, outflow.transaction, "confirmed").await
}

/// `pending_cross_currency_guess`: a GBP outflow with an unrelated CAD credit inside the FX band.
/// Created as the pending transfer `auto_match_transfers!` would leave, in SQL.
async fn pending_cross_currency_guess(db: &kernel::db::Db, a: &Accounts) -> (Leg, Uuid) {
    load_family_currency_rates(db).await;
    link_account(db, a.depository).await;
    link_account(db, a.credit_card).await;

    let outflow = tx_cur(db, a.depository, days_ago(1), "400", "GBP").await;
    let coincidental_inflow = tx_cur(db, a.credit_card, days_ago(1), "-680", "CAD").await;
    let guess = insert_transfer(
        db,
        coincidental_inflow.transaction,
        outflow.transaction,
        "pending",
    )
    .await;
    (outflow, guess)
}

async fn set_status(db: &kernel::db::Db, transfer: Uuid, status: &str) {
    sqlx::query("UPDATE transfers SET status = $2 WHERE id = $1")
        .bind(transfer)
        .bind(status)
        .execute(db)
        .await
        .expect("status updated");
}

async fn set_notes(db: &kernel::db::Db, transfer: Uuid, notes: Option<&str>) {
    sqlx::query("UPDATE transfers SET notes = $2 WHERE id = $1")
        .bind(transfer)
        .bind(notes)
        .execute(db)
        .await
        .expect("notes updated");
}

async fn displacing_pair(db: &kernel::db::Db, inflow: Leg, outflow: Leg) -> bool {
    displacing_candidates(db).await.iter().any(|row| {
        row.inflow_transaction_id == inflow.transaction
            && row.outflow_transaction_id == outflow.transaction
    })
}

async fn fee_on(db: &kernel::db::Db, transfer: Uuid, account: Uuid) -> Leg {
    let fee = tx_cur(db, account, days_ago(1), "5", "GBP").await;
    sqlx::query("UPDATE transactions SET transfer_id = $2 WHERE id = $1")
        .bind(fee.transaction)
        .bind(transfer)
        .execute(db)
        .await
        .expect("fee attached");
    fee
}

// ---------------------------------------------------------------------------------------------
// Automatic matching: creates transfers, so these need model.rs.

#[tokio::test]
async fn auto_matches_transfers() {
    let db = fixture_db().await;
    let a = accounts();
    tx(&db, a.depository, days_ago(1), "500").await;
    tx(&db, a.credit_card, today(), "-500").await;

    assert_eq!(auto_match(&db, None).await.len(), 1);
}

#[tokio::test]
async fn candidates_for_given_transactions_reach_a_counterpart_at_the_edge_of_the_window() {
    let db = fixture_db().await;
    let a = accounts();
    let outflow = tx(&db, a.depository, date(2026, 3, 10), "432.10").await;
    let early_inflow = tx(&db, a.credit_card, date(2026, 3, 6), "-432.10").await;
    let late_inflow = tx(&db, a.other_asset, date(2026, 3, 14), "-432.10").await;
    let beyond = tx(&db, a.loan, date(2026, 3, 15), "-432.10").await;

    let mut conn = conn(&db).await;
    let pairs: Vec<(Uuid, Uuid)> = candidates::transfer_match_candidates(
        &mut conn,
        dylan_family(),
        &CandidateOptions {
            date_window: 4,
            transaction_ids: Some(vec![outflow.transaction]),
            ..Default::default()
        },
    )
    .await
    .expect("candidates")
    .into_iter()
    .map(|row| (row.inflow_transaction_id, row.outflow_transaction_id))
    .collect();

    assert_pair(&pairs, early_inflow.transaction, outflow.transaction);
    assert_pair(&pairs, late_inflow.transaction, outflow.transaction);
    assert_no_pair(&pairs, beyond.transaction, outflow.transaction);
}

fn date(year: i32, month: u32, day: u32) -> chrono::NaiveDate {
    chrono::NaiveDate::from_ymd_opt(year, month, day).expect("a valid date")
}

#[tokio::test]
async fn auto_matched_transfers_wait_for_confirmation_before_changing_transaction_kinds() {
    let db = fixture_db().await;
    let a = accounts();
    let outflow = tx(&db, a.depository, today(), "500").await;
    let inflow = tx(&db, a.investment, today(), "-500").await;

    auto_match(&db, None).await;

    let transfer = transfer_between(&db, inflow.transaction, outflow.transaction)
        .await
        .expect("transfer created");
    assert_eq!(transfer_status(&db, transfer).await, "pending");
    assert_eq!(kind_of(&db, outflow.transaction).await, "standard");
    assert_eq!(kind_of(&db, inflow.transaction).await, "standard");
}

#[tokio::test]
#[ignore = "Ruby stub of Transfer.find_or_create_by! (forces a collision with the rival pair); no Rust equivalent without injection"]
async fn concurrent_unique_index_race_does_not_abort_the_surrounding_transaction() {}

#[tokio::test]
async fn a_taken_inflow_from_a_different_pairing_is_skipped_not_marked() {
    let db = fixture_db().await;
    let a = accounts();
    let outflow = tx(&db, a.depository, days_ago(1), "500").await;
    let inflow = tx(&db, a.credit_card, today(), "-500").await;
    // A concurrent sync matched this inflow to a different outflow.
    let other_outflow = tx(&db, a.depository, days_ago(2), "500").await;
    insert_transfer(
        &db,
        inflow.transaction,
        other_outflow.transaction,
        "pending",
    )
    .await;

    auto_match(&db, None).await;

    assert!(!transfer_exists(&db, inflow.transaction, outflow.transaction).await);
    assert_ne!(kind_of(&db, inflow.transaction).await, "funds_movement");
    assert_ne!(kind_of(&db, outflow.transaction).await, "cc_payment");
}

#[tokio::test]
#[ignore = "needs a model error injected into find_or_create (Ruby stub); no Rust equivalent"]
async fn non_uniqueness_validation_failure_during_matching_is_not_swallowed() {}

#[tokio::test]
async fn auto_matches_multi_currency_transfers_between_linked_accounts() {
    let db = fixture_db().await;
    let a = accounts();
    load_exchange_prices(&db).await;
    link_account(&db, a.depository).await;
    link_account(&db, a.credit_card).await;

    tx(&db, a.depository, days_ago(1), "500").await;
    tx_cur(&db, a.credit_card, today(), "-700", "CAD").await;
    assert_eq!(auto_match(&db, None).await.len(), 1);

    tx(&db, a.depository, days_ago(1), "1000").await;
    tx_cur(&db, a.credit_card, today(), "-1330", "CAD").await;
    assert_eq!(
        auto_match_with_tolerance(&db, 0.1).await.len(),
        1,
        "within the lower bound of a widened tolerance"
    );

    tx(&db, a.depository, days_ago(1), "1500").await;
    tx_cur(&db, a.credit_card, today(), "-2189", "CAD").await;
    assert_eq!(
        auto_match_with_tolerance(&db, 0.1).await.len(),
        1,
        "within the upper bound of a widened tolerance"
    );

    tx(&db, a.depository, days_ago(1), "1000").await;
    tx_cur(&db, a.credit_card, today(), "-1250", "CAD").await;
    assert_eq!(
        auto_match_with_tolerance(&db, 0.1).await.len(),
        0,
        "no match outside the slippage tolerance"
    );
}

async fn auto_match_with_tolerance(db: &kernel::db::Db, tolerance: f64) -> Vec<Uuid> {
    feat_transfers::auto_match::auto_match_transfers(db, dylan_family(), None, tolerance)
        .await
        .expect("auto match")
}

#[tokio::test]
async fn does_not_auto_match_cross_currency_transfers_within_the_default_tolerance_when_either_account_is_manual()
 {
    let db = fixture_db().await;
    let a = accounts();
    load_exchange_prices(&db).await;
    tx(&db, a.depository, days_ago(1), "1000").await;
    tx_cur(&db, a.credit_card, today(), "-1400", "CAD").await;

    assert!(auto_match(&db, None).await.is_empty());

    link_account(&db, a.depository).await;
    assert!(
        auto_match(&db, None).await.is_empty(),
        "one manual leg still excludes the pair"
    );
}

#[tokio::test]
async fn auto_matches_cross_currency_transfers_between_manual_accounts_with_a_confirmed_transfer_in_the_same_direction()
 {
    let db = fixture_db().await;
    let a = accounts();
    load_family_currency_rates(&db).await;
    confirm_transfer(&db, a.depository, a.other_asset).await;

    let outflow = tx_cur(&db, a.depository, days_ago(1), "400", "GBP").await;
    let inflow = tx_cur(&db, a.other_asset, today(), "-680", "CAD").await;

    assert_eq!(auto_match(&db, None).await.len(), 1);
    let transfer = transfer_between(&db, inflow.transaction, outflow.transaction)
        .await
        .expect("transfer created");
    assert_eq!(transfer_status(&db, transfer).await, "pending");
}

#[tokio::test]
async fn a_confirmed_transfer_in_the_opposite_direction_does_not_enable_cross_currency_auto_matching_for_manual_accounts()
 {
    let db = fixture_db().await;
    let a = accounts();
    load_family_currency_rates(&db).await;
    confirm_transfer(&db, a.other_asset, a.depository).await;

    tx_cur(&db, a.depository, days_ago(1), "400", "GBP").await;
    tx_cur(&db, a.other_asset, today(), "-680", "CAD").await;

    assert!(auto_match(&db, None).await.is_empty());
}

#[tokio::test]
async fn a_pending_transfer_between_manual_accounts_does_not_enable_cross_currency_auto_matching() {
    let db = fixture_db().await;
    let a = accounts();
    load_family_currency_rates(&db).await;
    let transfer = confirm_transfer(&db, a.depository, a.other_asset).await;
    set_status(&db, transfer, "pending").await;

    tx_cur(&db, a.depository, days_ago(1), "400", "GBP").await;
    tx_cur(&db, a.other_asset, today(), "-680", "CAD").await;

    assert!(auto_match(&db, None).await.is_empty());
}

#[tokio::test]
async fn transfer_match_candidates_does_not_restrict_cross_currency_matches_to_linked_accounts_by_default()
 {
    let db = fixture_db().await;
    let a = accounts();
    load_exchange_prices(&db).await;
    let outflow = tx(&db, a.depository, days_ago(1), "1000").await;
    let inflow = tx_cur(&db, a.credit_card, today(), "-1400", "CAD").await;

    assert_pair(
        &candidate_pairs(&db).await,
        inflow.transaction,
        outflow.transaction,
    );
}

#[tokio::test]
async fn suggests_cross_currency_pairs_through_family_currency_rates_when_no_direct_rate_exists() {
    let db = fixture_db().await;
    let a = accounts();
    load_family_currency_rates(&db).await;

    let outflow = tx_cur(&db, a.depository, days_ago(1), "400", "GBP").await;
    let inflow = tx_cur(&db, a.credit_card, today(), "-680", "CAD").await;

    assert_pair(
        &candidate_pairs(&db).await,
        inflow.transaction,
        outflow.transaction,
    );
}

#[tokio::test]
async fn auto_matches_linked_cross_currency_transfers_through_family_currency_rates() {
    let db = fixture_db().await;
    let a = accounts();
    load_family_currency_rates(&db).await;
    link_account(&db, a.depository).await;
    link_account(&db, a.credit_card).await;

    let outflow = tx_cur(&db, a.depository, days_ago(1), "400", "GBP").await;
    let inflow = tx_cur(&db, a.credit_card, today(), "-680", "CAD").await;

    assert_eq!(auto_match(&db, None).await.len(), 1);
    assert!(transfer_exists(&db, inflow.transaction, outflow.transaction).await);
}

#[tokio::test]
async fn derives_family_currency_cross_rates_through_the_primary_currency_when_the_family_currency_is_blank()
 {
    let db = fixture_db().await;
    let a = accounts();
    sqlx::query("UPDATE families SET currency = NULL WHERE id = $1")
        .bind(dylan_family())
        .execute(&*db)
        .await
        .expect("currency cleared");
    load_family_currency_rates(&db).await;

    let outflow = tx_cur(&db, a.depository, days_ago(1), "400", "GBP").await;
    let inflow = tx_cur(&db, a.credit_card, today(), "-680", "CAD").await;

    assert_pair(
        &candidate_pairs(&db).await,
        inflow.transaction,
        outflow.transaction,
    );
}

#[tokio::test]
async fn does_not_auto_match_family_currency_cross_rates_when_either_account_is_manual() {
    let db = fixture_db().await;
    let a = accounts();
    load_family_currency_rates(&db).await;

    let outflow = tx_cur(&db, a.depository, days_ago(1), "400", "GBP").await;
    let inflow = tx_cur(&db, a.credit_card, today(), "-680", "CAD").await;

    assert!(auto_match(&db, None).await.is_empty());
    link_account(&db, a.depository).await;
    assert!(auto_match(&db, None).await.is_empty());
    link_account(&db, a.credit_card).await;

    assert_eq!(auto_match(&db, None).await.len(), 1);
    assert!(transfer_exists(&db, inflow.transaction, outflow.transaction).await);
}

#[tokio::test]
async fn an_exact_same_currency_match_is_not_displaced_by_a_closer_cross_currency_candidate() {
    let db = fixture_db().await;
    let a = accounts();
    load_family_currency_rates(&db).await;
    link_account(&db, a.depository).await;
    link_account(&db, a.credit_card).await;

    let outflow = tx_cur(&db, a.depository, days_ago(1), "400", "GBP").await;
    let real_inflow = tx_cur(&db, a.credit_card, today(), "-400", "GBP").await;
    let coincidental_inflow = tx_cur(&db, a.credit_card, days_ago(1), "-680", "CAD").await;

    assert_eq!(auto_match(&db, None).await.len(), 1);
    assert!(transfer_exists(&db, real_inflow.transaction, outflow.transaction).await);
    assert!(!transfer_exists_as_inflow(&db, coincidental_inflow.transaction).await);
}

async fn transfer_exists_as_inflow(db: &kernel::db::Db, inflow: Uuid) -> bool {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM transfers WHERE inflow_transaction_id = $1)")
        .bind(inflow)
        .fetch_one(db)
        .await
        .expect("exists")
}

#[tokio::test]
async fn does_not_auto_match_a_cross_currency_pair_whose_legs_have_different_categories() {
    let db = fixture_db().await;
    let a = accounts();
    load_exchange_prices(&db).await;
    link_account(&db, a.depository).await;
    link_account(&db, a.credit_card).await;

    let outflow = tx_cat(
        &db,
        a.depository,
        days_ago(1),
        "500",
        label("food_and_drink"),
    )
    .await;
    let inflow = tx_full(
        &db,
        a.credit_card,
        today(),
        "-700",
        "CAD",
        Some(label("income")),
    )
    .await;

    // Otherwise eligible: the other restrictions still offer the pair.
    let mut conn = conn(&db).await;
    let eligible = candidates::transfer_match_candidates(
        &mut conn,
        dylan_family(),
        &CandidateOptions {
            include_rejected: false,
            restrict_cross_currency_to_linked_accounts: true,
            require_common_writer: true,
            ..Default::default()
        },
    )
    .await
    .expect("candidates");
    assert!(
        eligible
            .iter()
            .any(|row| row.inflow_transaction_id == inflow.transaction
                && row.outflow_transaction_id == outflow.transaction)
    );
    drop(conn);

    assert!(auto_match(&db, None).await.is_empty());
}

/// A confirmed route opens as soon as any transfer on it is confirmed, a wrong one included, so it
/// is no evidence that a later pair with clashing categories is real.
#[tokio::test]
async fn does_not_auto_match_a_cross_currency_pair_with_different_categories_on_a_confirmed_route()
{
    let db = fixture_db().await;
    let a = accounts();
    load_family_currency_rates(&db).await;
    confirm_transfer(&db, a.depository, a.other_asset).await;

    let outflow = tx_full(
        &db,
        a.depository,
        days_ago(1),
        "400",
        "GBP",
        Some(label("food_and_drink")),
    )
    .await;
    let inflow = tx_full(
        &db,
        a.other_asset,
        today(),
        "-680",
        "CAD",
        Some(label("income")),
    )
    .await;

    // The route admits the manual-account pair; only the category filter drops it.
    let mut conn = conn(&db).await;
    let eligible: Vec<(Uuid, Uuid)> = candidates::transfer_match_candidates(
        &mut conn,
        dylan_family(),
        &CandidateOptions {
            include_rejected: false,
            restrict_cross_currency_to_linked_accounts: true,
            require_common_writer: true,
            ..Default::default()
        },
    )
    .await
    .expect("candidates")
    .into_iter()
    .map(|row| (row.inflow_transaction_id, row.outflow_transaction_id))
    .collect();
    assert_pair(&eligible, inflow.transaction, outflow.transaction);
    drop(conn);

    assert!(auto_match(&db, None).await.is_empty());
}

#[tokio::test]
async fn auto_matches_a_cross_currency_pair_in_the_same_category_on_a_confirmed_route() {
    let db = fixture_db().await;
    let a = accounts();
    load_family_currency_rates(&db).await;
    confirm_transfer(&db, a.depository, a.other_asset).await;

    let outflow = tx_full(
        &db,
        a.depository,
        days_ago(1),
        "400",
        "GBP",
        Some(label("food_and_drink")),
    )
    .await;
    let inflow = tx_full(
        &db,
        a.other_asset,
        today(),
        "-680",
        "CAD",
        Some(label("food_and_drink")),
    )
    .await;

    assert_eq!(auto_match(&db, None).await.len(), 1);
    assert!(transfer_exists(&db, inflow.transaction, outflow.transaction).await);
}

#[tokio::test]
async fn auto_matches_a_cross_currency_pair_with_an_uncategorized_leg_on_a_confirmed_route() {
    let db = fixture_db().await;
    let a = accounts();
    load_family_currency_rates(&db).await;
    confirm_transfer(&db, a.depository, a.other_asset).await;

    let outflow = tx_full(
        &db,
        a.depository,
        days_ago(1),
        "400",
        "GBP",
        Some(label("food_and_drink")),
    )
    .await;
    let inflow = tx_cur(&db, a.other_asset, today(), "-680", "CAD").await;

    assert_eq!(auto_match(&db, None).await.len(), 1);
    assert!(transfer_exists(&db, inflow.transaction, outflow.transaction).await);
}

#[tokio::test]
async fn auto_matches_a_same_currency_exact_pair_with_different_categories_on_a_confirmed_route() {
    let db = fixture_db().await;
    let a = accounts();
    confirm_transfer(&db, a.depository, a.other_asset).await;

    let outflow = tx_full(
        &db,
        a.depository,
        days_ago(1),
        "400",
        "USD",
        Some(label("food_and_drink")),
    )
    .await;
    let inflow = tx_full(
        &db,
        a.other_asset,
        today(),
        "-400",
        "USD",
        Some(label("income")),
    )
    .await;

    assert_eq!(auto_match(&db, None).await.len(), 1);
    assert!(transfer_exists(&db, inflow.transaction, outflow.transaction).await);
}

// ---------------------------------------------------------------------------------------------
// Matching from a date (`on_or_after:`).

async fn auto_match_from(db: &kernel::db::Db, account: Uuid, on_or_after: chrono::NaiveDate) {
    feat_transfers::auto_match::auto_match_transfers_from(
        db,
        dylan_family(),
        Some(account),
        Some(on_or_after),
        candidates::exchange_rate_tolerance(),
    )
    .await
    .expect("auto match from a date");
}

/// A sync from a date on changed nothing earlier, so only pairs with a leg on or after that date
/// are matched; the other leg may lie up to the date window before it.
#[tokio::test]
async fn matching_from_a_date_skips_older_pairs_and_reaches_back_by_the_date_window() {
    let db = fixture_db().await;
    let a = accounts();
    let on_or_after = date(2026, 3, 10);
    let old_outflow = tx(&db, a.depository, date(2026, 2, 1), "210").await;
    let old_inflow = tx(&db, a.credit_card, date(2026, 2, 2), "-210").await;
    let new_outflow = tx(&db, a.depository, date(2026, 3, 11), "320").await;
    let early_inflow = tx(&db, a.credit_card, date(2026, 3, 7), "-320").await;
    // Both legs inside the reach-back days, neither on or after the date.
    let band_inflow = tx(&db, a.depository, date(2026, 3, 8), "-150").await;
    let band_outflow = tx(&db, a.other_asset, date(2026, 3, 7), "150").await;

    auto_match_from(&db, a.depository, on_or_after).await;

    assert!(transfer_exists(&db, early_inflow.transaction, new_outflow.transaction).await);
    assert!(
        !transfer_exists(&db, band_inflow.transaction, band_outflow.transaction).await,
        "a pair with no leg on or after the date is left alone"
    );
    assert!(
        !transfer_exists(&db, old_inflow.transaction, old_outflow.transaction).await,
        "a pair before the window is left to a full match"
    );

    auto_match(&db, Some(a.depository)).await;

    assert!(transfer_exists(&db, old_inflow.transaction, old_outflow.transaction).await);
    assert!(transfer_exists(&db, band_inflow.transaction, band_outflow.transaction).await);
}

/// A full match pairs the outflow with the exact inflow before the date; a match from the date
/// leaves that pair out, but must not hand the outflow to a cross-currency inflow on the date.
#[tokio::test]
async fn matching_from_a_date_does_not_take_a_leg_an_older_exact_pair_would_get() {
    let db = fixture_db().await;
    let a = accounts();
    load_exchange_prices(&db).await;
    link_account(&db, a.depository).await;
    link_account(&db, a.credit_card).await;
    let outflow = tx(&db, a.depository, days_ago(3), "500").await;
    let exact_inflow = tx(&db, a.credit_card, days_ago(2), "-500").await;
    let fx_inflow = tx_cur(&db, a.credit_card, today(), "-695", "CAD").await;

    let before = transfer_count(&db).await;
    auto_match_from(&db, a.depository, today()).await;
    assert_eq!(transfer_count(&db).await, before);

    auto_match(&db, Some(a.depository)).await;

    assert!(transfer_exists(&db, exact_inflow.transaction, outflow.transaction).await);
    assert!(!transfer_with_inflow_exists(&db, fx_inflow.transaction).await);
}

/// The newer outflow takes the exact inflow first, so a full match could not pair that inflow with
/// the older outflow either; the older outflow is free for the cross-currency inflow.
#[tokio::test]
async fn matching_from_a_date_takes_a_cross_currency_pair_once_the_older_exact_pair_lost_its_other_leg()
 {
    let db = fixture_db().await;
    let a = accounts();
    load_exchange_prices(&db).await;
    link_account(&db, a.depository).await;
    link_account(&db, a.credit_card).await;
    let old_outflow = tx(&db, a.depository, days_ago(3), "500").await;
    let exact_inflow = tx(&db, a.credit_card, days_ago(1), "-500").await;
    let new_outflow = tx(&db, a.depository, today(), "500").await;
    let fx_inflow = tx_cur(&db, a.credit_card, today(), "-695", "CAD").await;

    auto_match_from(&db, a.depository, today()).await;

    assert!(transfer_exists(&db, exact_inflow.transaction, new_outflow.transaction).await);
    assert!(transfer_exists(&db, fx_inflow.transaction, old_outflow.transaction).await);
}

/// A chain of equal amounts: the older outflow's closest inflow sits two steps from the window. A
/// full match pairs the older outflow with it, so the closer inflow is left to the new outflow; a
/// match from the date must follow the chain that far to do the same.
#[tokio::test]
async fn matching_from_a_date_follows_a_chain_of_shared_legs_like_a_full_match() {
    let db = fixture_db().await;
    let a = accounts();
    let on_or_after = days_ago(6);
    let new_outflow = tx(&db, a.depository, on_or_after, "500").await;
    let close_inflow = tx(
        &db,
        a.credit_card,
        on_or_after - chrono::Duration::days(3),
        "-500",
    )
    .await;
    let far_inflow = tx(
        &db,
        a.credit_card,
        on_or_after + chrono::Duration::days(4),
        "-500",
    )
    .await;
    let old_outflow = tx(
        &db,
        a.depository,
        on_or_after - chrono::Duration::days(5),
        "500",
    )
    .await;
    let old_inflow = tx(
        &db,
        a.credit_card,
        on_or_after - chrono::Duration::days(5),
        "-500",
    )
    .await;

    auto_match_from(&db, a.depository, on_or_after).await;

    assert!(transfer_exists(&db, close_inflow.transaction, new_outflow.transaction).await);
    assert!(!transfer_with_inflow_exists(&db, far_inflow.transaction).await);
    assert!(
        !transfer_with_outflow_exists(&db, old_outflow.transaction).await,
        "the older pair is left to a full match"
    );

    auto_match(&db, Some(a.depository)).await;

    assert!(transfer_exists(&db, old_inflow.transaction, old_outflow.transaction).await);
    assert!(!transfer_with_inflow_exists(&db, far_inflow.transaction).await);
}

#[tokio::test]
#[ignore = "Ruby redefines AUTO_MATCH_WINDOW_MAX_STEPS for the block; the Rust constant is fixed"]
async fn matching_from_a_date_matches_in_full_when_a_chain_is_too_long_to_follow() {}

/// Two inflows tie on rank and distance; both runs pick the same one, so a match from a date agrees
/// with a full match.
#[tokio::test]
async fn a_windowed_and_a_full_match_break_a_tie_the_same_way() {
    let db = fixture_db().await;
    let a = accounts();
    let outflow = tx(&db, a.depository, today(), "500").await;
    let first = tx(&db, a.credit_card, days_ago(1), "-500").await;
    let second = tx(&db, a.credit_card, days_ago(1), "-500").await;
    let first_inflow_id = first.transaction.min(second.transaction);

    auto_match_from(&db, a.depository, today()).await;
    let windowed = inflow_of_outflow(&db, outflow.transaction).await;
    sqlx::query("DELETE FROM transfers WHERE outflow_transaction_id = $1")
        .bind(outflow.transaction)
        .execute(&*db)
        .await
        .expect("transfer deleted");
    auto_match(&db, Some(a.depository)).await;
    let full = inflow_of_outflow(&db, outflow.transaction).await;

    assert_eq!(first_inflow_id, windowed);
    assert_eq!(first_inflow_id, full);
}

/// A full match pairs the inflow with the closer older outflow first, so a match from a date must
/// not pair it with the newer outflow instead.
#[tokio::test]
async fn matching_from_a_date_leaves_a_leg_to_a_closer_exact_pair_before_the_date() {
    let db = fixture_db().await;
    let a = accounts();
    let old_outflow = tx(&db, a.depository, days_ago(3), "500").await;
    let inflow = tx(&db, a.credit_card, days_ago(2), "-500").await;
    let new_outflow = tx(&db, a.depository, today(), "500").await;

    let before = transfer_count(&db).await;
    auto_match_from(&db, a.depository, today()).await;
    assert_eq!(transfer_count(&db).await, before);

    auto_match(&db, Some(a.depository)).await;

    assert!(transfer_exists(&db, inflow.transaction, old_outflow.transaction).await);
    assert!(!transfer_with_outflow_exists(&db, new_outflow.transaction).await);
}

#[tokio::test]
async fn matching_from_a_date_still_takes_a_cross_currency_pair_no_older_exact_pair_competes_for() {
    let db = fixture_db().await;
    let a = accounts();
    load_exchange_prices(&db).await;
    link_account(&db, a.depository).await;
    link_account(&db, a.credit_card).await;
    let outflow = tx(&db, a.depository, days_ago(1), "500").await;
    let fx_inflow = tx_cur(&db, a.credit_card, today(), "-695", "CAD").await;

    auto_match_from(&db, a.depository, today()).await;

    assert!(transfer_exists(&db, fx_inflow.transaction, outflow.transaction).await);
}

#[tokio::test]
async fn matching_from_a_date_narrows_the_candidates_for_given_transactions_too() {
    let db = fixture_db().await;
    let a = accounts();
    let outflow = tx(&db, a.depository, date(2026, 3, 10), "432.10").await;
    let early_inflow = tx(&db, a.credit_card, date(2026, 3, 6), "-432.10").await;
    let late_inflow = tx(&db, a.other_asset, date(2026, 3, 14), "-432.10").await;

    let mut conn = conn(&db).await;
    let pairs: Vec<(Uuid, Uuid)> = candidates::transfer_match_candidates(
        &mut conn,
        dylan_family(),
        &CandidateOptions {
            date_window: 4,
            transaction_ids: Some(vec![outflow.transaction]),
            on_or_after: Some(date(2026, 3, 12)),
            ..Default::default()
        },
    )
    .await
    .expect("candidates")
    .into_iter()
    .map(|row| (row.inflow_transaction_id, row.outflow_transaction_id))
    .collect();

    assert_pair(&pairs, late_inflow.transaction, outflow.transaction);
    assert_no_pair(&pairs, early_inflow.transaction, outflow.transaction);
}

#[tokio::test]
async fn matching_from_a_date_displaces_a_pending_guess_on_the_windows_legs() {
    let db = fixture_db().await;
    let a = accounts();
    let (outflow, guess) = pending_cross_currency_guess(&db, &a).await;
    let real_inflow = tx_cur(&db, a.credit_card, today(), "-400", "GBP").await;

    auto_match_from(&db, a.credit_card, today()).await;

    assert!(!transfer_row_exists(&db, guess).await);
    assert!(transfer_exists(&db, real_inflow.transaction, outflow.transaction).await);
}

async fn transfer_row_exists(db: &kernel::db::Db, id: Uuid) -> bool {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM transfers WHERE id = $1)")
        .bind(id)
        .fetch_one(db)
        .await
        .expect("transfer lookup")
}

async fn transfer_with_inflow_exists(db: &kernel::db::Db, inflow: Uuid) -> bool {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM transfers WHERE inflow_transaction_id = $1)")
        .bind(inflow)
        .fetch_one(db)
        .await
        .expect("transfer lookup")
}

async fn transfer_with_outflow_exists(db: &kernel::db::Db, outflow: Uuid) -> bool {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM transfers WHERE outflow_transaction_id = $1)")
        .bind(outflow)
        .fetch_one(db)
        .await
        .expect("transfer lookup")
}

async fn inflow_of_outflow(db: &kernel::db::Db, outflow: Uuid) -> Uuid {
    sqlx::query_scalar(
        "SELECT inflow_transaction_id FROM transfers WHERE outflow_transaction_id = $1",
    )
    .bind(outflow)
    .fetch_one(db)
    .await
    .expect("the outflow is matched")
}

#[tokio::test]
async fn a_category_blocked_cross_currency_candidate_leaves_the_inflow_to_the_next_eligible_one() {
    let db = fixture_db().await;
    let a = accounts();
    load_exchange_prices(&db).await;
    link_account(&db, a.depository).await;
    link_account(&db, a.credit_card).await;

    let inflow = tx_full(
        &db,
        a.credit_card,
        today(),
        "-700",
        "CAD",
        Some(label("income")),
    )
    .await;
    let blocked_outflow = tx_cat(&db, a.depository, today(), "500", label("food_and_drink")).await;
    let next_outflow = tx(&db, a.depository, days_ago(1), "505").await;

    let mut conn = conn(&db).await;
    let unfiltered: Vec<Uuid> = candidates::transfer_match_candidates(
        &mut conn,
        dylan_family(),
        &CandidateOptions {
            include_rejected: false,
            restrict_cross_currency_to_linked_accounts: true,
            require_common_writer: true,
            ..Default::default()
        },
    )
    .await
    .expect("candidates")
    .into_iter()
    .filter(|row| row.inflow_transaction_id == inflow.transaction)
    .map(|row| row.outflow_transaction_id)
    .collect();
    drop(conn);
    assert_eq!(
        unfiltered,
        vec![blocked_outflow.transaction, next_outflow.transaction]
    );

    auto_match(&db, None).await;

    assert!(transfer_exists(&db, inflow.transaction, next_outflow.transaction).await);
    assert!(
        transfer_id_for_outflow(&db, blocked_outflow.transaction)
            .await
            .is_none()
    );
}

#[tokio::test]
async fn auto_matches_a_cross_currency_pair_when_either_leg_is_uncategorized() {
    let db = fixture_db().await;
    let a = accounts();
    load_exchange_prices(&db).await;
    link_account(&db, a.depository).await;
    link_account(&db, a.credit_card).await;

    let outflow = tx_cat(
        &db,
        a.depository,
        days_ago(1),
        "500",
        label("food_and_drink"),
    )
    .await;
    let inflow = tx_cur(&db, a.credit_card, today(), "-700", "CAD").await;
    assert_eq!(auto_match(&db, None).await.len(), 1);
    assert!(transfer_exists(&db, inflow.transaction, outflow.transaction).await);

    let outflow = tx(&db, a.depository, days_ago(1), "1000").await;
    let inflow = tx_full(
        &db,
        a.credit_card,
        today(),
        "-1400",
        "CAD",
        Some(label("income")),
    )
    .await;
    assert_eq!(auto_match(&db, None).await.len(), 1);
    assert!(transfer_exists(&db, inflow.transaction, outflow.transaction).await);
}

#[tokio::test]
async fn auto_matches_a_cross_currency_pair_whose_legs_share_a_category() {
    let db = fixture_db().await;
    let a = accounts();
    load_exchange_prices(&db).await;
    link_account(&db, a.depository).await;
    link_account(&db, a.credit_card).await;

    let outflow = tx_cat(
        &db,
        a.depository,
        days_ago(1),
        "500",
        label("food_and_drink"),
    )
    .await;
    let inflow = tx_full(
        &db,
        a.credit_card,
        today(),
        "-700",
        "CAD",
        Some(label("food_and_drink")),
    )
    .await;

    assert_eq!(auto_match(&db, None).await.len(), 1);
    assert!(transfer_exists(&db, inflow.transaction, outflow.transaction).await);
}

#[tokio::test]
async fn auto_matches_a_same_currency_exact_pair_whose_legs_have_different_categories() {
    let db = fixture_db().await;
    let a = accounts();
    let outflow = tx_cat(
        &db,
        a.depository,
        days_ago(1),
        "500",
        label("food_and_drink"),
    )
    .await;
    let inflow = tx_full(
        &db,
        a.credit_card,
        today(),
        "-500",
        "USD",
        Some(label("income")),
    )
    .await;

    assert_eq!(auto_match(&db, None).await.len(), 1);
    assert!(transfer_exists(&db, inflow.transaction, outflow.transaction).await);
}

#[tokio::test]
async fn a_cross_currency_pair_with_different_categories_can_still_be_matched_by_hand() {
    let db = fixture_db().await;
    let a = accounts();
    load_exchange_prices(&db).await;
    let outflow = tx_cat(
        &db,
        a.depository,
        days_ago(1),
        "500",
        label("food_and_drink"),
    )
    .await;
    let inflow = tx_full(
        &db,
        a.credit_card,
        today(),
        "-700",
        "CAD",
        Some(label("income")),
    )
    .await;

    let inflow_matcher = Matcher::new(inflow.transaction);
    let candidates = inflow_matcher
        .candidates(&mut *conn(&db).await, 30)
        .await
        .expect("candidates");
    assert!(
        candidates
            .iter()
            .any(|row| row.outflow_transaction_id == outflow.transaction)
    );

    let link = inflow_matcher
        .match_with(&db, outflow.transaction, false)
        .await
        .expect("matched by hand");
    let feat_transfers::matcher::Link::Saved(transfer) = link else {
        panic!("a saved transfer");
    };
    assert_eq!(transfer.status, kernel::models::TransferStatus::Confirmed);
    assert_eq!(
        (
            transfer.inflow_transaction_id,
            transfer.outflow_transaction_id
        ),
        (inflow.transaction, outflow.transaction)
    );
}

#[tokio::test]
async fn a_later_exact_same_currency_match_replaces_a_pending_cross_currency_guess() {
    let db = fixture_db().await;
    let a = accounts();
    let (outflow, guess) = pending_cross_currency_guess(&db, &a).await;

    let real_inflow = tx_cur(&db, a.credit_card, today(), "-400", "GBP").await;
    auto_match(&db, None).await;

    assert!(!transfer_exists_by_id(&db, guess).await);
    let exact = transfer_between(&db, real_inflow.transaction, outflow.transaction)
        .await
        .expect("exact match created");
    assert_eq!(transfer_status(&db, exact).await, "pending");
}

#[tokio::test]
async fn a_confirmed_cross_currency_transfer_is_never_displaced_by_a_later_exact_match() {
    let db = fixture_db().await;
    let a = accounts();
    let (outflow, guess) = pending_cross_currency_guess(&db, &a).await;
    // Confirmed with the legs still "standard", as an importer leaves it.
    set_status(&db, guess, "confirmed").await;

    let real_inflow = tx_cur(&db, a.credit_card, today(), "-400", "GBP").await;
    assert!(!displacing_pair(&db, real_inflow, outflow).await);

    assert!(auto_match(&db, None).await.is_empty());
    assert_eq!(transfer_status(&db, guess).await, "confirmed");
}

#[tokio::test]
async fn a_pending_same_currency_match_is_not_displaced_by_another_exact_match() {
    let db = fixture_db().await;
    let a = accounts();
    load_family_currency_rates(&db).await;
    link_account(&db, a.depository).await;
    link_account(&db, a.credit_card).await;

    let outflow = tx_cur(&db, a.depository, days_ago(1), "400", "GBP").await;
    let first_inflow = tx_cur(&db, a.credit_card, days_ago(1), "-400", "GBP").await;
    let first = insert_transfer(
        &db,
        first_inflow.transaction,
        outflow.transaction,
        "pending",
    )
    .await;

    let second_inflow = tx_cur(&db, a.credit_card, today(), "-400", "GBP").await;
    assert!(!displacing_pair(&db, second_inflow, outflow).await);

    assert!(auto_match(&db, None).await.is_empty());
    assert!(transfer_exists_by_id(&db, first).await);
}

#[tokio::test]
async fn a_cross_currency_candidate_does_not_displace_a_pending_cross_currency_guess() {
    let db = fixture_db().await;
    let a = accounts();
    let (outflow, guess) = pending_cross_currency_guess(&db, &a).await;

    // Another CAD credit inside the FX band: a second guess, not an exact match.
    tx_cur(&db, a.credit_card, today(), "-680", "CAD").await;

    assert!(auto_match(&db, None).await.is_empty());
    assert!(transfer_exists_by_id(&db, guess).await);
    assert_eq!(
        transfer_id_for_outflow(&db, outflow.transaction).await,
        Some(guess)
    );
}

#[tokio::test]
async fn a_pending_cross_currency_transfer_with_a_kind_already_set_is_not_displaced() {
    let db = fixture_db().await;
    let a = accounts();
    let (outflow, guess) = pending_cross_currency_guess(&db, &a).await;
    // As an imported pending transfer leaves it: kinds set, with a fee.
    sqlx::query("UPDATE transactions SET kind = 'funds_movement' WHERE id = ANY($1)")
        .bind(vec![
            outflow.transaction,
            coincidental_inflow(&db, guess).await,
        ])
        .execute(&*db)
        .await
        .expect("kinds set");
    let fee = fee_on(&db, guess, a.depository).await;

    let real_inflow = tx_cur(&db, a.credit_card, today(), "-400", "GBP").await;
    assert!(!displacing_pair(&db, real_inflow, outflow).await);

    assert!(auto_match(&db, None).await.is_empty());
    assert!(transfer_exists_by_id(&db, guess).await);
    assert!(transaction_exists(&db, fee.transaction).await);
}

async fn coincidental_inflow(db: &kernel::db::Db, transfer: Uuid) -> Uuid {
    sqlx::query_scalar("SELECT inflow_transaction_id FROM transfers WHERE id = $1")
        .bind(transfer)
        .fetch_one(db)
        .await
        .expect("inflow")
}

#[tokio::test]
async fn a_pending_cross_currency_guess_carrying_a_fee_is_not_displaced() {
    let db = fixture_db().await;
    let a = accounts();
    let (outflow, guess) = pending_cross_currency_guess(&db, &a).await;
    // A fee added without confirming: the legs stay "standard".
    let fee = fee_on(&db, guess, a.depository).await;

    let real_inflow = tx_cur(&db, a.credit_card, today(), "-400", "GBP").await;
    assert!(!displacing_pair(&db, real_inflow, outflow).await);

    assert!(auto_match(&db, None).await.is_empty());
    assert_eq!(transfer_status(&db, guess).await, "pending");
    assert!(transaction_exists(&db, fee.transaction).await);
}

#[tokio::test]
#[ignore = "Ruby query instrumentation (ActiveSupport notifications); the lock order is covered by the NOWAIT tests"]
async fn displaced_guesses_are_selected_under_a_row_lock() {}

#[tokio::test]
async fn a_later_exact_match_replaces_a_pending_guess_holding_its_inflow() {
    let db = fixture_db().await;
    let a = accounts();
    load_family_currency_rates(&db).await;
    link_account(&db, a.depository).await;
    link_account(&db, a.credit_card).await;

    let real_inflow = tx_cur(&db, a.credit_card, days_ago(1), "-400", "GBP").await;
    let coincidental_outflow = tx_cur(&db, a.depository, days_ago(1), "680", "CAD").await;
    let guess = insert_transfer(
        &db,
        real_inflow.transaction,
        coincidental_outflow.transaction,
        "pending",
    )
    .await;

    let outflow = tx_cur(&db, a.depository, today(), "400", "GBP").await;
    assert!(displacing_pair(&db, real_inflow, outflow).await);

    auto_match(&db, None).await;

    assert!(!transfer_exists_by_id(&db, guess).await);
    assert!(transfer_exists(&db, real_inflow.transaction, outflow.transaction).await);
}

#[tokio::test]
async fn a_later_exact_match_replaces_pending_guesses_holding_both_its_legs() {
    let db = fixture_db().await;
    let a = accounts();
    load_family_currency_rates(&db).await;
    link_account(&db, a.depository).await;
    link_account(&db, a.credit_card).await;

    let outflow = tx_cur(&db, a.depository, days_ago(1), "400", "GBP").await;
    let real_inflow = tx_cur(&db, a.credit_card, days_ago(1), "-400", "GBP").await;
    let cad_inflow = tx_cur(&db, a.credit_card, days_ago(1), "-680", "CAD").await;
    let cad_outflow = tx_cur(&db, a.depository, days_ago(1), "690", "CAD").await;
    // Each leg held by its own guess, as an earlier run left them.
    let outflow_guess =
        insert_transfer(&db, cad_inflow.transaction, outflow.transaction, "pending").await;
    let inflow_guess = insert_transfer(
        &db,
        real_inflow.transaction,
        cad_outflow.transaction,
        "pending",
    )
    .await;
    assert!(displacing_pair(&db, real_inflow, outflow).await);

    auto_match(&db, None).await;

    assert!(!transfer_exists_by_id(&db, outflow_guess).await);
    assert!(!transfer_exists_by_id(&db, inflow_guess).await);
    assert!(transfer_exists(&db, real_inflow.transaction, outflow.transaction).await);
}

#[tokio::test]
async fn a_leg_held_by_a_guess_and_by_a_confirmed_transfer_is_not_freed() {
    let db = fixture_db().await;
    let a = accounts();
    let (outflow, guess) = pending_cross_currency_guess(&db, &a).await;

    // The exact counterpart is already confirmed against another outflow.
    let real_inflow = tx_cur(&db, a.credit_card, today(), "-400", "GBP").await;
    let other_outflow = tx_cur(&db, a.depository, today(), "400", "GBP").await;
    let confirmed = insert_transfer(
        &db,
        real_inflow.transaction,
        other_outflow.transaction,
        "confirmed",
    )
    .await;

    assert!(!displacing_pair(&db, real_inflow, outflow).await);

    assert!(auto_match(&db, None).await.is_empty());
    assert_eq!(transfer_status(&db, guess).await, "pending");
    assert_eq!(transfer_status(&db, confirmed).await, "confirmed");
}

#[tokio::test]
#[ignore = "Ruby stub of Transfer.find_or_create_by! (insert failure after displacement); no Rust equivalent without injection"]
async fn a_failed_insert_of_the_exact_pair_keeps_the_displaced_guess() {}

#[tokio::test]
async fn a_pending_guess_with_the_users_notes_is_not_displaced() {
    let db = fixture_db().await;
    let a = accounts();
    let (outflow, guess) = pending_cross_currency_guess(&db, &a).await;
    set_notes(&db, guess, Some("Half of the rent")).await;

    let real_inflow = tx_cur(&db, a.credit_card, today(), "-400", "GBP").await;
    assert!(!displacing_pair(&db, real_inflow, outflow).await);

    assert!(auto_match(&db, None).await.is_empty());
    assert_eq!(
        sqlx::query_scalar::<_, Option<String>>("SELECT notes FROM transfers WHERE id = $1")
            .bind(guess)
            .fetch_one(&*db)
            .await
            .expect("notes")
            .as_deref(),
        Some("Half of the rent")
    );
}

#[tokio::test]
async fn a_pending_guess_with_blank_notes_is_still_displaced() {
    let db = fixture_db().await;
    let a = accounts();
    let (outflow, guess) = pending_cross_currency_guess(&db, &a).await;
    set_notes(&db, guess, Some("  ")).await;

    let real_inflow = tx_cur(&db, a.credit_card, today(), "-400", "GBP").await;
    auto_match(&db, None).await;

    assert!(!transfer_exists_by_id(&db, guess).await);
    assert!(transfer_exists(&db, real_inflow.transaction, outflow.transaction).await);
}

// Displacement trusts an exact match more than a guess only when the exact pair would itself pass
// the guess's category check.
#[tokio::test]
async fn a_later_exact_match_in_a_different_category_does_not_displace_a_pending_guess() {
    let db = fixture_db().await;
    let a = accounts();
    let (outflow, guess) = pending_cross_currency_guess(&db, &a).await;
    set_category(&db, outflow, Some(label("food_and_drink"))).await;
    let real_inflow = tx_full(
        &db,
        a.credit_card,
        today(),
        "-400",
        "GBP",
        Some(label("income")),
    )
    .await;

    assert!(!displacing_pair(&db, real_inflow, outflow).await);
    assert!(auto_match(&db, None).await.is_empty());

    assert_eq!(transfer_status(&db, guess).await, "pending");
    assert!(!transfer_exists(&db, real_inflow.transaction, outflow.transaction).await);
}

#[tokio::test]
async fn a_later_exact_match_with_one_uncategorized_leg_still_displaces_a_pending_guess() {
    let db = fixture_db().await;
    let a = accounts();
    let (outflow, guess) = pending_cross_currency_guess(&db, &a).await;
    set_category(&db, outflow, Some(label("food_and_drink"))).await;
    let real_inflow = tx_cur(&db, a.credit_card, today(), "-400", "GBP").await;

    auto_match(&db, None).await;

    assert!(!transfer_exists_by_id(&db, guess).await);
    assert!(transfer_exists(&db, real_inflow.transaction, outflow.transaction).await);
}

#[tokio::test]
#[ignore = "Ruby query instrumentation (ActiveSupport notifications); no Rust equivalent"]
async fn an_exact_match_with_no_guess_holding_its_legs_locks_no_transactions_or_entries() {}

#[tokio::test]
#[ignore = "Ruby stub of a private method (find_or_create_transfer!); no Rust equivalent"]
async fn a_transfer_committed_for_the_exact_pair_after_selection_counts_as_the_match() {}

#[tokio::test]
#[ignore = "Ruby stub of the candidate query (a leg excluded between query and insert); no Rust equivalent"]
async fn a_pair_whose_leg_was_excluded_after_selection_does_not_displace_the_guess() {}

#[tokio::test]
async fn auto_matching_skips_the_run_when_another_run_holds_the_familys_lock() {
    let db = fixture_db().await;
    let a = accounts();
    let inflow = tx(&db, a.credit_card, today(), "-250").await;
    let outflow = tx(&db, a.depository, today(), "250").await;

    let holder = hold_family_lock(&db, dylan_family()).await;
    assert!(auto_match(&db, None).await.is_empty());
    drop(holder);

    assert!(!transfer_exists(&db, inflow.transaction, outflow.transaction).await);
}

/// Holds the family's auto-match lock from another transaction until the returned one is dropped.
async fn hold_family_lock(
    db: &kernel::db::Db,
    family_id: Uuid,
) -> sqlx::Transaction<'static, sqlx::Postgres> {
    let mut tx = db.begin().await.expect("holder transaction");
    let key = feat_transfers::auto_match::lock_key(family_id);
    let locked: bool = sqlx::query_scalar("SELECT pg_try_advisory_xact_lock($1)")
        .bind(key)
        .fetch_one(&mut *tx)
        .await
        .expect("lock");
    assert!(locked, "the holder takes the lock");
    tx
}

async fn auto_match_jobs(db: &kernel::db::Db, family: Uuid) -> Vec<serde_json::Value> {
    sqlx::query_scalar(
        "SELECT args FROM rsure_jobs WHERE name = 'AutoMatchTransfersJob' AND args->>'family_id' = $1::text",
    )
    .bind(family)
    .fetch_all(db)
    .await
    .expect("jobs")
}

#[tokio::test]
async fn a_run_skipped_because_the_familys_lock_is_held_queues_a_family_wide_retry() {
    let db = fixture_db().await;
    let holder = hold_family_lock(&db, dylan_family()).await;

    auto_match(&db, None).await;
    drop(holder);

    let jobs = auto_match_jobs(&db, dylan_family()).await;
    assert_eq!(jobs.len(), 1, "one retry is queued: {jobs:?}");
    assert_eq!(
        jobs[0]["family_id"],
        serde_json::json!(dylan_family().to_string())
    );
}

#[tokio::test]
async fn runs_skipped_together_queue_one_retry_per_family() {
    let db = fixture_db().await;
    let other = label("empty");
    let holder_dylan = hold_family_lock(&db, dylan_family()).await;
    let holder_other = hold_family_lock(&db, other).await;

    for _ in 0..3 {
        auto_match(&db, None).await;
    }
    feat_transfers::auto_match::auto_match_transfers(&db, other, None, 0.1)
        .await
        .expect("auto match");

    drop(holder_dylan);
    drop(holder_other);
    assert_eq!(auto_match_jobs(&db, dylan_family()).await.len(), 1);
    assert_eq!(auto_match_jobs(&db, other).await.len(), 1);
}

#[tokio::test]
#[ignore = "Ruby stub of the candidate query (a leg recategorized between query and insert); no Rust equivalent"]
async fn a_pair_recategorized_apart_after_selection_does_not_displace_the_guess() {}

#[tokio::test]
#[ignore = "Ruby query instrumentation (ActiveSupport notifications); no Rust equivalent"]
async fn displacement_locks_the_guesss_legs_before_re_reading_it() {}

#[tokio::test]
#[ignore = "Ruby query instrumentation (ActiveSupport notifications); lock order covered by the NOWAIT test"]
async fn auto_matching_takes_the_familys_lock_before_it_selects_candidates() {}

#[tokio::test]
#[ignore = "Ruby query instrumentation (ActiveSupport notifications); lock order is fixed in auto_match.rs"]
async fn displacement_locks_transfers_before_transactions_before_entries() {}

#[tokio::test]
#[ignore = "Ruby query instrumentation (ActiveSupport notifications); NOWAIT is covered by the lock-held test"]
async fn displacement_takes_its_row_locks_without_waiting() {}

#[tokio::test]
async fn a_guess_whose_rows_are_locked_elsewhere_survives_and_the_run_goes_on() {
    let db = fixture_db().await;
    let a = accounts();
    let (outflow, guess) = pending_cross_currency_guess(&db, &a).await;
    let real_inflow = tx_cur(&db, a.credit_card, today(), "-400", "GBP").await;
    let other_inflow = tx(&db, a.credit_card, today(), "-250").await;
    let other_outflow = tx(&db, a.depository, today(), "250").await;

    // A NOWAIT lock held by another transaction on the contended leg.
    let mut holder = db.begin().await.expect("holder");
    sqlx::query("SELECT id FROM transactions WHERE id = $1 FOR UPDATE")
        .bind(real_inflow.transaction)
        .fetch_all(&mut *holder)
        .await
        .expect("locked");

    auto_match(&db, None).await;
    drop(holder);

    assert_eq!(transfer_status(&db, guess).await, "pending");
    assert!(!transfer_exists(&db, real_inflow.transaction, outflow.transaction).await);
    assert!(transfer_exists(&db, other_inflow.transaction, other_outflow.transaction).await);
}

#[tokio::test]
#[ignore = "Ruby stub of the candidate query (a leg edited between query and insert); no Rust equivalent"]
async fn a_pair_that_stopped_being_exact_after_selection_does_not_displace_the_guess() {}

#[tokio::test]
async fn a_leg_held_by_a_transfer_in_the_other_role_is_not_paired_again() {
    let db = fixture_db().await;
    let a = accounts();
    let (outflow, guess) = pending_cross_currency_guess(&db, &a).await;

    // X was the outflow of a confirmed transfer, then its sign was edited, so it now reads as an
    // inflow while the transfer still stores it as the outflow.
    let other_inflow = tx_cur(&db, a.depository, today(), "-400", "GBP").await;
    let x = tx_cur(&db, a.credit_card, today(), "400", "GBP").await;
    insert_transfer(&db, other_inflow.transaction, x.transaction, "confirmed").await;
    sqlx::query("UPDATE entries SET amount = -400 WHERE id = $1")
        .bind(x.entry)
        .execute(&*db)
        .await
        .expect("sign edited");

    assert!(auto_match(&db, None).await.is_empty());
    assert_eq!(transfer_status(&db, guess).await, "pending");
    assert!(!transfer_exists(&db, x.transaction, outflow.transaction).await);
}

#[tokio::test]
async fn displacing_a_pending_guess_keeps_its_legs_idempotency_keys() {
    let db = fixture_db().await;
    let a = accounts();
    let (outflow, guess) = pending_cross_currency_guess(&db, &a).await;
    sqlx::query("UPDATE entries SET idempotency_key = 'form-retry-key' WHERE entryable_id = $1")
        .bind(outflow.transaction)
        .execute(&*db)
        .await
        .expect("key set");
    tx_cur(&db, a.credit_card, today(), "-400", "GBP").await;

    auto_match(&db, None).await;

    assert!(!transfer_exists_by_id(&db, guess).await);
    let key: Option<String> =
        sqlx::query_scalar("SELECT idempotency_key FROM entries WHERE entryable_id = $1")
            .bind(outflow.transaction)
            .fetch_one(&*db)
            .await
            .expect("key");
    assert_eq!(key.as_deref(), Some("form-retry-key"));
}

#[tokio::test]
async fn the_manual_match_dialog_still_offers_no_exact_match_while_a_cross_currency_guess_holds_the_leg()
 {
    let db = fixture_db().await;
    let a = accounts();
    let (outflow, _guess) = pending_cross_currency_guess(&db, &a).await;
    let real_inflow = tx_cur(&db, a.credit_card, today(), "-400", "GBP").await;

    let offered = manual_candidates(&db, real_inflow.transaction).await;
    assert!(
        !offered
            .iter()
            .any(|row| row.outflow_transaction_id == outflow.transaction)
    );
}

async fn manual_candidates(db: &kernel::db::Db, transaction: Uuid) -> Vec<candidates::Candidate> {
    let mut conn = conn(db).await;
    candidates::transaction_transfer_match_candidates(
        &mut conn,
        transaction,
        30,
        MANUAL_MATCH_EXCHANGE_RATE_TOLERANCE,
    )
    .await
    .expect("manual candidates")
}

#[tokio::test]
async fn does_not_suggest_a_family_currency_cross_rate_outside_the_exchange_rate_tolerance() {
    let db = fixture_db().await;
    let a = accounts();
    load_family_currency_rates(&db).await;

    let outflow = tx_cur(&db, a.depository, days_ago(1), "400", "GBP").await;
    let inflow = tx_cur(&db, a.credit_card, today(), "-600", "CAD").await;

    assert!(
        !candidate_pairs(&db)
            .await
            .contains(&(inflow.transaction, outflow.transaction))
    );
}

#[tokio::test]
async fn the_manual_match_dialog_can_still_find_a_cross_currency_counterpart_on_a_manual_account() {
    let db = fixture_db().await;
    let a = accounts();
    load_exchange_prices(&db).await;
    let outflow = tx(&db, a.depository, days_ago(1), "1000").await;
    let inflow = tx_cur(&db, a.credit_card, today(), "-1400", "CAD").await;

    let offered = manual_candidates(&db, inflow.transaction).await;
    assert!(
        offered
            .iter()
            .any(|row| row.outflow_transaction_id == outflow.transaction)
    );
}

#[tokio::test]
async fn the_manual_match_dialog_surfaces_cross_currency_matches_beyond_the_tight_automatic_tolerance()
 {
    let db = fixture_db().await;
    let a = accounts();
    load_exchange_prices(&db).await;
    link_account(&db, a.depository).await;
    link_account(&db, a.credit_card).await;

    // 5% off the cached 1.40 rate: outside a 3% automatic tolerance, inside the manual dialog's.
    let outflow = tx(&db, a.depository, today(), "1000").await;
    let inflow = tx_cur(&db, a.credit_card, today(), "-1470", "CAD").await;

    let none = feat_transfers::auto_match::auto_match_transfers(&db, dylan_family(), None, 0.03)
        .await
        .expect("auto match");
    assert!(none.is_empty());

    let offered = manual_candidates(&db, inflow.transaction).await;
    assert!(
        offered
            .iter()
            .any(|row| row.outflow_transaction_id == outflow.transaction)
    );
}

#[tokio::test]
async fn automatic_cross_currency_matching_defaults_to_a_10_percent_tolerance() {
    let db = fixture_db().await;
    let a = accounts();
    load_exchange_prices(&db).await;
    link_account(&db, a.depository).await;
    link_account(&db, a.credit_card).await;

    // 5% off the cached 1.40 rate.
    tx(&db, a.depository, today(), "1000").await;
    tx_cur(&db, a.credit_card, today(), "-1470", "CAD").await;

    assert_eq!(
        parse_exchange_rate_tolerance(None),
        DEFAULT_EXCHANGE_RATE_TOLERANCE
    );
    assert_eq!(auto_match(&db, None).await.len(), 1);
}

#[tokio::test]
async fn transfer_match_exchange_rate_tolerance_sets_the_automatic_tolerance() {
    let db = fixture_db().await;
    let a = accounts();
    load_exchange_prices(&db).await;
    link_account(&db, a.depository).await;
    link_account(&db, a.credit_card).await;

    // 15% off the cached 1.40 rate: outside the 10% default, inside 20%.
    tx(&db, a.depository, today(), "1000").await;
    tx_cur(&db, a.credit_card, today(), "-1610", "CAD").await;

    assert!(
        auto_match_with_tolerance(&db, parse_exchange_rate_tolerance(None))
            .await
            .is_empty()
    );
    assert_eq!(
        auto_match_with_tolerance(&db, parse_exchange_rate_tolerance(Some("0.2")))
            .await
            .len(),
        1
    );
}

#[tokio::test]
async fn an_unusable_transfer_match_exchange_rate_tolerance_falls_back_to_the_default() {
    let db = fixture_db().await;
    let a = accounts();
    load_exchange_prices(&db).await;
    link_account(&db, a.depository).await;
    link_account(&db, a.credit_card).await;

    for value in ["wide", "", "-0.1", "Infinity", "NaN"] {
        assert_eq!(
            parse_exchange_rate_tolerance(Some(value)),
            DEFAULT_EXCHANGE_RATE_TOLERANCE,
            "for {value:?}"
        );
    }

    // 5% off the cached 1.40 rate, inside the 10% fallback.
    tx(&db, a.depository, today(), "1000").await;
    tx_cur(&db, a.credit_card, today(), "-1470", "CAD").await;
    assert_eq!(
        auto_match_with_tolerance(&db, parse_exchange_rate_tolerance(Some("wide")))
            .await
            .len(),
        1
    );
}

#[tokio::test]
async fn transfer_match_exchange_rate_tolerance_is_capped_at_50_percent() {
    let db = fixture_db().await;
    let a = accounts();
    load_exchange_prices(&db).await;
    link_account(&db, a.depository).await;
    link_account(&db, a.credit_card).await;

    assert!((parse_exchange_rate_tolerance(Some("5")) - 0.5).abs() < 1e-9);

    // Three times the cached 1.40 rate.
    tx(&db, a.depository, today(), "1000").await;
    tx_cur(&db, a.credit_card, today(), "-4200", "CAD").await;

    assert!(
        auto_match_with_tolerance(&db, parse_exchange_rate_tolerance(Some("5")))
            .await
            .is_empty()
    );
}

#[tokio::test]
async fn the_manual_match_dialog_is_never_narrower_than_the_automatic_tolerance() {
    let db = fixture_db().await;
    let a = accounts();
    load_exchange_prices(&db).await;

    // 15% off the cached 1.40 rate: outside the dialog's own 10%.
    let outflow = tx(&db, a.depository, today(), "1000").await;
    let inflow = tx_cur(&db, a.credit_card, today(), "-1610", "CAD").await;

    let manual_tolerance =
        MANUAL_MATCH_EXCHANGE_RATE_TOLERANCE.max(parse_exchange_rate_tolerance(Some("0.2")));
    let mut conn = conn(&db).await;
    let offered = candidates::transaction_transfer_match_candidates(
        &mut conn,
        inflow.transaction,
        30,
        manual_tolerance,
    )
    .await
    .expect("manual candidates");
    assert!(
        offered
            .iter()
            .any(|row| row.outflow_transaction_id == outflow.transaction)
    );
}

#[tokio::test]
async fn the_same_connection_linked_account_check_agrees_with_the_manual_flag() {
    // Sure: `linked_account_sql agrees with Account#manual?`. The SQL is private; the behaviour is
    // checked through the restricted candidate query, which only keeps cross-currency pairs whose
    // legs are both linked.
    let db = fixture_db().await;
    let a = accounts();
    load_exchange_prices(&db).await;
    link_account(&db, a.credit_card).await;
    let outflow = tx(&db, a.depository, days_ago(1), "1000").await;
    let inflow = tx_cur(&db, a.credit_card, today(), "-1400", "CAD").await;

    let mut conn = conn(&db).await;
    let restricted = candidates::transfer_match_candidates(
        &mut conn,
        dylan_family(),
        &CandidateOptions {
            include_rejected: false,
            restrict_cross_currency_to_linked_accounts: true,
            ..Default::default()
        },
    )
    .await
    .expect("candidates");
    assert!(
        !restricted
            .iter()
            .any(|row| row.outflow_transaction_id == outflow.transaction
                && row.inflow_transaction_id == inflow.transaction)
    );

    link_account(&db, a.depository).await;
    let restricted = candidates::transfer_match_candidates(
        &mut conn,
        dylan_family(),
        &CandidateOptions {
            include_rejected: false,
            restrict_cross_currency_to_linked_accounts: true,
            ..Default::default()
        },
    )
    .await
    .expect("candidates");
    assert!(
        restricted
            .iter()
            .any(|row| row.outflow_transaction_id == outflow.transaction
                && row.inflow_transaction_id == inflow.transaction)
    );
}

#[tokio::test]
async fn only_matches_inflow_with_correct_currency_when_duplicate_amounts_exist() {
    let db = fixture_db().await;
    let a = accounts();
    load_exchange_prices(&db).await;
    link_account(&db, a.depository).await;
    link_account(&db, a.credit_card).await;

    tx(&db, a.depository, days_ago(1), "500").await;
    tx_cur(&db, a.credit_card, today(), "-500", "CAD").await;
    tx(&db, a.credit_card, today(), "-500").await;

    assert_eq!(auto_match(&db, None).await.len(), 1);
}

#[tokio::test]
async fn when_2_options_exist_only_auto_match_one_at_a_time_ranked_by_days_apart() {
    let db = fixture_db().await;
    let a = accounts();
    tx(&db, a.depository, days_ago(1), "500").await;
    tx(&db, a.credit_card, days_ago(1), "-500").await;
    tx(&db, a.depository, today(), "500").await;
    tx(&db, a.credit_card, today(), "-500").await;

    assert_eq!(auto_match(&db, None).await.len(), 2);
}

#[tokio::test]
async fn does_not_auto_match_any_transfers_that_have_been_rejected_by_the_user_already() {
    let db = fixture_db().await;
    let a = accounts();
    let outflow = tx(&db, a.depository, today(), "500").await;
    let inflow = tx(&db, a.credit_card, today(), "-500").await;
    insert_rejected(&db, inflow.transaction, outflow.transaction).await;

    assert!(auto_match(&db, None).await.is_empty());
    assert_eq!(rejected_count(&db).await, 1);
}

#[tokio::test]
async fn does_not_consider_inactive_accounts_when_matching_transfers() {
    let db = fixture_db().await;
    let a = accounts();
    sqlx::query("UPDATE accounts SET status = 'disabled' WHERE id = $1")
        .bind(a.depository)
        .execute(&*db)
        .await
        .expect("disabled");

    tx(&db, a.depository, today(), "500").await;
    tx(&db, a.credit_card, today(), "-500").await;
    assert!(auto_match(&db, None).await.is_empty());

    tx(&db, a.depository, today(), "700").await;
    let excluded = tx(&db, a.credit_card, today(), "-700").await;
    exclude(&db, excluded).await;
    assert!(auto_match(&db, None).await.is_empty());
}

#[tokio::test]
async fn does_not_consider_excluded_entries_when_matching_transfers() {
    let db = fixture_db().await;
    let a = accounts();
    let excluded = tx(&db, a.depository, today(), "500").await;
    exclude(&db, excluded).await;
    tx(&db, a.credit_card, today(), "-500").await;

    assert!(auto_match(&db, None).await.is_empty());
}

#[tokio::test]
async fn account_scoped_auto_matching_only_considers_pairs_touching_that_account() {
    let db = fixture_db().await;
    let a = accounts();
    let depository_outflow = tx(&db, a.depository, today(), "500").await;
    let credit_card_inflow = tx(&db, a.credit_card, today(), "-500").await;
    let connected_outflow = tx(&db, label("connected"), today(), "700").await;
    let loan_inflow = tx(&db, a.loan, today(), "-700").await;

    assert_eq!(auto_match(&db, Some(a.depository)).await.len(), 1);
    assert!(
        transfer_exists(
            &db,
            credit_card_inflow.transaction,
            depository_outflow.transaction
        )
        .await
    );
    assert!(!transfer_exists(&db, loan_inflow.transaction, connected_outflow.transaction).await);

    assert_eq!(auto_match(&db, Some(label("connected"))).await.len(), 1);
}

#[tokio::test]
#[ignore = "Sure's per-user writable_by checks are dropped in the single-user port (see the workstream file)"]
async fn does_not_auto_match_accounts_no_single_member_can_write_to() {}

#[tokio::test]
#[ignore = "Sure's per-user writable_by checks are dropped in the single-user port (see the workstream file)"]
async fn does_not_auto_match_cross_currency_accounts_no_single_member_can_write_to() {}

#[tokio::test]
#[ignore = "Sure's per-user writable_by checks are dropped in the single-user port (see the workstream file)"]
async fn auto_matches_across_owners_when_a_member_can_write_to_both_accounts() {}

#[tokio::test]
#[ignore = "Sure's owner-less account rules depend on owner_id, which the single-user port drops"]
async fn auto_matches_an_owner_less_account_against_one_a_member_can_write_to() {}

#[tokio::test]
#[ignore = "Sure's owner-less account rules depend on owner_id, which the single-user port drops"]
async fn does_not_auto_match_two_owner_less_accounts_nobody_can_write_to() {}

#[tokio::test]
async fn does_not_match_transactions_outside_the_4_day_window() {
    let db = fixture_db().await;
    let a = accounts();
    tx(&db, a.depository, days_ago(10), "500").await;
    tx(&db, a.credit_card, today(), "-500").await;

    assert!(auto_match(&db, None).await.is_empty());
}

#[tokio::test]
async fn transfer_candidate_options_require_valid_numeric_input() {
    let db = fixture_db().await;
    let mut conn = conn(&db).await;
    for tolerance in [f64::NAN, f64::INFINITY] {
        let error = candidates::transfer_match_candidates(
            &mut conn,
            dylan_family(),
            &CandidateOptions {
                exchange_rate_tolerance: tolerance,
                ..Default::default()
            },
        )
        .await
        .expect_err("a non-finite tolerance is refused");
        assert_eq!(error.to_string(), "exchange_rate_tolerance must be numeric");
    }

    let error = candidates::transfer_match_candidates(
        &mut conn,
        dylan_family(),
        &CandidateOptions {
            exchange_rate_tolerance: -0.1,
            ..Default::default()
        },
    )
    .await
    .expect_err("a negative tolerance is refused");
    assert_eq!(
        error.to_string(),
        "exchange_rate_tolerance must be non-negative"
    );

    candidates::transfer_match_candidates(&mut conn, dylan_family(), &CandidateOptions::default())
        .await
        .expect("defaults are valid");
}

#[tokio::test]
async fn confirmed_auto_match_from_cash_to_investment_assigns_investment_contribution_category() {
    let db = fixture_db().await;
    let a = accounts();
    let outflow = tx(&db, a.depository, today(), "500").await;
    tx(&db, a.investment, today(), "-500").await;

    auto_match(&db, None).await;
    confirm_pending(&db).await;
    // Confirmation is `Transfer.pending.find_each(&:confirm!)` in Sure; the confirm step is model.rs.
    assert_eq!(
        kind_of(&db, outflow.transaction).await,
        "investment_contribution"
    );
}

#[tokio::test]
async fn does_not_match_multi_currency_transfer_with_missing_exchange_rate() {
    let db = fixture_db().await;
    let a = accounts();
    tx(&db, a.depository, today(), "500").await;
    tx_cur(&db, a.credit_card, today(), "-700", "GBP").await;

    assert!(auto_match(&db, None).await.is_empty());
}

#[tokio::test]
async fn same_currency_matching_ignores_amount_mismatched_busy_window_entries() {
    let db = fixture_db().await;
    let a = accounts();
    let mut noise = Vec::new();
    for index in 0..25 {
        let outflow = tx(&db, a.depository, today(), &(13_001 + index).to_string()).await;
        let inflow = tx(
            &db,
            a.credit_card,
            today(),
            &(-(27_001 + index)).to_string(),
        )
        .await;
        noise.push(outflow.transaction);
        noise.push(inflow.transaction);
    }
    let outflow = tx(&db, a.depository, today(), "500").await;
    let inflow = tx(&db, a.credit_card, today(), "-500").await;

    let pairs = candidate_pairs(&db).await;
    assert_pair(&pairs, inflow.transaction, outflow.transaction);
    assert!(
        pairs
            .iter()
            .all(|(i, o)| !noise.contains(i) && !noise.contains(o)),
        "noise pairs: {pairs:?}"
    );
}

#[tokio::test]
async fn manual_transfer_candidates_list_same_category_counterparts_first() {
    let db = fixture_db().await;
    let a = accounts();
    let category = label("food_and_drink");
    let inflow = tx_full(&db, a.credit_card, today(), "-500", "USD", Some(category)).await;
    let closer = tx_full(
        &db,
        a.depository,
        today(),
        "500",
        "USD",
        Some(label("income")),
    )
    .await;
    let same_category = tx_full(
        &db,
        a.other_asset,
        days_ago(3),
        "500",
        "USD",
        Some(category),
    )
    .await;

    let offered = manual_candidates(&db, inflow.transaction).await;

    assert_eq!(
        offered
            .iter()
            .map(|row| row.outflow_transaction_id)
            .collect::<Vec<_>>(),
        vec![same_category.transaction, closer.transaction]
    );
}

#[tokio::test]
async fn single_transaction_transfer_candidates_filter_optimized_relation_aliases() {
    let db = fixture_db().await;
    let a = accounts();
    let outflow = tx(&db, a.depository, today(), "500").await;
    let inflow = tx(&db, a.credit_card, today(), "-500").await;

    let outflow_candidates = manual_candidates(&db, outflow.transaction).await;
    let inflow_candidates = manual_candidates(&db, inflow.transaction).await;

    assert_eq!(
        outflow_candidates
            .iter()
            .map(|row| row.inflow_transaction_id)
            .collect::<Vec<_>>(),
        vec![inflow.transaction]
    );
    assert_eq!(
        inflow_candidates
            .iter()
            .map(|row| row.outflow_transaction_id)
            .collect::<Vec<_>>(),
        vec![outflow.transaction]
    );
}

#[tokio::test]
async fn transaction_ids_with_transfer_candidates_flags_both_legs_of_an_unmatched_pair() {
    let db = fixture_db().await;
    let a = accounts();
    let outflow = tx(&db, a.depository, days_ago(2), "500").await;
    let inflow = tx(&db, a.credit_card, today(), "-500").await;
    let lone = tx(&db, a.depository, today(), "77").await;

    let ids = hint_ids(
        &db,
        &[outflow.transaction, inflow.transaction, lone.transaction],
    )
    .await;

    assert_eq!(
        ids,
        [outflow.transaction, inflow.transaction]
            .into_iter()
            .collect()
    );
}

async fn hint_ids(db: &kernel::db::Db, transactions: &[Uuid]) -> std::collections::HashSet<Uuid> {
    let mut conn = conn(db).await;
    candidates::transaction_ids_with_transfer_candidates(&mut conn, dylan_family(), transactions)
        .await
        .expect("hint ids")
}

#[tokio::test]
async fn transaction_ids_with_transfer_candidates_only_looks_at_the_given_transactions() {
    let db = fixture_db().await;
    let a = accounts();
    let outflow = tx(&db, a.depository, today(), "500").await;
    tx(&db, a.credit_card, today(), "-500").await;
    tx(&db, a.depository, today(), "600").await;
    tx(&db, a.credit_card, today(), "-600").await;

    let ids = hint_ids(&db, &[outflow.transaction]).await;

    assert_eq!(ids, [outflow.transaction].into_iter().collect());
}

#[tokio::test]
async fn transaction_ids_with_transfer_candidates_skips_matched_and_rejected_pairs() {
    let db = fixture_db().await;
    let a = accounts();
    let outflow = tx(&db, a.depository, today(), "500").await;
    let inflow = tx(&db, a.credit_card, today(), "-500").await;
    insert_rejected(&db, inflow.transaction, outflow.transaction).await;

    let matched_out = tx(&db, a.depository, today(), "900").await;
    let matched_in = tx(&db, a.credit_card, today(), "-900").await;
    insert_transfer(
        &db,
        matched_in.transaction,
        matched_out.transaction,
        "pending",
    )
    .await;

    let ids = hint_ids(
        &db,
        &[
            outflow.transaction,
            inflow.transaction,
            matched_out.transaction,
            matched_in.transaction,
        ],
    )
    .await;
    assert!(ids.is_empty());
}

#[tokio::test]
async fn transaction_ids_with_transfer_candidates_ignores_counterparts_the_user_cannot_write_to() {
    // Sure: the writable-account filter of the hint. Single-user: every account is writable, so the
    // hinted pair stays. Kept as the single-user counterpart of Sure's permission test.
    let db = fixture_db().await;
    let a = accounts();
    let outflow = tx(&db, a.loan, today(), "500").await;
    let inflow = tx(&db, a.credit_card, today(), "-500").await;

    let ids = hint_ids(&db, &[outflow.transaction, inflow.transaction]).await;
    assert_eq!(ids.len(), 2);
}

#[tokio::test]
async fn transaction_ids_with_transfer_candidates_finds_cross_currency_pairs_between_manual_accounts()
 {
    let db = fixture_db().await;
    let a = accounts();
    exchange_rate(&db, "USD", "GBP", today(), "0.8").await;
    let outflow = tx(&db, a.depository, today(), "500").await;
    let inflow = tx_cur(&db, a.other_asset, today(), "-400", "GBP").await;

    let ids = hint_ids(&db, &[inflow.transaction]).await;

    assert_eq!(ids, [inflow.transaction].into_iter().collect());
    let _ = outflow;
}

#[tokio::test]
async fn transaction_ids_with_transfer_candidates_skips_pairs_whose_legs_carry_different_categories()
 {
    let db = fixture_db().await;
    let a = accounts();
    let groceries = label("food_and_drink");
    let purchase = tx_cat(&db, a.depository, today(), "500", groceries).await;
    let income = tx_full(
        &db,
        a.credit_card,
        today(),
        "-500",
        "USD",
        Some(label("income")),
    )
    .await;
    let half_out = tx_cat(&db, a.depository, today(), "300", groceries).await;
    let half_in = tx(&db, a.credit_card, today(), "-300").await;

    let ids = hint_ids(
        &db,
        &[
            purchase.transaction,
            income.transaction,
            half_out.transaction,
            half_in.transaction,
        ],
    )
    .await;
    assert!(ids.is_empty());
}

#[tokio::test]
async fn transaction_ids_with_transfer_candidates_keeps_pairs_that_share_a_category() {
    let db = fixture_db().await;
    let a = accounts();
    let category = label("food_and_drink");
    let outflow = tx_cat(&db, a.depository, today(), "500", category).await;
    let inflow = tx_full(&db, a.credit_card, today(), "-500", "USD", Some(category)).await;

    let ids = hint_ids(&db, &[outflow.transaction, inflow.transaction]).await;
    assert_eq!(
        ids,
        [outflow.transaction, inflow.transaction]
            .into_iter()
            .collect()
    );
}

#[tokio::test]
async fn dismiss_transfer_hint_rejects_the_hinted_pairs_of_one_transaction() {
    let db = fixture_db().await;
    let a = accounts();
    let outflow = tx(&db, a.depository, today(), "500").await;
    let inflow = tx(&db, a.credit_card, today(), "-500").await;

    let mut conn = conn(&db).await;
    let before = rejected_count(&db).await;
    candidates::dismiss_transfer_hint(&mut conn, dylan_family(), inflow.transaction)
        .await
        .expect("dismissed");
    drop(conn);
    assert_eq!(rejected_count(&db).await, before + 1);

    assert!(
        hint_ids(&db, &[outflow.transaction, inflow.transaction])
            .await
            .is_empty()
    );
    assert!(auto_match(&db, None).await.is_empty());
    // The manual dialog still lists the pair.
    let offered = manual_candidates(&db, inflow.transaction).await;
    assert_eq!(
        offered
            .iter()
            .map(|row| row.outflow_transaction_id)
            .collect::<Vec<_>>(),
        vec![outflow.transaction]
    );
}

#[tokio::test]
async fn transaction_ids_with_transfer_candidates_stays_narrower_than_the_manual_dialog() {
    let db = fixture_db().await;
    let a = accounts();
    exchange_rate(&db, "USD", "GBP", today(), "0.8").await;
    let outflow = tx(&db, a.depository, today(), "500").await;
    // 8% off the rate: the dialog offers it, the unprompted hint does not.
    let inflow = tx_cur(&db, a.other_asset, today(), "-432", "GBP").await;
    let far_outflow = tx(&db, a.depository, days_ago(5), "900").await;
    let far_inflow = tx(&db, a.credit_card, today(), "-900").await;

    let offered = manual_candidates(&db, inflow.transaction).await;
    assert_eq!(
        offered
            .iter()
            .map(|row| row.outflow_transaction_id)
            .collect::<Vec<_>>(),
        vec![outflow.transaction]
    );
    assert!(
        hint_ids(
            &db,
            &[
                inflow.transaction,
                far_outflow.transaction,
                far_inflow.transaction
            ]
        )
        .await
        .is_empty()
    );
}

#[tokio::test]
#[ignore = "Ruby asserts the SQL text; the two branches are covered by the exact and FX-tolerance tests"]
async fn transfer_candidate_query_separates_exact_and_exchange_rate_matching_paths() {}

#[tokio::test]
#[ignore = "provider adapters (Wise) are not registered in RSure"]
async fn does_not_auto_match_two_balances_of_the_same_wise_connection() {}

#[tokio::test]
#[ignore = "provider adapters (Wise) are not registered in RSure"]
async fn still_auto_matches_a_wise_balance_with_a_bank_account_or_another_wise_connection() {}

#[tokio::test]
#[ignore = "provider adapters (Wise) are not registered in RSure"]
async fn the_same_connection_exclusion_comes_from_the_provider_adapter() {}

#[tokio::test]
#[ignore = "provider adapters (Plaid, Wise) are not registered in RSure"]
async fn one_provider_adapters_exclusion_does_not_lift_anothers() {}

#[tokio::test]
async fn does_not_auto_match_transfers_when_the_family_has_disabled_auto_match() {
    let db = fixture_db().await;
    let a = accounts();
    sqlx::query("UPDATE families SET auto_match_transfers_disabled = TRUE WHERE id = $1")
        .bind(dylan_family())
        .execute(&*db)
        .await
        .expect("disabled");
    tx(&db, a.depository, today(), "500").await;
    tx(&db, a.credit_card, today(), "-500").await;

    assert!(auto_match(&db, None).await.is_empty());
}

#[tokio::test]
async fn loan_payment_cash_to_loan_assigns_loan_payment_kind_to_outflow() {
    let db = fixture_db().await;
    let a = accounts();
    let outflow = tx(&db, a.depository, today(), "500").await;
    let inflow = tx(&db, a.loan, today(), "-500").await;

    auto_match(&db, None).await;
    confirm_pending(&db).await;
    // Confirmation of the pending transfers is model.rs.
    assert_eq!(kind_of(&db, outflow.transaction).await, "loan_payment");
    assert_eq!(kind_of(&db, inflow.transaction).await, "funds_movement");
}

#[tokio::test]
#[ignore = "skipped: needs the loan balance materializer (WS-12, WS-25)"]
async fn auto_matching_a_principal_only_loan_payment_corrects_the_stored_balance() {}

#[tokio::test]
async fn loan_disbursement_loan_to_cash_assigns_funds_movement_kind_to_outflow() {
    let db = fixture_db().await;
    let a = accounts();
    let outflow = tx(&db, a.loan, today(), "500").await;
    let inflow = tx(&db, a.depository, today(), "-500").await;

    auto_match(&db, None).await;
    confirm_pending(&db).await;
    assert_eq!(kind_of(&db, outflow.transaction).await, "funds_movement");
    assert_eq!(kind_of(&db, inflow.transaction).await, "funds_movement");
}

#[tokio::test]
async fn credit_card_payment_cash_to_credit_card_assigns_cc_payment_kind_to_outflow() {
    let db = fixture_db().await;
    let a = accounts();
    let outflow = tx(&db, a.depository, today(), "500").await;
    let inflow = tx(&db, a.credit_card, today(), "-500").await;

    auto_match(&db, None).await;
    confirm_pending(&db).await;
    assert_eq!(kind_of(&db, outflow.transaction).await, "cc_payment");
    assert_eq!(kind_of(&db, inflow.transaction).await, "funds_movement");
}

#[test]
fn exchange_rate_tolerance_defaults_are_sure_values() {
    assert!((DEFAULT_EXCHANGE_RATE_TOLERANCE - 0.1).abs() < 1e-12);
    assert!((MANUAL_MATCH_EXCHANGE_RATE_TOLERANCE - 0.1).abs() < 1e-12);
}

/// `Transfer.pending.find_each(&:confirm!)`.
async fn confirm_pending(db: &kernel::db::Db) {
    let ids: Vec<uuid::Uuid> =
        sqlx::query_scalar("SELECT id FROM transfers WHERE status = 'pending' ORDER BY id")
            .fetch_all(db)
            .await
            .expect("pending transfers");
    for id in ids {
        let mut conn = db.acquire().await.expect("connection");
        feat_transfers::model::confirm(&mut conn, id)
            .await
            .expect("confirm");
    }
}

async fn syncs_of(db: &kernel::db::Db, account: Uuid) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM syncs WHERE syncable_id = $1")
        .bind(account)
        .fetch_one(db)
        .await
        .expect("sync count")
}

async fn opt_in_to_principal_only(db: &kernel::db::Db, loan: Uuid) {
    sqlx::query(
        "UPDATE loans SET principal_only_transfers = TRUE \
          WHERE id = (SELECT accountable_id FROM accounts WHERE id = $1)",
    )
    .bind(loan)
    .execute(db)
    .await
    .expect("the loan opts in");
}

#[tokio::test]
async fn auto_matching_a_principal_only_loan_payment_re_syncs_the_loan_from_the_payment_date() {
    let db = fixture_db().await;
    let a = accounts();
    opt_in_to_principal_only(&db, a.loan).await;
    tx(&db, a.depository, today(), "500").await;
    tx(&db, a.loan, today(), "-500").await;
    let before = syncs_of(&db, a.loan).await;

    auto_match(&db, None).await;

    assert_eq!(syncs_of(&db, a.loan).await, before + 1);
    let window_start: Option<chrono::NaiveDate> = sqlx::query_scalar(
        "SELECT window_start_date FROM syncs WHERE syncable_id = $1 ORDER BY created_at DESC LIMIT 1",
    )
    .bind(a.loan)
    .fetch_one(&*db)
    .await
    .expect("a sync");
    assert_eq!(window_start, Some(today()));
}

#[tokio::test]
async fn auto_matching_a_loan_payment_without_the_opt_in_does_not_re_sync_the_loan() {
    let db = fixture_db().await;
    let a = accounts();
    tx(&db, a.depository, today(), "500").await;
    tx(&db, a.loan, today(), "-500").await;
    let before = syncs_of(&db, a.loan).await;

    auto_match(&db, None).await;

    assert_eq!(syncs_of(&db, a.loan).await, before);
}
