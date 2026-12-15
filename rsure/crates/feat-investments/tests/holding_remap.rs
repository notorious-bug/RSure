//! Port of test/models/holding_test.rb: the security remap and its reset, and the provider-security
//! checks. Each test keeps Sure's setup, values and assertions, in Sure's order.

mod common;
mod holding_support;

use common::*;
use holding_support::*;
use kernel::db::Db;
use rust_decimal_macros::dec;
use uuid::Uuid;

/// `@account.holdings.where(security:).count`, or every holding of the account when `security` is None.
async fn holdings_count(db: &Db, account: Uuid, security: Option<Uuid>) -> i64 {
    sqlx::query_scalar(
        "SELECT COUNT(*) FROM holdings WHERE account_id = $1 AND ($2::uuid IS NULL OR security_id = $2)",
    )
    .bind(account)
    .bind(security)
    .fetch_one(db)
    .await
    .unwrap()
}

/// `@account.trades.where(security:).count`.
async fn trades_count(db: &Db, account: Uuid, security: Uuid) -> i64 {
    sqlx::query_scalar(
        "SELECT COUNT(*) FROM trades t JOIN entries e ON e.entryable_id = t.id AND e.entryable_type = 'Trade' \
         WHERE e.account_id = $1 AND t.security_id = $2",
    )
    .bind(account)
    .bind(security)
    .fetch_one(db)
    .await
    .unwrap()
}

/// `(security_locked, provider_security_id)` of each holding of `security` in the account.
async fn holding_links(db: &Db, account: Uuid, security: Uuid) -> Vec<(bool, Option<Uuid>)> {
    sqlx::query_as(
        "SELECT security_locked, provider_security_id FROM holdings WHERE account_id = $1 AND security_id = $2",
    )
    .bind(account)
    .bind(security)
    .fetch_all(db)
    .await
    .unwrap()
}

/// Sure: test/models/holding_test.rb: "security_replaceable_by_provider? returns false when locked"
#[tokio::test]
async fn security_replaceable_by_provider_returns_false_when_locked() {
    let mut s = setup().await;
    update(&mut s.amzn, &s.db, |h| h.security_locked = true).await;
    assert!(!s.amzn.security_replaceable_by_provider());
}

/// Sure: test/models/holding_test.rb: "security_replaceable_by_provider? returns true when not locked"
#[tokio::test]
async fn security_replaceable_by_provider_returns_true_when_not_locked() {
    let mut s = setup().await;
    update(&mut s.amzn, &s.db, |h| h.security_locked = false).await;
    assert!(s.amzn.security_replaceable_by_provider());
}

/// Sure: test/models/holding_test.rb: "security_remapped? returns true when provider_security differs from security"
#[tokio::test]
async fn security_remapped_returns_true_when_provider_security_differs_from_security() {
    let mut s = setup().await;
    let other_security = create_priced_security(&s.db, "GOOG", &[(today(), dec!(100.00))]).await;
    update(&mut s.amzn, &s.db, |h| {
        h.provider_security_id = Some(other_security)
    })
    .await;
    assert!(s.amzn.security_remapped(&s.db).await.unwrap());
}

/// Sure: test/models/holding_test.rb: "security_remapped? returns false when provider_security is nil"
#[tokio::test]
async fn security_remapped_returns_false_when_provider_security_is_nil() {
    let s = setup().await;
    assert_eq!(None, s.amzn.row.provider_security_id);
    assert!(!s.amzn.security_remapped(&s.db).await.unwrap());
}

/// Sure: test/models/holding_test.rb: "security_remapped? returns false when provider_security equals security"
#[tokio::test]
async fn security_remapped_returns_false_when_provider_security_equals_security() {
    let mut s = setup().await;
    let security = s.amzn.row.security_id;
    update(&mut s.amzn, &s.db, |h| {
        h.provider_security_id = Some(security)
    })
    .await;
    assert!(!s.amzn.security_remapped(&s.db).await.unwrap());
}

/// Sure: test/models/holding_test.rb: "remap_security! changes holding security and locks it"
#[tokio::test]
async fn remap_security_changes_holding_security_and_locks_it() {
    let mut s = setup().await;
    let old_security = s.amzn.row.security_id;
    let new_security = create_priced_security(&s.db, "GOOG", &[(today(), dec!(100.00))]).await;

    s.amzn.remap_security(&s.db, new_security).await.unwrap();

    assert_eq!(new_security, s.amzn.row.security_id);
    assert!(s.amzn.row.security_locked);
    assert_eq!(Some(old_security), s.amzn.row.provider_security_id);
}

