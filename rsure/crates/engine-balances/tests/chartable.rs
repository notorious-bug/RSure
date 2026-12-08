//! Port of Sure's `test/models/account/chartable_test.rb`, against the database rather than
//! mocked builders.

mod support;

use chrono::NaiveDate;
use engine_balances::chart::ChartSeriesBuilder;
use engine_balances::chartable::{balance_series, sparkline_version, sparkline_versions};
use engine_balances::normalizer::View;
use kernel::money::Money;
use kernel::period::{Period, Series};
use rust_decimal::Decimal;
use support::*;
use uuid::Uuid;

fn period(days: i64) -> Period {
    Period::custom(days_ago(days), today()).unwrap()
}

fn dates(series: &Series<Money>) -> Vec<NaiveDate> {
    series.values().iter().map(|v| v.date).collect()
}

fn amounts(series: &Series<Money>) -> Vec<Decimal> {
    series.values().iter().map(|v| v.value.amount()).collect()
}

async fn link(w: &World, account: Uuid) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO account_providers (account_id, provider_id, provider_type, created_at, updated_at) \
         VALUES ($1, gen_random_uuid(), 'CoinstatsAccount', now(), now()) RETURNING id",
    )
    .bind(account)
    .fetch_one(&*w.db)
    .await
    .unwrap()
}

async fn provider_holding(w: &World, account: Uuid, link: Uuid, ticker: &str, date: NaiveDate) {
    let security = w.security(ticker).await;
    sqlx::query(
        "INSERT INTO holdings (account_id, security_id, date, qty, price, amount, currency, \
           account_provider_id, created_at, updated_at) \
         VALUES ($1, $2, $3, 1, 100, 100, 'USD', $4, now(), now())",
    )
    .bind(account)
    .bind(security)
    .bind(date)
    .bind(link)
    .execute(&*w.db)
    .await
    .unwrap();
}

#[tokio::test]
async fn an_unlinked_liability_series_is_the_builders_series_with_the_liability_direction() {
    let w = world().await;
    let account = w.bare_account("CreditCard", "USD").await;
    balance_row(&w, account, days_ago(2), 300).await;
    balance_row(&w, account, today(), 200).await;
    let period = period(2);

    let series = balance_series(&w.db, account, &period, View::Balance, Some("1 day"))
        .await
        .unwrap();

    let direct = ChartSeriesBuilder::new(vec![account], "USD", &period)
        .favorable_direction("down")
        .interval("1 day")
        .balance_series(&w.db)
        .await
        .unwrap();
    assert_eq!(amounts(&series), [d(300), d(300), d(200)]);
    assert_eq!(series.favorable_direction(), "down");
    assert_eq!(amounts(&series), amounts(&direct));
}

#[tokio::test]
async fn the_cash_and_holdings_views_read_their_own_columns() {
    let w = world().await;
    let account = w.bare_account("Depository", "USD").await;
    balance_row(&w, account, today(), 100).await;
    let period = period(0);

    let cash = balance_series(&w.db, account, &period, View::CashBalance, None)
        .await
        .unwrap();
    let holdings = balance_series(&w.db, account, &period, View::HoldingsBalance, None)
        .await
        .unwrap();

    assert_eq!(amounts(&cash), [d(100)]);
    assert_eq!(amounts(&holdings), [d(0)]);
}

#[test]
fn unknown_views_are_rejected() {
    assert_eq!(View::parse("gains"), Some(View::Gains));
    assert_eq!(View::parse("bogus"), None);
}

#[tokio::test]
async fn trims_placeholder_history_for_linked_investment_accounts_without_trades() {
    let w = world().await;
    let account = w.bare_account("Investment", "USD").await;
    let link = link(&w, account).await;
    provider_holding(&w, account, link, "AAPL", days_ago(5)).await;
    balance_row(&w, account, days_ago(5), 100).await;
    balance_row(&w, account, today(), 110).await;

    let series = balance_series(&w.db, account, &period(10), View::Balance, Some("1 day"))
        .await
        .unwrap();

    assert_eq!(series.start_date(), days_ago(5));
    assert_eq!(series.values()[0].date, days_ago(5));
    assert_eq!(series.values().last().unwrap().date, today());
    assert_eq!(series.values().len(), 6);
}

