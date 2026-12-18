#[path = "../../analytics/tests/support/mod.rs"]
mod support;

use analytics::income_statement::IncomeStatement;
use analytics::scope::FamilyScope;
use chrono::NaiveDate;
use feat_reports::calculations::{CategorySelection, CategoryTrend, Granularity};
use kernel::period::Period;
use support::{World, txn, world};
use uuid::Uuid;

fn date(year: i32, month: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(year, month, day).unwrap()
}

struct Fixture {
    world: World,
    account: Uuid,
    food: Uuid,
    groceries: Uuid,
    statement: IncomeStatement,
}

async fn setup() -> Fixture {
    let world = world().await;
    let account = world.account("Checking", "Depository", "USD", 5000).await;
    let food = world.category("Food", None).await;
    let groceries = world.category("Groceries", Some(food)).await;
    let db = (*world.db).clone();
    let scope = FamilyScope::load(&db, world.family_id, date(2026, 12, 31))
        .await
        .unwrap();
    let statement = IncomeStatement::new(db, scope, None);
    Fixture {
        world,
        account,
        food,
        groceries,
        statement,
    }
}

async fn trend(
    f: &Fixture,
    ids: &[Uuid],
    period: &Period,
    granularity: Granularity,
    tags: Option<&[Uuid]>,
) -> CategoryTrend {
    let categories = analytics::category::Category::for_family(f.statement.db(), f.world.family_id)
        .await
        .unwrap();
    let selection = CategorySelection::new(
        &categories,
        &ids.iter().map(ToString::to_string).collect::<Vec<_>>(),
    );
    CategoryTrend::load(&f.statement, period, &selection, granularity, tags)
        .await
        .unwrap()
}

fn quarter() -> Period {
    Period::custom(date(2026, 1, 1), date(2026, 3, 31)).unwrap()
}

fn values(trend: &CategoryTrend) -> Vec<f64> {
    trend.series[0].values.iter().map(|p| p.value).collect()
}

#[tokio::test]
async fn refunds_net_in_their_own_month() {
    let f = setup().await;
    for (amount, day) in [
        (100, date(2026, 1, 10)),
        (-100, date(2026, 1, 20)),
        (40, date(2026, 3, 5)),
    ] {
        f.world
            .transaction(txn(f.account, amount).date(day).category(f.groceries))
            .await;
    }
    assert_eq!(
        values(&trend(&f, &[f.groceries], &quarter(), Granularity::Month, None).await),
        vec![0.0, 0.0, 40.0]
    );
}

#[tokio::test]
async fn refund_without_purchase_is_negative() {
    let f = setup().await;
    f.world
        .transaction(
            txn(f.account, -30)
                .date(date(2026, 2, 5))
                .category(f.groceries),
        )
        .await;
    assert_eq!(
        values(&trend(&f, &[f.groceries], &quarter(), Granularity::Month, None).await),
        vec![0.0, -30.0, 0.0]
    );
}

#[tokio::test]
async fn tags_limit_series() {
    let f = setup().await;
    let tag = f.world.tag("Travel").await;
    f.world
        .transaction(
            txn(f.account, 100)
                .date(date(2026, 1, 10))
                .category(f.groceries),
        )
        .await;
    f.world
        .transaction(
            txn(f.account, 40)
                .date(date(2026, 1, 10))
                .category(f.groceries)
                .tag(tag),
        )
        .await;
    assert_eq!(
        values(
            &trend(
                &f,
                &[f.groceries],
                &quarter(),
                Granularity::Month,
                Some(&[tag])
            )
            .await
        ),
        vec![40.0, 0.0, 0.0]
    );
}

#[tokio::test]
async fn parent_includes_child_but_child_does_not_include_parent() {
    let f = setup().await;
    f.world
        .transaction(
            txn(f.account, 30)
                .date(date(2026, 1, 10))
                .category(f.groceries),
        )
        .await;
    f.world
        .transaction(txn(f.account, 20).date(date(2026, 1, 20)).category(f.food))
        .await;
    assert_eq!(
        values(&trend(&f, &[f.food], &quarter(), Granularity::Month, None).await)[0],
        50.0
    );
    assert_eq!(
        values(&trend(&f, &[f.groceries], &quarter(), Granularity::Month, None).await)[0],
        30.0
    );
}

#[tokio::test]
async fn custom_range_excludes_days_outside_the_range() {
    let f = setup().await;
    for (amount, day) in [
        (70, date(2026, 1, 5)),
        (10, date(2026, 1, 20)),
        (70, date(2026, 3, 20)),
    ] {
        f.world
            .transaction(txn(f.account, amount).date(day).category(f.groceries))
            .await;
    }
    let period = Period::custom(date(2026, 1, 15), date(2026, 3, 10)).unwrap();
    assert_eq!(
        values(&trend(&f, &[f.groceries], &period, Granularity::Month, None).await),
        vec![10.0, 0.0, 0.0]
    );
}

#[tokio::test]
async fn year_granularity_sums_calendar_years() {
    let f = setup().await;
    for (amount, day) in [(10, date(2025, 2, 10)), (20, date(2026, 2, 10))] {
        f.world
            .transaction(txn(f.account, amount).date(day).category(f.groceries))
            .await;
    }
    let period = Period::custom(date(2025, 1, 1), date(2026, 12, 31)).unwrap();
    let result = trend(&f, &[f.groceries], &period, Granularity::Year, None).await;
    assert_eq!(values(&result), vec![10.0, 20.0]);
    assert_eq!(result.series[0].values[0].label, "2025");
}

#[tokio::test]
async fn entry_without_exchange_rate_is_left_out() {
    let f = setup().await;
    let foreign = f.world.account("Seoul", "Depository", "KRW", 0).await;
    f.world
        .transaction(
            txn(foreign, 130000)
                .date(date(2026, 1, 10))
                .currency("KRW")
                .category(f.groceries),
        )
        .await;
    assert_eq!(
        values(&trend(&f, &[f.groceries], &quarter(), Granularity::Month, None).await),
        vec![0.0, 0.0, 0.0]
    );
}

#[tokio::test]
async fn json_carries_currency_granularity_and_one_value_per_bucket() {
    let f = setup().await;
    f.world
        .transaction(
            txn(f.account, 10)
                .date(date(2026, 1, 10))
                .category(f.groceries),
        )
        .await;
    let result = trend(&f, &[f.groceries], &quarter(), Granularity::Month, None).await;
    let json = serde_json::to_value(result).unwrap();
    assert_eq!(json["currency"], "USD");
    assert_eq!(json["granularity"], "month");
    assert_eq!(json["series"][0]["values"].as_array().unwrap().len(), 3);
    assert_eq!(json["series"][0]["values"][0]["date"], "2026-01-01");
}

#[tokio::test]
async fn year_granularity_keeps_a_single_partial_year_visible() {
    let f = setup().await;
    f.world
        .transaction(
            txn(f.account, 25)
                .date(date(2026, 5, 10))
                .category(f.groceries),
        )
        .await;
    let period = Period::custom(date(2026, 4, 15), date(2026, 6, 20)).unwrap();
    let result = trend(&f, &[f.groceries], &period, Granularity::Year, None).await;
    assert_eq!(values(&result), vec![25.0]);
    assert_eq!(result.series[0].values[0].label, "2026");
}
