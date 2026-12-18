#![allow(clippy::too_many_arguments)]
//! Port of Sure's `LedgerTestingHelper` and `BalanceTestHelper`: builds accounts with ledgers
//! of entries, rates, prices and holdings in a fresh database, and asserts calculated balances.
#![allow(dead_code)]

use chrono::{Duration, NaiveDate};
use engine_balances::calc::BalanceData;
use kernel::db::Db;
use kernel::test_support::{TestDb, test_db};
use rust_decimal::Decimal;
use uuid::Uuid;

/// The family's "today" in every test; Sure's tests use `Date.current` and `n.days.ago`.
pub fn today() -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 3, 10).unwrap()
}

pub fn days_ago(n: i64) -> NaiveDate {
    today() - Duration::days(n)
}

pub fn days_from_now(n: i64) -> NaiveDate {
    today() + Duration::days(n)
}

pub fn d(value: i64) -> Decimal {
    Decimal::from(value)
}

pub fn dd(value: &str) -> Decimal {
    value.parse().unwrap()
}

#[derive(Debug, Clone)]
pub enum Ent {
    CurrentAnchor {
        date: NaiveDate,
        balance: Decimal,
    },
    OpeningAnchor {
        date: NaiveDate,
        balance: Decimal,
    },
    Reconciliation {
        date: NaiveDate,
        balance: Decimal,
    },
    Transaction {
        date: NaiveDate,
        amount: Decimal,
        currency: Option<&'static str>,
    },
    Trade {
        date: NaiveDate,
        ticker: &'static str,
        qty: Decimal,
        price: Decimal,
    },
    IncomeTrade {
        date: NaiveDate,
        ticker: &'static str,
        amount: Decimal,
        label: &'static str,
    },
}

pub fn current_anchor(date: NaiveDate, balance: i64) -> Ent {
    Ent::CurrentAnchor {
        date,
        balance: d(balance),
    }
}

pub fn opening_anchor(date: NaiveDate, balance: i64) -> Ent {
    Ent::OpeningAnchor {
        date,
        balance: d(balance),
    }
}

pub fn reconciliation(date: NaiveDate, balance: i64) -> Ent {
    Ent::Reconciliation {
        date,
        balance: d(balance),
    }
}

pub fn txn(date: NaiveDate, amount: i64) -> Ent {
    Ent::Transaction {
        date,
        amount: d(amount),
        currency: None,
    }
}

pub fn txn_in(date: NaiveDate, amount: i64, currency: &'static str) -> Ent {
    Ent::Transaction {
        date,
        amount: d(amount),
        currency: Some(currency),
    }
}

pub fn txn_dec(date: NaiveDate, amount: &str) -> Ent {
    Ent::Transaction {
        date,
        amount: dd(amount),
        currency: None,
    }
}

pub fn trade(date: NaiveDate, ticker: &'static str, qty: i64, price: i64) -> Ent {
    Ent::Trade {
        date,
        ticker,
        qty: d(qty),
        price: d(price),
    }
}

pub fn income_trade(date: NaiveDate, ticker: &'static str, amount: i64) -> Ent {
    Ent::IncomeTrade {
        date,
        ticker,
        amount: d(amount),
        label: "Interest",
    }
}

pub struct HoldingSpec {
    pub ticker: &'static str,
    pub date: NaiveDate,
    pub qty: Decimal,
    pub price: Decimal,
    pub amount: Decimal,
    pub currency: Option<&'static str>,
    /// `price_at_parity: true`: the holdings calculator priced it at 1:1.
    pub price_at_parity: bool,
}

pub fn holding(
    date: NaiveDate,
    ticker: &'static str,
    qty: i64,
    price: i64,
    amount: i64,
) -> HoldingSpec {
    HoldingSpec {
        ticker,
        date,
        qty: d(qty),
        price: d(price),
        amount: d(amount),
        currency: None,
        price_at_parity: false,
    }
}