#[tokio::test]
async fn trims_unstable_provider_snapshot_history() {
    let w = world().await;
    let account = w.bare_account("Investment", "USD").await;
    let link = link(&w, account).await;
    provider_holding(&w, account, link, "AAPL", days_ago(5)).await;
    provider_holding(&w, account, link, "AAPL", days_ago(4)).await;
    provider_holding(&w, account, link, "MSFT", today()).await;
    balance_row(&w, account, days_ago(5), 100).await;
    balance_row(&w, account, today(), 120).await;

    let series = balance_series(&w.db, account, &period(5), View::Balance, Some("1 day"))
        .await
        .unwrap();

    assert_eq!(series.start_date(), today());
    assert_eq!(dates(&series), [today()]);
}

#[tokio::test]
async fn the_gains_view_synthesizes_zero_gains_for_the_prepended_anchor_point() {
    let w = world().await;
    let account = w.bare_account("Investment", "USD").await;
    link(&w, account).await;
    let opening = days_ago(8);
    w.entry(account, "USD", &opening_anchor(opening, 5000))
        .await;
    let entry = w.entry(account, "USD", &txn(opening, 100)).await;
    sqlx::query("UPDATE entries SET source = 'snaptrade' WHERE id = $1")
        .bind(entry)
        .execute(&*w.db)
        .await
        .unwrap();

    let series = balance_series(&w.db, account, &period(10), View::Gains, Some("1 week"))
        .await
        .unwrap();

    assert_eq!(series.start_date(), opening);
    assert_eq!(series.values()[0].date, opening);
    assert_eq!(series.values()[0].value.amount(), d(0));
    assert!(series.values()[1..].iter().all(|v| v.date > opening));
}

#[tokio::test]
async fn batched_sparkline_versions_match_each_accounts_own() {
    let w = world().await;
    let linked = w.bare_account("Investment", "USD").await;
    link(&w, linked).await;
    let plain = w.bare_account("Depository", "USD").await;
    let untouched = w.bare_account("CreditCard", "USD").await;
    balance_row(&w, linked, days_ago(400), 1).await;
    sqlx::query(
        "INSERT INTO syncs (syncable_type, syncable_id, status, completed_at, created_at, updated_at) \
         VALUES ('Account', $1, 'completed', now(), now(), now())",
    )
    .bind(plain)
    .execute(&*w.db)
    .await
    .unwrap();
    let ids = [linked, plain, untouched];

    let batched = sparkline_versions(&w.db, &ids, today(), "en")
        .await
        .unwrap();

    for id in ids {
        let own = sparkline_version(&w.db, id, today(), "en").await.unwrap();
        assert_eq!(batched[&id], own);
    }
    assert_eq!(batched.len(), 3);
}

#[tokio::test]
async fn the_sparkline_version_changes_with_the_balances_the_day_and_the_locale() {
    let w = world().await;
    let account = w.bare_account("Depository", "USD").await;
    let before = sparkline_version(&w.db, account, today(), "en")
        .await
        .unwrap();

    balance_row(&w, account, today(), 5).await;

    let after = sparkline_version(&w.db, account, today(), "en")
        .await
        .unwrap();
    let tomorrow = sparkline_version(&w.db, account, days_from_now(1), "en")
        .await
        .unwrap();
    let italian = sparkline_version(&w.db, account, today(), "it")
        .await
        .unwrap();
    assert_ne!(before, after);
    assert_ne!(after, tomorrow);
    assert_ne!(after, italian);
    assert_eq!(after.len(), 16);
}
