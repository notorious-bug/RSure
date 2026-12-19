//! Port of test/models/account/provider_import_adapter_test.rb (the balance and holding tests),
//! provider_import_adapter_cross_provider_test.rb and provider_import_adapter_unowned_adoption_test.rb.
//! Each test keeps Sure's setup, values and assertions, in Sure's order.
//!
//! Skipped in this file: Sure tests 30 and 31 (goal pledges on coin transfers; Goals are not ported).

mod common;

use chrono::Duration;
use common::holding_helpers::*;
use feat_investments::holding::Holding as InvestmentHolding;
use kernel::models::Holding;
use provider_core::import_adapter::{FutureHoldings, ImportAdapter, ImportError, ImportHolding};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use uuid::Uuid;

/// Sure: "updates account balance"
#[tokio::test]
async fn updates_account_balance() {
    let db = fixture_db().await;
    let adapter = adapter(&db, label("depository")).await;
    let mut conn = db.acquire().await.unwrap();
    adapter
        .update_balance(&mut conn, dec!(5000.00), Some(dec!(4500.00)), now())
        .await
        .unwrap();

    let account = account(&db, label("depository")).await;
    assert_eq!(account.balance, Some(dec!(5000.00)));
    assert_eq!(account.cash_balance, Some(dec!(4500.00)));
}

/// Sure: "updates account balance without cash_balance"
#[tokio::test]
async fn updates_account_balance_without_cash_balance() {
    let db = fixture_db().await;
    let adapter = adapter(&db, label("depository")).await;
    let mut conn = db.acquire().await.unwrap();
    adapter
        .update_balance(&mut conn, dec!(3000.00), None, now())
        .await
        .unwrap();

    let account = account(&db, label("depository")).await;
    assert_eq!(account.balance, Some(dec!(3000.00)));
    assert_eq!(account.cash_balance, Some(dec!(3000.00)));
}

/// Sure: "imports holding with all parameters"
#[tokio::test]
async fn imports_holding_with_all_parameters() {
    let db = fixture_db().await;
    let investment = investment_account(&db).await;
    let mut adapter = ImportAdapter::new(investment.clone());
    let aapl = label("aapl");
    // Fixtures use today and 1.day.ago.
    let holding_date = days_ago(2);

    let before = holding_count(&db, investment.id, aapl).await;
    let holding = import(
        &db,
        &mut adapter,
        ImportHolding {
            price: Some(dec!(150.00)),
            ..holding_args(aapl, dec!(10.5), dec!(1575.00), holding_date)
        },
    )
    .await;

    assert_eq!(holding_count(&db, investment.id, aapl).await, before + 1);
    assert_eq!(holding.security_id, aapl);
    assert_eq!(holding.qty, dec!(10.5));
    assert_eq!(holding.amount, dec!(1575.00));
    assert_eq!(holding.price, dec!(150.00));
    assert_eq!(holding.date, holding_date);
}

/// Sure: "raises error when security is missing for holding import"
///
/// RSure's `security_id` is a `Uuid`, so a nil security cannot be passed; the closest case is a
/// security id that matches no row, which is refused with the same message.
#[tokio::test]
async fn raises_error_when_security_is_missing_for_holding_import() {
    let db = fixture_db().await;
    let mut adapter = adapter(&db, label("investment")).await;
    let args = ImportHolding {
        price: Some(dec!(100)),
        ..holding_args(Uuid::nil(), dec!(10), dec!(1000), today())
    };

    let error = try_import(&db, &mut adapter, args).await.unwrap_err();
    assert!(matches!(&error, ImportError::Invalid(message) if message == "security is required"));
}

/// Sure: "stores account_provider_id when importing holding"
#[tokio::test]
async fn stores_account_provider_id_when_importing_holding() {
    let db = fixture_db().await;
    let investment = investment_account(&db).await;
    let mut adapter = ImportAdapter::new(investment.clone());
    let aapl = label("aapl");
    let account_provider = create_account_provider(&db, investment.id, "PlaidAccount").await;

    let holding = import(
        &db,
        &mut adapter,
        ImportHolding {
            price: Some(dec!(150)),
            account_provider_id: Some(account_provider),
            ..holding_args(aapl, dec!(10), dec!(1500), days_ago(10))
        },
    )
    .await;

    assert_eq!(holding.account_provider_id, Some(account_provider));
}

/// Sure: "keeps same-day holdings of one ticker listed on two exchanges apart"
#[tokio::test]
async fn keeps_same_day_holdings_of_one_ticker_listed_on_two_exchanges_apart() {
    let db = fixture_db().await;
    let (account, mut adapter, account_provider) = provider_holding_setup(&db).await;
    let nyse = security(&db, "DUAL", "Dual Holdings Inc", Some("XNYS")).await;
    let paris = security(&db, "DUAL", "Duale SA", Some("XPAR")).await;

    for security in [&nyse, &paris] {
        import(
            &db,
            &mut adapter,
            ImportHolding {
                price: Some(dec!(100)),
                external_id: Some(format!(
                    "lot_{}",
                    security.exchange_operating_mic.as_deref().unwrap()
                )),
                account_provider_id: Some(account_provider),
                ..holding_args(security.id, dec!(10), dec!(1000), today())
            },
        )
        .await;
    }

    let mut today_pairs: Vec<(Uuid, Option<Uuid>)> =
        holdings_on(&db, account.id, today(), &[nyse.id, paris.id])
            .await
            .iter()
            .map(|h| (h.security_id, h.provider_security_id))
            .collect();
    today_pairs.sort();
    let mut expected = vec![(nyse.id, Some(nyse.id)), (paris.id, Some(paris.id))];
    expected.sort();
    assert_eq!(today_pairs, expected);
}

