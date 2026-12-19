//! Port of Sure's test/models/holding/materializer_test.rb.
//!

mod common;

use chrono::NaiveDate;
use common::*;
use feat_investments::engine::materializer::{self, Strategy};
use feat_investments::holding::Holding as AppHolding;
use kernel::db::Db;
use kernel::models::Holding;
use kernel::test_support::identify;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use uuid::Uuid;

fn aapl() -> Uuid {
    identify("aapl")
}

fn msft() -> Uuid {
    identify("msft")
}

/// `@family.accounts.create!(name: "Test", balance: 20000, currency: "USD", accountable: Investment.new)`.
async fn new_account(db: &Db) -> Uuid {
    create_account(db, empty_family(), "Test", "USD", 20000).await
}

/// `Holding::Materializer.new(account, strategy:).materialize_holdings`, as of today.
async fn materialize(db: &Db, account: Uuid, strategy: Strategy) {
    materializer::materialize_holdings(db, account, strategy, today(), None)
        .await
        .unwrap();
}

/// The fields of a `Holding.create!` the materializer tests set.
struct NewHolding<'a> {
    security: Uuid,
    date: NaiveDate,
    qty: Decimal,
    price: Decimal,
    amount: Decimal,
    currency: &'a str,
    cost_basis: Option<Decimal>,
    cost_basis_source: Option<&'a str>,
    cost_basis_locked: bool,
    provider: Option<Uuid>,
}

impl<'a> NewHolding<'a> {
    fn new(
        security: Uuid,
        date: NaiveDate,
        qty: Decimal,
        price: Decimal,
        amount: Decimal,
        currency: &'a str,
    ) -> Self {
        NewHolding {
            security,
            date,
            qty,
            price,
            amount,
            currency,
            cost_basis: None,
            cost_basis_source: None,
            cost_basis_locked: false,
            provider: None,
        }
    }

    fn cost_basis(mut self, cost_basis: Decimal) -> Self {
        self.cost_basis = Some(cost_basis);
        self
    }

    fn source(mut self, source: &'a str) -> Self {
        self.cost_basis_source = Some(source);
        self
    }

    fn locked(mut self) -> Self {
        self.cost_basis_locked = true;
        self
    }

    fn provider(mut self, provider: Uuid) -> Self {
        self.provider = Some(provider);
        self
    }
}

/// `@account.holdings.create!(...)` / `Holding.create!(account:, ...)`: returns the new row's id.
async fn insert_holding(db: &Db, account: Uuid, row: NewHolding<'_>) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO holdings (account_id, security_id, date, qty, price, amount, currency, \
           cost_basis, cost_basis_source, cost_basis_locked, account_provider_id, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, now(), now()) RETURNING id",
    )
    .bind(account)
    .bind(row.security)
    .bind(row.date)
    .bind(row.qty)
    .bind(row.price)
    .bind(row.amount)
    .bind(row.currency)
    .bind(row.cost_basis)
    .bind(row.cost_basis_source)
    .bind(row.cost_basis_locked)
    .bind(row.provider)
    .fetch_one(db)
    .await
    .unwrap()
}

/// `holding.reload`.
async fn holding_by_id(db: &Db, id: Uuid) -> Holding {
    sqlx::query_as("SELECT * FROM holdings WHERE id = $1")
        .bind(id)
        .fetch_one(db)
        .await
        .unwrap()
}

/// `@account.holdings.find_by!(security:, date:)`.
async fn holding_on(db: &Db, account: Uuid, security: Uuid, date: NaiveDate) -> Holding {
    sqlx::query_as(
        "SELECT * FROM holdings WHERE account_id = $1 AND security_id = $2 AND date = $3 \
         ORDER BY currency LIMIT 1",
    )
    .bind(account)
    .bind(security)
    .bind(date)
    .fetch_one(db)
    .await
    .unwrap()
}

/// `@account.holdings.find_by!(security:, date:, currency:)`.
async fn holding_in(
    db: &Db,
    account: Uuid,
    security: Uuid,
    date: NaiveDate,
    currency: &str,
) -> Holding {
    sqlx::query_as(
        "SELECT * FROM holdings WHERE account_id = $1 AND security_id = $2 AND date = $3 \
         AND currency = $4 LIMIT 1",
    )
    .bind(account)
    .bind(security)
    .bind(date)
    .bind(currency)
    .fetch_one(db)
    .await
    .unwrap()
}

/// `@account.holdings.where(security: security).order(:date).last`.
async fn latest_holding(db: &Db, account: Uuid, security: Uuid) -> Holding {
    sqlx::query_as(
        "SELECT * FROM holdings WHERE account_id = $1 AND security_id = $2 \
         ORDER BY date DESC LIMIT 1",
    )
    .bind(account)
    .bind(security)
    .fetch_one(db)
    .await
    .unwrap()
}

/// `@account.holdings.count`.
async fn holding_count(db: &Db, account: Uuid) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM holdings WHERE account_id = $1")
        .bind(account)
        .fetch_one(db)
        .await
        .unwrap()
}

/// `Holding.count`.
async fn total_holding_count(db: &Db) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM holdings")
        .fetch_one(db)
        .await
        .unwrap()
}

/// `@account.holdings.where(security:, date:).order(:currency).pluck(:currency, :account_provider_id)`.
async fn currencies_and_providers(
    db: &Db,
    account: Uuid,
    security: Uuid,
    date: NaiveDate,
) -> Vec<(String, Option<Uuid>)> {
    sqlx::query_as(
        "SELECT currency, account_provider_id FROM holdings \
         WHERE account_id = $1 AND security_id = $2 AND date = $3 ORDER BY currency",
    )
    .bind(account)
    .bind(security)
    .bind(date)
    .fetch_all(db)
    .await
    .unwrap()
}

/// `family.coinstats_items.create!` and `AccountProvider.create!(account:, provider:)`, with the
/// provider account in `currency`.
async fn coinstats_provider(db: &Db, family: Uuid, account: Uuid, currency: &str) -> Uuid {
    let item: Uuid = sqlx::query_scalar(
        "INSERT INTO coinstats_items (api_key, family_id, name, created_at, updated_at) \
         VALUES ('test-key', $1, 'CoinStats', now(), now()) RETURNING id",
    )
    .bind(family)
    .fetch_one(db)
    .await
    .unwrap();
    let provider: Uuid = sqlx::query_scalar(
        "INSERT INTO coinstats_accounts (coinstats_item_id, name, currency, created_at, updated_at) \
         VALUES ($1, 'Brokerage', $2, now(), now()) RETURNING id",
    )
    .bind(item)
    .bind(currency)
    .fetch_one(db)
    .await
    .unwrap();
    sqlx::query_scalar(
        "INSERT INTO account_providers (account_id, provider_id, provider_type, created_at, updated_at) \
         VALUES ($1, $2, 'CoinstatsAccount', now(), now()) RETURNING id",
    )
    .bind(account)
    .bind(provider)
    .fetch_one(db)
    .await
    .unwrap()
}

/// `@account.entries.create!(name: "Opening", date:, amount:, currency: "USD", entryable: Valuation.new(kind: "opening_anchor"))`.
async fn opening_anchor(db: &Db, account: Uuid, date: NaiveDate, amount: Decimal) {
    let valuation: Uuid = sqlx::query_scalar(
        "INSERT INTO valuations (kind, created_at, updated_at) VALUES ('opening_anchor', now(), now()) \
         RETURNING id",
    )
    .fetch_one(db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO entries (account_id, name, date, amount, currency, entryable_type, entryable_id, \
           created_at, updated_at) \
         VALUES ($1, 'Opening', $2, $3, 'USD', 'Valuation', $4, now(), now())",
    )
    .bind(account)
    .bind(date)
    .bind(amount)
    .bind(valuation)
    .execute(db)
    .await
    .unwrap();
}

/// `@account.trades.each { |t| t.update!(investment_activity_label: label) }`.
async fn relabel_trades(db: &Db, account: Uuid, label: &str) {
    sqlx::query(
        "UPDATE trades SET investment_activity_label = $2 WHERE id IN ( \
           SELECT entryable_id FROM entries WHERE account_id = $1 AND entryable_type = 'Trade')",
    )
    .bind(account)
    .bind(label)
    .execute(db)
    .await
    .unwrap();
}

/// `Holding.where(security:).update_all(cost_basis:, cost_basis_source:)` on the account.
async fn restate_basis(
    db: &Db,
    account: Uuid,
    security: Uuid,
    cost_basis: Decimal,
    source: Option<&str>,
) {
    sqlx::query(
        "UPDATE holdings SET cost_basis = $3, cost_basis_source = $4 \
         WHERE account_id = $1 AND security_id = $2",
    )
    .bind(account)
    .bind(security)
    .bind(cost_basis)
    .bind(source)
    .execute(db)
    .await
    .unwrap();
}

