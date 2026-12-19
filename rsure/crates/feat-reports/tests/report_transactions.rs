#[path = "../../analytics/tests/support/mod.rs"]
mod support;

use analytics::income_statement::IncomeStatement;
use analytics::scope::FamilyScope;
use chrono::NaiveDate;
use feat_reports::report_transactions::{
    BreakdownSort, ReportTransactions, SortDirection, TransactionFilters, export_rows,
};
use kernel::period::Period;
use rust_decimal::Decimal;
use support::{World, txn, world};

fn date(month: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, month, day).unwrap()
}

async fn statement(world: &World) -> IncomeStatement {
    let db = (*world.db).clone();
    let scope = FamilyScope::load(&db, world.family_id, date(3, 10))
        .await
        .unwrap();
    IncomeStatement::new(db, scope, None)
}

fn period() -> Period {
    Period::custom(date(1, 1), date(3, 31)).unwrap()
}

#[tokio::test]
async fn breakdown_groups_categories_and_separates_income_from_expenses() {
    let world = world().await;
    let account = world.account("Checking", "Depository", "USD", 5000).await;
    let food = world.category("Food", None).await;
    let groceries = world.category("Groceries", Some(food)).await;
    for (amount, category) in [(20, food), (30, groceries), (-10, groceries)] {
        world
            .transaction(txn(account, amount).date(date(1, 10)).category(category))
            .await;
    }
    let report = ReportTransactions::load(
        &statement(&world).await,
        &period(),
        &TransactionFilters::default(),
        BreakdownSort::Amount,
        SortDirection::Desc,
        10,
    )
    .await
    .unwrap();
    let expense = report.breakdown.iter().find(|g| g.expense).unwrap();
    assert_eq!(expense.category.id, Some(food));
    assert_eq!(expense.total, Decimal::from(50));
    assert_eq!(expense.count, 2);
    assert_eq!(expense.children[0].category.id, Some(groceries));
    assert_eq!(expense.children[0].total, Decimal::from(30));
    let income = report.breakdown.iter().find(|g| !g.expense).unwrap();
    assert_eq!(income.total, Decimal::from(10));
}

#[tokio::test]
async fn biggest_expenses_keep_one_time_and_sign_agnostic_payments() {
    let world = world().await;
    let account = world.account("Checking", "Depository", "USD", 5000).await;
    for (amount, kind) in [
        (100, "standard"),
        (200, "one_time"),
        (-300, "loan_payment"),
        (500, "funds_movement"),
        (-600, "standard"),
    ] {
        world
            .transaction(txn(account, amount).date(date(1, 10)).kind(kind))
            .await;
    }
    let report = ReportTransactions::load(
        &statement(&world).await,
        &period(),
        &TransactionFilters::default(),
        BreakdownSort::Amount,
        SortDirection::Desc,
        2,
    )
    .await
    .unwrap();
    assert_eq!(
        report
            .biggest_expenses
            .iter()
            .map(|r| r.amount)
            .collect::<Vec<_>>(),
        vec![Decimal::from(300), Decimal::from(200)]
    );
    assert_eq!(
        report.breakdown.iter().map(|g| g.total).sum::<Decimal>(),
        Decimal::from(1000)
    );
}