/// Sure: test/models/holding_test.rb: "remap_security! updates all holdings for the same security"
#[tokio::test]
async fn remap_security_updates_all_holdings_for_the_same_security() {
    let mut s = setup().await;
    let old_security = s.amzn.row.security_id;
    let new_security = create_priced_security(&s.db, "GOOG", &[(today(), dec!(100.00))]).await;

    // There are 2 AMZN holdings (from load_holdings) - yesterday and today
    let amzn_holdings_count = holdings_count(&s.db, s.account, Some(old_security)).await;
    assert_eq!(2, amzn_holdings_count);

    s.amzn.remap_security(&s.db, new_security).await.unwrap();

    // All holdings should now be for the new security
    assert_eq!(
        0,
        holdings_count(&s.db, s.account, Some(old_security)).await
    );
    assert_eq!(
        2,
        holdings_count(&s.db, s.account, Some(new_security)).await
    );

    // All should be locked with provider_security set
    for (locked, provider) in holding_links(&s.db, s.account, new_security).await {
        assert!(locked);
        assert_eq!(Some(old_security), provider);
    }
}

/// Sure: test/models/holding_test.rb: "remap_security! moves trades to new security"
#[tokio::test]
async fn remap_security_moves_trades_to_new_security() {
    let mut s = setup().await;
    let old_security = s.amzn.row.security_id;
    let new_security = create_priced_security(&s.db, "GOOG", &[(today(), dec!(100.00))]).await;

    // Create a trade for the old security
    trade(&s.db, s.account, old_security, 5, today(), "100.00").await;
    assert_eq!(1, trades_count(&s.db, s.account, old_security).await);

    s.amzn.remap_security(&s.db, new_security).await.unwrap();

    // Trade should have moved to the new security
    assert_eq!(0, trades_count(&s.db, s.account, old_security).await);
    assert_eq!(1, trades_count(&s.db, s.account, new_security).await);
}

/// Sure: test/models/holding_test.rb: "remap_security! does nothing when security is same"
#[tokio::test]
async fn remap_security_does_nothing_when_security_is_same() {
    let mut s = setup().await;
    let current_security = s.amzn.row.security_id;

    s.amzn
        .remap_security(&s.db, current_security)
        .await
        .unwrap();

    assert_eq!(current_security, s.amzn.row.security_id);
    assert!(!s.amzn.row.security_locked);
    assert_eq!(None, s.amzn.row.provider_security_id);
}

/// Sure: test/models/holding_test.rb: "remap_security! merges holdings on collision by combining qty and amount"
#[tokio::test]
async fn remap_security_merges_holdings_on_collision_by_combining_qty_and_amount() {
    let mut s = setup().await;
    let new_security = create_priced_security(&s.db, "GOOG", &[(today(), dec!(100.00))]).await;

    // Create an existing holding for the new security on the same date
    let existing_goog = insert_holding(
        &s.db,
        &HoldingSpec::new(
            s.account,
            new_security,
            s.amzn.row.date,
            dec!(5),
            dec!(100),
            dec!(500),
            "USD",
        ),
    )
    .await;

    let amzn_security = s.amzn.row.security_id;
    let amzn_qty = s.amzn.row.qty;
    let amzn_amount = s.amzn.row.amount;
    let initial_count = holdings_count(&s.db, s.account, None).await;

    // Remap should merge by combining qty and amount
    s.amzn.remap_security(&s.db, new_security).await.unwrap();

    // The AMZN holding on collision date should be deleted, merged into GOOG
    assert_eq!(
        initial_count - 1,
        holdings_count(&s.db, s.account, None).await
    );

    // The existing GOOG holding should have merged values
    let existing_goog = find(&s.db, existing_goog).await;
    assert_eq!(dec!(5) + amzn_qty, existing_goog.row.qty);
    assert_eq!(dec!(500) + amzn_amount, existing_goog.row.amount);

    // Merged holding should be locked to prevent provider overwrites
    assert!(
        existing_goog.row.security_locked,
        "Merged holding should be locked"
    );

    // No holdings should remain for the old AMZN security
    assert_eq!(
        0,
        holdings_count(&s.db, s.account, Some(amzn_security)).await
    );
}

/// Sure: test/models/holding_test.rb: "remap_security! merge pins the weighted cost basis"
#[tokio::test]
async fn remap_security_merge_pins_the_weighted_cost_basis() {
    // cost_basis is per share and the merged row carries both sides' units, so
    // the merge takes the quantity-weighted mean: (5 x 100 + 10 x 40) / 15 = 60.
    // Neither side's figure, and not their plain mean (70).
    let mut s = setup().await;
    let new_security = create_priced_security(&s.db, "GOOGW", &[(today(), dec!(100.00))]).await;
    let existing_id = insert_holding(
        &s.db,
        &HoldingSpec {
            cost_basis: Some(dec!(100)),
            ..HoldingSpec::new(
                s.account,
                new_security,
                s.amzn.row.date,
                dec!(5),
                dec!(100),
                dec!(500),
                "USD",
            )
        },
    )
    .await;
    set_holding_columns(
        &s.db,
        s.amzn.row.id,
        Some(dec!(10)),
        Some(dec!(2160)),
        None,
        Some(Some(dec!(40))),
    )
    .await;

    assert_eq!(
        Some(dec!(100)),
        find(&s.db, existing_id).await.row.cost_basis
    );

    s.amzn.remap_security(&s.db, new_security).await.unwrap();

    let existing = find(&s.db, existing_id).await;
    assert_eq!(dec!(15), existing.row.qty);
    assert_eq!(Some(dec!(60)), existing.row.cost_basis);
}