/// Sure: test/models/holding/materializer_test.rb: "a cost basis carried past a split is restated per post-split share"
#[tokio::test]
async fn a_cost_basis_carried_past_a_split_is_restated_per_post_split_share() {
    let db = fixture_db().await;
    let account = new_account(&db).await;
    let security = create_ticker(&db, "CBSP", "Carried Basis Split").await;
    // (4.days.ago.to_date..Date.current), priced 200 before yesterday and 100 from then on.
    for days in (0..=4).rev() {
        let date = days_ago(days);
        let price = if date < days_ago(1) {
            dec!(200)
        } else {
            dec!(100)
        };
        create_price(&db, security, date, price, "USD").await;
    }

    // An entry so materialisation reaches back past the snapshot's own day; account history starts
    // the day before the first entry.
    opening_anchor(&db, account, days_ago(4), dec!(20000)).await;

    let family = empty_family();
    let provider = coinstats_provider(&db, family, account, "USD").await;

    // The provider's last snapshot, before the split: 10 shares at $100 each.
    insert_holding(
        &db,
        account,
        NewHolding::new(
            security,
            days_ago(3),
            dec!(10),
            dec!(200),
            dec!(2000),
            "USD",
        )
        .cost_basis(dec!(100))
        .source("provider")
        .provider(provider),
    )
    .await;
    create_split(&db, security, days_ago(1), 2, 1).await;

    materialize(&db, account, Strategy::Reverse).await;

    let after_split = holding_on(&db, account, security, today()).await;
    let before_split = holding_on(&db, account, security, days_ago(2)).await;

    assert_eq!(
        before_split.cost_basis,
        Some(dec!(100)),
        "the snapshot's own terms are untouched before the split"
    );
    assert_eq!(
        after_split.cost_basis,
        Some(dec!(50)),
        "the same money over twice the shares"
    );
    assert_eq!(
        before_split.qty * before_split.cost_basis.unwrap(),
        after_split.qty * after_split.cost_basis.unwrap(),
        "a split moves no money, so total recorded cost is unchanged"
    );
}

/// Sure: test/models/holding/materializer_test.rb: "syncs holdings"
#[tokio::test]
async fn syncs_holdings() {
    let db = fixture_db().await;
    let account = new_account(&db).await;
    create_trade(&db, account, aapl(), dec!(1), today(), dec!(200)).await;

    // Should have yesterday's and today's holdings
    let before = holding_count(&db, account).await;
    materialize(&db, account, Strategy::Forward).await;
    assert_eq!(holding_count(&db, account).await - before, 2);
}

/// Sure: test/models/holding/materializer_test.rb: "a transfer clears a stored basis that never recorded where it came from"
#[tokio::test]
async fn a_transfer_clears_a_stored_basis_that_never_recorded_where_it_came_from() {
    let db = fixture_db().await;
    let account = new_account(&db).await;
    create_trade(&db, account, aapl(), dec!(1), today(), dec!(200)).await;
    materialize(&db, account, Strategy::Forward).await;

    restate_basis(&db, account, aapl(), dec!(200), None).await;
    relabel_trades(&db, account, "Transfer").await;
    materialize(&db, account, Strategy::Forward).await;

    assert_eq!(
        latest_holding(&db, account, aapl()).await.cost_basis,
        None,
        "a source-less figure outlived the transfer"
    );
}

/// Sure: test/models/holding/materializer_test.rb: "a transfer leaves a provider cost basis alone"
#[tokio::test]
async fn a_transfer_leaves_a_provider_cost_basis_alone() {
    let db = fixture_db().await;
    let account = new_account(&db).await;
    create_trade(&db, account, aapl(), dec!(1), today(), dec!(200)).await;
    materialize(&db, account, Strategy::Forward).await;

    restate_basis(&db, account, aapl(), dec!(150), Some("provider")).await;
    relabel_trades(&db, account, "Transfer").await;
    materialize(&db, account, Strategy::Forward).await;

    assert_eq!(
        latest_holding(&db, account, aapl()).await.cost_basis,
        Some(dec!(150))
    );
}

/// Sure: test/models/holding/materializer_test.rb: "an ordinary purchase still gets its calculated basis"
#[tokio::test]
async fn an_ordinary_purchase_still_gets_its_calculated_basis() {
    let db = fixture_db().await;
    let account = new_account(&db).await;
    create_trade(&db, account, aapl(), dec!(1), today(), dec!(200)).await;

    materialize(&db, account, Strategy::Forward).await;

    assert_eq!(
        latest_holding(&db, account, aapl()).await.cost_basis,
        Some(dec!(200))
    );
}

/// Sure: test/models/holding/materializer_test.rb: "purges stale holdings for unlinked accounts"
#[tokio::test]
async fn purges_stale_holdings_for_unlinked_accounts() {
    let db = fixture_db().await;
    let account = new_account(&db).await;
    // Since the account has no entries, there should be no holdings
    insert_holding(
        &db,
        account,
        NewHolding::new(aapl(), today(), dec!(1), dec!(100), dec!(100), "USD"),
    )
    .await;

    let before = total_holding_count(&db).await;
    materialize(&db, account, Strategy::Forward).await;
    assert_eq!(total_holding_count(&db).await, before - 1);
}

/// Sure: test/models/holding/materializer_test.rb: "preserves provider cost_basis when trade-derived cost_basis is nil"
#[tokio::test]
async fn preserves_provider_cost_basis_when_trade_derived_cost_basis_is_nil() {
    let db = fixture_db().await;
    let account = new_account(&db).await;
    // Simulate a provider-imported holding with cost_basis (e.g., from SimpleFIN)
    // This is the realistic scenario: linked account with provider holdings but no trades
    let provider_cost_basis = dec!(150.00);
    insert_holding(
        &db,
        account,
        NewHolding::new(aapl(), today(), dec!(10), dec!(200), dec!(2000), "USD")
            .cost_basis(provider_cost_basis),
    )
    .await;

    // Use :reverse strategy (what linked accounts use) - doesn't purge holdings
    // The AAPL holding has no trades, so computed cost_basis is nil
    // The materializer should preserve the provider cost_basis, not overwrite with nil
    materialize(&db, account, Strategy::Reverse).await;

    let holding = holding_on(&db, account, aapl(), today()).await;
    assert_eq!(
        holding.cost_basis,
        Some(provider_cost_basis),
        "Provider cost_basis should be preserved when no trades exist for this security"
    );
}

/// Sure: test/models/holding/materializer_test.rb: "updates cost_basis when trade-derived cost_basis is available"
#[tokio::test]
async fn updates_cost_basis_when_trade_derived_cost_basis_is_available() {
    let db = fixture_db().await;
    let account = new_account(&db).await;
    // Create a holding with provider cost_basis
    insert_holding(
        &db,
        account,
        NewHolding::new(aapl(), today(), dec!(10), dec!(200), dec!(2000), "USD")
            .cost_basis(dec!(150.00)), // Provider says $150
    )
    .await;

    // Create a trade that gives us a different cost basis
    create_trade(&db, account, aapl(), dec!(10), today(), dec!(180)).await;

    // Use :reverse strategy - with trades, it should compute cost_basis from them
    materialize(&db, account, Strategy::Reverse).await;

    let holding = holding_on(&db, account, aapl(), today()).await;
    assert_eq!(
        holding.cost_basis,
        Some(dec!(180.00)),
        "Trade-derived cost_basis should override provider cost_basis when available"
    );
}

/// Sure: test/models/holding/materializer_test.rb: "recalculates calculated cost_basis when new trades are added"
#[tokio::test]
async fn recalculates_calculated_cost_basis_when_new_trades_are_added() {
    let db = fixture_db().await;
    let account = new_account(&db).await;
    let date = today();

    create_trade(&db, account, aapl(), dec!(1), date, dec!(3000)).await;
    materialize(&db, account, Strategy::Forward).await;

    let holding = holding_in(&db, account, aapl(), date, "USD").await;
    assert_eq!(holding.cost_basis_source.as_deref(), Some("calculated"));
    assert_eq!(holding.cost_basis, Some(dec!(3000.0)));

    create_trade(&db, account, aapl(), dec!(1), date, dec!(2500)).await;
    materialize(&db, account, Strategy::Forward).await;

    let holding = holding_in(&db, account, aapl(), date, "USD").await;
    assert_eq!(holding.cost_basis_source.as_deref(), Some("calculated"));
    assert_eq!(holding.cost_basis, Some(dec!(2750.0)));
}

/// Sure: test/models/holding/materializer_test.rb: "preserves calculated history for provider-sourced holdings on reverse materialization"
#[tokio::test]
async fn preserves_calculated_history_for_provider_sourced_holdings_on_reverse_materialization() {
    let db = fixture_db().await;
    let account = new_account(&db).await;
    let account_provider = coinstats_provider(&db, empty_family(), account, "USD").await;

    insert_holding(
        &db,
        account,
        NewHolding::new(aapl(), today(), dec!(10), dec!(200), dec!(2000), "USD")
            .provider(account_provider),
    )
    .await;

    materialize(&db, account, Strategy::Reverse).await;

    let today_holding = holding_in(&db, account, aapl(), today(), "USD").await;
    let yesterday_holding = holding_in(&db, account, aapl(), days_ago(1), "USD").await;

    assert_eq!(today_holding.account_provider_id, Some(account_provider));
    assert_eq!(yesterday_holding.account_provider_id, None);
    assert_eq!(yesterday_holding.qty, dec!(10));
    assert_eq!(
        yesterday_holding.qty * yesterday_holding.price,
        yesterday_holding.amount
    );
}

