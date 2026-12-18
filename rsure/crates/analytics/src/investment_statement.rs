//! Port of Sure's `InvestmentStatement`: portfolio value, flows, gains and returns of the family's
//! investment and crypto accounts, in the family currency.
//!
//! Sure's Rails cache is not ported. The memoized methods of Sure are memoized here for the life of
//! one statement (`Memo`), which is the guarantee Sure's request-level memoization gives. Single
//! user: there is no `user` scope.
//!
//! The application supplies a batched trade-history fallback for holdings without a stored basis.
//!
//! The helpers the allocation and holdings-table parts share are `pub(crate)` on [`Ctx`], which
//! holds one snapshot of the accounts, holdings and rates.

pub mod allocation;
pub mod data_quality;
pub mod holdings_table;
pub mod totals;

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex, PoisonError};

use chrono::NaiveDate;
use kernel::db::Db;
use kernel::money::{Money, round};
use kernel::period::{Period, Trend};
use rust_decimal::Decimal;
use uuid::Uuid;

use self::totals::{Totals, TotalsSums};
use crate::scope::FamilyScope;
use crate::sql::{quote, uuid_list};

/// `Security#crypto?`: the Binance exchange MIC (`Provider::BinancePublic::BINANCE_MIC`).
const CRYPTO_EXCHANGE_MIC: &str = "BNCX";

/// `InvestmentStatement::CASH_TICKER`.
pub const CASH_TICKER: &str = "CASH";

/// The `accounts` columns the statement reads from an investment or crypto account.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct InvestmentAccount {
    pub id: Uuid,
    pub name: Option<String>,
    pub currency: String,
    pub balance: Decimal,
    pub cash_balance: Decimal,
}

/// The `securities` columns a holding's security is read with.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct HeldSecurity {
    pub id: Uuid,
    pub ticker: String,
    pub name: Option<String>,
    pub kind: String,
    pub exchange_operating_mic: Option<String>,
    pub asset_class: Option<String>,
    pub asset_sub_class: Option<String>,
    pub sector: Option<String>,
    pub region: Option<String>,
    pub offline: bool,
    pub failed_fetch_count: i32,
}

/// The columns [`HeldSecurity`] reads, in its field order.
pub(crate) const HELD_SECURITY_COLUMNS: &str = "id, ticker, name, kind, exchange_operating_mic, asset_class, \
     asset_sub_class, sector, region, offline, failed_fetch_count";

impl HeldSecurity {
    /// `Security#cash?`.
    pub fn is_cash(&self) -> bool {
        self.kind == "cash"
    }

    /// `Security#crypto?`.
    pub fn is_crypto(&self) -> bool {
        self.exchange_operating_mic.as_deref() == Some(CRYPTO_EXCHANGE_MIC)
    }

    /// `security.name.presence || ticker`.
    pub fn display_name(&self) -> &str {
        self.name
            .as_deref()
            .filter(|name| !name.trim().is_empty())
            .unwrap_or(&self.ticker)
    }
}

/// One current holding: a `holdings` row and its security.
#[derive(Debug, Clone)]
pub struct Position {
    pub holding: kernel::models::Holding,
    pub security: HeldSecurity,
    replayed_cost: Option<Decimal>,
}

impl Position {
    /// `Holding#avg_cost` as the stored cost basis answers it (`known_cost_basis`). A basis is
    /// trusted when it is locked, positive, or calculated (a zero lot the user says cost nothing).
    pub fn avg_cost(&self) -> Option<Decimal> {
        let holding = &self.holding;
        let Some(basis) = holding.cost_basis else {
            return self.replayed_cost;
        };
        (holding.cost_basis_locked
            || basis > Decimal::ZERO
            || holding.cost_basis_source.as_deref() == Some("calculated"))
        .then_some(basis)
        .or(self.replayed_cost)
    }

    /// `Holding#amount_money`.
    pub fn amount_money(&self) -> Money {
        Money::new(self.holding.amount, &self.holding.currency)
    }

    /// `Holding#trend`, in the holding's currency: the market value against quantity times the
    /// average cost. None without a cost basis.
    pub fn trend(&self) -> Option<Trend<Money>> {
        let average = self.avg_cost()?;
        Some(Trend::new(
            self.amount_money(),
            Some(Money::new(
                self.holding.qty * average,
                &self.holding.currency,
            )),
            None,
        ))
    }
}

/// `InvestmentStatement::PeriodTotals`: the flows of a period in the family currency.
#[derive(Debug, Clone, PartialEq)]
pub struct PeriodTotals {
    pub contributions: Money,
    pub withdrawals: Money,
    pub buys: Money,
    pub sells: Money,
    pub dividends: Money,
    pub interest: Money,
    pub trades_count: i64,
    pub currency: String,
}

