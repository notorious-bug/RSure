//! Port of test/models/holding_test.rb: the stored cost basis, the trend, the cost basis source
//! rules and the lock. Each test keeps Sure's setup, values and assertions, in Sure's order.

mod common;
mod holding_support;

use common::days_ago;
use holding_support::*;
use rust_decimal_macros::dec;

/// Sure: test/models/holding_test.rb: "calculates total return trend"
#[tokio::test]
#[ignore = "PENDING: Sure stubs Holding#avg_cost (Mocha); the Rust port has no seam to stub the cost, and the stored-basis tests cover trend math"]
async fn calculates_total_return_trend() {
    todo!("PENDING: needs a stub for avg_cost")
}

/// Sure: test/models/holding_test.rb: "avg_cost returns nil when no trades exist and no stored cost_basis"
#[tokio::test]
async fn avg_cost_returns_nil_when_no_trades_exist_and_no_stored_cost_basis() {
    // Holdings created without trades should return nil for avg_cost
    // This prevents displaying fake $0 gain/loss based on current market price
    let mut s = setup().await;
    assert_eq!(None, s.amzn.avg_cost(&s.db).await.unwrap());
    assert_eq!(None, s.nvda.avg_cost(&s.db).await.unwrap());
}

/// Sure: test/models/holding_test.rb: "avg_cost uses stored cost_basis when available"
#[tokio::test]
async fn avg_cost_uses_stored_cost_basis_when_available() {
    // Simulate provider-supplied cost_basis (e.g., from SimpleFIN)
    let mut s = setup().await;
    update(&mut s.amzn, &s.db, |h| h.cost_basis = Some(dec!(200.00))).await;

    assert_eq!(Some(usd("200.00")), s.amzn.avg_cost(&s.db).await.unwrap());
}

/// Sure: test/models/holding_test.rb: "avg_cost treats zero cost_basis as unknown when not locked"
#[tokio::test]
async fn avg_cost_treats_zero_cost_basis_as_unknown_when_not_locked() {
    // Some providers return 0 when they don't have cost basis data
    // This should be treated as "unknown" (return nil), not as $0 cost
    let mut s = setup().await;
    update(&mut s.amzn, &s.db, |h| {
        h.cost_basis = Some(dec!(0));
        h.cost_basis_locked = false;
    })
    .await;

    assert_eq!(None, s.amzn.avg_cost(&s.db).await.unwrap());
}

/// Sure: test/models/holding_test.rb: "avg_cost returns zero cost_basis when locked (e.g., airdrops)"
#[tokio::test]
async fn avg_cost_returns_zero_cost_basis_when_locked_e_g_airdrops() {
    // User-set $0 cost basis is valid for airdrops and should be honored
    let mut s = setup().await;
    update(&mut s.amzn, &s.db, |h| {
        h.cost_basis = Some(dec!(0));
        h.cost_basis_source = Some("manual".into());
        h.cost_basis_locked = true;
    })
    .await;

    assert_eq!(Some(usd("0")), s.amzn.avg_cost(&s.db).await.unwrap());
}

/// Sure: test/models/holding_test.rb: "trend returns nil when cost basis is unknown"
#[tokio::test]
async fn trend_returns_nil_when_cost_basis_is_unknown() {
    // Without cost basis, we can't calculate unrealized gain/loss
    let mut s = setup().await;
    assert!(s.amzn.trend(&s.db).await.unwrap().is_none());
    assert!(s.nvda.trend(&s.db).await.unwrap().is_none());
}

/// Sure: test/models/holding_test.rb: "trend works when avg_cost is available"
#[tokio::test]
async fn trend_works_when_avg_cost_is_available() {
    let mut s = setup().await;
    update(&mut s.amzn, &s.db, |h| h.cost_basis = Some(dec!(214.00))).await;

    // Current price is 216, cost basis is 214
    // Qty is 15, so gain = 15 * (216 - 214) = $30
    let trend = s.amzn.trend(&s.db).await.unwrap();
    assert!(trend.is_some(), "trend");
    assert_eq!(usd("30"), trend.unwrap().value());
}

/// Sure: test/models/holding_test.rb: "cost_basis_replaceable_by? returns false when locked"
#[tokio::test]
async fn cost_basis_replaceable_by_returns_false_when_locked() {
    let mut s = setup().await;
    update(&mut s.amzn, &s.db, |h| {
        h.cost_basis = Some(dec!(200));
        h.cost_basis_source = Some("manual".into());
        h.cost_basis_locked = true;
    })
    .await;

    assert!(!s.amzn.cost_basis_replaceable_by("calculated"));
    assert!(!s.amzn.cost_basis_replaceable_by("provider"));
    assert!(!s.amzn.cost_basis_replaceable_by("manual"));
}