/// Sure: test/models/holding/materializer_test.rb: "cleans up calculated current-day holdings when a provider snapshot exists in another currency"
#[tokio::test]
async fn cleans_up_calculated_current_day_holdings_when_a_provider_snapshot_exists_in_another_currency()
 {
    let db = fixture_db().await;
    let account = new_account(&db).await;
    create_rate(&db, "EUR", "USD", today(), dec!(1.2)).await;
    let account_provider = coinstats_provider(&db, empty_family(), account, "USD").await;

    insert_holding(
        &db,
        account,
        NewHolding::new(aapl(), today(), dec!(10), dec!(200), dec!(2000), "EUR")
            .provider(account_provider)
            .cost_basis(dec!(150)),
    )
    .await;

    materialize(&db, account, Strategy::Reverse).await;

    let today_holdings = currencies_and_providers(&db, account, aapl(), today()).await;

    assert_eq!(
        today_holdings,
        vec![("EUR".to_string(), Some(account_provider))]
    );
}

/// Sure: test/models/holding/materializer_test.rb: "cleans up calculated holdings on earlier provider snapshot dates when the snapshot is in another currency"
#[tokio::test]
async fn cleans_up_calculated_holdings_on_earlier_provider_snapshot_dates_when_the_snapshot_is_in_another_currency()
 {
    let db = fixture_db().await;
    let account = new_account(&db).await;
    for date in [days_ago(1), today()] {
        create_rate(&db, "EUR", "USD", date, dec!(1.2)).await;
    }
    let account_provider = coinstats_provider(&db, empty_family(), account, "USD").await;

    for date in [days_ago(1), today()] {
        insert_holding(
            &db,
            account,
            NewHolding::new(aapl(), date, dec!(10), dec!(200), dec!(2000), "EUR")
                .provider(account_provider),
        )
        .await;
    }

    materialize(&db, account, Strategy::Reverse).await;

    let yesterday_holdings = currencies_and_providers(&db, account, aapl(), days_ago(1)).await;

    assert_eq!(
        yesterday_holdings,
        vec![("EUR".to_string(), Some(account_provider))]
    );
}

/// Sure: test/models/holding/materializer_test.rb: "cleans up calculated holdings for each provider security only on its own snapshot dates"
#[tokio::test]
async fn cleans_up_calculated_holdings_for_each_provider_security_only_on_its_own_snapshot_dates() {
    let db = fixture_db().await;
    let account = new_account(&db).await;
    for date in [days_ago(1), today()] {
        create_rate(&db, "EUR", "USD", date, dec!(1.2)).await;
    }
    let account_provider = coinstats_provider(&db, empty_family(), account, "USD").await;

    let provider_rows = [
        (aapl(), vec![days_ago(1), today()]),
        (msft(), vec![today()]),
    ];
    for (security, dates) in &provider_rows {
        for date in dates {
            insert_holding(
                &db,
                account,
                NewHolding::new(*security, *date, dec!(10), dec!(200), dec!(2000), "EUR")
                    .provider(account_provider),
            )
            .await;
        }
    }

    // Calculated rows from an earlier sync: AAPL and MSFT on both days.
    for security in [aapl(), msft()] {
        for date in [days_ago(1), today()] {
            insert_holding(
                &db,
                account,
                NewHolding::new(security, date, dec!(10), dec!(240), dec!(2400), "USD"),
            )
            .await;
        }
    }

    materialize(&db, account, Strategy::Reverse).await;

    for (security, dates) in &provider_rows {
        for date in dates {
            assert_eq!(
                currencies_and_providers(&db, account, *security, *date)
                    .await
                    .into_iter()
                    .map(|(_, provider)| provider)
                    .collect::<Vec<_>>(),
                vec![Some(account_provider)]
            );
        }
    }

    let msft_yesterday = currencies_and_providers(&db, account, msft(), days_ago(1)).await;
    assert_eq!(msft_yesterday, vec![("USD".to_string(), None)]);
}

/// Sure: test/models/holding/materializer_test.rb: "carries forward provider cost_basis to calculated rows past the provider snapshot date"
#[tokio::test]
async fn carries_forward_provider_cost_basis_to_calculated_rows_past_the_provider_snapshot_date() {
    let db = fixture_db().await;
    let account = new_account(&db).await;
    let account_provider = coinstats_provider(&db, empty_family(), account, "USD").await;

    // Provider snapshot two days ago with known cost basis, but no trades.
    // This mirrors IBKR Flex where the export ends on Friday but today is Sunday.
    insert_holding(
        &db,
        account,
        NewHolding::new(aapl(), days_ago(2), dec!(10), dec!(200), dec!(2000), "USD")
            .provider(account_provider)
            .cost_basis(dec!(125.50))
            .source("provider"),
    )
    .await;

    materialize(&db, account, Strategy::Reverse).await;

    let today_holding = holding_in(&db, account, aapl(), today(), "USD").await;
    assert_eq!(
        today_holding.account_provider_id, None,
        "Today's row is calculated, not a provider snapshot"
    );
    assert_eq!(
        today_holding.cost_basis,
        Some(dec!(125.50)),
        "Today's calculated row should inherit the provider's cost_basis so trend/return calcs work"
    );
    assert_eq!(today_holding.cost_basis_source.as_deref(), Some("provider"));
}

/// Sure: test/models/holding/materializer_test.rb: "does not overwrite an existing calculated cost_basis with provider carry-forward"
#[tokio::test]
async fn does_not_overwrite_an_existing_calculated_cost_basis_with_provider_carry_forward() {
    let db = fixture_db().await;
    let account = new_account(&db).await;
    let account_provider = coinstats_provider(&db, empty_family(), account, "USD").await;

    insert_holding(
        &db,
        account,
        NewHolding::new(aapl(), days_ago(2), dec!(10), dec!(200), dec!(2000), "USD")
            .provider(account_provider)
            .cost_basis(dec!(125.50))
            .source("provider"),
    )
    .await;

    // Pre-existing calculated row for today (e.g., from a prior trade-derived run)
    insert_holding(
        &db,
        account,
        NewHolding::new(aapl(), today(), dec!(10), dec!(200), dec!(2000), "USD")
            .cost_basis(dec!(180.00))
            .source("calculated"),
    )
    .await;

    materialize(&db, account, Strategy::Reverse).await;

    let today_holding = holding_in(&db, account, aapl(), today(), "USD").await;
    assert_eq!(
        today_holding.cost_basis,
        Some(dec!(180.00)),
        "Existing calculated cost_basis must beat provider carry-forward"
    );
    assert_eq!(
        today_holding.cost_basis_source.as_deref(),
        Some("calculated")
    );
}

/// Sure: test/models/holding/materializer_test.rb: "refreshes stale provider carry-forward when a newer provider snapshot arrives"
#[tokio::test]
async fn refreshes_stale_provider_carry_forward_when_a_newer_provider_snapshot_arrives() {
    let db = fixture_db().await;
    let account = new_account(&db).await;
    let account_provider = coinstats_provider(&db, empty_family(), account, "USD").await;

    // With no entries, start_date = yesterday, so materializer only descends to
    // yesterday. Use an older date so the second snapshot doesn't land on a date
    // the materializer already owns.
    insert_holding(
        &db,
        account,
        NewHolding::new(aapl(), days_ago(5), dec!(10), dec!(200), dec!(2000), "USD")
            .provider(account_provider)
            .cost_basis(dec!(100.00))
            .source("provider"),
    )
    .await;

    materialize(&db, account, Strategy::Reverse).await;

    let today_holding = holding_in(&db, account, aapl(), today(), "USD").await;
    assert_eq!(today_holding.cost_basis, Some(dec!(100.00)));

    // Provider publishes a newer snapshot with an updated cost_basis on a date
    // that falls outside the materializer's window (older than start_date).
    insert_holding(
        &db,
        account,
        NewHolding::new(aapl(), days_ago(3), dec!(10), dec!(210), dec!(2100), "USD")
            .provider(account_provider)
            .cost_basis(dec!(150.00))
            .source("provider"),
    )
    .await;

    materialize(&db, account, Strategy::Reverse).await;

    let today_holding = holding_in(&db, account, aapl(), today(), "USD").await;
    assert_eq!(
        today_holding.cost_basis,
        Some(dec!(150.00)),
        "Carry-forward should update to the newer provider snapshot value"
    );
    assert_eq!(today_holding.cost_basis_source.as_deref(), Some("provider"));
}

/// Sure: test/models/holding/materializer_test.rb: "carry-forward is a no-op for forward-strategy accounts without provider holdings"
#[tokio::test]
async fn carry_forward_is_a_no_op_for_forward_strategy_accounts_without_provider_holdings() {
    let db = fixture_db().await;
    let account = new_account(&db).await;
    create_trade(&db, account, aapl(), dec!(5), today(), dec!(200)).await;

    materialize(&db, account, Strategy::Forward).await;

    let today_holding = holding_in(&db, account, aapl(), today(), "USD").await;
    assert_eq!(
        today_holding.cost_basis_source.as_deref(),
        Some("calculated")
    );
    assert_eq!(
        today_holding.cost_basis,
        Some(dec!(200.00)),
        "Forward strategy with no provider rows should compute cost_basis from trades normally"
    );
}

