//! Port of Sure's `test/models/portfolio/realized_gains_test.rb`. The query-count and memoisation
//! tests have no Rust counterpart (the Rust measurement is one eager pass); every behaviour test is
//! here. The clock is June 2024 (`trade_support::d`), so the "March" of the Ruby tests is June 10th
//! and "April" is July 14th.

mod common;
mod trade_support;

use std::collections::BTreeMap;

use chrono::NaiveDate;
use common::{create_account, create_ticker, empty_family, fixture_db};
use feat_investments::engine::materializer::Strategy;
use feat_investments::portfolio::realized_gains::{Exclusion, RealizedGains};
use kernel::db::Db;
use kernel::period::Period;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use trade_support::*;
use uuid::Uuid;

fn march() -> NaiveDate {
    d(10)
}

fn april() -> NaiveDate {
    NaiveDate::from_ymd_opt(2024, 7, 14).unwrap()
}

fn period() -> Period {
    Period::custom(
        NaiveDate::from_ymd_opt(2024, 1, 1).unwrap(),
        NaiveDate::from_ymd_opt(2024, 12, 31).unwrap(),
    )
    .unwrap()
}

struct Fixture {
    db: kernel::test_support::TestDb,
    account: Uuid,
    security: Uuid,
}

async fn fixture() -> Fixture {
    let db = fixture_db().await;
    let account = create_account(&db, empty_family(), "Brokerage", "USD", 0).await;
    let security = create_ticker(&db, "RGT", "Realised gains security").await;
    Fixture {
        db,
        account,
        security,
    }
}

async fn account_in(db: &Db, currency: &str) -> Uuid {
    create_account(
        db,
        empty_family(),
        &format!("Brokerage {currency}"),
        currency,
        0,
    )
    .await
}

/// `holding_snapshot`: 5 units at 150 with an explicit cost basis.
async fn snapshot(db: &Db, account: Uuid, security: Uuid, date: NaiveDate, cost: Option<Decimal>) {
    let currency: String = sqlx::query_scalar("SELECT currency FROM accounts WHERE id = $1")
        .bind(account)
        .fetch_one(db)
        .await
        .unwrap();
    snapshot_in(db, account, security, date, cost, &currency).await;
}

async fn snapshot_in(
    db: &Db,
    account: Uuid,
    security: Uuid,
    date: NaiveDate,
    cost: Option<Decimal>,
    currency: &str,
) {
    holding_with_basis(
        db,
        account,
        security,
        date,
        dec!(5),
        dec!(150),
        dec!(750),
        currency,
        cost,
    )
    .await;
}

/// `sell_trade`: a disposal entered with the quantity's sign, in the account's currency unless
/// `currency` says otherwise.
#[expect(
    clippy::too_many_arguments,
    reason = "mirrors the Ruby helper's keyword arguments"
)]
async fn sell(
    db: &Db,
    account: Uuid,
    security: Uuid,
    date: NaiveDate,
    qty: i64,
    price: i64,
    currency: Option<&str>,
    label: &str,
) -> Uuid {
    let account_currency: String =
        sqlx::query_scalar("SELECT currency FROM accounts WHERE id = $1")
            .bind(account)
            .fetch_one(db)
            .await
            .unwrap();
    let currency = currency.unwrap_or(&account_currency);
    let trade: Uuid = sqlx::query_scalar(
        "INSERT INTO trades (security_id, qty, price, currency, investment_activity_label, extra, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, '{}', now(), now()) RETURNING id",
    )
    .bind(security)
    .bind(Decimal::from(-qty.abs()))
    .bind(Decimal::from(price))
    .bind(currency)
    .bind(label)
    .fetch_one(db)
    .await
    .unwrap();
    sqlx::query_scalar(
        "INSERT INTO entries (account_id, name, date, amount, currency, excluded, entryable_type, entryable_id, created_at, updated_at) \
         VALUES ($1, 'Sell', $2, $3, $4, false, 'Trade', $5, now(), now()) RETURNING id",
    )
    .bind(account)
    .bind(date)
    .bind(Decimal::from(-qty.abs() * price))
    .bind(currency)
    .bind(trade)
    .fetch_one(db)
    .await
    .unwrap()
}

