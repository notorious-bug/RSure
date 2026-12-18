//! Reports include disposals from closed accounts alongside visible positions.
use std::collections::{BTreeMap, HashMap};

use analytics::investment_flow_statement::{InvestmentFlowStatement, PeriodTotals};
use analytics::investment_statement::HoldingAllocation;
use analytics::scope::FamilyScope;
use chrono::NaiveDate;
use feat_investments::holding::{Holding, preload_avg_costs};
use feat_investments::investment::{Investment, TaxTreatment};
use kernel::db::Db;
use kernel::fx;
use kernel::money::Money;
use kernel::period::{Period, Trend};
use rust_decimal::Decimal;
use uuid::Uuid;

pub(crate) struct Metrics {
    pub portfolio_value: Money,
    pub unrealized_trend: Option<Trend<Money>>,
    pub period_return_trend: Option<Trend<Money>>,
    pub period_contributions: Money,
    pub period_withdrawals: Money,
    pub top_holdings: Vec<HoldingAllocation>,
    pub flows: PeriodTotals,
    pub gains_by_tax_treatment: Vec<Gains>,
}

pub(crate) struct GainLine {
    pub ticker: String,
    pub date: NaiveDate,
    pub gain: Option<Money>,
}

pub(crate) struct Gains {
    pub treatment: &'static str,
    pub realized_gain: Money,
    pub unrealized_gain: Money,
    pub unconverted_count: usize,
    pub holdings: Vec<GainLine>,
    pub sell_trades: Vec<GainLine>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
enum Treatment {
    #[default]
    Taxable,
    Deferred,
    Exempt,
    Advantaged,
}

impl Treatment {
    fn key(self) -> &'static str {
        match self {
            Self::Taxable => "taxable",
            Self::Deferred => "tax_deferred",
            Self::Exempt => "tax_exempt",
            Self::Advantaged => "tax_advantaged",
        }
    }

    fn from_subtype(subtype: &str) -> Self {
        match subtype {
            "tax_deferred" => Self::Deferred,
            "tax_exempt" => Self::Exempt,
            "tax_advantaged" => Self::Advantaged,
            _ => match Investment::new(Some(subtype)).tax_treatment() {
                TaxTreatment::TaxDeferred => Self::Deferred,
                TaxTreatment::TaxExempt => Self::Exempt,
                TaxTreatment::TaxAdvantaged => Self::Advantaged,
                TaxTreatment::Taxable => Self::Taxable,
            },
        }
    }
}