/// Sure: test/models/holding/materializer_test.rb: "does not overwrite a zero-valued manual cost_basis with provider carry-forward"
#[tokio::test]
async fn does_not_overwrite_a_zero_valued_manual_cost_basis_with_provider_carry_forward() {
    let db = fixture_db().await;
    let account = new_account(&db).await;
    let account_provider = coinstats_provider(&db, empty_family(), account, "USD").await;

    insert_holding(
        &db,
        account,
        NewHolding::new(aapl(), days_ago(2), dec!(10), dec!(200), dec!(2000), "USD")
            .provider(account_provider)
            .cost_basis(dec!(125.50))
            .source("provider"),
    )
    .await;

    // Free shares: legitimate zero-cost basis recorded manually
    insert_holding(
        &db,
        account,
        NewHolding::new(aapl(), today(), dec!(10), dec!(200), dec!(2000), "USD")
            .cost_basis(dec!(0))
            .source("manual"),
    )
    .await;

    materialize(&db, account, Strategy::Reverse).await;

    let today_holding = holding_in(&db, account, aapl(), today(), "USD").await;
    assert_eq!(
        today_holding.cost_basis,
        Some(dec!(0)),
        "Zero-valued manual cost_basis (e.g., free shares) must not be overwritten by provider carry-forward"
    );
    assert_eq!(today_holding.cost_basis_source.as_deref(), Some("manual"));
}

/// Sure: test/models/holding/materializer_test.rb: "carry-forward converts provider cost_basis currency when provider and calculated currencies differ"
#[tokio::test]
async fn carry_forward_converts_provider_cost_basis_currency_when_provider_and_calculated_currencies_differ()
 {
    let db = fixture_db().await;
    let account = new_account(&db).await;
    let snap_date = days_ago(2);
    create_rate(&db, "EUR", "USD", snap_date, dec!(1.2)).await;

    let account_provider = coinstats_provider(&db, empty_family(), account, "EUR").await;

    insert_holding(
        &db,
        account,
        NewHolding::new(aapl(), snap_date, dec!(10), dec!(200), dec!(2000), "EUR")
            .provider(account_provider)
            .cost_basis(dec!(100.00))
            .source("provider"),
    )
    .await;

    materialize(&db, account, Strategy::Reverse).await;

    let today_holding = holding_in(&db, account, aapl(), today(), "USD").await;
    let cost = today_holding.cost_basis.unwrap();
    assert!(
        (cost - dec!(120.00)).abs() <= dec!(0.01),
        "Provider cost_basis in EUR should be converted to USD at the snapshot-date exchange rate, got {cost}"
    );
    assert_eq!(today_holding.cost_basis_source.as_deref(), Some("provider"));
}

/// Sure: test/models/holding/materializer_test.rb: "carry-forward skips provider cost_basis when FX conversion raises Money::ConversionError"
#[tokio::test]
async fn carry_forward_skips_provider_cost_basis_when_fx_conversion_raises_money_conversion_error()
{
    let db = fixture_db().await;
    let account = new_account(&db).await;
    let snap_date = days_ago(2);
    // No ExchangeRate created — EUR→USD conversion will raise Money::ConversionError

    let account_provider = coinstats_provider(&db, empty_family(), account, "EUR").await;

    insert_holding(
        &db,
        account,
        NewHolding::new(aapl(), snap_date, dec!(10), dec!(200), dec!(2000), "EUR")
            .provider(account_provider)
            .cost_basis(dec!(100.00))
            .source("provider"),
    )
    .await;

    materialize(&db, account, Strategy::Reverse).await;

    let today_holding = holding_in(&db, account, aapl(), today(), "USD").await;
    assert_eq!(
        today_holding.cost_basis, None,
        "Carry-forward should be skipped gracefully when currency conversion fails"
    );
}

/// Sure: test/models/holding/materializer_test.rb: "preserves same-day non-provider holdings for securities absent from the provider snapshot"
#[tokio::test]
async fn preserves_same_day_non_provider_holdings_for_securities_absent_from_the_provider_snapshot()
{
    let db = fixture_db().await;
    let account = new_account(&db).await;
    create_rate(&db, "EUR", "USD", today(), dec!(1.2)).await;
    let account_provider = coinstats_provider(&db, empty_family(), account, "USD").await;

    insert_holding(
        &db,
        account,
        NewHolding::new(aapl(), today(), dec!(10), dec!(200), dec!(2000), "EUR")
            .provider(account_provider)
            .cost_basis(dec!(150)),
    )
    .await;

    let manual_holding = insert_holding(
        &db,
        account,
        NewHolding::new(msft(), today(), dec!(3), dec!(250), dec!(750), "USD")
            .cost_basis(dec!(225))
            .source("manual")
            .locked(),
    )
    .await;

    materialize(&db, account, Strategy::Reverse).await;

    let manual = holding_by_id(&db, manual_holding).await;
    assert_eq!(manual.id, manual_holding);
    assert_eq!(manual.security_id, msft());
    assert_eq!(manual.account_provider_id, None);

    let mut today_holdings: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT security_id, currency FROM holdings WHERE account_id = $1 AND date = $2",
    )
    .bind(account)
    .bind(today())
    .fetch_all(&*db)
    .await
    .unwrap();
    today_holdings.sort();
    let mut expected = vec![(aapl(), "EUR".to_string()), (msft(), "USD".to_string())];
    expected.sort();
    assert_eq!(today_holdings, expected);
}

/// `latest_holding.avg_cost`.
async fn latest_avg_cost(db: &Db, account: Uuid, security: Uuid) -> Option<kernel::money::Money> {
    let id = latest_holding(db, account, security).await.id;
    AppHolding::find(db, id)
        .await
        .unwrap()
        .avg_cost(db)
        .await
        .unwrap()
}

/// Materialised first and relabelled after, because that is the case that matters: a position
/// already carrying a figure worked out before anyone knew the movement was a transfer.
///
/// Sure: test/models/holding/materializer_test.rb: "a transfer clears a cost basis this app had worked out"
#[tokio::test]
async fn a_transfer_clears_a_cost_basis_this_app_had_worked_out() {
    let db = fixture_db().await;
    let account = new_account(&db).await;
    create_trade(&db, account, aapl(), dec!(1), today(), dec!(200)).await;
    materialize(&db, account, Strategy::Forward).await;
    assert_eq!(
        latest_holding(&db, account, aapl()).await.cost_basis,
        Some(dec!(200)),
        "nothing was stored to clear"
    );

    relabel_trades(&db, account, "Transfer").await;
    materialize(&db, account, Strategy::Forward).await;

    let latest = latest_holding(&db, account, aapl()).await;
    assert_eq!(
        latest.cost_basis, None,
        "the stale calculated figure survived the transfer"
    );
    assert_eq!(latest.cost_basis_source, None);
    assert_eq!(latest_avg_cost(&db, account, aapl()).await, None);
}

/// Sure: test/models/holding/materializer_test.rb: "a sweep in clears a cost basis this app had worked out"
#[tokio::test]
async fn a_sweep_in_clears_a_cost_basis_this_app_had_worked_out() {
    let db = fixture_db().await;
    let account = new_account(&db).await;
    create_trade(&db, account, aapl(), dec!(1), today(), dec!(200)).await;
    materialize(&db, account, Strategy::Forward).await;
    assert_eq!(
        latest_holding(&db, account, aapl()).await.cost_basis,
        Some(dec!(200))
    );

    relabel_trades(&db, account, "Sweep In").await;
    materialize(&db, account, Strategy::Forward).await;

    let latest = latest_holding(&db, account, aapl()).await;
    assert_eq!(latest.cost_basis, None);
    assert_eq!(latest.cost_basis_source, None);
    assert_eq!(latest_avg_cost(&db, account, aapl()).await, None);
}

// ---- Manual cost basis locks: carry, blend, unlock ----

fn tomorrow() -> NaiveDate {
    days_from_now(1)
}

/// `Holding::Materializer.new(account, strategy: :forward).materialize_holdings` with the clock at `on`.
async fn materialize_on(db: &Db, account: Uuid, on: NaiveDate) {
    materializer::materialize_holdings(db, account, Strategy::Forward, on, None)
        .await
        .unwrap();
}

/// `row.set_manual_cost_basis!(value)` on the AAPL row of `date`.
async fn lock_row(db: &Db, account: Uuid, security: Uuid, date: NaiveDate, value: Decimal) {
    let id = holding_on(db, account, security, date).await.id;
    AppHolding::find(db, id)
        .await
        .unwrap()
        .set_manual_cost_basis(db, value)
        .await
        .unwrap();
}

/// `row.unlock_cost_basis!`.
async fn unlock_row(db: &Db, id: Uuid) {
    AppHolding::find(db, id)
        .await
        .unwrap()
        .unlock_cost_basis(db)
        .await
        .unwrap();
}

async fn avg_cost_of(db: &Db, id: Uuid) -> Option<Decimal> {
    AppHolding::find(db, id)
        .await
        .unwrap()
        .avg_cost(db)
        .await
        .unwrap()
        .map(|money| money.amount())
}