pub struct RateSpec {
    pub date: NaiveDate,
    pub from: &'static str,
    pub to: &'static str,
    pub rate: Decimal,
}

pub fn rate(date: NaiveDate, from: &'static str, to: &'static str, rate: &str) -> RateSpec {
    RateSpec {
        date,
        from,
        to,
        rate: dd(rate),
    }
}

#[derive(Default)]
pub struct Ledger {
    pub entries: Vec<Ent>,
    pub rates: Vec<RateSpec>,
    pub holdings: Vec<HoldingSpec>,
    pub family_currency: Option<&'static str>,
}

pub struct World {
    pub db: TestDb,
    pub family_id: Uuid,
}

impl std::ops::Deref for World {
    type Target = Db;
    fn deref(&self) -> &Db {
        &self.db
    }
}

pub async fn world() -> World {
    world_in("USD").await
}

pub async fn world_in(family_currency: &str) -> World {
    let db = test_db().await;
    let family_id: Uuid = sqlx::query_scalar(
        "INSERT INTO families (name, currency, created_at, updated_at) \
         VALUES ('Test family', $1, now(), now()) RETURNING id",
    )
    .bind(family_currency)
    .fetch_one(&*db)
    .await
    .unwrap();
    World { db, family_id }
}

fn accountable_table(accountable_type: &str) -> &'static str {
    match accountable_type {
        "Depository" => "depositories",
        "CreditCard" => "credit_cards",
        "Investment" => "investments",
        "Crypto" => "cryptos",
        "Property" => "properties",
        "Vehicle" => "vehicles",
        "Loan" => "loans",
        "OtherAsset" => "other_assets",
        "OtherLiability" => "other_liabilities",
        other => panic!("unknown accountable {other}"),
    }
}

impl World {
    /// `create_account_with_ledger`
    pub async fn account(&self, accountable_type: &str, currency: &str, ledger: Ledger) -> Uuid {
        let account_id = self.bare_account(accountable_type, currency).await;
        for rate in &ledger.rates {
            self.exchange_rate(rate).await;
        }
        for entry in &ledger.entries {
            self.entry(account_id, currency, entry).await;
        }
        for holding in &ledger.holdings {
            self.holding(account_id, currency, holding).await;
        }
        account_id
    }