/// Sure: "a ticker without an exchange does not take over one of two listings held"
#[tokio::test]
async fn a_ticker_without_an_exchange_does_not_take_over_one_of_two_listings_held() {
    let db = fixture_db().await;
    let (account, mut adapter, account_provider) = provider_holding_setup(&db).await;
    let nyse = security(&db, "DUAL", "Dual Holdings Inc", Some("XNYS")).await;
    let paris = security(&db, "DUAL", "Duale SA", Some("XPAR")).await;
    let bare = security(&db, "DUAL", "Dual", None).await;

    for (security, qty) in [(&nyse, 10), (&paris, 10), (&bare, 5)] {
        import(
            &db,
            &mut adapter,
            ImportHolding {
                price: Some(dec!(100)),
                external_id: Some(format!("lot_{}", security.id)),
                account_provider_id: Some(account_provider),
                ..holding_args(
                    security.id,
                    Decimal::from(qty),
                    Decimal::from(qty * 100),
                    today(),
                )
            },
        )
        .await;
    }

    let mut qtys: Vec<Decimal> = holdings_on(&db, account.id, today(), &[nyse.id, paris.id])
        .await
        .iter()
        .map(|h| h.qty)
        .collect();
    qtys.sort();
    assert_eq!(qtys, vec![dec!(10), dec!(10)]);
}

/// Sure: "a ticker without an exchange does not take over one of two listings stored without an id"
#[tokio::test]
async fn a_ticker_without_an_exchange_does_not_take_over_one_of_two_listings_stored_without_an_id()
{
    let db = fixture_db().await;
    let (account, mut adapter, account_provider) = provider_holding_setup(&db).await;
    let nyse = security(&db, "DUAL", "Dual Holdings Inc", Some("XNYS")).await;
    let paris = security(&db, "DUAL", "Duale SA", Some("XPAR")).await;
    let bare = security(&db, "DUAL", "Dual", None).await;

    for (security, qty, external_id) in [
        (&nyse, 10, None),
        (&paris, 10, None),
        (&bare, 5, Some("lot_bare")),
    ] {
        import(
            &db,
            &mut adapter,
            ImportHolding {
                price: Some(dec!(100)),
                external_id: external_id.map(str::to_string),
                account_provider_id: Some(account_provider),
                ..holding_args(
                    security.id,
                    Decimal::from(qty),
                    Decimal::from(qty * 100),
                    today(),
                )
            },
        )
        .await;
    }

    let mut pairs: Vec<(Uuid, i64)> =
        holdings_by_provider_security(&db, account.id, today(), &[nyse.id, paris.id, bare.id])
            .await
            .iter()
            .map(|h| {
                (
                    h.provider_security_id.unwrap(),
                    h.qty.trunc().try_into().unwrap(),
                )
            })
            .collect();
    pairs.sort();
    let mut expected = vec![(bare.id, 5), (nyse.id, 10), (paris.id, 10)];
    expected.sort();
    assert_eq!(pairs, expected);
}

/// Sure: "a listing does not claim one of two rows stored without an id or an exchange"
/// (Two rows can share a provider security once one was remapped to another.)
#[tokio::test]
async fn a_listing_does_not_claim_one_of_two_rows_stored_without_an_id_or_an_exchange() {
    let db = fixture_db().await;
    let (account, mut adapter, account_provider) = provider_holding_setup(&db).await;
    let blank = security(&db, "TWOB", "Two Blank", None).await;
    let listed = security(&db, "TWOB", "Two Blank", Some("XNAS")).await;
    let remapped = security(&db, "TWOR", "Remapped", None).await;
    let mut rows = Vec::new();
    for target in [blank.id, remapped.id] {
        let mut new = NewHolding::new(account.id, target, today(), dec!(10));
        new.provider_security_id = Some(blank.id);
        new.account_provider_id = Some(account_provider);
        rows.push(new.insert(&db).await);
    }

    import(
        &db,
        &mut adapter,
        ImportHolding {
            price: Some(dec!(100)),
            external_id: Some("lot_listed".into()),
            account_provider_id: Some(account_provider),
            ..holding_args(listed.id, dec!(7), dec!(700), today())
        },
    )
    .await;

    for row in rows {
        assert_eq!(holding(&db, row).await.external_id, None);
    }
    let sevens: Vec<Decimal> =
        sqlx::query_scalar("SELECT qty FROM holdings WHERE external_id = 'lot_listed'")
            .fetch_all(&*db)
            .await
            .unwrap();
    assert_eq!(sevens, vec![dec!(7)]);
}

/// Sure: "a listing does not claim one of two rows stored without an id on its exchange"
#[tokio::test]
async fn a_listing_does_not_claim_one_of_two_rows_stored_without_an_id_on_its_exchange() {
    let db = fixture_db().await;
    let (account, mut adapter, account_provider) = provider_holding_setup(&db).await;
    // A provider security stored under the venue's legacy code, and the canonical listing.
    let mut listed = security(&db, "TWOL", "Two Listed", Some("XWAR")).await;
    set_mic(&db, &mut listed, "WAR").await;
    let incoming = security(&db, "TWOL", "Two Listed", Some("XWAR")).await;
    let remapped = security(&db, "TWOR2", "Remapped", None).await;
    let mut rows = Vec::new();
    for target in [listed.id, remapped.id] {
        let mut new = NewHolding::new(account.id, target, today(), dec!(10));
        new.provider_security_id = Some(listed.id);
        new.account_provider_id = Some(account_provider);
        rows.push(new.insert(&db).await);
    }

    import(
        &db,
        &mut adapter,
        ImportHolding {
            price: Some(dec!(100)),
            external_id: Some("lot_incoming".into()),
            account_provider_id: Some(account_provider),
            ..holding_args(incoming.id, dec!(7), dec!(700), today())
        },
    )
    .await;

    for row in rows {
        assert_eq!(holding(&db, row).await.external_id, None);
    }
    let sevens: Vec<Decimal> =
        sqlx::query_scalar("SELECT qty FROM holdings WHERE external_id = 'lot_incoming'")
            .fetch_all(&*db)
            .await
            .unwrap();
    assert_eq!(sevens, vec![dec!(7)]);
}

