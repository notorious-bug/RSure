//! Setup shared by the import adapter tests: a fresh database with Sure's fixtures, and SQL inserts
//! for the rows Sure's test helpers create (`Holding.create!`, `AccountProvider.create!`,
//! `Security.create!`, `Trade`/`Entry` rows).
#![allow(dead_code)]

use chrono::{Duration, NaiveDate, NaiveDateTime, Utc};
use kernel::db::Db;
use kernel::models::{Account, Holding, Security};
use kernel::test_support::{self, TestDb, identify};
use provider_core::import_adapter::{FutureHoldings, ImportAdapter, ImportError, ImportHolding};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use uuid::Uuid;

/// `Date.current`: the real UTC date, so fixture ERB dates and test dates agree.
pub fn today() -> NaiveDate {
    Utc::now().date_naive()
}

/// `n.days.ago.to_date`.
pub fn days_ago(days: i64) -> NaiveDate {
    today() - Duration::days(days)
}

/// The `now` every import is given.
pub fn now() -> NaiveDateTime {
    Utc::now().naive_utc()
}

/// `fixtures(:label)`.
pub fn label(name: &str) -> Uuid {
    identify(name)
}

/// A fresh database with Sure's fixtures loaded.
pub async fn fixture_db() -> TestDb {
    let db = test_support::test_db().await;
    test_support::fixtures(&db).await.expect("fixtures load");
    db
}

/// `accounts(:investment)`, as the adapter's account.
pub async fn investment_account(db: &Db) -> Account {
    account(db, label("investment")).await
}

pub async fn account(db: &Db, id: Uuid) -> Account {
    sqlx::query_as("SELECT * FROM accounts WHERE id = $1")
        .bind(id)
        .fetch_one(db)
        .await
        .unwrap()
}

/// `Account::ProviderImportAdapter.new(account)`.
pub async fn adapter(db: &Db, account_id: Uuid) -> ImportAdapter {
    ImportAdapter::new(account(db, account_id).await)
}

/// `Security.create!(ticker:, name:, exchange_operating_mic:)`, with no MIC when `mic` is None.
pub async fn security(db: &Db, ticker: &str, name: &str, mic: Option<&str>) -> Security {
    sqlx::query_as(
        "INSERT INTO securities (ticker, name, exchange_operating_mic, created_at, updated_at) \
         VALUES ($1, $2, $3, now(), now()) RETURNING *",
    )
    .bind(ticker)
    .bind(name)
    .bind(mic)
    .fetch_one(db)
    .await
    .unwrap()
}

/// `security.update_column(:exchange_operating_mic, mic)`.
pub async fn set_mic(db: &Db, security: &mut Security, mic: &str) {
    sqlx::query("UPDATE securities SET exchange_operating_mic = $2 WHERE id = $1")
        .bind(security.id)
        .bind(mic)
        .execute(db)
        .await
        .unwrap();
    security.exchange_operating_mic = Some(mic.to_string());
}

/// `AccountProvider.create!(account:, provider:)`. The provider row itself is not loaded in
/// RSure, so a fresh provider id stands in for it.
pub async fn create_account_provider(db: &Db, account_id: Uuid, provider_type: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO account_providers (account_id, provider_id, provider_type, created_at, updated_at) \
         VALUES ($1, $2, $3, now(), now()) RETURNING id",
    )
    .bind(account_id)
    .bind(Uuid::new_v4())
    .bind(provider_type)
    .fetch_one(db)
    .await
    .unwrap()
}

/// `Account#update!(cash_balance: 0)`: a plain write that must succeed after a refused import.
pub async fn touch_account(db: &Db, account_id: Uuid) {
    let rows = sqlx::query("UPDATE accounts SET cash_balance = 0 WHERE id = $1")
        .bind(account_id)
        .execute(db)
        .await
        .unwrap()
        .rows_affected();
    assert_eq!(rows, 1);
}

/// The arguments of an import of `qty` shares of `security_id` on `date`, from a plain provider.
pub fn holding_args(
    security_id: Uuid,
    qty: Decimal,
    amount: Decimal,
    date: NaiveDate,
) -> ImportHolding {
    ImportHolding {
        security_id,
        quantity: qty,
        amount,
        currency: "USD".into(),
        date,
        price: None,
        cost_basis: None,
        external_id: None,
        source: "plaid".into(),
        account_provider_id: None,
        future_holdings: FutureHoldings::Keep,
    }
}

/// `import_holding` in its own transaction, which it commits; a refused import panics.
pub async fn import(db: &Db, adapter: &mut ImportAdapter, args: ImportHolding) -> Holding {
    try_import(db, adapter, args)
        .await
        .expect("import succeeds")
}

/// `import_holding` in its own transaction. A refused import rolls back and returns the error.
pub async fn try_import(
    db: &Db,
    adapter: &mut ImportAdapter,
    args: ImportHolding,
) -> Result<Holding, ImportError> {
    let mut tx = db.begin().await.unwrap();
    let holding = adapter.import_holding(&mut tx, args, now()).await?;
    tx.commit().await.unwrap();
    Ok(holding)
}

/// A holding row to insert directly (`Holding.create!`), with the columns the tests set.
#[derive(Debug, Clone)]
pub struct NewHolding {
    pub id: Option<Uuid>,
    pub account_id: Uuid,
    pub security_id: Uuid,
    pub provider_security_id: Option<Uuid>,
    pub account_provider_id: Option<Uuid>,
    pub date: NaiveDate,
    pub currency: &'static str,
    pub qty: Decimal,
    pub price: Decimal,
    pub amount: Decimal,
    pub external_id: Option<&'static str>,
    pub security_locked: bool,
    pub cost_basis: Option<Decimal>,
    pub cost_basis_source: Option<&'static str>,
    pub cost_basis_locked: bool,
}