/// `[cost_basis, locked?, carried?]` of a row.
fn lock_state(row: &Holding) -> (Option<Decimal>, bool, bool) {
    (
        row.cost_basis,
        row.cost_basis_locked,
        row.cost_basis_carried,
    )
}

/// `assert_lock_row_shows(expected, date)`.
async fn assert_lock_row_shows(db: &Db, account: Uuid, expected: Decimal, date: NaiveDate) {
    let row = holding_on(db, account, aapl(), date).await;
    assert_eq!(lock_state(&row), (Some(expected), true, false));
}

/// The AAPL rows dated before `date`, with their cost basis.
async fn rows_before(
    db: &Db,
    account: Uuid,
    security: Uuid,
    date: NaiveDate,
) -> Vec<(NaiveDate, Option<Decimal>)> {
    sqlx::query_as(
        "SELECT date, cost_basis FROM holdings WHERE account_id = $1 AND security_id = $2 \
           AND date < $3 ORDER BY date",
    )
    .bind(account)
    .bind(security)
    .bind(date)
    .fetch_all(db)
    .await
    .unwrap()
}

/// Sure: test/models/holding/materializer_test.rb: "a manual cost basis carries to the next day's row"
#[tokio::test]
async fn a_manual_cost_basis_carries_to_the_next_day_s_row() {
    let db = fixture_db().await;
    let account = new_account(&db).await;
    create_trade(&db, account, aapl(), dec!(1), days_ago(2), dec!(200)).await;
    materialize(&db, account, Strategy::Forward).await;
    let latest = latest_holding(&db, account, aapl()).await;
    lock_row(&db, account, aapl(), latest.date, dec!(150)).await;
    let locked_date = latest.date;

    materialize_on(&db, account, tomorrow()).await;
    let next = latest_holding(&db, account, aapl()).await;
    assert!(
        next.date > locked_date,
        "no new row was written, so nothing was tested"
    );
    assert_eq!(
        next.cost_basis,
        Some(dec!(150)),
        "the next day's row took the calculated figure"
    );
    assert_eq!(next.cost_basis_source.as_deref(), Some("manual"));
    assert!(next.cost_basis_locked);
}

/// Sure: test/models/holding/materializer_test.rb: "a manual cost basis on a transferred-in position carries to the next day's row"
#[tokio::test]
async fn a_manual_cost_basis_on_a_transferred_in_position_carries_to_the_next_day_s_row() {
    let db = fixture_db().await;
    let account = new_account(&db).await;
    create_trade(&db, account, aapl(), dec!(1), days_ago(2), dec!(200)).await;
    relabel_trades(&db, account, "Transfer").await;
    materialize(&db, account, Strategy::Forward).await;
    assert_eq!(
        latest_avg_cost(&db, account, aapl()).await,
        None,
        "precondition: a transfer leaves the basis unknown"
    );
    let latest = latest_holding(&db, account, aapl()).await;
    lock_row(&db, account, aapl(), latest.date, dec!(150)).await;

    materialize_on(&db, account, tomorrow()).await;
    let next = latest_holding(&db, account, aapl()).await;
    assert_eq!(
        avg_cost_of(&db, next.id).await,
        Some(dec!(150)),
        "the user's figure did not survive the next day's sync"
    );
}

/// Sure: test/models/holding/materializer_test.rb: "a buy after a manual cost basis blends into the locked figure"
#[tokio::test]
async fn a_buy_after_a_manual_cost_basis_blends_into_the_locked_figure() {
    let db = fixture_db().await;
    let account = new_account(&db).await;
    create_trade(&db, account, aapl(), dec!(1), days_ago(2), dec!(200)).await;
    materialize(&db, account, Strategy::Forward).await;
    let latest = latest_holding(&db, account, aapl()).await;
    lock_row(&db, account, aapl(), latest.date, dec!(150)).await;

    create_trade(&db, account, aapl(), dec!(1), tomorrow(), dec!(200)).await;
    materialize_on(&db, account, tomorrow()).await;
    let next = latest_holding(&db, account, aapl()).await;
    assert_eq!(
        next.qty,
        dec!(2),
        "precondition: the later buy is not on the latest row"
    );
    assert_eq!(
        next.cost_basis,
        Some(dec!(175)),
        "expected (150 x 1 + 200 x 1) / 2"
    );
    assert!(
        !next.cost_basis_locked,
        "a row the trades moved on from is the calculation's, not the user's"
    );
}

/// Sure: test/models/holding/materializer_test.rb: "a buy after a manual cost basis on a transferred-in position blends into the locked figure"
#[tokio::test]
async fn a_buy_after_a_manual_cost_basis_on_a_transferred_in_position_blends_into_the_locked_figure()
 {
    let db = fixture_db().await;
    let account = new_account(&db).await;
    create_trade(&db, account, aapl(), dec!(1), days_ago(2), dec!(200)).await;
    relabel_trades(&db, account, "Transfer").await;
    materialize(&db, account, Strategy::Forward).await;
    let latest = latest_holding(&db, account, aapl()).await;
    lock_row(&db, account, aapl(), latest.date, dec!(150)).await;

    create_trade(&db, account, aapl(), dec!(1), tomorrow(), dec!(200)).await;
    materialize_on(&db, account, tomorrow()).await;
    let next = latest_holding(&db, account, aapl()).await;
    assert_eq!(
        avg_cost_of(&db, next.id).await,
        Some(dec!(175)),
        "nil means the position went back to unknown"
    );
}

/// Sure: test/models/holding/materializer_test.rb: "a sell after a manual cost basis keeps the per-share figure"
#[tokio::test]
async fn a_sell_after_a_manual_cost_basis_keeps_the_per_share_figure() {
    let db = fixture_db().await;
    let account = new_account(&db).await;
    create_trade(&db, account, aapl(), dec!(2), days_ago(2), dec!(200)).await;
    materialize(&db, account, Strategy::Forward).await;
    let latest = latest_holding(&db, account, aapl()).await;
    lock_row(&db, account, aapl(), latest.date, dec!(150)).await;

    let sale = create_trade(&db, account, aapl(), dec!(-1), tomorrow(), dec!(250)).await;
    materialize_on(&db, account, tomorrow()).await;
    let next = latest_holding(&db, account, aapl()).await;
    assert_eq!(next.qty, dec!(1));
    assert_eq!(next.cost_basis, Some(dec!(150)));
    let gain = feat_investments::trade::TradeRecord::find(&db, sale.entry_id)
        .await
        .unwrap()
        .realized_gain_loss(&db)
        .await
        .unwrap()
        .map(|trend| trend.value().amount());
    assert_eq!(gain, Some(dec!(100)), "250 - 150, not 250 - 200");
}

/// Sure: test/models/holding/materializer_test.rb: "a full close and repurchase after a manual cost basis starts fresh"
#[tokio::test]
async fn a_full_close_and_repurchase_after_a_manual_cost_basis_starts_fresh() {
    let db = fixture_db().await;
    let account = new_account(&db).await;
    create_trade(&db, account, aapl(), dec!(1), days_ago(3), dec!(200)).await;
    materialize(&db, account, Strategy::Forward).await;
    lock_row(&db, account, aapl(), days_ago(3), dec!(150)).await;
    create_trade(&db, account, aapl(), dec!(-1), days_ago(2), dec!(250)).await;
    create_trade(&db, account, aapl(), dec!(1), days_ago(1), dec!(300)).await;

    materialize(&db, account, Strategy::Forward).await;

    let latest = latest_holding(&db, account, aapl()).await;
    assert_eq!(latest.cost_basis, Some(dec!(300)));
    assert_eq!(latest.cost_basis_source.as_deref(), Some("calculated"));
}

/// Sure: test/models/holding/materializer_test.rb: "the latest of two locked rows is the opening basis"
#[tokio::test]
async fn the_latest_of_two_locked_rows_is_the_opening_basis() {
    let db = fixture_db().await;
    let account = new_account(&db).await;
    create_trade(&db, account, aapl(), dec!(1), days_ago(4), dec!(200)).await;
    materialize(&db, account, Strategy::Forward).await;
    lock_row(&db, account, aapl(), days_ago(4), dec!(150)).await;
    lock_row(&db, account, aapl(), days_ago(2), dec!(120)).await;

    materialize(&db, account, Strategy::Forward).await;

    assert_eq!(
        latest_holding(&db, account, aapl()).await.cost_basis,
        Some(dec!(120))
    );
    assert_eq!(
        holding_on(&db, account, aapl(), days_ago(3))
            .await
            .cost_basis,
        Some(dec!(150)),
        "the first lock still covers the day between"
    );
}