async fn treatments(db: &Db, family: Uuid) -> sqlx::Result<HashMap<Uuid, Treatment>> {
    let accounts: Vec<(Uuid,String)> = sqlx::query_as(
        "SELECT a.id, COALESCE(i.subtype, c.tax_treatment, d.subtype, '')
         FROM accounts a
         LEFT JOIN investments i ON a.accountable_type='Investment' AND i.id=a.accountable_id
         LEFT JOIN cryptos c ON a.accountable_type='Crypto' AND c.id=a.accountable_id
         LEFT JOIN depositories d ON a.accountable_type='Depository' AND d.id=a.accountable_id AND d.subtype='hsa'
         WHERE a.family_id=$1")
        .bind(family).fetch_all(db).await?;
    Ok(accounts
        .into_iter()
        .map(|(id, subtype)| (id, Treatment::from_subtype(&subtype)))
        .collect())
}

#[derive(sqlx::FromRow)]
struct Sale {
    entry_id: Uuid,
    holding_id: Option<Uuid>,
    units: Decimal,
    account_id: Uuid,
    ticker: String,
    date: NaiveDate,
    basis: Option<Decimal>,
    proceeds: Option<Decimal>,
    family_rate: Option<Decimal>,
}

async fn sales(db: &Db, family: &FamilyScope, period: &Period) -> sqlx::Result<Vec<Sale>> {
    // A FIFO snapshot is the mean of the remaining lots. Only a reconciled
    // partition and disposals covering the whole sale can answer its cost.
    let rate = fx::rate_sql("b.currency", "$4::text", "b.date");
    let sql = format!(
        r"
        WITH sales AS (
          SELECT a.id AS account_id, e.id, e.date, t.security_id, s.ticker,
                 -t.qty AS units, -t.qty*t.price-t.fee AS proceeds,
                 t.currency AS price_currency, a.cost_basis_method='fifo' AS fifo,
                 h.id AS holding_id, h.currency, h.unit_cost
          FROM entries e
          JOIN accounts a ON a.id=e.account_id
          JOIN trades t ON e.entryable_type='Trade' AND t.id=e.entryable_id
          JOIN securities s ON s.id=t.security_id
          LEFT JOIN LATERAL (
            SELECT id, currency, CASE WHEN cost_basis_locked OR cost_basis>0 OR cost_basis_source='calculated'
                                   THEN cost_basis END AS unit_cost
            FROM holdings WHERE account_id=a.id AND security_id=t.security_id AND date<=e.date
            ORDER BY date DESC, (currency=a.currency) DESC, id LIMIT 1
          ) h ON true
          WHERE a.family_id=$1 AND NOT a.exclude_from_reports AND NOT e.excluded
            AND e.date BETWEEN $2 AND $3 AND t.qty<0
            AND COALESCE(t.investment_activity_label,'') NOT IN ('Transfer','Sweep In','Sweep Out')
        ), basis AS (
          SELECT x.id, x.units, CASE WHEN NOT x.fifo THEN x.holding_id END AS holding_id, x.account_id, x.date, x.ticker, x.proceeds, x.price_currency,
                 CASE WHEN x.fifo THEN l.currency ELSE x.currency END AS currency,
                 CASE WHEN x.fifo THEN l.cost ELSE x.units*x.unit_cost END AS cost
          FROM sales x
          LEFT JOIN LATERAL (
            SELECT min(d.currency) AS currency, sum(d.unit_cost*d.qty) AS cost
            FROM holding_lot_disposals d WHERE d.sale_entry_id=x.id AND d.account_id=x.account_id
            HAVING sum(d.qty)=x.units AND bool_and(d.unit_cost IS NOT NULL)
              AND (SELECT sum(qty) FROM holding_lots
                   WHERE account_id=x.account_id AND security_id=x.security_id)
                = (SELECT sum(qty) FROM holdings WHERE account_id=x.account_id AND security_id=x.security_id
                   AND date=(SELECT max(date) FROM holdings
                             WHERE account_id=x.account_id AND security_id=x.security_id))
          ) l ON x.fifo
        )
        SELECT b.id AS entry_id,b.units,b.holding_id,b.account_id, b.date, b.ticker, b.cost AS basis,
               b.proceeds * CASE WHEN b.price_currency=b.currency THEN 1 ELSE fx.rate END AS proceeds,
               {rate} AS family_rate
        FROM basis b LEFT JOIN exchange_rates fx ON fx.from_currency=b.price_currency
          AND fx.to_currency=b.currency AND fx.date=b.date AND fx.rate>0
        ORDER BY b.date DESC, b.ticker"
    );
    sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(family.id)
        .bind(period.start_date())
        .bind(period.end_date())
        .bind(&family.currency)
        .fetch_all(db)
        .await
}

pub(crate) async fn load(
    db: &Db,
    family: &FamilyScope,
    period: &Period,
) -> sqlx::Result<Option<Metrics>> {
    let statement = feat_investments::holding::investment_statement(db.clone(), family.clone());
    let sales = sales(db, family, period).await?;
    if sales.is_empty() && statement.investment_accounts().await?.is_empty() {
        return Ok(None);
    }
    let treatments = treatments(db, family.id).await?;
    let currency = &family.currency;
    let positions = statement.current_holdings().await?;
    let currencies: Vec<_> = positions
        .iter()
        .map(|p| p.holding.currency.as_str())
        .collect();
    let rates = fx::rates_for(db, &currencies, currency, family.today).await?;
    let mut groups = BTreeMap::new();
    let treatment = |account: Uuid| treatments.get(&account).copied().unwrap_or_default();
    let group = |kind: Treatment| Gains {
        treatment: kind.key(),
        realized_gain: Money::new(Decimal::ZERO, currency),
        unrealized_gain: Money::new(Decimal::ZERO, currency),
        unconverted_count: 0,
        holdings: Vec::new(),
        sell_trades: Vec::new(),
    };
    let mut holdings: Vec<_> = positions
        .iter()
        .map(|p| Holding::from_row(p.holding.clone()))
        .collect();
    preload_avg_costs(db, &mut holdings).await?;
    for (position, holding) in positions.iter().zip(&mut holdings) {
        let kind = treatment(position.holding.account_id);
        let g = groups.entry(kind).or_insert_with(|| group(kind));
        let gain = holding.trend(db).await?.and_then(|trend| {
            let Some(rate) = rates.get(&position.holding.currency) else {
                g.unconverted_count += 1;
                return None;
            };
            let gain = Money::new(trend.value().amount() * rate, currency);
            g.unrealized_gain = g.unrealized_gain + gain;
            Some(gain)
        });
        g.holdings.push(GainLine {
            ticker: position.security.ticker.clone(),
            date: position.holding.date,
            gain,
        });
    }
    for sale in sales {
        let kind = treatment(sale.account_id);
        let g = groups.entry(kind).or_insert_with(|| group(kind));
        // A position closed by the sale can have a zero-quantity snapshot with
        // no stored basis. Replay only those sales, stopping before the sale.
        let basis = match (sale.basis, sale.holding_id) {
            (None, Some(id)) => Holding::find(db, id)
                .await?
                .avg_cost_before(db, sale.entry_id)
                .await?
                .map(|cost| cost.amount() * sale.units),
            (basis, _) => basis,
        };
        let gain = basis.and_then(|basis| {
            let (Some(proceeds), Some(rate)) = (sale.proceeds, sale.family_rate) else {
                g.unconverted_count += 1;
                return None;
            };
            let gain = Money::new((proceeds - basis) * rate, currency);
            g.realized_gain = g.realized_gain + gain;
            Some(gain)
        });
        g.sell_trades.push(GainLine {
            ticker: sale.ticker,
            date: sale.date,
            gain,
        });
    }
    let totals = statement.totals(period).await?;
    Ok(Some(Metrics {
        portfolio_value: statement.portfolio_value_money().await?,
        unrealized_trend: statement.unrealized_gains_trend().await?,
        period_return_trend: statement.period_return_trend(period).await?,
        period_contributions: totals.contributions,
        period_withdrawals: totals.withdrawals,
        top_holdings: statement.top_holdings(5).await?,
        flows: InvestmentFlowStatement::new(db.clone(), family.clone())
            .period_totals(period)
            .await?,
        gains_by_tax_treatment: groups.into_values().collect(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use kernel::test_support::{fixtures_at, identify, test_db};

    #[tokio::test]
    async fn a_disposal_carried_in_a_third_currency_is_converted_not_passed_through_at_parity() {
        let db = test_db().await;
        let day = NaiveDate::from_ymd_opt(2026, 3, 1).unwrap();
        fixtures_at(&db, day.and_hms_opt(12, 0, 0).unwrap())
            .await
            .unwrap();
        let family = FamilyScope::load(&db, identify("empty"), day)
            .await
            .unwrap();
        let period = Period::custom(day, day).unwrap();
        let account: Uuid = sqlx::query_scalar(
            "WITH i AS (INSERT INTO investments (subtype, created_at, updated_at)
                        VALUES ('roth_ira',now(),now()) RETURNING id)
             INSERT INTO accounts (family_id,name,accountable_type,accountable_id,currency,balance,
                                   cash_balance,status,created_at,updated_at)
             SELECT $1,'Brokerage','Investment',id,'USD',1000,0,'active',now(),now() FROM i RETURNING id")
            .bind(family.id).fetch_one(&*db).await.unwrap();
        let security = identify("aapl");
        sqlx::query(
            "INSERT INTO holdings
            (account_id,security_id,date,currency,qty,price,amount,cost_basis,created_at,updated_at)
            VALUES ($1,$2,$3,'GBP',5,150,750,100,now(),now())",
        )
        .bind(account)
        .bind(security)
        .bind(day)
        .execute(&*db)
        .await
        .unwrap();
        sqlx::query("WITH sale AS (INSERT INTO trades
            (security_id,qty,price,currency,created_at,updated_at)
            VALUES ($1,-2,150,'EUR',now(),now()) RETURNING id)
            INSERT INTO entries (account_id,name,date,amount,currency,entryable_type,entryable_id,created_at,updated_at)
            SELECT $2,'Sell',$3,-300,'EUR','Trade',id,now(),now() FROM sale")
            .bind(security).bind(account).bind(day).execute(&*db).await.unwrap();
        sqlx::query(
            "INSERT INTO exchange_rates (from_currency,to_currency,date,rate,created_at,updated_at)
            VALUES ('EUR','GBP',$1,0.8,now(),now()), ('GBP','USD',$1,1.25,now(),now())
            ON CONFLICT (from_currency,to_currency,date) DO UPDATE SET rate=excluded.rate",
        )
        .bind(day)
        .execute(&*db)
        .await
        .unwrap();
        let metrics = load(&db, &family, &period).await.unwrap().unwrap();
        let group = &metrics.gains_by_tax_treatment[0];
        assert_eq!(group.treatment, "tax_exempt");
        assert_eq!(group.realized_gain.amount(), Decimal::from(50));
        assert_eq!(group.sell_trades[0].gain, Some(group.realized_gain));
        // Only account-currency positions are current. Third-currency snapshots still price sales.
        assert!(group.holdings.is_empty());
        sqlx::query("UPDATE accounts SET currency='GBP' WHERE id=$1")
            .bind(account)
            .execute(&*db)
            .await
            .unwrap();
        let current = load(&db, &family, &period).await.unwrap().unwrap();
        let group = &current.gains_by_tax_treatment[0];
        assert_eq!(group.unrealized_gain.amount(), Decimal::new(3125, 1));
        assert_eq!(group.unconverted_count, 0);
        sqlx::query("DELETE FROM exchange_rates WHERE from_currency='EUR' AND to_currency='GBP' AND date=$1")
            .bind(day).execute(&*db).await.unwrap();
        let missing = load(&db, &family, &period).await.unwrap().unwrap();
        let group = &missing.gains_by_tax_treatment[0];
        assert_eq!(group.unconverted_count, 1);
        assert!(group.sell_trades[0].gain.is_none());
        assert_eq!(group.realized_gain.amount(), Decimal::ZERO);
        sqlx::query("UPDATE accounts SET cost_basis_method='fifo' WHERE id=$1")
            .bind(account)
            .execute(&*db)
            .await
            .unwrap();
        let fifo = load(&db, &family, &period).await.unwrap().unwrap();
        assert_eq!(fifo.gains_by_tax_treatment[0].unconverted_count, 0);
        assert!(fifo.gains_by_tax_treatment[0].sell_trades[0].gain.is_none());

        // The consumed lots cost EUR 80 each. The remaining position's
        // snapshot (GBP 100) must not be used, even if it is available.
        sqlx::query(
            "INSERT INTO holding_lots
            (account_id,security_id,qty,currency,unit_cost,created_at,updated_at)
            VALUES ($1,$2,5,'EUR',125,now(),now())",
        )
        .bind(account)
        .bind(security)
        .execute(&*db)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO holding_lot_disposals
            (account_id,sale_entry_id,currency,qty,unit_cost,created_at,updated_at)
            SELECT account_id,id,'EUR',2,80,now(),now() FROM entries WHERE account_id=$1",
        )
        .bind(account)
        .execute(&*db)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO exchange_rates (from_currency,to_currency,date,rate,created_at,updated_at)
            VALUES ('EUR','USD',$1,1.5,now(),now())
            ON CONFLICT (from_currency,to_currency,date) DO UPDATE SET rate=excluded.rate",
        )
        .bind(day)
        .execute(&*db)
        .await
        .unwrap();
        let sold = load(&db, &family, &period).await.unwrap().unwrap();
        let group = &sold.gains_by_tax_treatment[0];
        assert_eq!(group.realized_gain.amount(), Decimal::from(210));
        assert_eq!(group.sell_trades[0].gain, Some(group.realized_gain));
        sqlx::query("UPDATE holding_lots SET qty=4 WHERE account_id=$1")
            .bind(account)
            .execute(&*db)
            .await
            .unwrap();
        let stale = load(&db, &family, &period).await.unwrap().unwrap();
        assert!(
            stale.gains_by_tax_treatment[0].sell_trades[0]
                .gain
                .is_none()
        );
        sqlx::query("UPDATE entries SET excluded=true WHERE account_id=$1")
            .bind(account)
            .execute(&*db)
            .await
            .unwrap();
        let excluded = load(&db, &family, &period).await.unwrap().unwrap();
        assert!(excluded.gains_by_tax_treatment[0].sell_trades.is_empty());
    }

    #[tokio::test]
    async fn investment_card_eligibility_and_missing_family_rates() {
        let db = test_db().await;
        let day = NaiveDate::from_ymd_opt(2026, 3, 1).unwrap();
        fixtures_at(&db, day.and_hms_opt(12, 0, 0).unwrap())
            .await
            .unwrap();
        let family = FamilyScope::load(&db, identify("empty"), day)
            .await
            .unwrap();
        let period = Period::custom(day, day).unwrap();
        assert!(load(&db, &family, &period).await.unwrap().is_none());

        let account: Uuid = sqlx::query_scalar(
            "WITH i AS (INSERT INTO investments (subtype, created_at, updated_at)
                        VALUES ('brokerage',now(),now()) RETURNING id)
             INSERT INTO accounts (family_id,name,accountable_type,accountable_id,currency,
                                   balance,cash_balance,status,created_at,updated_at)
             SELECT $1,'Closed brokerage','Investment',id,'EUR',0,0,'disabled',now(),now()
             FROM i RETURNING id",
        )
        .bind(family.id)
        .fetch_one(&*db)
        .await
        .unwrap();
        let sale: Uuid = sqlx::query_scalar(
            "WITH sale AS (INSERT INTO trades
              (security_id,qty,price,currency,created_at,updated_at)
              VALUES ($1,-2,150,'EUR',now(),now()) RETURNING id)
             INSERT INTO entries (account_id,name,date,amount,currency,entryable_type,
                                  entryable_id,created_at,updated_at)
             SELECT $2,'Sell',$3,-300,'EUR','Trade',id,now(),now() FROM sale RETURNING id",
        )
        .bind(identify("aapl"))
        .bind(account)
        .bind(day - chrono::Days::new(1))
        .fetch_one(&*db)
        .await
        .unwrap();
        assert!(load(&db, &family, &period).await.unwrap().is_none());

        sqlx::query("UPDATE entries SET date=$1 WHERE id=$2")
            .bind(day)
            .bind(sale)
            .execute(&*db)
            .await
            .unwrap();
        sqlx::query(
            "UPDATE trades SET investment_activity_label='Transfer'
                     WHERE id=(SELECT entryable_id FROM entries WHERE id=$1)",
        )
        .bind(sale)
        .execute(&*db)
        .await
        .unwrap();
        assert!(load(&db, &family, &period).await.unwrap().is_none());

        sqlx::query(
            "UPDATE trades SET investment_activity_label='Sell'
                     WHERE id=(SELECT entryable_id FROM entries WHERE id=$1)",
        )
        .bind(sale)
        .execute(&*db)
        .await
        .unwrap();
        sqlx::query("UPDATE entries SET excluded=true WHERE id=$1")
            .bind(sale)
            .execute(&*db)
            .await
            .unwrap();
        assert!(load(&db, &family, &period).await.unwrap().is_none());

        sqlx::query("UPDATE entries SET excluded=false WHERE id=$1")
            .bind(sale)
            .execute(&*db)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO holdings
            (account_id,security_id,date,currency,qty,price,amount,cost_basis,created_at,updated_at)
            VALUES ($1,$2,$3,'EUR',5,150,750,100,now(),now())",
        )
        .bind(account)
        .bind(identify("aapl"))
        .bind(day)
        .execute(&*db)
        .await
        .unwrap();
        let closed = load(&db, &family, &period).await.unwrap().unwrap();
        let gains = &closed.gains_by_tax_treatment[0];
        assert_eq!(gains.unconverted_count, 1);
        assert!(gains.sell_trades[0].gain.is_none());
        assert!(gains.holdings.is_empty());

        sqlx::query("UPDATE accounts SET status='active' WHERE id=$1")
            .bind(account)
            .execute(&*db)
            .await
            .unwrap();
        sqlx::query("UPDATE entries SET excluded=true WHERE id=$1")
            .bind(sale)
            .execute(&*db)
            .await
            .unwrap();
        let open = load(&db, &family, &period).await.unwrap().unwrap();
        let gains = &open.gains_by_tax_treatment[0];
        assert!(gains.sell_trades.is_empty());
        assert_eq!(gains.unconverted_count, 1);
        assert_eq!(gains.unrealized_gain.amount(), Decimal::ZERO);
        assert!(gains.holdings[0].gain.is_none());

        sqlx::query(
            "INSERT INTO exchange_rates
            (from_currency,to_currency,date,rate,created_at,updated_at)
            VALUES ('EUR','USD',$1,2,now(),now())
            ON CONFLICT (from_currency,to_currency,date) DO UPDATE SET rate=excluded.rate",
        )
        .bind(day)
        .execute(&*db)
        .await
        .unwrap();
        let converted = load(&db, &family, &period).await.unwrap().unwrap();
        let gains = &converted.gains_by_tax_treatment[0];
        assert_eq!(gains.unconverted_count, 0);
        assert_eq!(gains.unrealized_gain.amount(), Decimal::from(500));
        assert_eq!(gains.holdings[0].gain, Some(gains.unrealized_gain));
    }
}