#[tokio::test]
async fn filters_and_missing_rates_apply_to_breakdown_and_export() {
    let world = world().await;
    let account = world.account("Checking", "Depository", "USD", 5000).await;
    let foreign = world.account("Seoul", "Depository", "KRW", 0).await;
    let food = world.category("Food", None).await;
    let groceries = world.category("Groceries", Some(food)).await;
    let tag = world.tag("Travel").await;
    world
        .transaction(
            txn(account, 40)
                .date(date(1, 10))
                .category(groceries)
                .tag(tag),
        )
        .await;
    world
        .transaction(txn(account, 60).date(date(1, 10)).category(food))
        .await;
    world
        .transaction(
            txn(foreign, 130000)
                .date(date(1, 10))
                .currency("KRW")
                .category(groceries)
                .tag(tag),
        )
        .await;
    let filters = TransactionFilters {
        category_id: Some(food),
        tag_ids: vec![tag],
        ..Default::default()
    };
    let statement = statement(&world).await;
    let report = ReportTransactions::load(
        &statement,
        &period(),
        &filters,
        BreakdownSort::Count,
        SortDirection::Asc,
        10,
    )
    .await
    .unwrap();
    assert_eq!(report.breakdown.len(), 1);
    assert_eq!(report.breakdown[0].total, Decimal::from(40));
    let rows = export_rows(&statement, &period(), &filters).await.unwrap();
    assert_eq!(rows.iter().filter(|r| r.converted.is_some()).count(), 1);
}

#[tokio::test]
async fn export_uses_reportable_transactions_in_the_selected_date_range() {
    let world = world().await;
    let account = world.account("Checking", "Depository", "USD", 5000).await;
    for (amount, kind, day) in [
        (15, "standard", date(1, 10)),
        (-20, "standard", date(2, 10)),
        (30, "one_time", date(1, 10)),
        (40, "cc_payment", date(1, 10)),
        (50, "standard", date(4, 10)),
    ] {
        world
            .transaction(txn(account, amount).kind(kind).date(day))
            .await;
    }
    world
        .transaction(txn(account, 90).date(date(1, 10)).excluded())
        .await;
    let rows = export_rows(
        &statement(&world).await,
        &period(),
        &TransactionFilters::default(),
    )
    .await
    .unwrap();
    let mut amounts: Vec<_> = rows.iter().map(|row| row.converted.unwrap()).collect();
    amounts.sort();
    assert_eq!(amounts, vec![Decimal::from(-20), Decimal::from(15)]);
}

#[tokio::test]
async fn summary_compares_periods_and_scopes_tags() {
    use feat_reports::calculations::SummaryMetrics;

    let world = world().await;
    let account = world.account("Checking", "Depository", "USD", 5000).await;
    let tag = world.tag("Travel").await;
    for (amount, day, tagged) in [
        (-100, date(1, 10), true),
        (20, date(1, 10), true),
        (-150, date(2, 10), true),
        (30, date(2, 10), true),
        (500, date(2, 10), false),
    ] {
        let transaction = txn(account, amount).date(day);
        world
            .transaction(if tagged {
                transaction.tag(tag)
            } else {
                transaction
            })
            .await;
    }
    let previous = Period::custom(date(1, 1), date(1, 31)).unwrap();
    let current = Period::custom(date(2, 1), date(2, 28)).unwrap();
    let metrics = SummaryMetrics::load(
        &statement(&world).await,
        &current,
        Some(&previous),
        Some(&[tag]),
        None,
    )
    .await
    .unwrap();
    assert_eq!(metrics.income, Decimal::from(150));
    assert_eq!(metrics.expenses, Decimal::from(30));
    assert_eq!(metrics.net_savings, Decimal::from(120));
    assert_eq!(metrics.income_change, Some(Decimal::from(50)));
    assert_eq!(metrics.expense_change, Some(Decimal::from(50)));
}

mod investment {
    use super::{NaiveDate, World};
    use uuid::Uuid;

    pub async fn trade(
        world: &World,
        account: Uuid,
        qty: &str,
        amount: &str,
        date: NaiveDate,
    ) -> Uuid {
        insert_trade(world, account, qty, amount, None, date).await
    }

    pub async fn income_trade(
        world: &World,
        account: Uuid,
        label: &'static str,
        amount: &str,
        date: NaiveDate,
    ) -> Uuid {
        let amount = format!("-{amount}");
        insert_trade(world, account, "0", &amount, Some(label), date).await
    }