/// Sure: test/models/holding_test.rb: "remap_security! merge with an unknown side keeps the existing basis"
#[tokio::test]
async fn remap_security_merge_with_an_unknown_side_keeps_the_existing_basis() {
    // When either side has no basis the merge keeps the row merged into as it
    // was: a known figure is applied to every merged unit, and an unknown one
    // stays unknown even though the moved side had a figure.
    let mut s = setup().await;
    let moved_unknown_target =
        create_priced_security(&s.db, "GOOGU", &[(today(), dec!(100.00))]).await;
    let known_existing = insert_holding(
        &s.db,
        &HoldingSpec {
            cost_basis: Some(dec!(100)),
            ..HoldingSpec::new(
                s.account,
                moved_unknown_target,
                s.amzn.row.date,
                dec!(5),
                dec!(100),
                dec!(500),
                "USD",
            )
        },
    )
    .await;
    set_holding_columns(
        &s.db,
        s.amzn.row.id,
        Some(dec!(10)),
        Some(dec!(2160)),
        None,
        Some(None),
    )
    .await;

    let existing_unknown_target =
        create_priced_security(&s.db, "MSFTU", &[(today(), dec!(100.00))]).await;
    let unknown_existing = insert_holding(
        &s.db,
        &HoldingSpec::new(
            s.account,
            existing_unknown_target,
            s.nvda.row.date,
            dec!(5),
            dec!(100),
            dec!(500),
            "USD",
        ),
    )
    .await;
    set_holding_columns(
        &s.db,
        s.nvda.row.id,
        Some(dec!(10)),
        Some(dec!(1240)),
        None,
        Some(Some(dec!(40))),
    )
    .await;

    s.amzn
        .remap_security(&s.db, moved_unknown_target)
        .await
        .unwrap();
    s.nvda
        .remap_security(&s.db, existing_unknown_target)
        .await
        .unwrap();

    let known_existing = find(&s.db, known_existing).await;
    assert_eq!(dec!(15), known_existing.row.qty);
    assert_eq!(
        Some(dec!(100)),
        known_existing.row.cost_basis,
        "the existing figure now covers the moved units too"
    );

    let unknown_existing = find(&s.db, unknown_existing).await;
    assert_eq!(dec!(15), unknown_existing.row.qty);
    assert_eq!(
        None, unknown_existing.row.cost_basis,
        "the moved side's 40 is dropped"
    );
}

/// Sure: test/models/holding_test.rb: "reset_security_to_provider! restores original security"
#[tokio::test]
async fn reset_security_to_provider_restores_original_security() {
    let mut s = setup().await;
    let old_security = s.amzn.row.security_id;
    let new_security = create_priced_security(&s.db, "GOOG", &[(today(), dec!(100.00))]).await;

    s.amzn.remap_security(&s.db, new_security).await.unwrap();
    assert_eq!(new_security, s.amzn.row.security_id);
    assert!(s.amzn.row.security_locked);

    s.amzn.reset_security_to_provider(&s.db).await.unwrap();

    assert_eq!(old_security, s.amzn.row.security_id);
    assert!(!s.amzn.row.security_locked);
    assert_eq!(None, s.amzn.row.provider_security_id);
}

/// Sure: test/models/holding_test.rb: "reset_security_to_provider! moves trades back"
#[tokio::test]
async fn reset_security_to_provider_moves_trades_back() {
    let mut s = setup().await;
    let old_security = s.amzn.row.security_id;
    let new_security = create_priced_security(&s.db, "GOOG", &[(today(), dec!(100.00))]).await;

    trade(&s.db, s.account, old_security, 5, today(), "100.00").await;

    s.amzn.remap_security(&s.db, new_security).await.unwrap();
    assert_eq!(1, trades_count(&s.db, s.account, new_security).await);

    s.amzn.reset_security_to_provider(&s.db).await.unwrap();
    assert_eq!(0, trades_count(&s.db, s.account, new_security).await);
    assert_eq!(1, trades_count(&s.db, s.account, old_security).await);
}

/// Sure: test/models/holding_test.rb: "reset_security_to_provider! does nothing if not remapped"
#[tokio::test]
async fn reset_security_to_provider_does_nothing_if_not_remapped() {
    let mut s = setup().await;
    let old_security = s.amzn.row.security_id;
    s.amzn.reset_security_to_provider(&s.db).await.unwrap();

    assert_eq!(old_security, s.amzn.row.security_id);
    assert_eq!(None, s.amzn.row.provider_security_id);
}
