//! Port of Sure's `InvestmentStatement`: portfolio value, flows, gains and returns of the family's
//! investment and crypto accounts, in the family currency.
//!
//! Sure's Rails cache is not ported. The memoized methods of Sure are memoized here for the life of
//! one statement (`Memo`), which is the guarantee Sure's request-level memoization gives. Single
//! user: there is no `user` scope.
//!
//! Holdings are read from the `holdings` table. A holding's average cost is the stored cost basis,
//! else the figure replayed from its trade history (`Holding#avg_cost`'s fallback), which WS-24
//! owns and installs through [`install_avg_cost_fallback`]. Until one is installed a holding
//! without a stored basis has no average cost.
//!
//! The helpers the allocation and holdings-table parts share are `pub(crate)` on [`Ctx`], which
//! holds one snapshot of the accounts, holdings and rates.

pub mod allocation;
pub mod data_quality;
pub mod historical_scope;
pub mod holdings_table;
pub mod period_return;
pub mod series;
pub mod totals;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use chrono::NaiveDate;
use kernel::db::Db;
use kernel::money::{Money, round};
use kernel::period::{Period, Trend};
use rust_decimal::Decimal;
use uuid::Uuid;

use self::historical_scope::HistoricalScope;
use self::totals::{Totals, TotalsSums};
use crate::portfolio::daily_returns::{DailyReturns, DailyReturnsError};
use crate::portfolio::flow_classifier::TRANSFER_LABEL;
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

/// Replays the trade history of holdings that have no stored cost basis and returns the average
/// cost per holding id, in each holding's currency. A holding with no figure is left out.
pub type AvgCostFallback = for<'a> fn(&'a Db, &'a [kernel::models::Holding]) -> AvgCostFuture<'a>;

/// What an [`AvgCostFallback`] returns: the average cost by holding id.
pub type AvgCostFuture<'a> =
    Pin<Box<dyn Future<Output = sqlx::Result<HashMap<Uuid, Decimal>>> + Send + 'a>>;

static AVG_COST_FALLBACK: OnceLock<AvgCostFallback> = OnceLock::new();

/// Installs the trade-history replay `Position::avg_cost` falls back on. The investments crate owns
/// the replay and installs it at start-up; the first installation wins and later ones are ignored.
pub fn install_avg_cost_fallback(fallback: AvgCostFallback) {
    let _ = AVG_COST_FALLBACK.set(fallback);
}

/// `Holding#known_cost_basis`: the stored basis, when it is a real value. A basis is trusted when it
/// is locked, positive, or calculated (a zero lot the user says cost nothing).
fn known_cost_basis(holding: &kernel::models::Holding) -> Option<Decimal> {
    let basis = holding.cost_basis?;
    (holding.cost_basis_locked
        || basis > Decimal::ZERO
        || holding.cost_basis_source.as_deref() == Some("calculated"))
    .then_some(basis)
}

/// One current holding: a `holdings` row and its security.
#[derive(Debug, Clone)]
pub struct Position {
    pub holding: kernel::models::Holding,
    pub security: HeldSecurity,
    /// The average cost replayed from the trade history, for a holding with no known stored basis.
    pub fallback_avg_cost: Option<Decimal>,
}