async fn buy(db: &Db, account: Uuid, security: Uuid, date: NaiveDate, qty: i64, price: i64) {
    let currency: String = sqlx::query_scalar("SELECT currency FROM accounts WHERE id = $1")
        .bind(account)
        .fetch_one(db)
        .await
        .unwrap();
    let trade: Uuid = sqlx::query_scalar(
        "INSERT INTO trades (security_id, qty, price, currency, investment_activity_label, extra, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, 'Buy', '{}', now(), now()) RETURNING id",
    )
    .bind(security)
    .bind(Decimal::from(qty))
    .bind(Decimal::from(price))
    .bind(&currency)
    .fetch_one(db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO entries (account_id, name, date, amount, currency, excluded, entryable_type, entryable_id, created_at, updated_at) \
         VALUES ($1, 'Buy', $2, $3, $4, false, 'Trade', $5, now(), now())",
    )
    .bind(account)
    .bind(date)
    .bind(Decimal::from(qty * price))
    .bind(&currency)
    .bind(trade)
    .execute(db)
    .await
    .unwrap();
}

async fn gains_for(db: &Db, account: Uuid) -> RealizedGains {
    RealizedGains::measure(db, &[account], &period(), "USD", &BTreeMap::new())
        .await
        .unwrap()
}

#[tokio::test]
async fn a_sale_is_bucketed_in_the_month_it_was_realised() {
    let f = fixture().await;
    snapshot(&f.db, f.account, f.security, march(), Some(dec!(100))).await;
    sell(&f.db, f.account, f.security, march(), 2, 150, None, "Sell").await;
    sell(&f.db, f.account, f.security, april(), 1, 130, None, "Sell").await;

    let gains = gains_for(&f.db, f.account).await;
    let buckets = gains.buckets();

    assert_eq!(
        buckets.iter().map(|b| b.month).collect::<Vec<_>>(),
        vec![
            NaiveDate::from_ymd_opt(2024, 6, 1).unwrap(),
            NaiveDate::from_ymd_opt(2024, 7, 1).unwrap()
        ]
    );
    assert_eq!(buckets[0].gains, dec!(100));
    assert_eq!(buckets[0].losses, dec!(0));
    assert_eq!(buckets[1].gains, dec!(30));
    assert_eq!(gains.net(), dec!(130));
    assert_eq!(gains.trade_count(), 2);
}

#[tokio::test]
async fn a_transfer_out_is_not_a_realised_sale() {
    let f = fixture().await;
    snapshot(&f.db, f.account, f.security, march(), Some(dec!(100))).await;
    sell(
        &f.db,
        f.account,
        f.security,
        march(),
        2,
        150,
        None,
        "Transfer",
    )
    .await;

    let gains = gains_for(&f.db, f.account).await;

    assert!(gains.buckets().is_empty());
    assert_eq!(gains.trade_count(), 0);
    assert!(gains.excluded_trades().is_empty());
}

#[tokio::test]
async fn a_security_exchange_is_still_a_disposal() {
    let f = fixture().await;
    snapshot(&f.db, f.account, f.security, march(), Some(dec!(100))).await;
    sell(
        &f.db,
        f.account,
        f.security,
        march(),
        2,
        150,
        None,
        "Exchange",
    )
    .await;

    assert_eq!(gains_for(&f.db, f.account).await.net(), dec!(100));
}

#[tokio::test]
async fn a_foreign_currency_gain_converts_at_its_own_trade_date() {
    let f = fixture().await;
    let account = account_in(&f.db, "EUR").await;
    snapshot(&f.db, account, f.security, march(), Some(dec!(100))).await;
    sell(&f.db, account, f.security, march(), 2, 150, None, "Sell").await;
    rate(&f.db, "EUR", "USD", march(), dec!(1.5)).await;
    rate(&f.db, "EUR", "USD", d(20), dec!(3.0)).await;

    let gains = gains_for(&f.db, account).await;

    assert_eq!(
        gains.net(),
        dec!(150),
        "100 EUR of gain at the trade date's 1.5, not later"
    );
    assert!(gains.excluded_trades().is_empty());
}

#[tokio::test]
async fn a_gain_on_a_day_with_no_rate_converts_at_the_nearest_earlier_one() {
    let f = fixture().await;
    let account = account_in(&f.db, "EUR").await;
    snapshot(&f.db, account, f.security, march(), Some(dec!(100))).await;
    sell(&f.db, account, f.security, march(), 2, 150, None, "Sell").await;
    rate(&f.db, "EUR", "USD", d(7), dec!(2.0)).await;
    rate(&f.db, "EUR", "USD", d(9), dec!(1.5)).await;

    let gains = gains_for(&f.db, account).await;

    assert_eq!(
        gains.net(),
        dec!(150),
        "the previous day's 1.5, not the older 2.0"
    );
    assert!(gains.excluded_trades().is_empty());
}

