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