/// Sure: "a listing on another exchange keeps a same-ticker row stored without an id apart"
#[tokio::test]
async fn a_listing_on_another_exchange_keeps_a_same_ticker_row_stored_without_an_id_apart() {
    let db = fixture_db().await;
    let (account, mut adapter, account_provider) = provider_holding_setup(&db).await;
    let nyse = security(&db, "DUAL", "Dual Holdings Inc", Some("XNYS")).await;
    let paris = security(&db, "DUAL", "Duale SA", Some("XPAR")).await;

    for (security, qty, external_id) in [(&nyse, 10, None), (&paris, 7, Some("lot_paris"))] {
        import(
            &db,
            &mut adapter,
            ImportHolding {
                price: Some(dec!(100)),
                external_id: external_id.map(str::to_string),
                account_provider_id: Some(account_provider),
                ..holding_args(
                    security.id,
                    Decimal::from(qty),
                    Decimal::from(qty * 100),
                    today(),
                )
            },
        )
        .await;
    }

    let mut rows: Vec<(Uuid, Decimal, Option<String>)> =
        holdings_by_provider_security(&db, account.id, today(), &[nyse.id, paris.id])
            .await
            .iter()
            .map(|h| {
                (
                    h.provider_security_id.unwrap(),
                    h.qty,
                    h.external_id.clone(),
                )
            })
            .collect();
    rows.sort_by_key(|row| row.0);
    let mut expected = vec![
        (nyse.id, dec!(10), None),
        (paris.id, dec!(7), Some("lot_paris".to_string())),
    ];
    expected.sort_by_key(|row| row.0);
    assert_eq!(rows, expected);
}

/// Sure: "matches a same-day holding stored without an id under a lower-case legacy exchange code"
#[tokio::test]
async fn matches_a_same_day_holding_stored_without_an_id_under_a_lower_case_legacy_exchange_code() {
    let db = fixture_db().await;
    let (account, mut adapter, account_provider) = provider_holding_setup(&db).await;
    let mut legacy = security(&db, "WLEG", "Warsaw Legacy", Some("XWAR")).await;
    set_mic(&db, &mut legacy, "war").await;
    let canonical = security(&db, "WLEG", "Warsaw Legacy", Some("XWAR")).await;

    for (security, external_id) in [(&legacy, None), (&canonical, Some("lot_canonical"))] {
        import(
            &db,
            &mut adapter,
            ImportHolding {
                price: Some(dec!(100)),
                currency: "PLN".into(),
                external_id: external_id.map(str::to_string),
                account_provider_id: Some(account_provider),
                ..holding_args(security.id, dec!(10), dec!(1000), today())
            },
        )
        .await;
    }

    let externals: Vec<Option<String>> =
        holdings_by_provider_security(&db, account.id, today(), &[legacy.id, canonical.id])
            .await
            .iter()
            .map(|h| h.external_id.clone())
            .collect();
    assert_eq!(externals, vec![Some("lot_canonical".to_string())]);
}

/// Sure: "matches a same-day holding stored with a blank id"
#[tokio::test]
async fn matches_a_same_day_holding_stored_with_a_blank_id() {
    let db = fixture_db().await;
    let (account, mut adapter, account_provider) = provider_holding_setup(&db).await;
    let bare = security(&db, "BLNK", "Blank Id Fund", None).await;
    let listed = security(&db, "BLNK", "Blank Id Fund", Some("XNAS")).await;

    for (security, external_id) in [(&bare, ""), (&listed, "lot_listed")] {
        import(
            &db,
            &mut adapter,
            ImportHolding {
                price: Some(dec!(100)),
                external_id: Some(external_id.to_string()),
                account_provider_id: Some(account_provider),
                ..holding_args(security.id, dec!(10), dec!(1000), today())
            },
        )
        .await;
    }

    let externals: Vec<Option<String>> =
        holdings_by_provider_security(&db, account.id, today(), &[bare.id, listed.id])
            .await
            .iter()
            .map(|h| h.external_id.clone())
            .collect();
    assert_eq!(externals, vec![Some("lot_listed".to_string())]);
}

/// Sure: "matches a same-day holding stored without an id whose provider security has a blank exchange"
#[tokio::test]
async fn matches_a_same_day_holding_stored_without_an_id_whose_provider_security_has_a_blank_exchange()
 {
    let db = fixture_db().await;
    let (account, mut adapter, account_provider) = provider_holding_setup(&db).await;
    let mut blank = security(&db, "SAMEB", "Same Fund", None).await;
    set_mic(&db, &mut blank, "").await;
    let listed = security(&db, "SAMEB", "Same Fund", Some("XNAS")).await;

    for (security, external_id) in [(&blank, None), (&listed, Some("lot_listed"))] {
        import(
            &db,
            &mut adapter,
            ImportHolding {
                price: Some(dec!(100)),
                external_id: external_id.map(str::to_string),
                account_provider_id: Some(account_provider),
                ..holding_args(security.id, dec!(10), dec!(1000), today())
            },
        )
        .await;
    }

    let externals: Vec<Option<String>> =
        holdings_by_provider_security(&db, account.id, today(), &[blank.id, listed.id])
            .await
            .iter()
            .map(|h| h.external_id.clone())
            .collect();
    assert_eq!(externals, vec![Some("lot_listed".to_string())]);
}

/// Sure: "a listing without an exchange keeps a same-ticker position on another exchange apart"
/// (External ids are unique per account, so a row with an id of its own is another position.)
#[tokio::test]
async fn a_listing_without_an_exchange_keeps_a_same_ticker_position_on_another_exchange_apart() {
    let db = fixture_db().await;
    let (account, mut adapter, account_provider) = provider_holding_setup(&db).await;
    let bare = security(&db, "DUAL", "Dual Holdings Inc", None).await;
    let paris = security(&db, "DUAL", "Duale SA", Some("XPAR")).await;

    for (security, qty, external_id) in [(&bare, 10, "lot_nyse"), (&paris, 7, "lot_paris")] {
        import(
            &db,
            &mut adapter,
            ImportHolding {
                price: Some(dec!(100)),
                external_id: Some(external_id.to_string()),
                account_provider_id: Some(account_provider),
                ..holding_args(
                    security.id,
                    Decimal::from(qty),
                    Decimal::from(qty * 100),
                    today(),
                )
            },
        )
        .await;
    }

    let mut rows: Vec<(Uuid, Decimal, Option<String>)> =
        holdings_by_provider_security(&db, account.id, today(), &[bare.id, paris.id])
            .await
            .iter()
            .map(|h| {
                (
                    h.provider_security_id.unwrap(),
                    h.qty,
                    h.external_id.clone(),
                )
            })
            .collect();
    rows.sort_by_key(|row| row.0);
    let mut expected = vec![
        (bare.id, dec!(10), Some("lot_nyse".to_string())),
        (paris.id, dec!(7), Some("lot_paris".to_string())),
    ];
    expected.sort_by_key(|row| row.0);
    assert_eq!(rows, expected);
}