#[tokio::test]
async fn the_nearest_earlier_rate_is_used_only_within_the_lookback_window() {
    let f = fixture().await;
    let lookback = kernel::fx::NEAREST_RATE_LOOKBACK_DAYS;
    let inside = account_in(&f.db, "EUR").await;
    snapshot(&f.db, inside, f.security, march(), Some(dec!(100))).await;
    sell(&f.db, inside, f.security, march(), 2, 150, None, "Sell").await;
    rate(
        &f.db,
        "EUR",
        "USD",
        march() - chrono::Duration::days(lookback),
        dec!(1.5),
    )
    .await;
    assert_eq!(gains_for(&f.db, inside).await.net(), dec!(150));

    let outside = account_in(&f.db, "GBP").await;
    snapshot(&f.db, outside, f.security, march(), Some(dec!(100))).await;
    sell(&f.db, outside, f.security, march(), 2, 150, None, "Sell").await;
    rate(
        &f.db,
        "GBP",
        "USD",
        march() - chrono::Duration::days(lookback + 1),
        dec!(1.5),
    )
    .await;

    let gains = gains_for(&f.db, outside).await;
    assert!(
        gains.buckets().is_empty(),
        "a rate older than the lookback is not carried forward"
    );
    assert_eq!(
        gains.excluded_trades(),
        vec![(Exclusion::MissingExchangeRate, 1)]
    );
}

#[tokio::test]
async fn a_gain_with_no_exchange_rate_on_or_before_its_trade_date_is_excluded_and_counted() {
    let f = fixture().await;
    let account = account_in(&f.db, "EUR").await;
    snapshot(&f.db, account, f.security, march(), Some(dec!(100))).await;
    sell(&f.db, account, f.security, march(), 2, 150, None, "Sell").await;
    rate(&f.db, "EUR", "USD", d(11), dec!(1.5)).await;

    let gains = gains_for(&f.db, account).await;

    assert!(
        gains.buckets().is_empty(),
        "the next day's rate is not carried back"
    );
    assert_eq!(
        gains.excluded_trades(),
        vec![(Exclusion::MissingExchangeRate, 1)]
    );
    assert_eq!(gains.excluded_trade_count(), 1);
}

#[tokio::test]
async fn a_sale_with_no_determinable_cost_basis_is_excluded_and_counted() {
    let f = fixture().await;
    snapshot(&f.db, f.account, f.security, march(), None).await;
    sell(&f.db, f.account, f.security, march(), 2, 150, None, "Sell").await;

    let gains = gains_for(&f.db, f.account).await;

    assert!(gains.buckets().is_empty());
    assert_eq!(gains.net(), dec!(0));
    assert_eq!(gains.excluded_trades(), vec![(Exclusion::GainUnknown, 1)]);
    assert!(gains.any(), "the exclusion must still be reportable");
}

#[tokio::test]
async fn a_portfolio_with_no_disposals_at_all_reports_nothing() {
    let f = fixture().await;
    let gains = gains_for(&f.db, f.account).await;
    assert!(!gains.any());
    assert!(gains.excluded_trades().is_empty());
}

#[tokio::test]
async fn a_disposal_below_cost_is_a_loss_reported_as_a_magnitude_with_a_negative_net() {
    let f = fixture().await;
    snapshot(&f.db, f.account, f.security, march(), Some(dec!(100))).await;
    sell(&f.db, f.account, f.security, march(), 2, 60, None, "Sell").await;

    let gains = gains_for(&f.db, f.account).await;
    let bucket = &gains.buckets()[0];

    assert_eq!(gains.buckets().len(), 1);
    assert_eq!(bucket.gains, dec!(0));
    assert_eq!(bucket.losses, dec!(80));
    assert_eq!(bucket.net(), dec!(-80));
    assert_eq!(gains.net(), dec!(-80));
}