impl PeriodTotals {
    fn from_sums(sums: TotalsSums, currency: &str) -> Self {
        let money = |amount: Decimal| Money::new(amount, currency);
        Self {
            contributions: money(sums.contributions),
            withdrawals: money(sums.withdrawals),
            buys: money(sums.buys),
            sells: money(sums.sells),
            dividends: money(sums.dividends),
            interest: money(sums.interest),
            trades_count: sums.trades_count,
            currency: currency.to_string(),
        }
    }

    /// `contributions - withdrawals`.
    pub fn net_flow(&self) -> Money {
        self.contributions - self.withdrawals
    }

    /// `dividends + interest`.
    pub fn total_income(&self) -> Money {
        self.dividends + self.interest
    }
}

/// `InvestmentStatement::HoldingAllocation`: a security rolled up across accounts, or the cash row
/// (`security` is None).
#[derive(Debug, Clone, PartialEq)]
pub struct HoldingAllocation {
    pub security: Option<HeldSecurity>,
    pub amount: Money,
    /// A percentage, rounded to two places.
    pub weight: Decimal,
    pub trend: Option<Trend<Money>>,
}

impl HoldingAllocation {
    pub fn is_cash(&self) -> bool {
        self.security.is_none()
    }

    pub fn ticker(&self) -> &str {
        self.security
            .as_ref()
            .map_or(CASH_TICKER, |security| security.ticker.as_str())
    }

    pub fn amount_money(&self) -> Money {
        self.amount
    }

    /// `HoldingAllocation#name`: the cash label for the cash row, else the security's name.
    pub fn name(&self) -> String {
        match &self.security {
            Some(security) => security.display_name().to_string(),
            None => kernel::i18n::t("models.investment_statement.cash"),
        }
    }
}

/// Today's rates into the family currency (`InvestmentStatement#exchange_rates`).
#[derive(Debug, Clone, Default)]
pub(crate) struct Rates {
    currency: String,
    by_currency: HashMap<String, Decimal>,
}

impl Rates {
    /// `convert_to_family_currency`: a currency with no rate counts as zero, so its amounts drop
    /// out of every sum rather than counting at parity.
    pub(crate) fn convert(&self, amount: Decimal, from: &str) -> Decimal {
        if from == self.currency {
            return amount;
        }
        self.by_currency
            .get(from)
            .map_or(Decimal::ZERO, |rate| amount * rate)
    }
}

/// The holdings of one security rolled up across accounts (`holdings_rolled_up_by_security`).
#[derive(Debug)]
pub(crate) struct RolledUpHolding<'a> {
    pub security: &'a HeldSecurity,
    /// Family-currency value of the positive positions.
    pub value: Decimal,
    pub positions: Vec<&'a Position>,
}

/// One snapshot of the statement's inputs, read once: the investment accounts, their current
/// holdings and the rates. The allocation, holdings-table and data-quality parts are built on it.
#[derive(Debug)]
pub(crate) struct Ctx {
    pub(crate) rates: Rates,
    pub(crate) accounts: Arc<Vec<InvestmentAccount>>,
    pub(crate) positions: Arc<Vec<Position>>,
}

impl Ctx {
    pub(crate) fn family_currency(&self) -> &str {
        &self.rates.currency
    }

    pub(crate) fn convert(&self, amount: Decimal, from: &str) -> Decimal {
        self.rates.convert(amount, from)
    }

    /// The current holdings with a positive family-currency value. A corrupt negative row is left
    /// out of every grouping that reads this list.
    pub(crate) fn allocatable_holdings(&self) -> Vec<&Position> {
        self.positions
            .iter()
            .filter(|position| {
                self.convert(position.holding.amount, &position.holding.currency) > Decimal::ZERO
            })
            .collect()
    }

    /// Each account's allocatable holdings in the family currency, by account id.
    pub(crate) fn account_holdings_totals(&self) -> HashMap<Uuid, Decimal> {
        let mut totals: HashMap<Uuid, Decimal> = HashMap::new();
        for position in self.allocatable_holdings() {
            let value = self.convert(position.holding.amount, &position.holding.currency);
            *totals.entry(position.holding.account_id).or_default() += value;
        }
        totals
    }

    /// Each investment account with cash, and that cash in the family currency: the account's
    /// balance less its allocatable holdings, kept only where positive.
    pub(crate) fn positive_account_cash(&self) -> Vec<(&InvestmentAccount, Decimal)> {
        let holdings = self.account_holdings_totals();
        self.accounts
            .iter()
            .filter_map(|account| {
                let balance = self.convert(account.balance, &account.currency);
                let held = holdings.get(&account.id).copied().unwrap_or_default();
                let cash = balance - held;
                (cash > Decimal::ZERO).then_some((account, cash))
            })
            .collect()
    }

    /// The sum of [`Ctx::positive_account_cash`].
    pub(crate) fn account_cash_total(&self) -> Decimal {
        self.positive_account_cash()
            .iter()
            .map(|(_, cash)| *cash)
            .sum()
    }