    pub async fn bare_account(&self, accountable_type: &str, currency: &str) -> Uuid {
        let table = accountable_table(accountable_type);
        let accountable_id: Uuid = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "INSERT INTO {table} (created_at, updated_at) VALUES (now(), now()) RETURNING id"
        )))
        .fetch_one(&*self.db)
        .await
        .unwrap();
        sqlx::query_scalar(
            "INSERT INTO accounts (family_id, name, accountable_type, accountable_id, currency, \
               balance, cash_balance, status, created_at, updated_at) \
             VALUES ($1, 'Test Account', $2, $3, $4, 0, 0, 'active', now(), now()) RETURNING id",
        )
        .bind(self.family_id)
        .bind(accountable_type)
        .bind(accountable_id)
        .bind(currency)
        .fetch_one(&*self.db)
        .await
        .unwrap()
    }

    pub async fn exchange_rate(&self, rate: &RateSpec) {
        sqlx::query(
            "INSERT INTO exchange_rates (date, from_currency, to_currency, rate, created_at, updated_at) \
             VALUES ($1, $2, $3, $4, now(), now())",
        )
        .bind(rate.date)
        .bind(rate.from)
        .bind(rate.to)
        .bind(rate.rate)
        .execute(&*self.db)
        .await
        .unwrap();
    }

    pub async fn security(&self, ticker: &str) -> Uuid {
        if let Some(id) =
            sqlx::query_scalar::<_, Uuid>("SELECT id FROM securities WHERE ticker = $1")
                .bind(ticker)
                .fetch_optional(&*self.db)
                .await
                .unwrap()
        {
            return id;
        }
        sqlx::query_scalar(
            "INSERT INTO securities (ticker, name, created_at, updated_at) \
             VALUES ($1, $1, now(), now()) RETURNING id",
        )
        .bind(ticker)
        .fetch_one(&*self.db)
        .await
        .unwrap()
    }

    pub async fn holding(&self, account_id: Uuid, account_currency: &str, spec: &HoldingSpec) {
        let security_id = self.security(spec.ticker).await;
        sqlx::query(
            "INSERT INTO holdings (account_id, security_id, date, qty, price, amount, currency, price_at_parity, created_at, updated_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, now(), now())",
        )
        .bind(account_id)
        .bind(security_id)
        .bind(spec.date)
        .bind(spec.qty)
        .bind(spec.price)
        .bind(spec.amount)
        .bind(spec.currency.unwrap_or(account_currency))
        .bind(spec.price_at_parity)
        .execute(&*self.db)
        .await
        .unwrap();
    }

    async fn insert_entry(
        &self,
        account_id: Uuid,
        name: &str,
        date: NaiveDate,
        amount: Decimal,
        currency: &str,
        entryable_type: &str,
        entryable_id: Uuid,
    ) -> Uuid {
        sqlx::query_scalar(
            "INSERT INTO entries (account_id, name, date, amount, currency, entryable_type, entryable_id, created_at, updated_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, now(), now()) RETURNING id",
        )
        .bind(account_id)
        .bind(name)
        .bind(date)
        .bind(amount)
        .bind(currency)
        .bind(entryable_type)
        .bind(entryable_id)
        .fetch_one(&*self.db)
        .await
        .unwrap()
    }

    pub async fn entry(&self, account_id: Uuid, account_currency: &str, entry: &Ent) -> Uuid {
        match entry {
            Ent::CurrentAnchor { date, balance }
            | Ent::OpeningAnchor { date, balance }
            | Ent::Reconciliation { date, balance } => {
                let kind = match entry {
                    Ent::CurrentAnchor { .. } => "current_anchor",
                    Ent::OpeningAnchor { .. } => "opening_anchor",
                    _ => "reconciliation",
                };
                let id: Uuid = sqlx::query_scalar(
                    "INSERT INTO valuations (kind, created_at, updated_at) VALUES ($1, now(), now()) RETURNING id",
                )
                .bind(kind)
                .fetch_one(&*self.db)
                .await
                .unwrap();
                self.insert_entry(
                    account_id,
                    "Valuation",
                    *date,
                    *balance,
                    account_currency,
                    "Valuation",
                    id,
                )
                .await
            }
            Ent::Transaction {
                date,
                amount,
                currency,
            } => {
                let id: Uuid = sqlx::query_scalar(
                    "INSERT INTO transactions (created_at, updated_at) VALUES (now(), now()) RETURNING id",
                )
                .fetch_one(&*self.db)
                .await
                .unwrap();
                self.insert_entry(
                    account_id,
                    "Transaction",
                    *date,
                    *amount,
                    currency.unwrap_or(account_currency),
                    "Transaction",
                    id,
                )
                .await
            }
            Ent::Trade {
                date,
                ticker,
                qty,
                price,
            } => {
                let security_id = self.security(ticker).await;
                let label = if *qty > Decimal::ZERO { "Buy" } else { "Sell" };
                let id: Uuid = sqlx::query_scalar(
                    "INSERT INTO trades (security_id, qty, price, currency, investment_activity_label, created_at, updated_at) \
                     VALUES ($1, $2, $3, $4, $5, now(), now()) RETURNING id",
                )
                .bind(security_id)
                .bind(qty)
                .bind(price)
                .bind(account_currency)
                .bind(label)
                .fetch_one(&*self.db)
                .await
                .unwrap();
                self.insert_entry(
                    account_id,
                    "Trade",
                    *date,
                    *qty * *price,
                    account_currency,
                    "Trade",
                    id,
                )
                .await
            }
            Ent::IncomeTrade {
                date,
                ticker,
                amount,
                label,
            } => {
                let security_id = self.security(ticker).await;
                let id: Uuid = sqlx::query_scalar(
                    "INSERT INTO trades (security_id, qty, price, fee, currency, investment_activity_label, created_at, updated_at) \
                     VALUES ($1, 0, 0, 0, $2, $3, now(), now()) RETURNING id",
                )
                .bind(security_id)
                .bind(account_currency)
                .bind(label)
                .fetch_one(&*self.db)
                .await
                .unwrap();
                self.insert_entry(
                    account_id,
                    &format!("{label}: {ticker}"),
                    *date,
                    -*amount,
                    account_currency,
                    "Trade",
                    id,
                )
                .await
            }
        }
    }

    /// Marks a transaction as pending at a provider: `extra = {provider: {pending: true}}`.
    pub async fn mark_pending(&self, entry_id: Uuid, provider: &str) {
        sqlx::query(
            "UPDATE transactions SET extra = jsonb_build_object($2::text, jsonb_build_object('pending', true)) \
             WHERE id = (SELECT entryable_id FROM entries WHERE id = $1)",
        )
        .bind(entry_id)
        .bind(provider)
        .execute(&*self.db)
        .await
        .unwrap();
    }

    /// The `balance` and `cash_balance` a test's account is created with.
    pub async fn set_cached_balance(&self, account_id: Uuid, balance: i64, cash_balance: i64) {
        sqlx::query("UPDATE accounts SET balance = $2, cash_balance = $3 WHERE id = $1")
            .bind(account_id)
            .bind(d(balance))
            .bind(d(cash_balance))
            .execute(&*self.db)
            .await
            .unwrap();
    }

    pub async fn classification(&self, account_id: Uuid) -> String {
        sqlx::query_scalar("SELECT classification FROM accounts WHERE id = $1")
            .bind(account_id)
            .fetch_one(&*self.db)
            .await
            .unwrap()
    }
}