impl Position {
    /// `Holding#avg_cost`: the stored cost basis when it is known, else the trade-history fallback.
    pub fn avg_cost(&self) -> Option<Decimal> {
        known_cost_basis(&self.holding).or(self.fallback_avg_cost)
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
    /// None for a security held only in currencies with no rate into the family currency.
    pub amount: Option<Money>,
    /// A percentage, rounded to two places; None without an amount or anything to weigh it against.
    pub weight: Option<Decimal>,
    pub trend: Option<Trend<Money>>,
    /// How many of the security's positions have no family-currency value.
    pub unvalued_positions: usize,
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

    pub fn amount_money(&self) -> Option<Money> {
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
        self.rate(from).map_or(Decimal::ZERO, |rate| amount * rate)
    }

    /// `family_rate`: 1 for the family currency, the latest stored rate otherwise, None without one.
    pub(crate) fn rate(&self, from: &str) -> Option<Decimal> {
        if from == self.currency {
            return Some(Decimal::ONE);
        }
        self.by_currency.get(from).copied()
    }
}

/// The holdings of one security rolled up across accounts (`holdings_rolled_up_by_security`).
#[derive(Debug)]
pub(crate) struct RolledUpHolding<'a> {
    pub security: &'a HeldSecurity,
    /// Family-currency value of the positions that convert; None when none does.
    pub value: Option<Decimal>,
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
    /// balance less its allocatable holdings, kept only where positive. An account holding a
    /// position with no rate has no cash figure: its balance includes that position at a value
    /// that cannot be told apart from cash.
    pub(crate) fn positive_account_cash(&self) -> Vec<(&InvestmentAccount, Decimal)> {
        let holdings = self.account_holdings_totals();
        let unvalued = self.unvalued_account_ids();
        self.accounts
            .iter()
            .filter(|account| !unvalued.contains(&account.id))
            .filter_map(|account| {
                let balance = self.convert(account.balance, &account.currency);
                let held = holdings.get(&account.id).copied().unwrap_or_default();
                let cash = balance - held;
                (cash > Decimal::ZERO).then_some((account, cash))
            })
            .collect()
    }

    /// `unvalued_account_ids`: the accounts holding a positive position in a currency with no rate.
    pub(crate) fn unvalued_account_ids(&self) -> HashSet<Uuid> {
        self.positions
            .iter()
            .filter(|position| {
                position.holding.amount > Decimal::ZERO
                    && self.rate(&position.holding.currency).is_none()
            })
            .map(|position| position.holding.account_id)
            .collect()
    }

    /// `family_rate`.
    pub(crate) fn rate(&self, currency: &str) -> Option<Decimal> {
        self.rates.rate(currency)
    }