    /// The total that weights are taken against: the holdings plus the account cash every grouping
    /// files. Never below the holdings, so negative cash cannot push a weight past 100%.
    pub(crate) fn weight_denominator(&self, holdings_total: Decimal) -> Decimal {
        holdings_total + self.account_cash_total()
    }

    /// Groups the current holdings by security and sums their family-currency value, keeping the
    /// positive positions only: a negative row is filtered before it nets against a good one in
    /// another account. Sorted by value, largest first.
    pub(crate) fn holdings_rolled_up_by_security(&self) -> Vec<RolledUpHolding<'_>> {
        let mut rolled: Vec<RolledUpHolding<'_>> = Vec::new();
        for position in self.positions.iter() {
            let value = self.convert(position.holding.amount, &position.holding.currency);
            if value <= Decimal::ZERO {
                continue;
            }
            match rolled
                .iter_mut()
                .find(|group| group.security.id == position.security.id)
            {
                Some(group) => {
                    group.value += value;
                    group.positions.push(position);
                }
                None => rolled.push(RolledUpHolding {
                    security: &position.security,
                    value,
                    positions: vec![position],
                }),
            }
        }
        rolled.sort_by_key(|group| std::cmp::Reverse(group.value));
        rolled
    }

    /// The return across the positions whose cost basis is known, summed in the family currency
    /// (`combined_holding_trend`). None when no position has a trend.
    pub(crate) fn combined_holding_trend(&self, positions: &[&Position]) -> Option<Trend<Money>> {
        let mut currents = Vec::new();
        let mut previouses = Vec::new();
        for position in positions {
            let Some(trend) = position.trend() else {
                continue;
            };
            let currency = &position.holding.currency;
            currents.push(self.convert(trend.current().amount(), currency));
            previouses.push(self.convert(trend.previous().amount(), currency));
        }
        if currents.is_empty() {
            return None;
        }
        Some(self.family_trend(currents.iter().sum(), previouses.iter().sum()))
    }

    /// A trend of family-currency amounts.
    pub(crate) fn family_trend(&self, current: Decimal, previous: Decimal) -> Trend<Money> {
        Trend::new(
            Money::new(current, self.family_currency()),
            Some(Money::new(previous, self.family_currency())),
            None,
        )
    }
}

/// A value computed once per statement. The lock is not held across the await, so two callers
/// racing on a cold memo both compute it; the second result replaces the first, which is harmless
/// because the inputs are the same.
#[derive(Debug)]
struct Memo<T>(Mutex<Option<Arc<T>>>);

impl<T> Default for Memo<T> {
    fn default() -> Self {
        Self(Mutex::new(None))
    }
}

impl<T> Memo<T> {
    async fn get_or_try_init<F, Fut>(&self, init: F) -> sqlx::Result<Arc<T>>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = sqlx::Result<T>>,
    {
        if let Some(value) = self.get() {
            return Ok(value);
        }
        let value = Arc::new(init().await?);
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(Arc::clone(&value));
        Ok(value)
    }

    fn get(&self) -> Option<Arc<T>> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

/// The previous snapshot of a current holding (`previous_holdings`): its amount and currency.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct PriorSnapshot {
    pub current_holding_id: Uuid,
    pub date: NaiveDate,
    pub amount: Decimal,
    pub currency: String,
}

type CostFallback = for<'a> fn(
    &'a Db,
    Vec<kernel::models::Holding>,
) -> std::pin::Pin<
    Box<dyn std::future::Future<Output = sqlx::Result<HashMap<Uuid, Decimal>>> + Send + 'a>,
>;

/// `InvestmentStatement`.
#[derive(Debug)]
pub struct InvestmentStatement {
    db: Db,
    family: FamilyScope,
    accounts: Memo<Vec<InvestmentAccount>>,
    positions: Memo<Vec<Position>>,
    rates: Memo<Rates>,
    previous: Memo<HashMap<Uuid, PriorSnapshot>>,
    all_time: Memo<TotalsSums>,
    /// Whether the family has a securities price provider configured. Without one, a security has
    /// no provider to be unhealthy, and its status is `NoProvider`.
    securities_provider_configured: bool,
    cost_fallback: Option<CostFallback>,
}

impl InvestmentStatement {
    pub fn new(db: Db, family: FamilyScope) -> Self {
        Self {
            db,
            family,
            accounts: Memo::default(),
            positions: Memo::default(),
            rates: Memo::default(),
            previous: Memo::default(),
            all_time: Memo::default(),
            securities_provider_configured: true,
            cost_fallback: None,
        }
    }

    pub fn with_cost_fallback(mut self, fallback: CostFallback) -> Self {
        self.cost_fallback = Some(fallback);
        self
    }

    /// Sets whether a securities price provider is configured (default: yes).
    pub fn with_securities_provider(mut self, configured: bool) -> Self {
        self.securities_provider_configured = configured;
        self
    }