/// Runs the materializer the way a sync does, with Sure's default holdings (the table).
pub async fn materialize(
    w: &World,
    account_id: Uuid,
    strategy: engine_balances::calc::Strategy,
    window_start: Option<NaiveDate>,
) {
    engine_balances::materializer::Materializer::new(account_id, strategy, today())
        .window_start_date(window_start)
        .materialize_balances(&w.db)
        .await
        .unwrap();
}

/// `create_balance`: a balance row that is entirely cash, with no flows.
pub async fn balance_row(w: &World, account_id: Uuid, date: NaiveDate, balance: i64) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO balances (account_id, date, balance, cash_balance, currency, start_cash_balance, \
           start_non_cash_balance, flows_factor, created_at, updated_at) \
         SELECT a.id, $2, $3, $3, a.currency, $3, 0, CASE a.classification WHEN 'liability' THEN -1 ELSE 1 END, now(), now() \
         FROM accounts a WHERE a.id = $1 RETURNING id",
    )
    .bind(account_id)
    .bind(date)
    .bind(d(balance))
    .fetch_one(&*w.db)
    .await
    .unwrap()
}

pub async fn balance_exists(w: &World, id: Uuid) -> bool {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM balances WHERE id = $1)")
        .bind(id)
        .fetch_one(&*w.db)
        .await
        .unwrap()
}

pub async fn balance_count(w: &World, account_id: Uuid) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM balances WHERE account_id = $1")
        .bind(account_id)
        .fetch_one(&*w.db)
        .await
        .unwrap()
}

/// `(balance, cash_balance)` of the account row.
pub async fn cached_balance(w: &World, account_id: Uuid) -> (Decimal, Decimal) {
    sqlx::query_as("SELECT balance, cash_balance FROM accounts WHERE id = $1")
        .bind(account_id)
        .fetch_one(&*w.db)
        .await
        .unwrap()
}

pub async fn balance_dates(w: &World, account_id: Uuid) -> Vec<NaiveDate> {
    sqlx::query_scalar("SELECT date FROM balances WHERE account_id = $1 ORDER BY date")
        .bind(account_id)
        .fetch_all(&*w.db)
        .await
        .unwrap()
}