    async fn insert_trade(
        world: &World,
        account: Uuid,
        qty: &str,
        amount: &str,
        label: Option<&str>,
        date: NaiveDate,
    ) -> Uuid {
        let security: Uuid = sqlx::query_scalar(
            "INSERT INTO securities (ticker, name, kind, offline, failed_fetch_count, classification_locked, created_at, updated_at) VALUES (gen_random_uuid()::text, 'Test security', 'standard', true, 0, false, now(), now()) RETURNING id"
        ).fetch_one(&*world.db).await.unwrap();
        let trade: Uuid = sqlx::query_scalar(
            "INSERT INTO trades (security_id, qty, currency, investment_activity_label, created_at, updated_at) VALUES ($1, $2, 'USD', $3, now(), now()) RETURNING id"
        ).bind(security).bind(qty.parse::<rust_decimal::Decimal>().unwrap()).bind(label)
            .fetch_one(&*world.db).await.unwrap();
        sqlx::query_scalar(
            "INSERT INTO entries (account_id, name, date, amount, currency, excluded, entryable_type, entryable_id, created_at, updated_at) VALUES ($1, 'Trade', $2, $3, 'USD', false, 'Trade', $4, now(), now()) RETURNING id"
        ).bind(account).bind(date).bind(amount.parse::<rust_decimal::Decimal>().unwrap()).bind(trade)
            .fetch_one(&*world.db).await.unwrap()
    }
}

#[tokio::test]
async fn breakdown_keeps_income_and_fee_trades_but_excludes_movements() {
    let world = world().await;
    let account = world.account("Brokerage", "Investment", "USD", 0).await;
    investment::trade(&world, account, "2", "100", date(1, 10)).await;
    investment::trade(&world, account, "-2", "-100", date(1, 10)).await;
    investment::income_trade(&world, account, "Dividend", "42", date(1, 10)).await;
    investment::income_trade(&world, account, "Interest", "13", date(1, 10)).await;
    let fee = investment::income_trade(&world, account, "Fee", "7", date(1, 10)).await;
    sqlx::query("UPDATE entries SET amount = 7 WHERE id = $1")
        .bind(fee)
        .execute(&*world.db)
        .await
        .unwrap();
    for label in ["Transfer", "Sweep In", "Contribution", "Withdrawal", "Buy"] {
        investment::income_trade(&world, account, label, "100", date(1, 10)).await;
    }
    investment::income_trade(&world, account, "Other", "12", date(1, 10)).await;
    let report = ReportTransactions::load(
        &statement(&world).await,
        &period(),
        &TransactionFilters::default(),
        BreakdownSort::Amount,
        SortDirection::Desc,
        10,
    )
    .await
    .unwrap();
    assert_eq!(report.breakdown.len(), 2);
    let income = report.breakdown.iter().find(|g| !g.expense).unwrap();
    let expense = report.breakdown.iter().find(|g| g.expense).unwrap();
    assert!(income.category.is_other_investments());
    assert_eq!(income.total, Decimal::from(67));
    assert_eq!(expense.total, Decimal::from(7));
    assert!(!income.has_transactions);
    assert!(report.biggest_expenses.is_empty());
}

#[tokio::test]
async fn parent_category_filter_includes_children_and_excludes_trades() {
    let world = world().await;
    let account = world.account("Checking", "Depository", "USD", 5000).await;
    let brokerage = world.account("Brokerage", "Investment", "USD", 0).await;
    let food = world.category("Food", None).await;
    let groceries = world.category("Groceries", Some(food)).await;
    let other = world.category("Other", None).await;
    for (amount, category) in [(20, food), (30, groceries), (40, other)] {
        world
            .transaction(txn(account, amount).date(date(1, 10)).category(category))
            .await;
    }
    investment::income_trade(&world, brokerage, "Dividend", "100", date(1, 10)).await;
    let filters = TransactionFilters {
        category_id: Some(food),
        ..Default::default()
    };
    let report = ReportTransactions::load(
        &statement(&world).await,
        &period(),
        &filters,
        BreakdownSort::Amount,
        SortDirection::Desc,
        10,
    )
    .await
    .unwrap();
    assert_eq!(report.breakdown.len(), 1);
    assert_eq!(report.breakdown[0].total, Decimal::from(50));
    assert_eq!(report.biggest_expenses.len(), 2);
}