/// Sure: "a position without an exchange stays apart from a same-ticker listing held with an id"
#[tokio::test]
async fn a_position_without_an_exchange_stays_apart_from_a_same_ticker_listing_held_with_an_id() {
    let db = fixture_db().await;
    let (account, mut adapter, account_provider) = provider_holding_setup(&db).await;
    let paris = security(&db, "DUAL", "Duale SA", Some("XPAR")).await;
    let bare = security(&db, "DUAL", "Dual Holdings Inc", None).await;

    for (security, qty, external_id) in [(&paris, 7, "lot_paris"), (&bare, 10, "lot_nyse")] {
        import(
            &db,
            &mut adapter,
            ImportHolding {
                price: Some(dec!(100)),
                external_id: Some(external_id.to_string()),
                account_provider_id: Some(account_provider),
                ..holding_args(
                    security.id,
                    Decimal::from(qty),
                    Decimal::from(qty * 100),
                    today(),
                )
            },
        )
        .await;
    }

    let mut rows: Vec<(Uuid, Decimal, Option<String>)> =
        holdings_by_provider_security(&db, account.id, today(), &[bare.id, paris.id])
            .await
            .iter()
            .map(|h| {
                (
                    h.provider_security_id.unwrap(),
                    h.qty,
                    h.external_id.clone(),
                )
            })
            .collect();
    rows.sort_by_key(|row| row.0);
    let mut expected = vec![
        (bare.id, dec!(10), Some("lot_nyse".to_string())),
        (paris.id, dec!(7), Some("lot_paris".to_string())),
    ];
    expected.sort_by_key(|row| row.0);
    assert_eq!(rows, expected);
}

/// Sure: "a holding another provider already has today leaves the account saveable"
#[tokio::test]
async fn a_holding_another_provider_already_has_today_leaves_the_account_saveable() {
    let db = fixture_db().await;
    let (account, mut adapter, account_provider) = provider_holding_setup(&db).await;
    let other_provider = create_account_provider(&db, account.id, "SnaptradeAccount").await;
    let security = security(&db, "XPRV", "Cross Provider Fund", None).await;

    for (provider, external_id) in [(account_provider, "lot_a"), (other_provider, "lot_b")] {
        import(
            &db,
            &mut adapter,
            ImportHolding {
                price: Some(dec!(100)),
                external_id: Some(external_id.to_string()),
                account_provider_id: Some(provider),
                ..holding_args(security.id, dec!(10), dec!(1000), today())
            },
        )
        .await;
    }

    touch_account(&db, account.id).await;
    assert_eq!(
        holding_count_on(&db, account.id, security.id, today()).await,
        1
    );
}

async fn holding_count_on(
    db: &kernel::db::Db,
    account_id: Uuid,
    security_id: Uuid,
    date: chrono::NaiveDate,
) -> i64 {
    sqlx::query_scalar(
        "SELECT COUNT(*) FROM holdings WHERE account_id = $1 AND security_id = $2 AND date = $3",
    )
    .bind(account_id)
    .bind(security_id)
    .bind(date)
    .fetch_one(db)
    .await
    .unwrap()
}

/// Sure: "a provider row that collides with a calculated row leaves the account saveable"
#[tokio::test]
async fn a_provider_row_that_collides_with_a_calculated_row_leaves_the_account_saveable() {
    let db = fixture_db().await;
    let (account, mut adapter, account_provider) = provider_holding_setup(&db).await;
    let security = security(&db, "CLSH", "Collision Fund", None).await;
    NewHolding {
        qty: dec!(3),
        amount: dec!(300),
        ..NewHolding::new(account.id, security.id, today(), dec!(3))
    }
    .insert(&db)
    .await;

    let holding = import(
        &db,
        &mut adapter,
        ImportHolding {
            price: Some(dec!(100)),
            external_id: Some("lot_collision".into()),
            account_provider_id: Some(account_provider),
            ..holding_args(security.id, dec!(10), dec!(1000), today())
        },
    )
    .await;

    let stored = holding_row(&db, holding.id).await;
    assert_eq!(
        (stored.account_provider_id, stored.qty),
        (Some(account_provider), dec!(10))
    );
    touch_account(&db, account.id).await;
    assert_eq!(
        holding_count_on(&db, account.id, security.id, today()).await,
        1
    );
}

async fn holding_row(db: &kernel::db::Db, id: Uuid) -> Holding {
    holding(db, id).await
}

/// Sure: "a holding that fails validation leaves the account saveable"
#[tokio::test]
async fn a_holding_that_fails_validation_leaves_the_account_saveable() {
    let db = fixture_db().await;
    let (account, mut adapter, account_provider) = provider_holding_setup(&db).await;
    let security = security(&db, "SHRT", "Short Position Fund", None).await;

    let result = try_import(
        &db,
        &mut adapter,
        ImportHolding {
            price: Some(dec!(100)),
            external_id: Some("lot_short".into()),
            source: "simplefin".into(),
            account_provider_id: Some(account_provider),
            ..holding_args(security.id, dec!(-5), dec!(-500), today())
        },
    )
    .await;
    assert!(matches!(result, Err(ImportError::Invalid(_))));

    touch_account(&db, account.id).await;
    assert_eq!(holding_count(&db, account.id, security.id).await, 0);
}