    /// `valued_holdings`: the positions with a value in the family currency.
    pub(crate) fn valued<'a>(&self, positions: &[&'a Position]) -> Vec<&'a Position> {
        positions
            .iter()
            .copied()
            .filter(|position| self.rate(&position.holding.currency).is_some())
            .collect()
    }

    /// `priced_holdings`: the valued positions with a positive amount. A zero amount is more often
    /// a missing price than a worthless holding, so it is kept out of returns.
    pub(crate) fn priced<'a>(&self, positions: &[&'a Position]) -> Vec<&'a Position> {
        self.valued(positions)
            .into_iter()
            .filter(|position| position.holding.amount > Decimal::ZERO)
            .collect()
    }

    /// `average_cost`: the average cost per unit over every position with a known cost, so it
    /// reconciles with the row's quantity when no basis is missing: in the family currency when
    /// every one converts, otherwise in the positions' own currency when they share one,
    /// otherwise None.
    pub(crate) fn average_cost(&self, based: &[&Position]) -> Option<Money> {
        let qty: Decimal = based.iter().map(|p| p.holding.qty).sum();
        if qty <= Decimal::ZERO {
            return None;
        }
        let cost = |p: &&Position| p.holding.qty * p.avg_cost().unwrap_or_default();
        if based
            .iter()
            .all(|p| self.rate(&p.holding.currency).is_some())
        {
            let total: Decimal = based
                .iter()
                .map(|p| self.convert(cost(p), &p.holding.currency))
                .sum();
            return Some(Money::new(total / qty, self.family_currency()));
        }
        let first = &based.first()?.holding.currency;
        based
            .iter()
            .all(|p| p.holding.currency == *first)
            .then(|| Money::new(based.iter().map(cost).sum::<Decimal>() / qty, first))
    }

    /// `weight_of`: a percentage rounded to two places; None for a position with no family-currency
    /// value, or when there is nothing to weigh it against.
    pub(crate) fn weight_of(&self, value: Option<Decimal>, total: Decimal) -> Option<Decimal> {
        let value = value?;
        (total > Decimal::ZERO).then(|| round(value / total * Decimal::from(100), 2))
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

    /// Groups the current holdings by security and sums their family-currency value. Filtered row
    /// by row, not on the netted total: a negative row in one account would otherwise net against
    /// the good row in another. A position with no rate is kept, and a security with no valued
    /// position has no value; those sort last.
    pub(crate) fn holdings_rolled_up_by_security(&self) -> Vec<RolledUpHolding<'_>> {
        let mut rolled: Vec<RolledUpHolding<'_>> = Vec::new();
        for position in self.positions.iter() {
            if position.holding.amount < Decimal::ZERO {
                continue;
            }
            match rolled
                .iter_mut()
                .find(|group| group.security.id == position.security.id)
            {
                Some(group) => group.positions.push(position),
                None => rolled.push(RolledUpHolding {
                    security: &position.security,
                    value: None,
                    positions: vec![position],
                }),
            }
        }
        for group in &mut rolled {
            let valued = self.valued(&group.positions);
            group.value = (!valued.is_empty()).then(|| {
                valued
                    .iter()
                    .map(|position| {
                        self.convert(position.holding.amount, &position.holding.currency)
                    })
                    .sum()
            });
        }
        rolled.sort_by_key(|group| group.value.map(std::cmp::Reverse).ok_or(()));
        rolled
    }

    /// The sum of the rolled-up values: a security with no value counts as zero.
    pub(crate) fn rolled_total(rolled: &[RolledUpHolding<'_>]) -> Decimal {
        rolled.iter().filter_map(|group| group.value).sum()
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

/// `InvestmentStatement`.
#[derive(Debug)]
pub struct InvestmentStatement {
    db: Db,
    family: FamilyScope,
    /// The investment accounts every figure is narrowed to (sorted), or None for all of them.
    account_scope: Option<Vec<Uuid>>,
    historical: Memo<HistoricalScope>,
    accounts: Memo<Vec<InvestmentAccount>>,
    positions: Memo<Vec<Position>>,
    rates: Memo<Rates>,
    previous: Memo<HashMap<Uuid, PriorSnapshot>>,
    all_time: Memo<TotalsSums>,
    /// Whether the family has a securities price provider configured. Without one, a security has
    /// no provider to be unhealthy, and its status is `NoProvider`.
    securities_provider_configured: bool,
}

impl InvestmentStatement {
    pub fn new(db: Db, family: FamilyScope) -> Self {
        Self {
            db,
            family,
            account_scope: None,
            historical: Memo::default(),
            accounts: Memo::default(),
            positions: Memo::default(),
            rates: Memo::default(),
            previous: Memo::default(),
            all_time: Memo::default(),
            securities_provider_configured: true,
        }
    }

    /// `account_ids:`: narrows every figure to those investment accounts, as the portfolio page's
    /// account filter does. A settlement account stays in `totals` with the accounts it serves.
    pub fn with_account_ids(mut self, account_ids: impl IntoIterator<Item = Uuid>) -> Self {
        let mut ids: Vec<Uuid> = account_ids.into_iter().collect();
        ids.sort();
        ids.dedup();
        self.account_scope = Some(ids);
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
                let scope = self.account_scope.as_deref().map_or_else(String::new, |ids| {
                    format!(" AND a.id IN ({})", uuid_list(ids))
                });
                let sql = format!(
                    "SELECT a.id, a.name, COALESCE(a.currency, '') AS currency, \
                     COALESCE(a.balance, 0) AS balance, COALESCE(a.cash_balance, 0) AS cash_balance \
                     FROM accounts a \
                     WHERE {} AND a.accountable_type IN ('Investment', 'Crypto'){scope} \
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
                let mut fallback = HashMap::new();
                if let Some(replay) = AVG_COST_FALLBACK.get() {
                    let unbased: Vec<kernel::models::Holding> = holdings
                        .iter()
                        .filter(|h| known_cost_basis(h).is_none())
                        .cloned()
                        .collect();
                    if !unbased.is_empty() {
                        fallback = replay(&self.db, &unbased).await?;
                    }
                }
                Ok(holdings
                    .into_iter()
                    .filter_map(|holding| {
                        let security = by_id.get(&holding.security_id)?.clone();
                        let fallback_avg_cost = fallback.get(&holding.id).copied();
                        Some(Position {
                            holding,
                            security,
                            fallback_avg_cost,
                        })
                    })
                    .collect())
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

    /// `net_contributions(period:)`: contributions less withdrawals, plus the net value of the
    /// securities moved in and out of the accounts by journal, which carry no cash amount.
    pub async fn net_contributions(&self, period: &Period) -> Result<Money, DailyReturnsError> {
        let totals = self.totals(period).await?;
        let cash = totals.net_flow();
        let account_ids = self.totals_account_ids().await?;
        if account_ids.is_empty() {
            return Ok(cash);
        }
        let any_journal: bool = sqlx::query_scalar(
            "SELECT EXISTS ( \
               SELECT 1 FROM trades t \
               JOIN entries e ON e.entryable_type = 'Trade' AND e.entryable_id = t.id \
               WHERE t.investment_activity_label = $1 \
                 AND e.account_id = ANY($2) AND e.amount = 0 AND e.date <= $3)",
        )
        .bind(TRANSFER_LABEL)
        .bind(&account_ids)
        .bind(period.end_date())
        .fetch_one(&self.db)
        .await?;
        if !any_journal {
            return Ok(cash);
        }

        // An earlier journal can first acquire a price in this period. The daily returns query
        // handles that carry, in-scope pairs, splits and dated FX.
        let flows = DailyReturns::new(
            account_ids,
            &self.family.currency,
            period.clone(),
            BTreeMap::new(),
            self.family.today,
        );
        let journals = flows.net_security_transfers(&self.db).await?;
        Ok(cash + Money::new(journals, &self.family.currency))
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

    /// How many investment accounts `portfolio_value` leaves out because their currency has no
    /// rate into the family currency.
    pub async fn portfolio_value_unconvertible_count(&self) -> sqlx::Result<usize> {
        let rates = self.rates().await?;
        let accounts = self.investment_accounts().await?;
        Ok(accounts
            .iter()
            .filter(|account| rates.rate(&account.currency).is_none())
            .count())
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
        if rolled.is_empty() {
            return Ok(Vec::new());
        }
        let total = ctx.weight_denominator(Ctx::rolled_total(&rolled));

        Ok(rolled
            .iter()
            .take(limit)
            .map(|group| {
                let priced = ctx.priced(&group.positions);
                HoldingAllocation {
                    security: Some(group.security.clone()),
                    amount: group
                        .value
                        .map(|value| Money::new(value, ctx.family_currency())),
                    weight: ctx.weight_of(group.value, total),
                    trend: ctx.combined_holding_trend(&priced),
                    unvalued_positions: group.positions.len() - ctx.valued(&group.positions).len(),
                }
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
            .filter(|(position, _)| ctx.rate(&position.holding.currency).is_some())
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

    /// Each current holding's day change legs in the family currency, for the holdings that have a
    /// previous snapshot and a currency that converts.
    async fn day_change_legs(&self) -> sqlx::Result<Vec<(Decimal, Decimal)>> {
        let ctx = self.ctx().await?;
        let mut legs = Vec::new();
        for position in ctx.positions.iter() {
            if ctx.rate(&position.holding.currency).is_none() {
                continue;
            }
            let Some(trend) = self.holding_day_change(position).await? else {
                continue;
            };
            let currency = &position.holding.currency;
            legs.push((
                ctx.convert(trend.current().amount(), currency),
                ctx.convert(trend.previous().amount(), currency),
            ));
        }
        Ok(legs)
    }

    /// `day_change`: the change across the portfolio since each holding's previous snapshot, in the
    /// family currency. None when no holding has a previous snapshot.
    pub async fn day_change(&self) -> sqlx::Result<Option<Trend<Money>>> {
        let legs = self.day_change_legs().await?;
        if legs.is_empty() {
            return Ok(None);
        }
        let ctx = self.ctx().await?;
        Ok(Some(ctx.family_trend(
            legs.iter().map(|(current, _)| current).sum(),
            legs.iter().map(|(_, previous)| previous).sum(),
        )))
    }

    /// `day_change_coverage`: how many current holdings `day_change` sums, against how many there
    /// are. A holding without a previous snapshot, or in a currency with no rate, is left out.
    pub async fn day_change_coverage(&self) -> sqlx::Result<(usize, usize)> {
        Ok((
            self.day_change_legs().await?.len(),
            self.current_holdings().await?.len(),
        ))
    }

    /// `unrealized_missing_cost_basis_count`: the holdings `unrealized_gains_trend` leaves out for
    /// want of a cost basis.
    pub async fn unrealized_missing_cost_basis_count(&self) -> sqlx::Result<usize> {
        Ok(self
            .current_holdings()
            .await?
            .iter()
            .filter(|position| !position.security.is_cash() && position.avg_cost().is_none())
            .count())
    }

    /// `unrealized_unconvertible_count`: the holdings with a cost basis that `unrealized_gains_trend`
    /// leaves out because their currency has no rate.
    pub async fn unrealized_unconvertible_count(&self) -> sqlx::Result<usize> {
        let ctx = self.ctx().await?;
        Ok(ctx
            .positions
            .iter()
            .filter(|position| {
                position.avg_cost().is_some() && ctx.rate(&position.holding.currency).is_none()
            })
            .count())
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
        let mut sql = format!(
            "SELECT a.id FROM accounts a WHERE {report} AND a.id IN ({settled})",
            report = self.report_accounts_sql(),
            settled = settlement_accounts_sql(&uuid_list(&account_ids), &["portfolio", "crypto"]),
        );
        // Narrowed by account, the statement reads the Cash account with its connection's
        // Portfolio account, whose deposits and income it holds, and not with a Crypto account
        // of the same connection that the scope leaves out.
        if self.account_scope.is_some() {
            let left_out: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                "SELECT a.id FROM accounts a WHERE {} AND a.accountable_type IN ('Investment', 'Crypto')",
                self.report_accounts_sql()
            )))
            .fetch_all(&self.db)
            .await?
            .into_iter()
            .filter(|id| !account_ids.contains(id))
            .collect();
            if !left_out.is_empty() {
                sql.push_str(&format!(
                    " AND a.id NOT IN ({})",
                    settlement_accounts_sql(&uuid_list(&left_out), &["portfolio"])
                ));
            }
        }
        sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .fetch_all(&self.db)
            .await
    }

    /// `historical_scope`: the accounts the series and returns read, disabled ones included up to
    /// their cut-off.
    pub async fn historical_scope(&self) -> sqlx::Result<Arc<HistoricalScope>> {
        self.historical
            .get_or_try_init(|| {
                HistoricalScope::load(&self.db, self.family.id, self.account_scope.as_deref())
            })
            .await
    }
}

/// `TradeRepublicAccount.settlement_account_ids_for`: the accounts linked to the Cash account of
/// each Trade Republic connection that has one of `ids` as a `kinds` account.
fn settlement_accounts_sql(ids: &str, kinds: &[&str]) -> String {
    let kinds = kinds
        .iter()
        .map(|kind| quote(kind))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "SELECT ap.account_id FROM account_providers ap \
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
                   AND trading.kind IN ({kinds}) \
               ) \
           )"
    )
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