#[tokio::test]
async fn biggest_expenses_uses_old_stored_rates_and_skips_missing_rates() {
    let world = world().await;
    let usd = world.account("Checking", "Depository", "USD", 5000).await;
    let eur = world.account("Paris", "Depository", "EUR", 0).await;
    let krw = world.account("Seoul", "Depository", "KRW", 0).await;
    world.exchange_rate(date(1, 1), "EUR", "USD", "2").await;
    world.transaction(txn(usd, 900).date(date(2, 10))).await;
    world
        .transaction(txn(eur, 600).currency("EUR").date(date(2, 10)))
        .await;
    world
        .transaction(txn(krw, 130000).currency("KRW").date(date(2, 10)))
        .await;
    let report = ReportTransactions::load(
        &statement(&world).await,
        &period(),
        &TransactionFilters::default(),
        BreakdownSort::Amount,
        SortDirection::Desc,
        10,
    )
    .await
    .unwrap();
    assert_eq!(
        report
            .biggest_expenses
            .iter()
            .map(|r| r.amount)
            .collect::<Vec<_>>(),
        vec![Decimal::from(1200), Decimal::from(900)]
    );
    assert_eq!(report.biggest_expenses[0].account_name, "Paris");
    assert_eq!(
        report.breakdown.iter().map(|g| g.total).sum::<Decimal>(),
        Decimal::from(2100)
    );
}

#[tokio::test]
async fn biggest_expenses_respects_tags_limits_and_empty_periods() {
    let world = world().await;
    let account = world.account("Checking", "Depository", "USD", 5000).await;
    let tag = world.tag("Holiday").await;
    world
        .transaction(
            txn(account, 400)
                .date(date(1, 10))
                .kind("one_time")
                .tag(tag),
        )
        .await;
    world
        .transaction(txn(account, 300).date(date(1, 10)).tag(tag))
        .await;
    world.transaction(txn(account, 900).date(date(1, 10))).await;
    world
        .transaction(txn(account, -2000).date(date(2, 10)))
        .await;
    let statement = statement(&world).await;
    let filters = TransactionFilters {
        tag_ids: vec![tag],
        ..Default::default()
    };
    let report = ReportTransactions::load(
        &statement,
        &period(),
        &filters,
        BreakdownSort::Amount,
        SortDirection::Desc,
        1,
    )
    .await
    .unwrap();
    assert_eq!(report.biggest_expenses.len(), 1);
    assert_eq!(report.biggest_expenses[0].amount, Decimal::from(400));
    assert!(report.biggest_expenses[0].one_time);
    let income_period = Period::custom(date(2, 1), date(2, 28)).unwrap();
    let report = ReportTransactions::load(
        &statement,
        &income_period,
        &TransactionFilters::default(),
        BreakdownSort::Amount,
        SortDirection::Desc,
        10,
    )
    .await
    .unwrap();
    assert!(report.biggest_expenses.is_empty());
}

#[tokio::test]
async fn biggest_expenses_follow_investment_contribution_preference() {
    let world = world().await;
    let account = world.account("Checking", "Depository", "USD", 5000).await;
    world
        .transaction(
            txn(account, -1500)
                .date(date(1, 10))
                .kind("investment_contribution"),
        )
        .await;
    world
        .transaction(txn(account, -700).date(date(1, 10)).kind("loan_payment"))
        .await;
    world.transaction(txn(account, 900).date(date(1, 10))).await;
    for enabled in [false, true] {
        sqlx::query("UPDATE families SET investment_contributions_as_spending = $1 WHERE id = $2")
            .bind(enabled)
            .bind(world.family_id)
            .execute(&*world.db)
            .await
            .unwrap();
        let report = ReportTransactions::load(
            &statement(&world).await,
            &period(),
            &TransactionFilters::default(),
            BreakdownSort::Amount,
            SortDirection::Desc,
            10,
        )
        .await
        .unwrap();
        let amounts: Vec<_> = report.biggest_expenses.iter().map(|r| r.amount).collect();
        let expected = if enabled {
            vec![1500, 900, 700]
        } else {
            vec![900, 700]
        };
        assert_eq!(
            amounts,
            expected.into_iter().map(Decimal::from).collect::<Vec<_>>()
        );
    }
}