    /// `report_accounts`: the family's visible accounts that are included in reports. Single user,
    /// so there is no finances filter.
    fn report_accounts_sql(&self) -> String {
        format!(
            "a.family_id = {} AND a.status IN ('draft', 'active') AND a.exclude_from_reports = false",
            quote(&self.family.id.to_string())
        )
    }

    /// `investment_accounts`: the report-visible investment and crypto accounts, by id.
    pub async fn investment_accounts(&self) -> sqlx::Result<Arc<Vec<InvestmentAccount>>> {
        self.accounts
            .get_or_try_init(|| async {
                let sql = format!(
                    "SELECT a.id, a.name, COALESCE(a.currency, '') AS currency, \
                     COALESCE(a.balance, 0) AS balance, COALESCE(a.cash_balance, 0) AS cash_balance \
                     FROM accounts a \
                     WHERE {} AND a.accountable_type IN ('Investment', 'Crypto') \
                     ORDER BY a.id",
                    self.report_accounts_sql()
                );
                sqlx::query_as(sqlx::AssertSqlSafe(sql))
                    .fetch_all(&self.db)
                    .await
            })
            .await
    }

    async fn investment_account_ids(&self) -> sqlx::Result<Vec<Uuid>> {
        Ok(self
            .investment_accounts()
            .await?
            .iter()
            .map(|account| account.id)
            .collect())
    }

    /// `exchange_rates`: today's rate from each foreign currency the investment accounts and their
    /// holdings use into the family currency, by `kernel::fx::rate_sql`. A currency with no rate
    /// has no entry, and its amounts convert to zero.
    async fn rates(&self) -> sqlx::Result<Arc<Rates>> {
        self.rates
            .get_or_try_init(|| async {
                let currency = self.family.currency.clone();
                let accounts = self.investment_accounts().await?;
                // Only the current holdings' currencies are ever converted, so the rates they need
                // come from the holdings already read, with no query of their own.
                let mut foreign: Vec<String> = accounts
                    .iter()
                    .map(|account| account.currency.clone())
                    .collect();
                foreign.extend(
                    self.current_holdings()
                        .await?
                        .iter()
                        .map(|position| position.holding.currency.clone()),
                );
                foreign.sort();
                foreign.dedup();
                foreign.retain(|code| !code.is_empty() && *code != currency);

                let mut by_currency = HashMap::new();
                if !foreign.is_empty() {
                    let on = quote(&self.family.today.to_string());
                    let sql = foreign
                        .iter()
                        .map(|code| {
                            let rate = kernel::fx::rate_sql(&quote(code), &quote(&currency), &on);
                            format!("SELECT {} AS code, ({rate}) AS rate", quote(code))
                        })
                        .collect::<Vec<_>>()
                        .join(" UNION ALL ");
                    let rows: Vec<(String, Option<Decimal>)> =
                        sqlx::query_as(sqlx::AssertSqlSafe(sql))
                            .fetch_all(&self.db)
                            .await?;
                    for (code, rate) in rows {
                        if let Some(rate) = rate {
                            by_currency.insert(code, rate);
                        }
                    }
                }
                Ok(Rates {
                    currency,
                    by_currency,
                })
            })
            .await
    }

    /// One consistent snapshot of the accounts, holdings and rates, for the helpers in this crate.
    pub(crate) async fn ctx(&self) -> sqlx::Result<Ctx> {
        let rates = self.rates().await?;
        let accounts = self.investment_accounts().await?;
        let positions = self.current_holdings().await?;
        Ok(Ctx {
            rates: (*rates).clone(),
            accounts,
            positions,
        })
    }