/// Sure: test/models/holding_test.rb: "cost_basis_replaceable_by? respects priority hierarchy and allows refreshes"
#[tokio::test]
async fn cost_basis_replaceable_by_respects_priority_hierarchy_and_allows_refreshes() {
    let mut s = setup().await;
    // Provider data can be replaced by higher-priority sources (calculated/manual)
    // and can be refreshed by provider again.
    update(&mut s.amzn, &s.db, |h| {
        h.cost_basis = Some(dec!(200));
        h.cost_basis_source = Some("provider".into());
        h.cost_basis_locked = false;
    })
    .await;
    assert!(s.amzn.cost_basis_replaceable_by("calculated"));
    assert!(s.amzn.cost_basis_replaceable_by("manual"));
    assert!(s.amzn.cost_basis_replaceable_by("provider"));

    // Calculated data can be replaced by manual and can be refreshed by calculated again.
    update(&mut s.amzn, &s.db, |h| {
        h.cost_basis = Some(dec!(200));
        h.cost_basis_source = Some("calculated".into());
        h.cost_basis_locked = false;
    })
    .await;
    assert!(s.amzn.cost_basis_replaceable_by("manual"));
    assert!(s.amzn.cost_basis_replaceable_by("calculated"));
    assert!(!s.amzn.cost_basis_replaceable_by("provider"));

    // Manual data when LOCKED cannot be replaced by anything
    update(&mut s.amzn, &s.db, |h| {
        h.cost_basis = Some(dec!(200));
        h.cost_basis_source = Some("manual".into());
        h.cost_basis_locked = true;
    })
    .await;
    assert!(!s.amzn.cost_basis_replaceable_by("manual"));
    assert!(!s.amzn.cost_basis_replaceable_by("calculated"));
    assert!(!s.amzn.cost_basis_replaceable_by("provider"));

    // Manual data when UNLOCKED can be replaced by calculated (enables recalculation)
    update(&mut s.amzn, &s.db, |h| {
        h.cost_basis = Some(dec!(200));
        h.cost_basis_source = Some("manual".into());
        h.cost_basis_locked = false;
    })
    .await;
    assert!(!s.amzn.cost_basis_replaceable_by("manual"));
    assert!(s.amzn.cost_basis_replaceable_by("calculated"));
    assert!(!s.amzn.cost_basis_replaceable_by("provider"));
}

/// Sure: test/models/holding_test.rb: "set_manual_cost_basis! sets value and locks"
#[tokio::test]
async fn set_manual_cost_basis_sets_value_and_locks() {
    let mut s = setup().await;
    s.amzn
        .set_manual_cost_basis(&s.db, dec!(175.50))
        .await
        .unwrap();

    assert_eq!(Some(dec!(175.50)), s.amzn.row.cost_basis);
    assert_eq!(Some("manual".to_string()), s.amzn.row.cost_basis_source);
    assert!(s.amzn.row.cost_basis_locked);
}

/// Sure: test/models/holding_test.rb: "unlock_cost_basis! allows future updates"
#[tokio::test]
async fn unlock_cost_basis_allows_future_updates() {
    let mut s = setup().await;
    s.amzn
        .set_manual_cost_basis(&s.db, dec!(175.50))
        .await
        .unwrap();
    s.amzn.unlock_cost_basis(&s.db).await.unwrap();

    assert!(!s.amzn.row.cost_basis_locked);
    // Source remains manual but since unlocked, calculated could now overwrite
    assert!(s.amzn.cost_basis_replaceable_by("calculated"));
}

/// Sure: test/models/holding_test.rb: "set_manual_cost_basis! sets value and locks" (the lock's
/// own columns: the units held now, the figure and the time)
#[tokio::test]
async fn set_manual_cost_basis_records_the_quantity_and_figure_it_covers() {
    let mut s = setup().await;
    let qty = s.amzn.row.qty;
    s.amzn
        .set_manual_cost_basis(&s.db, dec!(175.50))
        .await
        .unwrap();

    let stored = find(&s.db, s.amzn.row.id).await;
    assert_eq!(Some(qty), stored.row.cost_basis_locked_qty);
    assert_eq!(Some(dec!(175.50)), stored.row.cost_basis_locked_unit_cost);
    assert!(stored.row.cost_basis_locked_at.is_some());
    assert!(!stored.row.cost_basis_carried);
}