/// Sure: test/models/holding/materializer_test.rb: "a same-figure lock after a buy is the opening basis"
#[tokio::test]
async fn a_same_figure_lock_after_a_buy_is_the_opening_basis() {
    let db = fixture_db().await;
    let account = new_account(&db).await;
    create_trade(&db, account, aapl(), dec!(1), days_ago(4), dec!(200)).await;
    materialize(&db, account, Strategy::Forward).await;
    lock_row(&db, account, aapl(), days_ago(4), dec!(150)).await;
    create_trade(&db, account, aapl(), dec!(1), days_ago(3), dec!(200)).await;
    materialize(&db, account, Strategy::Forward).await;
    assert_eq!(
        latest_holding(&db, account, aapl()).await.cost_basis,
        Some(dec!(175)),
        "precondition: the buy blended into the first lock"
    );

    lock_row(&db, account, aapl(), days_ago(2), dec!(150)).await;
    materialize(&db, account, Strategy::Forward).await;

    assert_eq!(
        latest_holding(&db, account, aapl()).await.cost_basis,
        Some(dec!(150))
    );
    assert_eq!(
        holding_on(&db, account, aapl(), days_ago(3))
            .await
            .cost_basis,
        Some(dec!(175)),
        "the first lock still covers the day of the buy"
    );
}

/// Sure: test/models/holding/materializer_test.rb: "locked copies from before the carried mark keep their figure until the latest is unlocked"
#[tokio::test]
async fn locked_copies_from_before_the_carried_mark_keep_their_figure_until_the_latest_is_unlocked()
{
    let db = fixture_db().await;
    let account = new_account(&db).await;
    create_trade(&db, account, aapl(), dec!(1), days_ago(4), dec!(200)).await;
    create_trade(&db, account, aapl(), dec!(1), days_ago(3), dec!(200)).await;
    materialize(&db, account, Strategy::Forward).await;
    assert_eq!(
        latest_holding(&db, account, aapl()).await.cost_basis,
        Some(dec!(200)),
        "precondition: the calculated figure differs from the copies"
    );
    sqlx::query(
        "UPDATE holdings SET cost_basis = 150, cost_basis_source = 'manual', cost_basis_locked = true, \
           cost_basis_carried = false WHERE account_id = $1 AND security_id = $2",
    )
    .bind(account)
    .bind(aapl())
    .execute(&*db)
    .await
    .unwrap();

    materialize(&db, account, Strategy::Forward).await;
    assert_eq!(
        latest_holding(&db, account, aapl()).await.cost_basis,
        Some(dec!(150)),
        "the upgrade moved a figure the user was already shown"
    );

    unlock_row(&db, latest_holding(&db, account, aapl()).await.id).await;
    materialize(&db, account, Strategy::Forward).await;

    assert_eq!(
        latest_holding(&db, account, aapl()).await.cost_basis,
        Some(dec!(200))
    );
    let locked: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM holdings WHERE account_id = $1 AND security_id = $2 AND cost_basis_locked",
    )
    .bind(account)
    .bind(aapl())
    .fetch_one(&*db)
    .await
    .unwrap();
    assert_eq!(locked, 0);
}

/// Sure: test/models/holding/materializer_test.rb: "a transfer-in after a manual cost basis makes the position unknown"
#[tokio::test]
async fn a_transfer_in_after_a_manual_cost_basis_makes_the_position_unknown() {
    let db = fixture_db().await;
    let account = new_account(&db).await;
    create_trade(&db, account, aapl(), dec!(1), days_ago(2), dec!(200)).await;
    materialize(&db, account, Strategy::Forward).await;
    let latest = latest_holding(&db, account, aapl()).await;
    lock_row(&db, account, aapl(), latest.date, dec!(150)).await;

    let transfer = create_trade(&db, account, aapl(), dec!(1), tomorrow(), dec!(200)).await;
    set_trade_label(&db, transfer.entry_id, "Transfer").await;
    materialize_on(&db, account, tomorrow()).await;
    let next = latest_holding(&db, account, aapl()).await;
    assert_eq!(avg_cost_of(&db, next.id).await, None);
}

/// Sure: test/models/holding/materializer_test.rb: "unlocking stops the carry-forward"
#[tokio::test]
async fn unlocking_stops_the_carry_forward() {
    let db = fixture_db().await;
    let account = new_account(&db).await;
    create_trade(&db, account, aapl(), dec!(1), days_ago(2), dec!(200)).await;
    materialize(&db, account, Strategy::Forward).await;
    let latest = latest_holding(&db, account, aapl()).await;
    lock_row(&db, account, aapl(), latest.date, dec!(150)).await;

    materialize_on(&db, account, tomorrow()).await;
    unlock_row(&db, latest_holding(&db, account, aapl()).await.id).await;
    materialize_on(&db, account, tomorrow()).await;
    let next = latest_holding(&db, account, aapl()).await;
    assert_eq!(
        next.cost_basis,
        Some(dec!(200)),
        "an earlier locked row was still rolled forward"
    );
    assert_eq!(next.cost_basis_source.as_deref(), Some("calculated"));
}

/// Sure: test/models/holding/materializer_test.rb: "rows dated before a manual cost basis keep their calculated figure"
#[tokio::test]
async fn rows_dated_before_a_manual_cost_basis_keep_their_calculated_figure() {
    let db = fixture_db().await;
    let account = new_account(&db).await;
    create_trade(&db, account, aapl(), dec!(1), days_ago(3), dec!(200)).await;
    materialize(&db, account, Strategy::Forward).await;
    let before = rows_before(&db, account, aapl(), days_ago(1)).await;
    lock_row(&db, account, aapl(), days_ago(1), dec!(150)).await;

    materialize(&db, account, Strategy::Forward).await;

    assert_eq!(before, rows_before(&db, account, aapl(), days_ago(1)).await);
}

/// Sure: test/models/holding/materializer_test.rb: "a manual cost basis leaves another security in the account alone"
#[tokio::test]
async fn a_manual_cost_basis_leaves_another_security_in_the_account_alone() {
    let db = fixture_db().await;
    let account = new_account(&db).await;
    create_trade(&db, account, aapl(), dec!(1), days_ago(2), dec!(200)).await;
    create_trade(&db, account, msft(), dec!(1), days_ago(2), dec!(300)).await;
    materialize(&db, account, Strategy::Forward).await;
    let latest = latest_holding(&db, account, aapl()).await;
    lock_row(&db, account, aapl(), latest.date, dec!(150)).await;

    create_trade(&db, account, msft(), dec!(1), tomorrow(), dec!(300)).await;
    materialize_on(&db, account, tomorrow()).await;
    let msft_row = latest_holding(&db, account, msft()).await;
    assert_eq!(msft_row.cost_basis, Some(dec!(300)));
    assert_eq!(msft_row.cost_basis_source.as_deref(), Some("calculated"));
}

/// Sure: test/models/holding/materializer_test.rb: "a trade entered inside a carried span ends the carry from its date"
#[tokio::test]
async fn a_trade_entered_inside_a_carried_span_ends_the_carry_from_its_date() {
    let db = fixture_db().await;
    let account = new_account(&db).await;
    create_trade(&db, account, aapl(), dec!(1), days_ago(4), dec!(200)).await;
    materialize(&db, account, Strategy::Forward).await;
    lock_row(&db, account, aapl(), days_ago(4), dec!(150)).await;
    materialize(&db, account, Strategy::Forward).await;
    assert!(
        latest_holding(&db, account, aapl())
            .await
            .cost_basis_carried,
        "precondition: the lock was carried to today"
    );

    create_trade(&db, account, aapl(), dec!(1), days_ago(2), dec!(200)).await;
    materialize(&db, account, Strategy::Forward).await;

    let before_trade = holding_on(&db, account, aapl(), days_ago(3)).await;
    assert_eq!(lock_state(&before_trade), (Some(dec!(150)), true, true));
    let latest = latest_holding(&db, account, aapl()).await;
    assert_eq!(
        latest.cost_basis,
        Some(dec!(175)),
        "a stale carried row re-seeded the user's figure over the blend"
    );
    assert!(!latest.cost_basis_locked);
    assert!(!latest.cost_basis_carried);
}

/// Sure: test/models/holding/materializer_test.rb: "a dividend inside a carried span keeps the carry"
#[tokio::test]
async fn a_dividend_inside_a_carried_span_keeps_the_carry() {
    let db = fixture_db().await;
    let account = new_account(&db).await;
    create_trade(&db, account, aapl(), dec!(1), days_ago(4), dec!(200)).await;
    materialize(&db, account, Strategy::Forward).await;
    lock_row(&db, account, aapl(), days_ago(4), dec!(150)).await;
    materialize(&db, account, Strategy::Forward).await;

    let dividend = create_trade(&db, account, aapl(), dec!(0), days_ago(2), dec!(0)).await;
    set_trade_label(&db, dividend.entry_id, "Dividend").await;
    materialize(&db, account, Strategy::Forward).await;

    let latest = latest_holding(&db, account, aapl()).await;
    assert_eq!(lock_state(&latest), (Some(dec!(150)), true, true));
}

/// Sure: test/models/holding/materializer_test.rb: "only the row the user locked is their lock; the rows it is carried onto are marked carried"
#[tokio::test]
async fn only_the_row_the_user_locked_is_their_lock_the_rows_it_is_carried_onto_are_marked_carried()
{
    let db = fixture_db().await;
    let account = new_account(&db).await;
    create_trade(&db, account, aapl(), dec!(1), days_ago(3), dec!(200)).await;
    materialize(&db, account, Strategy::Forward).await;
    let locked = holding_on(&db, account, aapl(), days_ago(3)).await;
    lock_row(&db, account, aapl(), days_ago(3), dec!(150)).await;

    materialize(&db, account, Strategy::Forward).await;

    assert!(!holding_by_id(&db, locked.id).await.cost_basis_carried);
    let later: Vec<Holding> = sqlx::query_as(
        "SELECT * FROM holdings WHERE account_id = $1 AND security_id = $2 AND date > $3",
    )
    .bind(account)
    .bind(aapl())
    .bind(locked.date)
    .fetch_all(&*db)
    .await
    .unwrap();
    assert!(!later.is_empty());
    assert!(later.iter().all(|row| row.cost_basis_carried));
}