/// Sure: "matches a same-day holding stored without an id whose ticker resolved without an exchange"
#[tokio::test]
async fn matches_a_same_day_holding_stored_without_an_id_whose_ticker_resolved_without_an_exchange()
{
    let db = fixture_db().await;
    let (account, mut adapter, account_provider) = provider_holding_setup(&db).await;
    let bare = security(&db, "SAME", "Same Fund", None).await;
    let listed = security(&db, "SAME", "Same Fund", Some("XNAS")).await;

    for (security, external_id) in [(&bare, None), (&listed, Some("lot_listed"))] {
        import(
            &db,
            &mut adapter,
            ImportHolding {
                price: Some(dec!(100)),
                external_id: external_id.map(str::to_string),
                account_provider_id: Some(account_provider),
                ..holding_args(security.id, dec!(10), dec!(1000), today())
            },
        )
        .await;
    }

    let externals: Vec<Option<String>> =
        holdings_by_provider_security(&db, account.id, today(), &[bare.id, listed.id])
            .await
            .iter()
            .map(|h| h.external_id.clone())
            .collect();
    assert_eq!(externals, vec![Some("lot_listed".to_string())]);
}

/// Sure: "carries a remapped security forward to the next day's holding"
#[tokio::test]
async fn carries_a_remapped_security_forward_to_the_next_days_holding() {
    let db = fixture_db().await;
    let (account, mut adapter, account_provider) = provider_holding_setup(&db).await;
    let reported = security(&db, "RPTD", "Reported Fund", None).await;
    let chosen = security(&db, "CHSN", "Chosen Fund", None).await;
    let first_day = days_ago(20);

    let first = import_daily_holding(
        &db,
        &mut adapter,
        account_provider,
        reported.id,
        first_day,
        None,
    )
    .await;
    remap(&db, first, chosen.id).await;
    let next_day = import_daily_holding(
        &db,
        &mut adapter,
        account_provider,
        reported.id,
        first_day + Duration::days(1),
        None,
    )
    .await;

    assert_eq!(next_day.security_id, chosen.id);
    assert_eq!(next_day.provider_security_id, Some(reported.id));
    assert!(next_day.security_locked);
    assert_eq!(holding_count(&db, account.id, chosen.id).await, 2);
}

/// `holding.remap_security!(chosen)`, on the row the import returned. Returns the row as stored
/// afterwards, as Sure's in-place update leaves the object.
async fn remap(db: &kernel::db::Db, row: Holding, new_security: Uuid) -> Holding {
    let mut holding = InvestmentHolding::from_row(row.clone());
    holding.remap_security(db, new_security).await.unwrap();
    holding_row(db, row.id).await
}

/// Sure: "carries a locked cost basis forward to the next day's holding"
#[tokio::test]
async fn carries_a_locked_cost_basis_forward_to_the_next_days_holding() {
    let db = fixture_db().await;
    let (_account, mut adapter, account_provider) = provider_holding_setup(&db).await;
    let security = security(&db, "LCKD", "Locked Basis Fund", None).await;
    let first_day = days_ago(20);

    let first = import_daily_holding(
        &db,
        &mut adapter,
        account_provider,
        security.id,
        first_day,
        None,
    )
    .await;
    set_manual_cost_basis(&db, first, dec!(42)).await;
    let next_day = import_daily_holding(
        &db,
        &mut adapter,
        account_provider,
        security.id,
        first_day + Duration::days(1),
        Some(dec!(10)),
    )
    .await;

    assert_eq!(next_day.cost_basis, Some(dec!(42)));
    assert_eq!(next_day.cost_basis_source.as_deref(), Some("manual"));
    assert!(next_day.cost_basis_locked);
    assert!(
        next_day.cost_basis_carried,
        "a copy of the user's lock, not a lock of their own"
    );
}

/// `holding.set_manual_cost_basis!(value)`, on the row the import returned. Returns the stored row.
async fn set_manual_cost_basis(db: &kernel::db::Db, row: Holding, value: Decimal) -> Holding {
    let mut holding = InvestmentHolding::from_row(row.clone());
    holding.set_manual_cost_basis(db, value).await.unwrap();
    holding_row(db, row.id).await
}

/// `holding.unlock_cost_basis!`, on the row the import returned. Returns the stored row.
async fn unlock_cost_basis(db: &kernel::db::Db, row: Holding) -> Holding {
    let mut holding = InvestmentHolding::from_row(row.clone());
    holding.unlock_cost_basis(db).await.unwrap();
    holding_row(db, row.id).await
}

/// Sure: "does not revive a correction the user has since undone"
#[tokio::test]
async fn does_not_revive_a_correction_the_user_has_since_undone() {
    let db = fixture_db().await;
    let (_account, mut adapter, account_provider) = provider_holding_setup(&db).await;
    let security = security(&db, "UNDO", "Unlocked Basis Fund", None).await;
    let first_day = days_ago(20);

    let first = import_daily_holding(
        &db,
        &mut adapter,
        account_provider,
        security.id,
        first_day,
        None,
    )
    .await;
    set_manual_cost_basis(&db, first, dec!(42)).await;
    let second = import_daily_holding(
        &db,
        &mut adapter,
        account_provider,
        security.id,
        first_day + Duration::days(1),
        None,
    )
    .await;
    unlock_cost_basis(&db, second).await;
    let third = import_daily_holding(
        &db,
        &mut adapter,
        account_provider,
        security.id,
        first_day + Duration::days(2),
        Some(dec!(10)),
    )
    .await;

    assert_eq!(third.cost_basis, Some(dec!(10)));
    assert_eq!(third.cost_basis_source.as_deref(), Some("provider"));
    assert!(!third.cost_basis_locked);
}