/// Sure: test/models/holding_test.rb: "unlock_cost_basis! clears the quantity and figure the lock was set for"
#[tokio::test]
async fn unlock_cost_basis_clears_the_quantity_and_figure_the_lock_was_set_for() {
    let mut s = setup().await;
    s.amzn
        .set_manual_cost_basis(&s.db, dec!(150))
        .await
        .unwrap();
    let stored = find(&s.db, s.amzn.row.id).await;
    assert!(
        stored.row.cost_basis_locked_unit_cost.is_some(),
        "precondition"
    );

    s.amzn.unlock_cost_basis(&s.db).await.unwrap();

    let stored = find(&s.db, s.amzn.row.id).await;
    assert_eq!(None, stored.row.cost_basis_locked_qty);
    assert_eq!(None, stored.row.cost_basis_locked_unit_cost);
    assert_eq!(None, stored.row.cost_basis_locked_at);
}

/// Sure: test/models/holding_test.rb: "unlock_cost_basis! leaves the same security's locks in another currency"
#[tokio::test]
async fn unlock_cost_basis_leaves_the_same_securitys_locks_in_another_currency() {
    let mut s = setup().await;
    let security = s.amzn.row.security_id;
    let mut eur_lock = find(
        &s.db,
        insert_holding(
            &s.db,
            &HoldingSpec::new(
                s.account,
                security,
                days_ago(3),
                dec!(1),
                dec!(100),
                dec!(100),
                "EUR",
            ),
        )
        .await,
    )
    .await;
    eur_lock
        .set_manual_cost_basis(&s.db, dec!(90))
        .await
        .unwrap();
    let eur_carried = insert_holding(
        &s.db,
        &HoldingSpec::new(
            s.account,
            security,
            days_ago(2),
            dec!(1),
            dec!(100),
            dec!(100),
            "EUR",
        )
        .cost_basis(dec!(90), "manual")
        .carried(),
    )
    .await;
    s.amzn
        .set_manual_cost_basis(&s.db, dec!(120))
        .await
        .unwrap();

    s.amzn.unlock_cost_basis(&s.db).await.unwrap();

    assert!(
        find(&s.db, eur_lock.row.id).await.row.cost_basis_locked,
        "the EUR position's own lock was released"
    );
    let carried = find(&s.db, eur_carried).await;
    assert_eq!(
        (Some(dec!(90)), true),
        (carried.row.cost_basis, carried.row.cost_basis_locked),
        "the EUR position's carried row was cleared"
    );
}

/// Sure's lock roll-forward: unlocking a row also releases this position's earlier locks and the
/// rows carried from them, and leaves a later lock the user set, with its carried rows.
#[tokio::test]
async fn unlock_cost_basis_releases_earlier_locks_and_their_carried_rows_but_not_a_later_lock() {
    let s = setup().await;
    let security = s.amzn.row.security_id;
    let spec = |day: i64| {
        HoldingSpec::new(
            s.account,
            security,
            days_ago(day),
            dec!(1),
            dec!(100),
            dec!(100),
            "USD",
        )
    };
    let earlier = insert_holding(&s.db, &spec(5).cost_basis(dec!(80), "manual").locked()).await;
    let carried = insert_holding(&s.db, &spec(4).cost_basis(dec!(80), "manual").carried()).await;
    let later = insert_holding(&s.db, &spec(-3).cost_basis(dec!(95), "manual").locked()).await;
    let later_carried =
        insert_holding(&s.db, &spec(-4).cost_basis(dec!(95), "manual").carried()).await;
    let mut middle = find(&s.db, insert_holding(&s.db, &spec(2)).await).await;
    middle.set_manual_cost_basis(&s.db, dec!(90)).await.unwrap();

    middle.unlock_cost_basis(&s.db).await.unwrap();

    assert!(
        !find(&s.db, earlier).await.row.cost_basis_locked,
        "the earlier lock stays released"
    );
    let carried = find(&s.db, carried).await;
    assert!(!carried.row.cost_basis_locked && carried.row.cost_basis.is_none());
    assert!(
        find(&s.db, later).await.row.cost_basis_locked,
        "a later lock is the user's"
    );
    assert!(find(&s.db, later_carried).await.row.cost_basis_locked);
}