/// What a test expects of one day.
#[derive(Default, Clone)]
pub struct Expect {
    pub date: Option<NaiveDate>,
    pub balance: Option<(i64, i64)>, // (balance, cash_balance)
    pub start_cash: Option<i64>,
    pub start_non_cash: Option<i64>,
    pub end_cash: Option<i64>,
    pub end_non_cash: Option<i64>,
    pub start: Option<i64>,
    pub end: Option<i64>,
    pub cash_flows: Option<(i64, i64)>,
    pub non_cash_flows: Option<(i64, i64)>,
    pub all_flows_zero: bool,
    pub net_market_flows: Option<i64>,
    pub cash_adjustments: Option<i64>,
    pub non_cash_adjustments: Option<i64>,
    pub all_adjustments_zero: bool,
}

/// A day with the legacy balances and component balances Sure's tests list, no flows and no
/// adjustments (`flows: 0, adjustments: 0`).
pub fn day(date: NaiveDate, balance: i64, cash: i64) -> Expect {
    Expect {
        date: Some(date),
        balance: Some((balance, cash)),
        all_flows_zero: true,
        all_adjustments_zero: true,
        ..Default::default()
    }
}

impl Expect {
    pub fn comps(
        mut self,
        start: i64,
        start_cash: i64,
        start_non_cash: i64,
        end_cash: i64,
        end_non_cash: i64,
        end: i64,
    ) -> Self {
        self.start = Some(start);
        self.start_cash = Some(start_cash);
        self.start_non_cash = Some(start_non_cash);
        self.end_cash = Some(end_cash);
        self.end_non_cash = Some(end_non_cash);
        self.end = Some(end);
        self
    }

    /// Sure's `flows: { market_flows: .. }`, a key the helper never checks.
    pub fn unchecked_flows(mut self) -> Self {
        self.all_flows_zero = false;
        self
    }

    pub fn cash_flows(mut self, inflows: i64, outflows: i64) -> Self {
        self.cash_flows = Some((inflows, outflows));
        self.all_flows_zero = false;
        self
    }

    pub fn non_cash_flows(mut self, inflows: i64, outflows: i64) -> Self {
        self.non_cash_flows = Some((inflows, outflows));
        self.all_flows_zero = false;
        self
    }

    pub fn market(mut self, flows: i64) -> Self {
        self.net_market_flows = Some(flows);
        self.all_flows_zero = false;
        self
    }

    pub fn adj(mut self, cash: i64, non_cash: i64) -> Self {
        self.cash_adjustments = Some(cash);
        self.non_cash_adjustments = Some(non_cash);
        self.all_adjustments_zero = false;
        self
    }

    pub fn cash_adj(mut self, cash: i64) -> Self {
        self.cash_adjustments = Some(cash);
        self.all_adjustments_zero = false;
        self
    }

    pub fn non_cash_adj(mut self, non_cash: i64) -> Self {
        self.non_cash_adjustments = Some(non_cash);
        self.all_adjustments_zero = false;
        self
    }
}