impl NewHolding {
    /// A USD holding at price 100, with the amount of `qty` at that price and no provider.
    pub fn new(account_id: Uuid, security_id: Uuid, date: NaiveDate, qty: Decimal) -> NewHolding {
        NewHolding {
            id: None,
            account_id,
            security_id,
            provider_security_id: None,
            account_provider_id: None,
            date,
            currency: "USD",
            qty,
            price: dec!(100),
            amount: qty * dec!(100),
            external_id: None,
            security_locked: false,
            cost_basis: None,
            cost_basis_source: None,
            cost_basis_locked: false,
        }
    }

    pub async fn insert(self, db: &Db) -> Uuid {
        sqlx::query_scalar(
            "INSERT INTO holdings (id, account_id, account_provider_id, amount, cost_basis, cost_basis_locked, \
               cost_basis_source, created_at, currency, date, external_id, price, provider_security_id, qty, \
               security_id, security_locked, updated_at) \
             VALUES (COALESCE($1, gen_random_uuid()), $2, $3, $4, $5, $6, $7, now(), $8, $9, $10, $11, $12, $13, \
               $14, $15, now()) RETURNING id",
        )
        .bind(self.id)
        .bind(self.account_id)
        .bind(self.account_provider_id)
        .bind(self.amount)
        .bind(self.cost_basis)
        .bind(self.cost_basis_locked)
        .bind(self.cost_basis_source)
        .bind(self.currency)
        .bind(self.date)
        .bind(self.external_id)
        .bind(self.price)
        .bind(self.provider_security_id)
        .bind(self.qty)
        .bind(self.security_id)
        .bind(self.security_locked)
        .fetch_one(db)
        .await
        .unwrap()
    }
}

/// `holdings.where(...)` for the account and date, as the security ids in `securities`.
pub async fn holdings_on(
    db: &Db,
    account_id: Uuid,
    date: NaiveDate,
    securities: &[Uuid],
) -> Vec<Holding> {
    sqlx::query_as(
        "SELECT * FROM holdings WHERE account_id = $1 AND date = $2 AND security_id = ANY($3) ORDER BY id",
    )
    .bind(account_id)
    .bind(date)
    .bind(securities)
    .fetch_all(db)
    .await
    .unwrap()
}

/// `holdings.where(date:, provider_security: securities)`, every row of the account on that date.
pub async fn holdings_by_provider_security(
    db: &Db,
    account_id: Uuid,
    date: NaiveDate,
    securities: &[Uuid],
) -> Vec<Holding> {
    sqlx::query_as(
        "SELECT * FROM holdings WHERE account_id = $1 AND date = $2 AND provider_security_id = ANY($3) ORDER BY id",
    )
    .bind(account_id)
    .bind(date)
    .bind(securities)
    .fetch_all(db)
    .await
    .unwrap()
}

/// The number of holdings of `security` in the account, on any date.
pub async fn holding_count(db: &Db, account_id: Uuid, security_id: Uuid) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM holdings WHERE account_id = $1 AND security_id = $2")
        .bind(account_id)
        .bind(security_id)
        .fetch_one(db)
        .await
        .unwrap()
}

pub async fn holding(db: &Db, id: Uuid) -> Holding {
    sqlx::query_as("SELECT * FROM holdings WHERE id = $1")
        .bind(id)
        .fetch_one(db)
        .await
        .unwrap()
}

pub async fn holding_exists(db: &Db, id: Uuid) -> bool {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM holdings WHERE id = $1)")
        .bind(id)
        .fetch_one(db)
        .await
        .unwrap()
}

/// `Account::ProviderImportAdapter` on the investment account with a provider link, as Sure's
/// `provider_holding_setup`: the account, its adapter and the account provider's id.
pub async fn provider_holding_setup(db: &Db) -> (Account, ImportAdapter, Uuid) {
    let account = investment_account(db).await;
    let account_provider = create_account_provider(db, account.id, "PlaidAccount").await;
    let adapter = ImportAdapter::new(account.clone());
    (account, adapter, account_provider)
}

/// One provider snapshot per day, identified the way the daily-snapshot processors do it: the
/// provider's id suffixed with the date.
pub async fn import_daily_holding(
    db: &Db,
    adapter: &mut ImportAdapter,
    account_provider: Uuid,
    security_id: Uuid,
    date: NaiveDate,
    cost_basis: Option<Decimal>,
) -> Holding {
    let mut args = holding_args(security_id, dec!(10), dec!(1000), date);
    args.price = Some(dec!(100));
    args.cost_basis = cost_basis;
    args.external_id = Some(format!("provider_lot_{date}"));
    args.account_provider_id = Some(account_provider);
    import(db, adapter, args).await
}

/// A provider that sends no external_id (Plaid, Indexa Capital, SnapTrade securities): the row is
/// keyed by security, date and currency.
pub async fn import_holding_without_external_id(
    db: &Db,
    adapter: &mut ImportAdapter,
    account_provider: Uuid,
    security_id: Uuid,
    date: NaiveDate,
    qty: Decimal,
    cost_basis: Option<Decimal>,
) -> Holding {
    let mut args = holding_args(security_id, qty, qty * dec!(100), date);
    args.price = Some(dec!(100));
    args.cost_basis = cost_basis;
    args.account_provider_id = Some(account_provider);
    import(db, adapter, args).await
}