/// Sure: "a second same-day import of a remapped position's provider row updates today's row"
#[tokio::test]
async fn a_second_same_day_import_of_a_remapped_positions_provider_row_updates_todays_row() {
    let db = fixture_db().await;
    let (account, mut adapter, account_provider) = provider_holding_setup(&db).await;
    let original = security(&db, "DUPE", "Provider Row", None).await;
    let chosen = security(&db, "DUPE", "Chosen Row", Some("XNYS")).await;
    let yesterday = today() - Duration::days(1);

    let first = import_holding_without_external_id(
        &db,
        &mut adapter,
        account_provider,
        original.id,
        yesterday,
        dec!(10),
        None,
    )
    .await;
    remap(&db, first, chosen.id).await;
    import_holding_without_external_id(
        &db,
        &mut adapter,
        account_provider,
        original.id,
        today(),
        dec!(10),
        None,
    )
    .await;
    import_holding_without_external_id(
        &db,
        &mut adapter,
        account_provider,
        original.id,
        today(),
        dec!(12),
        None,
    )
    .await;

    let todays: Vec<Holding> = sqlx::query_as(
        "SELECT * FROM holdings WHERE account_id = $1 AND date = $2 AND currency = 'USD' AND security_id = ANY($3)",
    )
    .bind(account.id)
    .bind(today())
    .bind([original.id, chosen.id])
    .fetch_all(&*db)
    .await
    .unwrap();
    assert_eq!(
        todays.iter().map(|h| h.security_id).collect::<Vec<_>>(),
        vec![chosen.id]
    );
    assert_eq!(todays[0].qty, dec!(12));
}

/// Sure: "a remapped position's chosen row carries the lock and the original provider row forward"
#[tokio::test]
async fn a_remapped_positions_chosen_row_carries_the_lock_and_the_original_provider_row_forward() {
    let db = fixture_db().await;
    let (account, mut adapter, account_provider) = provider_holding_setup(&db).await;
    let original = security(&db, "PICK", "Provider Row", None).await;
    let chosen = security(&db, "PICK", "Chosen Row", Some("XNYS")).await;
    let yesterday = today() - Duration::days(1);

    let earlier = import_holding_without_external_id(
        &db,
        &mut adapter,
        account_provider,
        original.id,
        yesterday,
        dec!(10),
        None,
    )
    .await;
    let earlier = remap(&db, earlier, chosen.id).await;
    set_manual_cost_basis(&db, earlier, dec!(42)).await;

    let today_row = import_holding_without_external_id(
        &db,
        &mut adapter,
        account_provider,
        chosen.id,
        today(),
        dec!(10),
        Some(dec!(10)),
    )
    .await;

    assert_eq!(today_row.security_id, chosen.id);
    assert!(today_row.security_locked);
    assert_eq!(today_row.provider_security_id, Some(original.id));
    assert_eq!(today_row.cost_basis, Some(dec!(42)));
    assert!(today_row.cost_basis_locked);
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM holdings WHERE account_id = $1 AND date = $2 AND security_id = ANY($3)",
    )
    .bind(account.id)
    .bind(today())
    .bind([original.id, chosen.id])
    .fetch_one(&*db)
    .await
    .unwrap();
    assert_eq!(count, 1);
}

/// Sure: "a chained remap carries forward the row the provider security came from"
///
/// The user moved the provider's A onto B, and the provider's B onto C. An incoming B matches
/// yesterday's B->C row by provider security and the A->B row as a correction locked to B. The
/// provider-security match is the position B came from, so it wins.
#[tokio::test]
async fn a_chained_remap_carries_forward_the_row_the_provider_security_came_from() {
    let db = fixture_db().await;
    let (account, mut adapter, account_provider) = provider_holding_setup(&db).await;
    let first = security(&db, "CHNA", "Provider A", None).await;
    let middle = security(&db, "CHNB", "Provider B, chosen for A", None).await;
    let last = security(&db, "CHNC", "Chosen for B", None).await;
    let yesterday = today() - Duration::days(1);
    NewHolding {
        id: Some(Uuid::parse_str("00000000-0000-4000-8000-000000000001").unwrap()),
        provider_security_id: Some(first.id),
        account_provider_id: Some(account_provider),
        security_locked: true,
        cost_basis: Some(dec!(11)),
        cost_basis_locked: true,
        date: yesterday,
        qty: dec!(1),
        price: dec!(10),
        amount: dec!(10),
        ..NewHolding::new(account.id, middle.id, yesterday, dec!(1))
    }
    .insert(&db)
    .await;
    NewHolding {
        id: Some(Uuid::parse_str("ffffffff-ffff-4fff-bfff-ffffffffffff").unwrap()),
        provider_security_id: Some(middle.id),
        account_provider_id: Some(account_provider),
        security_locked: true,
        cost_basis: Some(dec!(22)),
        cost_basis_locked: true,
        qty: dec!(2),
        price: dec!(10),
        amount: dec!(20),
        ..NewHolding::new(account.id, last.id, yesterday, dec!(2))
    }
    .insert(&db)
    .await;

    let today_row = import_holding_without_external_id(
        &db,
        &mut adapter,
        account_provider,
        middle.id,
        today(),
        dec!(10),
        None,
    )
    .await;

    assert_eq!(today_row.security_id, last.id);
    assert_eq!(today_row.provider_security_id, Some(middle.id));
    assert_eq!(today_row.cost_basis, Some(dec!(22)));
}

/// Sure: "another provider's same-day row with that provider security is not claimed"
#[tokio::test]
async fn another_providers_same_day_row_with_that_provider_security_is_not_claimed() {
    let db = fixture_db().await;
    let (account, mut adapter, account_provider) = provider_holding_setup(&db).await;
    let other_provider = create_account_provider(&db, account.id, "SnaptradeAccount").await;
    let original = security(&db, "MINE", "Provider Row", None).await;
    let chosen = security(&db, "MINE", "Chosen Row", Some("XNYS")).await;
    let others_id = NewHolding {
        provider_security_id: Some(original.id),
        account_provider_id: Some(other_provider),
        security_locked: true,
        qty: dec!(5),
        price: dec!(100),
        amount: dec!(500),
        ..NewHolding::new(account.id, chosen.id, today(), dec!(5))
    }
    .insert(&db)
    .await;

    let ours = import_holding_without_external_id(
        &db,
        &mut adapter,
        account_provider,
        original.id,
        today(),
        dec!(10),
        None,
    )
    .await;

    assert_ne!(others_id, ours.id);
    assert_eq!(ours.security_id, original.id);
    assert_eq!(ours.account_provider_id, Some(account_provider));
    let others = holding(&db, others_id).await;
    assert_eq!(others.qty, dec!(5));
    assert_eq!(others.account_provider_id, Some(other_provider));
}