#[tokio::test]
async fn gains_and_losses_in_one_month_are_reported_separately() {
    let f = fixture().await;
    let other = create_ticker(&f.db, "RG2", "Other").await;
    snapshot(&f.db, f.account, f.security, march(), Some(dec!(100))).await;
    snapshot(&f.db, f.account, other, march(), Some(dec!(100))).await;
    sell(&f.db, f.account, f.security, march(), 2, 150, None, "Sell").await;
    sell(&f.db, f.account, other, march(), 1, 60, None, "Sell").await;

    let gains = gains_for(&f.db, f.account).await;
    let bucket = &gains.buckets()[0];

    assert_eq!(gains.buckets().len(), 1);
    assert_eq!(bucket.gains, dec!(100));
    assert_eq!(bucket.losses, dec!(40));
    assert_eq!(bucket.net(), dec!(60));
    assert_eq!(bucket.trade_count, 2);
}

#[tokio::test]
async fn a_disposal_priced_in_another_currency_is_measured_in_its_basis_currency() {
    let f = fixture().await;
    snapshot(&f.db, f.account, f.security, march(), Some(dec!(100))).await;
    sell(
        &f.db,
        f.account,
        f.security,
        march(),
        2,
        150,
        Some("EUR"),
        "Sell",
    )
    .await;
    rate(&f.db, "EUR", "USD", march(), dec!(1.5)).await;

    assert_eq!(gains_for(&f.db, f.account).await.net(), dec!(250));
}

#[tokio::test]
async fn a_disposal_whose_proceeds_cannot_be_converted_into_its_basis_is_excluded() {
    let f = fixture().await;
    snapshot(&f.db, f.account, f.security, march(), Some(dec!(100))).await;
    sell(
        &f.db,
        f.account,
        f.security,
        march(),
        2,
        150,
        Some("EUR"),
        "Sell",
    )
    .await;

    let gains = gains_for(&f.db, f.account).await;

    assert!(gains.buckets().is_empty());
    assert_eq!(gains.excluded_trades(), vec![(Exclusion::GainUnknown, 1)]);
}

#[tokio::test]
async fn a_gain_converts_from_the_currency_its_basis_is_carried_in() {
    let f = fixture().await;
    snapshot_in(
        &f.db,
        f.account,
        f.security,
        march(),
        Some(dec!(100)),
        "EUR",
    )
    .await;
    sell(
        &f.db,
        f.account,
        f.security,
        march(),
        2,
        150,
        Some("GBP"),
        "Sell",
    )
    .await;
    rate(&f.db, "GBP", "EUR", march(), dec!(1.2)).await;
    rate(&f.db, "EUR", "USD", march(), dec!(1.5)).await;
    rate(&f.db, "GBP", "USD", march(), dec!(2.0)).await;

    assert_eq!(gains_for(&f.db, f.account).await.net(), dec!(240));
}

#[tokio::test]
async fn disposals_with_no_stored_cost_basis_are_priced_from_the_buys_behind_them() {
    let f = fixture().await;
    for i in 0..6 {
        let security = create_ticker(&f.db, &format!("NB{i}"), "No basis").await;
        buy(
            &f.db,
            f.account,
            security,
            march() - chrono::Duration::days(30),
            5,
            100,
        )
        .await;
        snapshot(&f.db, f.account, security, march(), None).await;
        sell(
            &f.db,
            f.account,
            security,
            march() + chrono::Duration::days(i + 1),
            1,
            150,
            None,
            "Sell",
        )
        .await;
    }

    let gains = gains_for(&f.db, f.account).await;

    assert_eq!(gains.trade_count(), 6);
    assert_eq!(gains.net(), dec!(300));
}

#[tokio::test]
async fn a_holding_with_no_stored_cost_basis_measures_its_gain_from_the_buys_behind_it() {
    let f = fixture().await;
    buy(
        &f.db,
        f.account,
        f.security,
        march() - chrono::Duration::days(30),
        5,
        100,
    )
    .await;
    snapshot(&f.db, f.account, f.security, march(), None).await;
    sell(&f.db, f.account, f.security, march(), 2, 150, None, "Sell").await;

    let gains = gains_for(&f.db, f.account).await;

    assert_eq!(gains.net(), dec!(100));
    assert!(gains.excluded_trades().is_empty());
}

#[tokio::test]
async fn a_fifo_sales_gain_is_the_cost_of_the_lots_it_consumed() {
    let f = fixture().await;
    set_method(&f.db, f.account, "fifo").await;
    buy(
        &f.db,
        f.account,
        f.security,
        march() - chrono::Duration::days(8),
        60,
        12,
    )
    .await;
    buy(
        &f.db,
        f.account,
        f.security,
        march() - chrono::Duration::days(4),
        40,
        20,
    )
    .await;
    sell(&f.db, f.account, f.security, march(), 10, 25, None, "Sell").await;
    sell(&f.db, f.account, f.security, march(), 60, 25, None, "Sell").await;
    materialize(&f.db, f.account, Strategy::Forward, None).await;

    let gains = gains_for(&f.db, f.account).await;

    assert_eq!(gains.trade_count(), 2);
    assert_eq!(gains.net(), dec!(830));
}