/// Sure: test/models/holding/materializer_test.rb: "setting a figure on a carried row makes it the user's own lock"
#[tokio::test]
async fn setting_a_figure_on_a_carried_row_makes_it_the_user_s_own_lock() {
    let db = fixture_db().await;
    let account = new_account(&db).await;
    create_trade(&db, account, aapl(), dec!(1), days_ago(3), dec!(200)).await;
    materialize(&db, account, Strategy::Forward).await;
    lock_row(&db, account, aapl(), days_ago(3), dec!(150)).await;
    materialize(&db, account, Strategy::Forward).await;

    let latest = latest_holding(&db, account, aapl()).await;
    lock_row(&db, account, aapl(), latest.date, dec!(140)).await;

    let latest = latest_holding(&db, account, aapl()).await;
    assert!(!latest.cost_basis_carried);
    assert!(latest.cost_basis_locked);
}

/// Sure: test/models/holding/materializer_test.rb: "unlocking an earlier lock keeps a later one the user set"
#[tokio::test]
async fn unlocking_an_earlier_lock_keeps_a_later_one_the_user_set() {
    let db = fixture_db().await;
    let account = new_account(&db).await;
    create_trade(&db, account, aapl(), dec!(1), days_ago(4), dec!(200)).await;
    materialize(&db, account, Strategy::Forward).await;
    let first = holding_on(&db, account, aapl(), days_ago(4)).await;
    lock_row(&db, account, aapl(), days_ago(4), dec!(150)).await;
    lock_row(&db, account, aapl(), days_ago(2), dec!(120)).await;
    materialize(&db, account, Strategy::Forward).await;

    unlock_row(&db, first.id).await;
    assert!(
        holding_on(&db, account, aapl(), days_ago(1))
            .await
            .cost_basis_locked,
        "the later lock's carried rows were released with the earlier one"
    );
    materialize(&db, account, Strategy::Forward).await;

    let latest = latest_holding(&db, account, aapl()).await;
    assert_eq!(latest.cost_basis, Some(dec!(120)));
    assert!(latest.cost_basis_locked);
    assert_eq!(
        holding_on(&db, account, aapl(), days_ago(3))
            .await
            .cost_basis,
        Some(dec!(200)),
        "the released lock's carried rows went back to the calculation"
    );
}

/// Sure: test/models/holding/materializer_test.rb: "unlocking a transferred-in position's carried figure leaves it unknown"
#[tokio::test]
async fn unlocking_a_transferred_in_position_s_carried_figure_leaves_it_unknown() {
    let db = fixture_db().await;
    let account = new_account(&db).await;
    create_trade(&db, account, aapl(), dec!(1), days_ago(3), dec!(200)).await;
    relabel_trades(&db, account, "Transfer").await;
    materialize(&db, account, Strategy::Forward).await;
    lock_row(&db, account, aapl(), days_ago(3), dec!(150)).await;
    materialize(&db, account, Strategy::Forward).await;
    let latest = latest_holding(&db, account, aapl()).await;
    assert!(latest.cost_basis_carried, "precondition");

    unlock_row(&db, latest.id).await;
    materialize(&db, account, Strategy::Forward).await;

    let latest = latest_holding(&db, account, aapl()).await;
    assert_eq!(
        avg_cost_of(&db, latest.id).await,
        None,
        "the user's figure stayed on a row nobody had locked"
    );
    let between = holding_on(&db, account, aapl(), days_ago(2)).await;
    assert_eq!(avg_cost_of(&db, between.id).await, None);

    let anchor = holding_on(&db, account, aapl(), days_ago(3)).await;
    assert!(
        !anchor.cost_basis_locked,
        "precondition: the unlock released the original lock too"
    );
    assert_eq!(
        avg_cost_of(&db, anchor.id).await,
        None,
        "the released lock row kept the user's figure unlocked"
    );
}

/// Sure: test/models/holding/materializer_test.rb: "unlocking the lock row itself on a transferred-in position leaves it unknown"
#[tokio::test]
async fn unlocking_the_lock_row_itself_on_a_transferred_in_position_leaves_it_unknown() {
    let db = fixture_db().await;
    let account = new_account(&db).await;
    create_trade(&db, account, aapl(), dec!(1), days_ago(3), dec!(200)).await;
    relabel_trades(&db, account, "Transfer").await;
    materialize(&db, account, Strategy::Forward).await;
    let anchor = holding_on(&db, account, aapl(), days_ago(3)).await;
    lock_row(&db, account, aapl(), days_ago(3), dec!(150)).await;
    materialize(&db, account, Strategy::Forward).await;

    unlock_row(&db, anchor.id).await;
    materialize(&db, account, Strategy::Forward).await;

    assert_eq!(
        avg_cost_of(&db, anchor.id).await,
        None,
        "the unlocked row kept the user's figure"
    );
    let latest = latest_holding(&db, account, aapl()).await;
    assert_eq!(avg_cost_of(&db, latest.id).await, None);
}

/// Sure: test/models/holding/materializer_test.rb: "a same-day buy entered after a lock sits beside it at its own price"
#[tokio::test]
async fn a_same_day_buy_entered_after_a_lock_sits_beside_it_at_its_own_price() {
    let db = fixture_db().await;
    let account = new_account(&db).await;
    create_trade(&db, account, aapl(), dec!(1), days_ago(3), dec!(100)).await;
    materialize(&db, account, Strategy::Forward).await;
    lock_row(&db, account, aapl(), days_ago(3), dec!(150)).await;
    materialize(&db, account, Strategy::Forward).await;

    create_trade(&db, account, aapl(), dec!(1), days_ago(3), dec!(200)).await;
    materialize(&db, account, Strategy::Forward).await;

    let latest = latest_holding(&db, account, aapl()).await;
    assert_eq!(latest.qty, dec!(2));
    assert_eq!(
        latest.cost_basis,
        Some(dec!(175)),
        "150 means the lock covered the later buy; 125 means it costed the wrong units"
    );
    assert!(!latest.cost_basis_carried);
    assert_lock_row_shows(&db, account, dec!(175), days_ago(3)).await;
}

/// Sure: test/models/holding/materializer_test.rb: "a back-dated buy entered after a lock blends in at its own price"
#[tokio::test]
async fn a_back_dated_buy_entered_after_a_lock_blends_in_at_its_own_price() {
    let db = fixture_db().await;
    let account = new_account(&db).await;
    create_trade(&db, account, aapl(), dec!(1), days_ago(3), dec!(100)).await;
    materialize(&db, account, Strategy::Forward).await;
    lock_row(&db, account, aapl(), days_ago(3), dec!(150)).await;
    materialize(&db, account, Strategy::Forward).await;

    create_trade(&db, account, aapl(), dec!(1), days_ago(4), dec!(200)).await;
    materialize(&db, account, Strategy::Forward).await;

    let latest = latest_holding(&db, account, aapl()).await;
    assert_eq!(latest.qty, dec!(2));
    assert_eq!(
        latest.cost_basis,
        Some(dec!(175)),
        "150 means the lock covered the later buy; 125 means it costed the wrong units"
    );
    assert!(!latest.cost_basis_carried);
    assert_lock_row_shows(&db, account, dec!(175), days_ago(3)).await;
}

/// Sure: test/models/holding/materializer_test.rb: "a back-dated buy entered after a lock on a transferred-in position keeps it known"
#[tokio::test]
async fn a_back_dated_buy_entered_after_a_lock_on_a_transferred_in_position_keeps_it_known() {
    let db = fixture_db().await;
    let account = new_account(&db).await;
    let transfer = create_trade(&db, account, aapl(), dec!(1), days_ago(3), dec!(100)).await;
    set_trade_label(&db, transfer.entry_id, "Transfer").await;
    materialize(&db, account, Strategy::Forward).await;
    lock_row(&db, account, aapl(), days_ago(3), dec!(150)).await;
    materialize(&db, account, Strategy::Forward).await;

    create_trade(&db, account, aapl(), dec!(1), days_ago(4), dec!(200)).await;
    materialize(&db, account, Strategy::Forward).await;

    let latest = latest_holding(&db, account, aapl()).await;
    assert_eq!(
        avg_cost_of(&db, latest.id).await,
        Some(dec!(175)),
        "nil means the transferred lot was left uncosted beside the buy"
    );
}