/// Sure: "an unlocked earlier row on the chosen security is not treated as a correction"
#[tokio::test]
async fn an_unlocked_earlier_row_on_the_chosen_security_is_not_treated_as_a_correction() {
    let db = fixture_db().await;
    let (account, mut adapter, account_provider) = provider_holding_setup(&db).await;
    let original = security(&db, "OPEN", "Provider Row", None).await;
    let chosen = security(&db, "OPEN", "Chosen Row", Some("XNYS")).await;
    NewHolding {
        provider_security_id: Some(original.id),
        account_provider_id: Some(account_provider),
        security_locked: false,
        date: today() - Duration::days(1),
        qty: dec!(10),
        price: dec!(100),
        amount: dec!(1000),
        cost_basis: Some(dec!(42)),
        cost_basis_source: Some("manual"),
        cost_basis_locked: true,
        ..NewHolding::new(account.id, chosen.id, today() - Duration::days(1), dec!(10))
    }
    .insert(&db)
    .await;

    let today_row = import_holding_without_external_id(
        &db,
        &mut adapter,
        account_provider,
        chosen.id,
        today(),
        dec!(10),
        Some(dec!(10)),
    )
    .await;

    assert!(!today_row.security_locked);
    assert_eq!(today_row.provider_security_id, Some(chosen.id));
    assert_eq!(today_row.cost_basis, Some(dec!(10)));
    assert_eq!(today_row.cost_basis_source.as_deref(), Some("provider"));
    assert!(!today_row.cost_basis_locked);
}

/// Sure: "does not delete future holdings when can_delete_holdings? returns false"
///
/// A PlaidAccount link is one whose provider does not allow deleting holdings.
#[tokio::test]
async fn does_not_delete_future_holdings_when_can_delete_holdings_returns_false() {
    let db = fixture_db().await;
    let investment = investment_account(&db).await;
    let mut adapter = ImportAdapter::new(investment.clone());
    let aapl = label("aapl");
    create_account_provider(&db, investment.id, "PlaidAccount").await;

    let future = NewHolding {
        qty: dec!(5),
        amount: dec!(750),
        price: dec!(150),
        ..NewHolding::new(investment.id, aapl, today() + Duration::days(30), dec!(5))
    }
    .insert(&db)
    .await;

    try_import(
        &db,
        &mut adapter,
        ImportHolding {
            price: Some(dec!(150)),
            future_holdings: FutureHoldings::Delete,
            ..holding_args(aapl, dec!(10), dec!(1500), today())
        },
    )
    .await
    .unwrap();

    assert!(holding_exists(&db, future).await);
}

/// Sure: "deletes only holdings from same provider when account_provider_id is provided"
#[tokio::test]
async fn deletes_only_holdings_from_same_provider_when_account_provider_id_is_provided() {
    let db = fixture_db().await;
    let investment = investment_account(&db).await;
    let mut adapter = ImportAdapter::new(investment.clone());
    let aapl = label("aapl");
    // A link whose provider allows deleting holdings (Trade Republic).
    let provider = create_account_provider(&db, investment.id, "TradeRepublicAccount").await;

    let with_provider = NewHolding {
        qty: dec!(5),
        amount: dec!(750),
        price: dec!(150),
        account_provider_id: Some(provider),
        ..NewHolding::new(investment.id, aapl, today() + Duration::days(120), dec!(5))
    }
    .insert(&db)
    .await;
    let without_provider = NewHolding {
        qty: dec!(3),
        amount: dec!(450),
        price: dec!(150),
        ..NewHolding::new(investment.id, aapl, today() + Duration::days(2), dec!(3))
    }
    .insert(&db)
    .await;

    try_import(
        &db,
        &mut adapter,
        ImportHolding {
            price: Some(dec!(150)),
            account_provider_id: Some(provider),
            future_holdings: FutureHoldings::Delete,
            ..holding_args(aapl, dec!(10), dec!(1500), days_ago(10))
        },
    )
    .await
    .unwrap();

    assert!(!holding_exists(&db, with_provider).await);
    assert!(holding_exists(&db, without_provider).await);
}

/// Sure: "deletes all future holdings when account_provider_id is not provided and can_delete_holdings? returns true"
#[tokio::test]
async fn deletes_all_future_holdings_when_account_provider_id_is_not_provided_and_can_delete_holdings_returns_true()
 {
    let db = fixture_db().await;
    let investment = investment_account(&db).await;
    let mut adapter = ImportAdapter::new(investment.clone());
    let aapl = label("aapl");

    let future_1 = NewHolding {
        qty: dec!(5),
        amount: dec!(750),
        price: dec!(150),
        ..NewHolding::new(investment.id, aapl, today() + Duration::days(121), dec!(5))
    }
    .insert(&db)
    .await;
    let future_2 = NewHolding {
        qty: dec!(3),
        amount: dec!(450),
        price: dec!(150),
        ..NewHolding::new(investment.id, aapl, today() + Duration::days(2), dec!(3))
    }
    .insert(&db)
    .await;

    try_import(
        &db,
        &mut adapter,
        ImportHolding {
            price: Some(dec!(150)),
            future_holdings: FutureHoldings::Delete,
            ..holding_args(aapl, dec!(10), dec!(1500), today())
        },
    )
    .await
    .unwrap();

    assert!(!holding_exists(&db, future_1).await);
    assert!(!holding_exists(&db, future_2).await);
}