/// `assert_calculated_ledger_balances`: exactly these dates were calculated, with these figures,
/// and every day's `end_*` figures (which the database generates when persisted) reconcile.
pub fn assert_calculated_ledger_balances(
    calculated: &[BalanceData],
    expected: &[Expect],
    classification: &str,
) {
    let factor = if classification == "asset" { 1 } else { -1 };
    let expected_dates: Vec<NaiveDate> = expected.iter().map(|e| e.date.unwrap()).collect();
    let calculated_dates: Vec<NaiveDate> = calculated.iter().map(|b| b.date).collect();
    let mut sorted_calculated = calculated_dates.clone();
    sorted_calculated.sort();
    let mut sorted_expected = expected_dates.clone();
    sorted_expected.sort();
    assert_eq!(sorted_calculated, sorted_expected, "calculated dates");

    for e in expected {
        let date = e.date.unwrap();
        let b = calculated.iter().find(|b| b.date == date).unwrap();
        assert_eq!(b.flows_factor, factor, "flows factor for {date}");

        if let Some((balance, cash)) = e.balance {
            assert_eq!(b.balance, d(balance), "Balance mismatch for {date}");
            assert_eq!(b.cash_balance, d(cash), "Cash balance mismatch for {date}");
        }
        if let Some(v) = e.start_cash {
            assert_eq!(
                b.start_cash_balance,
                d(v),
                "Start cash balance mismatch for {date}"
            );
        }
        if let Some(v) = e.start_non_cash {
            assert_eq!(
                b.start_non_cash_balance,
                d(v),
                "Start non-cash balance mismatch for {date}"
            );
        }
        if let Some(v) = e.end_cash {
            assert_eq!(
                b.end_cash_balance(),
                d(v),
                "End cash balance mismatch for {date}"
            );
        }
        if let Some(v) = e.end_non_cash {
            assert_eq!(
                b.end_non_cash_balance(),
                d(v),
                "End non-cash balance mismatch for {date}"
            );
        }
        if let Some(v) = e.start {
            assert_eq!(b.start_balance(), d(v), "Start balance mismatch for {date}");
        }
        if let Some(v) = e.end {
            assert_eq!(b.end_balance(), d(v), "End balance mismatch for {date}");
        }
        if e.all_flows_zero {
            assert_eq!(
                b.cash_inflows,
                Decimal::ZERO,
                "Cash inflows mismatch for {date}"
            );
            assert_eq!(
                b.cash_outflows,
                Decimal::ZERO,
                "Cash outflows mismatch for {date}"
            );
            assert_eq!(
                b.non_cash_inflows,
                Decimal::ZERO,
                "Non-cash inflows mismatch for {date}"
            );
            assert_eq!(
                b.non_cash_outflows,
                Decimal::ZERO,
                "Non-cash outflows mismatch for {date}"
            );
            assert_eq!(
                b.net_market_flows,
                Decimal::ZERO,
                "Net market flows mismatch for {date}"
            );
        }
        if let Some((i, o)) = e.cash_flows {
            assert_eq!(b.cash_inflows, d(i), "Cash inflows mismatch for {date}");
            assert_eq!(b.cash_outflows, d(o), "Cash outflows mismatch for {date}");
        }
        if let Some((i, o)) = e.non_cash_flows {
            assert_eq!(
                b.non_cash_inflows,
                d(i),
                "Non-cash inflows mismatch for {date}"
            );
            assert_eq!(
                b.non_cash_outflows,
                d(o),
                "Non-cash outflows mismatch for {date}"
            );
        }
        if let Some(v) = e.net_market_flows {
            assert_eq!(
                b.net_market_flows,
                d(v),
                "Net market flows mismatch for {date}"
            );
        }
        if e.all_adjustments_zero {
            assert_eq!(
                b.cash_adjustments,
                Decimal::ZERO,
                "Cash adjustments mismatch for {date}"
            );
            assert_eq!(
                b.non_cash_adjustments,
                Decimal::ZERO,
                "Non-cash adjustments mismatch for {date}"
            );
        }
        if let Some(v) = e.cash_adjustments {
            assert_eq!(
                b.cash_adjustments,
                d(v),
                "Cash adjustments mismatch for {date}"
            );
        }
        if let Some(v) = e.non_cash_adjustments {
            assert_eq!(
                b.non_cash_adjustments,
                d(v),
                "Non-cash adjustments mismatch for {date}"
            );
        }
        // The legacy columns equal the generated end figures.
        assert_eq!(
            b.cash_balance,
            b.end_cash_balance(),
            "end_cash_balance should equal cash_balance for {date}"
        );
        assert_eq!(
            b.balance,
            b.end_balance(),
            "end_balance should equal balance for {date}"
        );
    }
}