#[tokio::test]
async fn a_fifo_sale_whose_lots_do_not_add_up_to_its_position_is_excluded_as_gain_unknown() {
    let f = fixture().await;
    set_method(&f.db, f.account, "fifo").await;
    buy(
        &f.db,
        f.account,
        f.security,
        march() - chrono::Duration::days(8),
        10,
        12,
    )
    .await;
    sell(&f.db, f.account, f.security, march(), 4, 25, None, "Sell").await;
    materialize(&f.db, f.account, Strategy::Forward, None).await;
    assert_eq!(
        gains_for(&f.db, f.account).await.trade_count(),
        1,
        "measures while the lots add up"
    );

    sqlx::query(
        "UPDATE holdings SET qty = 7 WHERE id = (SELECT id FROM holdings WHERE account_id = $1 AND security_id = $2 \
         ORDER BY date DESC, id ASC LIMIT 1)",
    )
    .bind(f.account)
    .bind(f.security)
    .execute(&*f.db)
    .await
    .unwrap();

    let gains = gains_for(&f.db, f.account).await;
    assert_eq!(gains.trade_count(), 0);
    assert_eq!(gains.excluded_trades(), vec![(Exclusion::GainUnknown, 1)]);
}

#[tokio::test]
async fn a_disposal_after_an_accounts_cut_off_date_does_not_count() {
    let f = fixture().await;
    snapshot(&f.db, f.account, f.security, march(), Some(dec!(100))).await;
    sell(&f.db, f.account, f.security, march(), 1, 150, None, "Sell").await;
    sell(&f.db, f.account, f.security, april(), 2, 150, None, "Sell").await;

    let cutoffs = BTreeMap::from([(f.account, march())]);
    let gains = RealizedGains::measure(&f.db, &[f.account], &period(), "USD", &cutoffs)
        .await
        .unwrap();

    assert_eq!(
        gains.net(),
        dec!(50),
        "the first sale counts and the later one does not"
    );
}

#[tokio::test]
async fn an_excluded_disposal_is_not_realised() {
    let f = fixture().await;
    snapshot(&f.db, f.account, f.security, march(), Some(dec!(100))).await;
    let excluded = sell(&f.db, f.account, f.security, march(), 2, 150, None, "Sell").await;
    sqlx::query("UPDATE entries SET excluded = true WHERE id = $1")
        .bind(excluded)
        .execute(&*f.db)
        .await
        .unwrap();
    sell(&f.db, f.account, f.security, april(), 1, 130, None, "Sell").await;

    let gains = gains_for(&f.db, f.account).await;

    assert_eq!(
        gains.buckets().iter().map(|b| b.month).collect::<Vec<_>>(),
        vec![NaiveDate::from_ymd_opt(2024, 7, 1).unwrap()]
    );
    assert_eq!(gains.net(), dec!(30));
    assert!(gains.excluded_trades().is_empty());
}

#[tokio::test]
async fn a_disposal_outside_the_period_does_not_count() {
    let f = fixture().await;
    let early = NaiveDate::from_ymd_opt(2023, 11, 4).unwrap();
    snapshot(
        &f.db,
        f.account,
        f.security,
        early - chrono::Duration::days(3),
        Some(dec!(100)),
    )
    .await;
    sell(&f.db, f.account, f.security, early, 2, 150, None, "Sell").await;
    sell(&f.db, f.account, f.security, march(), 1, 150, None, "Sell").await;

    let gains = gains_for(&f.db, f.account).await;

    assert_eq!(
        gains.buckets().iter().map(|b| b.month).collect::<Vec<_>>(),
        vec![NaiveDate::from_ymd_opt(2024, 6, 1).unwrap()]
    );
}

#[tokio::test]
async fn another_accounts_disposals_do_not_count() {
    let f = fixture().await;
    let other = account_in(&f.db, "USD").await;
    snapshot(&f.db, other, f.security, march(), Some(dec!(100))).await;
    sell(&f.db, other, f.security, march(), 2, 150, None, "Sell").await;

    assert!(!gains_for(&f.db, f.account).await.any());
}