/// Sure (provider_import_adapter_cross_provider_test.rb): "does not claim holdings from a different
/// provider when external_id is present and fallback kicks in"
#[tokio::test]
async fn does_not_claim_holdings_from_a_different_provider_when_external_id_is_present_and_fallback_kicks_in()
 {
    let db = fixture_db().await;
    let investment = investment_account(&db).await;
    let mut adapter = ImportAdapter::new(investment.clone());
    let aapl = label("aapl");

    let ap_a = create_account_provider(&db, investment.id, "PlaidAccount").await;
    let ap_b = create_account_provider(&db, investment.id, "SimplefinAccount").await;
    let holding_date = days_ago(3);

    let existing_a = NewHolding {
        account_provider_id: Some(ap_a),
        qty: dec!(1),
        price: dec!(100),
        amount: dec!(100),
        ..NewHolding::new(investment.id, aapl, holding_date, dec!(1))
    }
    .insert(&db)
    .await;

    let args = ImportHolding {
        price: Some(dec!(110)),
        cost_basis: None,
        external_id: Some("ext-b-1".into()),
        source: "simplefin".into(),
        account_provider_id: Some(ap_b),
        future_holdings: FutureHoldings::Keep,
        ..holding_args(aapl, dec!(2), dec!(220), holding_date)
    };
    let count_before: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM holdings WHERE account_id = $1")
            .bind(investment.id)
            .fetch_one(&*db)
            .await
            .unwrap();
    let result_b = try_import(&db, &mut adapter, args.clone()).await.unwrap();
    let count_after: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM holdings WHERE account_id = $1")
            .bind(investment.id)
            .fetch_one(&*db)
            .await
            .unwrap();
    assert_eq!(count_before, count_after);

    let existing = holding(&db, existing_a).await;
    assert_eq!(existing.external_id, None);
    assert_eq!(existing.account_provider_id, Some(ap_a));
    assert_eq!(result_b.id, existing_a);

    let again = try_import(&db, &mut adapter, args).await.unwrap();
    assert_eq!(again.id, existing_a);
    assert_eq!(holding(&db, existing_a).await.external_id, None);
}

/// Sure (provider_import_adapter_unowned_adoption_test.rb): "adopts unowned holding on unique-index
/// collision by updating attrs and provider ownership"
#[tokio::test]
async fn adopts_unowned_holding_on_unique_index_collision_by_updating_attrs_and_provider_ownership()
{
    let db = fixture_db().await;
    let investment = investment_account(&db).await;
    let mut adapter = ImportAdapter::new(investment.clone());
    let aapl = label("aapl");
    let ap = create_account_provider(&db, investment.id, "SimplefinAccount").await;
    let holding_date = days_ago(4);

    let existing_unowned = NewHolding {
        qty: dec!(1),
        price: dec!(100),
        amount: dec!(100),
        ..NewHolding::new(investment.id, aapl, holding_date, dec!(1))
    }
    .insert(&db)
    .await;

    let args = ImportHolding {
        price: Some(dec!(110)),
        cost_basis: None,
        external_id: Some("ext-unowned-1".into()),
        source: "simplefin".into(),
        account_provider_id: Some(ap),
        future_holdings: FutureHoldings::Keep,
        ..holding_args(aapl, dec!(2), dec!(220), holding_date)
    };
    let count_before: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM holdings WHERE account_id = $1")
            .bind(investment.id)
            .fetch_one(&*db)
            .await
            .unwrap();
    let result = try_import(&db, &mut adapter, args.clone()).await.unwrap();
    let count_after: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM holdings WHERE account_id = $1")
            .bind(investment.id)
            .fetch_one(&*db)
            .await
            .unwrap();
    assert_eq!(count_before, count_after);

    let updated = holding(&db, existing_unowned).await;
    assert_eq!(updated.qty, dec!(2));
    assert_eq!(updated.price, dec!(110));
    assert_eq!(updated.amount, dec!(220));
    assert_eq!(updated.account_provider_id, Some(ap));
    assert_eq!(updated.external_id.as_deref(), Some("ext-unowned-1"));
    assert_eq!(result.id, existing_unowned);

    let again = try_import(&db, &mut adapter, args).await.unwrap();
    assert_eq!(again.id, existing_unowned);
    assert_eq!(
        holding_count_on(&db, investment.id, aapl, holding_date).await,
        1
    );
}

/// `investment_account.holdings.create!(... price_at_parity: true)`: a calculated row priced at 1:1.
async fn calculated_parity_holding(
    db: &kernel::db::Db,
    account_id: uuid::Uuid,
    security_id: uuid::Uuid,
    date: chrono::NaiveDate,
) -> uuid::Uuid {
    sqlx::query_scalar(
        "INSERT INTO holdings (account_id, security_id, date, qty, price, amount, currency, \
           price_at_parity, created_at, updated_at) \
         VALUES ($1, $2, $3, 10, 140, 1400, 'USD', TRUE, $4, $4) RETURNING id",
    )
    .bind(account_id)
    .bind(security_id)
    .bind(date)
    .bind(now())
    .fetch_one(db)
    .await
    .unwrap()
}

/// Sure: "a provider price clears the parity mark on a calculated holding it replaces"
#[tokio::test]
async fn a_provider_price_clears_the_parity_mark_on_a_calculated_holding_it_replaces() {
    let db = fixture_db().await;
    let investment = investment_account(&db).await;
    let mut adapter = ImportAdapter::new(investment.clone());
    let aapl = label("aapl");
    let date = days_ago(10);
    let calculated = calculated_parity_holding(&db, investment.id, aapl, date).await;

    let imported = import(
        &db,
        &mut adapter,
        ImportHolding {
            price: Some(dec!(150)),
            ..holding_args(aapl, dec!(10), dec!(1500), date)
        },
    )
    .await;

    assert_eq!(calculated, imported.id);
    assert!(!holding(&db, calculated).await.price_at_parity);
}

/// Sure: "a provider adopting a calculated holding on collision clears its parity mark"
#[tokio::test]
async fn a_provider_adopting_a_calculated_holding_on_collision_clears_its_parity_mark() {
    let db = fixture_db().await;
    let investment = investment_account(&db).await;
    let mut adapter = ImportAdapter::new(investment.clone());
    let aapl = label("aapl");
    let date = days_ago(10);
    let account_provider = create_account_provider(&db, investment.id, "PlaidAccount").await;
    let calculated = calculated_parity_holding(&db, investment.id, aapl, date).await;

    let imported = import(
        &db,
        &mut adapter,
        ImportHolding {
            price: Some(dec!(150)),
            external_id: Some("ext-parity".into()),
            account_provider_id: Some(account_provider),
            ..holding_args(aapl, dec!(10), dec!(1500), date)
        },
    )
    .await;

    let stored = holding(&db, calculated).await;
    assert_eq!(calculated, imported.id);
    assert_eq!(Some(account_provider), stored.account_provider_id);
    assert!(!stored.price_at_parity);
}