/// Sure: test/models/holding_test.rb: "cost_basis_source_label returns correct translation"
#[tokio::test]
async fn cost_basis_source_label_returns_correct_translation() {
    // The translations are the en locale's holdings.cost_basis_sources entries.
    let mut s = setup().await;
    update(&mut s.amzn, &s.db, |h| {
        h.cost_basis_source = Some("manual".into())
    })
    .await;
    assert_eq!(Some("User set"), s.amzn.cost_basis_source_label());

    update(&mut s.amzn, &s.db, |h| {
        h.cost_basis_source = Some("calculated".into())
    })
    .await;
    assert_eq!(Some("From trades"), s.amzn.cost_basis_source_label());

    update(&mut s.amzn, &s.db, |h| {
        h.cost_basis_source = Some("provider".into())
    })
    .await;
    assert_eq!(Some("From provider"), s.amzn.cost_basis_source_label());

    update(&mut s.amzn, &s.db, |h| h.cost_basis_source = None).await;
    assert_eq!(None, s.amzn.cost_basis_source_label());
}

/// Sure: test/models/holding_test.rb: "cost_basis_known? returns true only when source and positive value exist"
#[tokio::test]
async fn cost_basis_known_returns_true_only_when_source_and_positive_value_exist() {
    let mut s = setup().await;
    update(&mut s.amzn, &s.db, |h| {
        h.cost_basis = None;
        h.cost_basis_source = None;
    })
    .await;
    assert!(!s.amzn.cost_basis_known());

    update(&mut s.amzn, &s.db, |h| {
        h.cost_basis = Some(dec!(200));
        h.cost_basis_source = None;
    })
    .await;
    assert!(!s.amzn.cost_basis_known());

    update(&mut s.amzn, &s.db, |h| {
        h.cost_basis = None;
        h.cost_basis_source = Some("provider".into());
    })
    .await;
    assert!(!s.amzn.cost_basis_known());

    update(&mut s.amzn, &s.db, |h| {
        h.cost_basis = Some(dec!(0));
        h.cost_basis_source = Some("provider".into());
    })
    .await;
    assert!(!s.amzn.cost_basis_known());

    update(&mut s.amzn, &s.db, |h| {
        h.cost_basis = Some(dec!(200));
        h.cost_basis_source = Some("provider".into());
    })
    .await;
    assert!(s.amzn.cost_basis_known());
}

/// Sure: test/models/holding_test.rb: "cost_basis precision is maintained with fractional shares"
#[tokio::test]
async fn cost_basis_precision_is_maintained_with_fractional_shares() {
    // Precision and edge case tests
    let mut s = setup().await;
    update(&mut s.amzn, &s.db, |h| h.qty = dec!(0.123456)).await;
    s.amzn
        .set_manual_cost_basis(&s.db, dec!(100.123456))
        .await
        .unwrap();
    s.amzn.reload(&s.db).await.unwrap();

    assert_within(s.amzn.row.cost_basis, dec!(100.123456), dec!(0.0001));
}

/// Sure: test/models/holding_test.rb: "set_manual_cost_basis! with zero qty does not raise but saves the value"
#[tokio::test]
async fn set_manual_cost_basis_with_zero_qty_does_not_raise_but_saves_the_value() {
    let mut s = setup().await;
    update(&mut s.amzn, &s.db, |h| h.qty = dec!(0)).await;
    s.amzn
        .set_manual_cost_basis(&s.db, dec!(100))
        .await
        .unwrap();

    // Value is stored but effectively meaningless with zero qty
    assert_eq!(Some(dec!(100)), s.amzn.row.cost_basis);
    assert!(s.amzn.row.cost_basis_locked);
}

/// Sure: test/models/holding_test.rb: "cost_basis_locked prevents all sources from overwriting"
#[tokio::test]
async fn cost_basis_locked_prevents_all_sources_from_overwriting() {
    let mut s = setup().await;
    s.amzn
        .set_manual_cost_basis(&s.db, dec!(100))
        .await
        .unwrap();
    assert!(s.amzn.row.cost_basis_locked);

    // Verify all sources are blocked when locked
    assert!(!s.amzn.cost_basis_replaceable_by("provider"));
    assert!(!s.amzn.cost_basis_replaceable_by("calculated"));
    assert!(!s.amzn.cost_basis_replaceable_by("manual"));

    // Value should remain unchanged
    assert_eq!(Some(dec!(100)), s.amzn.row.cost_basis);
}

/// Sure: test/models/holding_test.rb: "unlocked manual allows only calculated to replace"
#[tokio::test]
async fn unlocked_manual_allows_only_calculated_to_replace() {
    let mut s = setup().await;
    s.amzn
        .set_manual_cost_basis(&s.db, dec!(100))
        .await
        .unwrap();
    s.amzn.unlock_cost_basis(&s.db).await.unwrap();

    assert!(!s.amzn.row.cost_basis_locked);
    assert!(s.amzn.cost_basis_replaceable_by("calculated"));
    assert!(!s.amzn.cost_basis_replaceable_by("provider"));
    assert!(!s.amzn.cost_basis_replaceable_by("manual"));
}