/// Sure: test/models/holding/materializer_test.rb: "a lock with no later trades covers every unit it was set for"
#[tokio::test]
async fn a_lock_with_no_later_trades_covers_every_unit_it_was_set_for() {
    let db = fixture_db().await;
    let account = new_account(&db).await;
    create_trade(&db, account, aapl(), dec!(2), days_ago(3), dec!(100)).await;
    materialize(&db, account, Strategy::Forward).await;
    lock_row(&db, account, aapl(), days_ago(3), dec!(150)).await;

    materialize(&db, account, Strategy::Forward).await;

    let latest = latest_holding(&db, account, aapl()).await;
    assert_eq!(
        (latest.qty, latest.cost_basis, latest.cost_basis_carried),
        (dec!(2), Some(dec!(150)), true)
    );
    assert_lock_row_shows(&db, account, dec!(150), days_ago(3)).await;
}

/// Sure: test/models/holding/materializer_test.rb: "a same-day buy after locking today's row shows the blend on that row and keeps it locked"
#[tokio::test]
async fn a_same_day_buy_after_locking_today_s_row_shows_the_blend_on_that_row_and_keeps_it_locked()
{
    let db = fixture_db().await;
    let account = new_account(&db).await;
    create_trade(&db, account, aapl(), dec!(1), days_ago(2), dec!(100)).await;
    materialize(&db, account, Strategy::Forward).await;
    let latest = latest_holding(&db, account, aapl()).await;
    lock_row(&db, account, aapl(), latest.date, dec!(150)).await;
    assert_eq!(
        latest_holding(&db, account, aapl()).await.date,
        today(),
        "precondition: the lock is on today's row"
    );

    create_trade(&db, account, aapl(), dec!(1), today(), dec!(200)).await;
    materialize(&db, account, Strategy::Forward).await;

    assert_eq!(latest_holding(&db, account, aapl()).await.qty, dec!(2));
    assert_lock_row_shows(&db, account, dec!(175), today()).await;
}

/// Sure: test/models/holding/materializer_test.rb: "re-syncing a blended lock row does not drift the user's figure"
#[tokio::test]
async fn re_syncing_a_blended_lock_row_does_not_drift_the_user_s_figure() {
    let db = fixture_db().await;
    let account = new_account(&db).await;
    create_trade(&db, account, aapl(), dec!(1), days_ago(2), dec!(100)).await;
    materialize(&db, account, Strategy::Forward).await;
    let latest = latest_holding(&db, account, aapl()).await;
    lock_row(&db, account, aapl(), latest.date, dec!(150)).await;
    create_trade(&db, account, aapl(), dec!(1), today(), dec!(200)).await;
    materialize(&db, account, Strategy::Forward).await;

    materialize(&db, account, Strategy::Forward).await;

    assert_lock_row_shows(&db, account, dec!(175), today()).await;
    assert_eq!(
        latest_holding(&db, account, aapl())
            .await
            .cost_basis_locked_unit_cost,
        Some(dec!(150))
    );
}

/// Sure: test/models/holding/materializer_test.rb: "removing the later buy puts the user's figure back on the lock row"
#[tokio::test]
async fn removing_the_later_buy_puts_the_user_s_figure_back_on_the_lock_row() {
    let db = fixture_db().await;
    let account = new_account(&db).await;
    create_trade(&db, account, aapl(), dec!(1), days_ago(3), dec!(100)).await;
    materialize(&db, account, Strategy::Forward).await;
    lock_row(&db, account, aapl(), days_ago(3), dec!(150)).await;
    let later = create_trade(&db, account, aapl(), dec!(1), days_ago(3), dec!(200)).await;
    materialize(&db, account, Strategy::Forward).await;
    assert_lock_row_shows(&db, account, dec!(175), days_ago(3)).await;

    sqlx::query("DELETE FROM entries WHERE id = $1")
        .bind(later.entry_id)
        .execute(&*db)
        .await
        .unwrap();
    materialize(&db, account, Strategy::Forward).await;

    assert_lock_row_shows(&db, account, dec!(150), days_ago(3)).await;
    assert_eq!(
        latest_holding(&db, account, aapl()).await.cost_basis,
        Some(dec!(150)),
        "the carry took the blend the lock row showed before"
    );
}

/// Sure: test/models/holding/materializer_test.rb: "a manual cost basis rolls forward on the reverse strategy too"
#[tokio::test]
async fn a_manual_cost_basis_rolls_forward_on_the_reverse_strategy_too() {
    let db = fixture_db().await;
    let account = new_account(&db).await;
    create_trade(&db, account, aapl(), dec!(1), days_ago(2), dec!(200)).await;
    create_trade(&db, account, aapl(), dec!(1), today(), dec!(200)).await;
    create_holding(
        &db,
        account,
        aapl(),
        today(),
        dec!(2),
        dec!(200),
        dec!(400),
        "USD",
        None,
    )
    .await;
    materialize(&db, account, Strategy::Reverse).await;
    lock_row(&db, account, aapl(), days_ago(1), dec!(150)).await;

    materialize(&db, account, Strategy::Reverse).await;

    assert_eq!(
        holding_on(&db, account, aapl(), today()).await.cost_basis,
        Some(dec!(175))
    );
}

/// Sure: test/models/holding/materializer_test.rb: "a back-dated buy and sale entered after a lock leave the figure on its own remaining units"
#[tokio::test]
async fn a_back_dated_buy_and_sale_entered_after_a_lock_leave_the_figure_on_its_own_remaining_units()
 {
    let db = fixture_db().await;
    let account = new_account(&db).await;
    create_trade(&db, account, aapl(), dec!(2), days_ago(5), dec!(100)).await;
    materialize(&db, account, Strategy::Forward).await;
    lock_row(&db, account, aapl(), days_ago(3), dec!(150)).await;
    materialize(&db, account, Strategy::Forward).await;

    create_trade(&db, account, aapl(), dec!(2), days_ago(4), dec!(200)).await;
    create_trade(&db, account, aapl(), dec!(-2), days_ago(4), dec!(200)).await;
    materialize(&db, account, Strategy::Forward).await;

    let latest = latest_holding(&db, account, aapl()).await;
    assert_eq!(latest.qty, dec!(2));
    assert_eq!(
        latest.cost_basis,
        Some(dec!(175)),
        "150 means the figure was spread over the later buy's remaining unit"
    );
}

/// Sure: test/models/holding/materializer_test.rb: "a lock that splits one acquisition stores that acquisition as one lot"
#[tokio::test]
async fn a_lock_that_splits_one_acquisition_stores_that_acquisition_as_one_lot() {
    let db = fixture_db().await;
    let account = new_account(&db).await;
    create_trade(&db, account, aapl(), dec!(2), days_ago(5), dec!(100)).await;
    materialize(&db, account, Strategy::Forward).await;
    let lock = holding_on(&db, account, aapl(), days_ago(3)).await;
    lock_row(&db, account, aapl(), days_ago(3), dec!(150)).await;
    sqlx::query("UPDATE holdings SET cost_basis_locked_at = NULL WHERE id = $1")
        .bind(lock.id)
        .execute(&*db)
        .await
        .unwrap();

    let buy = create_trade(&db, account, aapl(), dec!(2), days_ago(4), dec!(200)).await;
    create_trade(&db, account, aapl(), dec!(-1), days_ago(4), dec!(200)).await;

    materialize(&db, account, Strategy::Forward).await;

    let lots: Vec<(Decimal, Option<Decimal>)> = sqlx::query_as(
        "SELECT qty, unit_cost FROM holding_lots WHERE account_id = $1 AND source_entry_id = $2",
    )
    .bind(account)
    .bind(buy.entry_id)
    .fetch_all(&*db)
    .await
    .unwrap();
    assert_eq!(lots.len(), 1);
    assert_eq!(lots[0].0, dec!(1.5));
    let expected = (dec!(0.5) * dec!(150) + dec!(1) * dec!(200)) / dec!(1.5);
    assert!(
        (lots[0].1.unwrap() - expected).abs() < dec!(0.0001),
        "0.5 units at the figure and 1 at the buy's own price"
    );
}

/// Sure: test/models/holding/materializer_test.rb: "a figure on a position with no trades is restated across a later split"
#[tokio::test]
async fn a_figure_on_a_position_with_no_trades_is_restated_across_a_later_split() {
    let db = fixture_db().await;
    let account = new_account(&db).await;
    let security = create_ticker(&db, "NOTR", "No Trades").await;
    for days in (0..=4).rev() {
        let date = days_ago(days);
        let price = if date < days_ago(1) {
            dec!(200)
        } else {
            dec!(100)
        };
        create_price(&db, security, date, price, "USD").await;
    }
    opening_anchor(&db, account, days_ago(4), dec!(20000)).await;
    let provider = coinstats_provider(&db, empty_family(), account, "USD").await;
    insert_holding(
        &db,
        account,
        NewHolding::new(
            security,
            days_ago(3),
            dec!(10),
            dec!(200),
            dec!(2000),
            "USD",
        )
        .cost_basis(dec!(100))
        .source("provider")
        .provider(provider),
    )
    .await;
    create_split(&db, security, days_ago(1), 2, 1).await;
    materialize(&db, account, Strategy::Reverse).await;
    lock_row(&db, account, security, days_ago(2), dec!(150)).await;

    materialize(&db, account, Strategy::Reverse).await;

    assert_eq!(
        holding_on(&db, account, security, today()).await.cost_basis,
        Some(dec!(75)),
        "50 means the provider's figure replaced the user's"
    );
}