    /// `current_holdings`: the holdings of every investment account, in any currency, with their
    /// securities.
    pub async fn current_holdings(&self) -> sqlx::Result<Arc<Vec<Position>>> {
        self.positions
            .get_or_try_init(|| async {
                let account_ids = self.investment_account_ids().await?;
                if account_ids.is_empty() {
                    return Ok(Vec::new());
                }
                let holdings: Vec<kernel::models::Holding> = sqlx::query_as(sqlx::AssertSqlSafe(
                    current_holdings_sql(&uuid_list(&account_ids)),
                ))
                .fetch_all(&self.db)
                .await?;
                let security_ids: Vec<Uuid> = holdings.iter().map(|h| h.security_id).collect();
                let securities: Vec<HeldSecurity> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
                    "SELECT {HELD_SECURITY_COLUMNS} FROM securities WHERE id = ANY($1)"
                )))
                .bind(security_ids)
                .fetch_all(&self.db)
                .await?;
                let by_id: HashMap<Uuid, HeldSecurity> =
                    securities.into_iter().map(|s| (s.id, s)).collect();
                let mut positions: Vec<_> = holdings
                    .into_iter()
                    .filter_map(|holding| {
                        let security = by_id.get(&holding.security_id)?.clone();
                        Some(Position {
                            holding,
                            security,
                            replayed_cost: None,
                        })
                    })
                    .collect();
                if let Some(replay) = self.cost_fallback {
                    let missing: Vec<_> = positions
                        .iter()
                        .filter(|position| position.avg_cost().is_none())
                        .map(|position| position.holding.clone())
                        .collect();
                    if !missing.is_empty() {
                        let costs = replay(&self.db, missing).await?;
                        for position in &mut positions {
                            position.replayed_cost = costs.get(&position.holding.id).copied();
                        }
                    }
                }
                Ok(positions)
            })
            .await
    }

    /// `totals(period:)`: the flows of the period in the family currency.
    pub async fn totals(&self, period: &Period) -> sqlx::Result<PeriodTotals> {
        let sums = self
            .totals_sums(period.start_date(), period.end_date())
            .await?;
        Ok(PeriodTotals::from_sums(sums, &self.family.currency))
    }

    async fn totals_sums(&self, start: NaiveDate, end: NaiveDate) -> sqlx::Result<TotalsSums> {
        let account_ids = self.totals_account_ids().await?;
        let settlement_ids = self.settlement_account_ids().await?;
        Totals::new(
            &self.db,
            &self.family.currency,
            &account_ids,
            &settlement_ids,
            start,
            end,
        )
        .call()
        .await
    }

    /// `net_contributions(period:)`: contributions less withdrawals.
    pub async fn net_contributions(&self, period: &Period) -> sqlx::Result<Money> {
        Ok(self.totals(period).await?.net_flow())
    }

    /// Total value of the investment accounts in the family currency.
    pub async fn portfolio_value(&self) -> sqlx::Result<Decimal> {
        let rates = self.rates().await?;
        let accounts = self.investment_accounts().await?;
        Ok(accounts
            .iter()
            .map(|account| rates.convert(account.balance, &account.currency))
            .sum())
    }

    pub async fn portfolio_value_money(&self) -> sqlx::Result<Money> {
        Ok(Money::new(
            self.portfolio_value().await?,
            &self.family.currency,
        ))
    }

    /// Cash in the investment accounts, in the family currency.
    pub async fn cash_balance(&self) -> sqlx::Result<Decimal> {
        let rates = self.rates().await?;
        let accounts = self.investment_accounts().await?;
        Ok(accounts
            .iter()
            .map(|account| rates.convert(account.cash_balance, &account.currency))
            .sum())
    }

    pub async fn cash_balance_money(&self) -> sqlx::Result<Money> {
        Ok(Money::new(
            self.cash_balance().await?,
            &self.family.currency,
        ))
    }

    /// Portfolio value less cash.
    pub async fn holdings_value(&self) -> sqlx::Result<Decimal> {
        Ok(self.portfolio_value().await? - self.cash_balance().await?)
    }

    pub async fn holdings_value_money(&self) -> sqlx::Result<Money> {
        Ok(Money::new(
            self.holdings_value().await?,
            &self.family.currency,
        ))
    }

    /// `account_cash_total`: each investment account's positive cash, summed in the family currency.
    pub async fn account_cash_total(&self) -> sqlx::Result<Decimal> {
        Ok(self.ctx().await?.account_cash_total())
    }

    /// `top_holdings(limit:)`: the largest securities by family-currency value across accounts.
    /// The weight is a percentage of the whole portfolio including cash, rounded to two places.
    /// Presence follows the holdings, not `portfolio_value`, so a stale zero balance still lists them.
    pub async fn top_holdings(&self, limit: usize) -> sqlx::Result<Vec<HoldingAllocation>> {
        let ctx = self.ctx().await?;
        let rolled = ctx.holdings_rolled_up_by_security();
        let holdings_total: Decimal = rolled.iter().map(|group| group.value).sum();
        if rolled.is_empty() || holdings_total.is_zero() {
            return Ok(Vec::new());
        }
        let total = ctx.weight_denominator(holdings_total);

        Ok(rolled
            .iter()
            .take(limit)
            .map(|group| HoldingAllocation {
                security: Some(group.security.clone()),
                amount: Money::new(group.value, ctx.family_currency()),
                weight: round(group.value / total * Decimal::from(100), 2),
                trend: ctx.combined_holding_trend(&group.positions),
            })
            .collect())
    }

    /// `unrealized_gains`: the gain on every holding with a cost basis, in the family currency.
    pub async fn unrealized_gains(&self) -> sqlx::Result<Decimal> {
        let ctx = self.ctx().await?;
        Ok(ctx
            .positions
            .iter()
            .filter_map(|position| {
                let trend = position.trend()?;
                Some(ctx.convert(trend.value().amount(), &position.holding.currency))
            })
            .sum())
    }

    /// `unrealized_gains_money` (Sure's `monetize`).
    pub async fn unrealized_gains_money(&self) -> sqlx::Result<Money> {
        Ok(Money::new(
            self.unrealized_gains().await?,
            &self.family.currency,
        ))
    }

    /// `total_contributions`: all-time contributions.
    pub async fn total_contributions(&self) -> sqlx::Result<Decimal> {
        Ok(self.all_time_totals().await?.contributions)
    }

    /// `total_dividends`: all-time dividends.
    pub async fn total_dividends(&self) -> sqlx::Result<Decimal> {
        Ok(self.all_time_totals().await?.dividends)
    }

    /// `total_interest`: all-time interest.
    pub async fn total_interest(&self) -> sqlx::Result<Decimal> {
        Ok(self.all_time_totals().await?.interest)
    }

    /// `unrealized_gains_trend`: the holdings' current value against their cost, over the holdings
    /// with a known cost basis only. None when there are no holdings or none has a basis.
    pub async fn unrealized_gains_trend(&self) -> sqlx::Result<Option<Trend<Money>>> {
        let ctx = self.ctx().await?;
        let with_basis: Vec<(&Position, Decimal)> = ctx
            .positions
            .iter()
            .filter_map(|position| Some((position, position.avg_cost()?)))
            .collect();
        if with_basis.is_empty() {
            return Ok(None);
        }
        let current: Decimal = with_basis
            .iter()
            .map(|(position, _)| ctx.convert(position.holding.amount, &position.holding.currency))
            .sum();
        let previous: Decimal = with_basis
            .iter()
            .map(|(position, average)| {
                ctx.convert(position.holding.qty * average, &position.holding.currency)
            })
            .sum();
        Ok(Some(ctx.family_trend(current, previous)))
    }

    /// `period_return_trend(period:)`: the portfolio's value at the start of the period, and that
    /// value plus the period's net market flows. Each balance row converts in SQL on its own date,
    /// as Sure does. None without investment accounts, or without a balance before the period.
    pub async fn period_return_trend(&self, period: &Period) -> sqlx::Result<Option<Trend<Money>>> {
        let account_ids = self.investment_account_ids().await?;
        if account_ids.is_empty() {
            return Ok(None);
        }
        let currency = quote(&self.family.currency);
        let family_id = quote(&self.family.id.to_string());
        let ids = uuid_list(&account_ids);
        let period_start = quote(&period.start_date().to_string());
        let period_end = quote(&period.end_date().to_string());

        let absolute_sql = format!(
            "SELECT COALESCE(SUM(b.net_market_flows * {rate}), 0) \
             FROM balances b \
             JOIN accounts a ON a.id = b.account_id \
             WHERE a.id IN ({ids}) \
               AND a.family_id = {family_id} \
               AND a.status IN ('draft', 'active') \
               AND b.date BETWEEN {period_start} AND {period_end}",
            rate = kernel::fx::rate_sql("b.currency", &currency, "b.date"),
        );
        let absolute_return: Decimal = sqlx::query_scalar(sqlx::AssertSqlSafe(absolute_sql))
            .fetch_one(&self.db)
            .await?;

        // The latest balance strictly before the period, so the first day's flows count once.
        let start_sql = format!(
            "SELECT COALESCE(SUM(b.end_balance * {rate}), 0) \
             FROM accounts a \
             INNER JOIN balances b ON b.account_id = a.id \
             INNER JOIN ( \
               SELECT b2.account_id, MAX(b2.date) AS max_date \
               FROM balances b2 \
               WHERE b2.account_id IN ({ids}) \
                 AND b2.date < {period_start} \
               GROUP BY b2.account_id \
             ) latest ON latest.account_id = b.account_id AND b.date = latest.max_date \
             WHERE a.id IN ({ids}) \
               AND a.family_id = {family_id} \
               AND a.status IN ('draft', 'active')",
            rate = kernel::fx::rate_sql("b.currency", &currency, &period_start),
        );
        let start_value: Decimal = sqlx::query_scalar(sqlx::AssertSqlSafe(start_sql))
            .fetch_one(&self.db)
            .await?;

        if start_value.is_zero() {
            return Ok(None);
        }
        let ctx = self.ctx().await?;
        Ok(Some(
            ctx.family_trend(start_value + absolute_return, start_value),
        ))
    }

    /// `previous_holdings`: the latest snapshot before each current holding, keyed by the current
    /// holding's id. A snapshot is the same account, security and currency, dated before the
    /// current row. One query for every holding.
    pub async fn previous_holdings(&self) -> sqlx::Result<Arc<HashMap<Uuid, PriorSnapshot>>> {
        self.previous
            .get_or_try_init(|| async {
                let positions = self.current_holdings().await?;
                if positions.is_empty() {
                    return Ok(HashMap::new());
                }
                let ids: Vec<Uuid> = positions.iter().map(|p| p.holding.id).collect();
                let rows: Vec<PriorSnapshot> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
                    "SELECT current_holdings.id AS current_holding_id, prior.date, prior.amount, prior.currency \
                     FROM holdings current_holdings \
                     JOIN LATERAL ( \
                       SELECT holdings.* \
                       FROM holdings \
                       WHERE holdings.account_id = current_holdings.account_id \
                         AND holdings.security_id = current_holdings.security_id \
                         AND holdings.currency = current_holdings.currency \
                         AND holdings.date < current_holdings.date \
                       ORDER BY holdings.date DESC \
                       LIMIT 1 \
                     ) prior ON TRUE \
                     WHERE current_holdings.id IN ({})",
                    uuid_list(&ids)
                )))
                .fetch_all(&self.db)
                .await?;
                Ok(rows
                    .into_iter()
                    .map(|row| (row.current_holding_id, row))
                    .collect())
            })
            .await
    }

    /// `holding_day_change`: a holding against its previous snapshot, in the holding's currency.
    /// None without a previous snapshot.
    pub async fn holding_day_change(
        &self,
        position: &Position,
    ) -> sqlx::Result<Option<Trend<Money>>> {
        let previous = self.previous_holdings().await?;
        Ok(previous.get(&position.holding.id).map(|prior| {
            Trend::new(
                position.amount_money(),
                Some(Money::new(prior.amount, &prior.currency)),
                None,
            )
        }))
    }

    /// `day_change`: the change across the portfolio since each holding's previous snapshot, in the
    /// family currency. None when no holding has a previous snapshot.
    pub async fn day_change(&self) -> sqlx::Result<Option<Trend<Money>>> {
        let ctx = self.ctx().await?;
        let mut currents = Vec::new();
        let mut previouses = Vec::new();
        for position in ctx.positions.iter() {
            let Some(trend) = self.holding_day_change(position).await? else {
                continue;
            };
            let currency = &position.holding.currency;
            currents.push(ctx.convert(trend.current().amount(), currency));
            previouses.push(ctx.convert(trend.previous().amount(), currency));
        }
        if currents.is_empty() {
            return Ok(None);
        }
        Ok(Some(ctx.family_trend(
            currents.iter().sum(),
            previouses.iter().sum(),
        )))
    }

    /// `latest_quote_dates`: the last quote per held security on or before `as_of`, keyed by
    /// security id. A quote is a real, non-zero price row (not carried forward or provisional), or
    /// the date of a holding a provider synced with its own price, whichever is later. A price dated
    /// after `as_of` cannot make a past check look fresh.
    pub(crate) async fn latest_quote_dates(
        &self,
        as_of: NaiveDate,
    ) -> sqlx::Result<HashMap<Uuid, NaiveDate>> {
        let positions = self.current_holdings().await?;
        if positions.is_empty() {
            return Ok(HashMap::new());
        }
        let security_ids: Vec<Uuid> = positions.iter().map(|p| p.holding.security_id).collect();
        let security_list = uuid_list(&unique(&security_ids));
        let as_of = quote(&as_of.to_string());

        let priced: Vec<(Uuid, NaiveDate)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT security_id, MAX(date) FROM security_prices \
             WHERE security_id IN ({security_list}) \
               AND date <= {as_of} \
               AND carried_forward = false \
               AND provisional = false \
               AND price > 0 \
             GROUP BY security_id"
        )))
        .fetch_all(&self.db)
        .await?;
        let mut dates: HashMap<Uuid, NaiveDate> = priced.into_iter().collect();

        if positions
            .iter()
            .any(|p| p.holding.account_provider_id.is_some())
        {
            let account_ids: Vec<Uuid> = positions.iter().map(|p| p.holding.account_id).collect();
            let synced: Vec<(Uuid, NaiveDate)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
                "SELECT security_id, MAX(date) FROM holdings \
                 WHERE security_id IN ({security_list}) \
                   AND account_id IN ({accounts}) \
                   AND account_provider_id IS NOT NULL \
                   AND date <= {as_of} \
                   AND price > 0 \
                 GROUP BY security_id",
                accounts = uuid_list(&unique(&account_ids)),
            )))
            .fetch_all(&self.db)
            .await?;
            for (security, date) in synced {
                dates
                    .entry(security)
                    .and_modify(|latest| *latest = (*latest).max(date))
                    .or_insert(date);
            }
        }
        Ok(dates)
    }

    /// The flows of all time (`totals` over `Period.all_time`).
    async fn all_time_totals(&self) -> sqlx::Result<Arc<TotalsSums>> {
        self.all_time
            .get_or_try_init(|| async {
                let (start, end) = self.all_time_range().await?;
                self.totals_sums(start, end).await
            })
            .await
    }

    /// `Period.all_time`: a month before the family's earliest transaction or trade, or its oldest
    /// entry when it has none, to today. A start that is not before today falls back to five years.
    async fn all_time_range(&self) -> sqlx::Result<(NaiveDate, NaiveDate)> {
        let family_id = quote(&self.family.id.to_string());
        let (earliest_activity, oldest_entry): (Option<NaiveDate>, Option<NaiveDate>) =
            sqlx::query_as(sqlx::AssertSqlSafe(format!(
                "SELECT \
                   (SELECT MIN(entries.date) FROM entries \
                      JOIN accounts ON accounts.id = entries.account_id \
                      WHERE accounts.family_id = {family_id} \
                        AND entries.entryable_type IN ('Transaction', 'Trade')), \
                   (SELECT MIN(entries.date) FROM entries \
                      JOIN accounts ON accounts.id = entries.account_id \
                      WHERE accounts.family_id = {family_id})"
            )))
            .fetch_one(&self.db)
            .await?;
        let period = Period::all_time(self.family.today, earliest_activity, oldest_entry);
        Ok((period.start_date(), period.end_date()))
    }

    /// `totals_account_ids`: the investment accounts plus the settlement accounts.
    pub(crate) async fn totals_account_ids(&self) -> sqlx::Result<Vec<Uuid>> {
        let mut ids = self.investment_account_ids().await?;
        for id in self.settlement_account_ids().await? {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        Ok(ids)
    }

    /// `settlement_account_ids`: the report-visible cash accounts a Trade Republic connection
    /// settles the trades of its investment accounts through (`TradeRepublicAccount.settlement_account_ids_for`).
    pub(crate) async fn settlement_account_ids(&self) -> sqlx::Result<Vec<Uuid>> {
        let account_ids = self.investment_account_ids().await?;
        if account_ids.is_empty() {
            return Ok(Vec::new());
        }
        let ids = uuid_list(&account_ids);
        let sql = format!(
            "SELECT a.id FROM accounts a \
             WHERE {report} \
               AND a.id IN ( \
                 SELECT ap.account_id FROM account_providers ap \
                 WHERE ap.provider_type = 'TradeRepublicAccount' \
                   AND ap.provider_id IN ( \
                     SELECT cash.id FROM trade_republic_accounts cash \
                     WHERE cash.kind = 'cash' \
                       AND cash.trade_republic_item_id IN ( \
                         SELECT trading.trade_republic_item_id FROM trade_republic_accounts trading \
                         INNER JOIN account_providers trading_provider \
                           ON trading_provider.provider_type = 'TradeRepublicAccount' \
                           AND trading_provider.provider_id = trading.id \
                         WHERE trading_provider.account_id IN ({ids}) \
                           AND trading.kind IN ('portfolio', 'crypto') \
                       ) \
                   ) \
               )",
            report = self.report_accounts_sql(),
        );
        sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .fetch_all(&self.db)
            .await
    }
}