#[tokio::test]
async fn the_breakdown_and_export_leave_out_zero_amount_transactions() {
    let world = world().await;
    let account = world.account("Checking", "Depository", "USD", 0).await;
    let category = world.category("Zero Auth Streaming", None).await;
    world
        .transaction(txn(account, 0).date(date(1, 10)).category(category))
        .await;
    let statement = statement(&world).await;
    let filters = TransactionFilters::default();
    let report = ReportTransactions::load(
        &statement,
        &period(),
        &filters,
        BreakdownSort::Amount,
        SortDirection::Desc,
        10,
    )
    .await
    .expect("report breakdown");
    let rows = export_rows(&statement, &period(), &filters)
        .await
        .expect("export rows");
    assert!(
        report.breakdown.is_empty(),
        "zero authorization is absent from the breakdown"
    );
    assert!(
        rows.is_empty(),
        "zero authorization is absent from the CSV source"
    );
}

#[tokio::test]
async fn tag_filter_leaves_trades_out_of_the_breakdown() {
    let world = world().await;
    let account = world.account("Checking", "Depository", "USD", 0).await;
    let brokerage = world.account("Brokerage", "Investment", "USD", 0).await;
    let tag = world.tag("Travel").await;
    world
        .transaction(txn(account, 42).date(date(1, 10)).tag(tag))
        .await;
    investment::trade(&world, brokerage, "1", "100", date(1, 10)).await;
    investment::income_trade(&world, brokerage, "Dividend", "12", date(1, 10)).await;
    let report = ReportTransactions::load(
        &statement(&world).await,
        &period(),
        &TransactionFilters {
            tag_ids: vec![tag],
            ..Default::default()
        },
        BreakdownSort::Amount,
        SortDirection::Desc,
        10,
    )
    .await
    .expect("tag-filtered breakdown");
    assert_eq!(report.breakdown.len(), 1);
    let group = &report.breakdown[0];
    assert!(group.category.is_uncategorized());
    assert_eq!(group.total, Decimal::from(42));
}

#[tokio::test]
async fn biggest_expenses_leave_out_pending_and_future_dated_transactions() {
    let world = world().await;
    let account = world.account("Checking", "Depository", "USD", 5000).await;
    world.transaction(txn(account, 10).date(date(3, 5))).await;
    world
        .transaction(
            txn(account, 20)
                .date(date(3, 5))
                .extra(serde_json::json!({ "simplefin": { "pending": true } })),
        )
        .await;
    world
        .transaction(
            txn(account, 30)
                .date(date(3, 5))
                .extra(serde_json::json!({ "simplefin": { "pending": false } })),
        )
        .await;
    world.transaction(txn(account, 40).date(date(3, 20))).await;
    world.transaction(txn(account, 50).date(date(3, 10))).await;

    let report = ReportTransactions::load(
        &statement(&world).await,
        &period(),
        &TransactionFilters::default(),
        BreakdownSort::Amount,
        SortDirection::Desc,
        10,
    )
    .await
    .unwrap();

    let mut amounts: Vec<Decimal> = report.biggest_expenses.iter().map(|r| r.amount).collect();
    amounts.sort();
    assert_eq!(
        amounts,
        vec![Decimal::from(10), Decimal::from(30), Decimal::from(50)],
        "a pending row and a future-dated one are left out; one dated today stays"
    );
}