/// The distinct values of `ids`, in first-seen order.
fn unique(ids: &[Uuid]) -> Vec<Uuid> {
    let mut seen = Vec::with_capacity(ids.len());
    for id in ids {
        if !seen.contains(id) {
            seen.push(*id);
        }
    }
    seen
}

/// The current holdings of `account_ids` (`Holding::CurrentForInvestmentAccounts`): a non-zero row
/// that belongs to the latest provider import of its account, or the latest row of each security in
/// a manually kept account whose currency is the account's currency.
fn current_holdings_sql(account_ids: &str) -> String {
    format!(
        "SELECT holdings.* FROM holdings \
         WHERE holdings.account_id IN ({account_ids}) \
           AND holdings.qty <> 0 \
           AND ( \
             ( \
               holdings.account_provider_id IS NOT NULL \
               AND (holdings.account_id, holdings.updated_at::date) IN ( \
                 SELECT provider_holdings.account_id, MAX(provider_holdings.updated_at::date) \
                 FROM holdings provider_holdings \
                 WHERE provider_holdings.account_id IN ({account_ids}) \
                   AND provider_holdings.account_provider_id IS NOT NULL \
                 GROUP BY provider_holdings.account_id \
               ) \
             ) \
             OR holdings.id IN ( \
               SELECT DISTINCT ON (latest_holdings.account_id, latest_holdings.security_id) latest_holdings.id \
               FROM holdings latest_holdings \
               INNER JOIN accounts ON accounts.id = latest_holdings.account_id \
               WHERE latest_holdings.account_id IN ({account_ids}) \
                 AND accounts.id IN ({account_ids}) \
                 AND latest_holdings.currency = accounts.currency \
                 AND latest_holdings.account_id NOT IN ( \
                   SELECT provider_holdings.account_id \
                   FROM holdings provider_holdings \
                   WHERE provider_holdings.account_id IN ({account_ids}) \
                     AND provider_holdings.account_provider_id IS NOT NULL \
                 ) \
               ORDER BY latest_holdings.account_id, latest_holdings.security_id, latest_holdings.date DESC \
             ) \
           ) \
         ORDER BY holdings.id"
    )
}
