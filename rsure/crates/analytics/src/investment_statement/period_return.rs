//! `InvestmentStatement#period_return_trend` and the counts of the accounts it leaves out.
//!
//! The figure is the portfolio's value at the start of the period and that value plus the
//! period's net market flows. An account whose first-ever balance row opens with nothing in
//! `start_non_cash_balance` books the positions it held at the open as `net_market_flows`. They
//! arrived, so only the gain on the units traded that day counts: those units at the day's price,
//! less what the day's buys and sales moved, priced as [`opening_trades_sql`] prices them.

use kernel::fx::{currencies_without_rate, rate_sql};
use kernel::money::Money;
use kernel::period::{Period, Trend};
use rust_decimal::Decimal;
use uuid::Uuid;

use super::InvestmentStatement;
use crate::portfolio::daily_returns::sql::{
    entry_custom_rate_sql, entry_rate_lookup, unpriced_journal_out_sql,
};
use crate::sql::{quote, uuid_list};

const OPENING_TRADE_RATE_MARKER: &str = "/* opening_trade_stored_rate */";

/// An account's first-ever row in its own currency, opening with nothing in
/// `start_non_cash_balance`, for `b` joined to its account `a`.
const FIRST_ROW_SQL: &str = "b.currency = a.currency \
     AND b.start_non_cash_balance = 0 \
     AND NOT EXISTS ( \
       SELECT 1 FROM balances b0 \
       WHERE b0.account_id = b.account_id \
         AND b0.currency = a.currency \
         AND b0.date < b.date)";

/// The trades on each such row in the period, each with its units at the day's price in the
/// currency that price is in: the holdings row the trade moved (the one in the trade's own
/// currency when a security holds rows in several), or, for a sale of a security with no holdings
/// row that day (its sales emptied the position), its share of the units that day's trades in the
/// security sold on net, at the sale's own price, converted from the entry's currency as the daily
/// returns convert the entry: at the rate the entry stores when it stores one (`stored_rate`),
/// else at the table's. A buy with no holdings row is not valued itself, only offsets that day's
/// sales of the same security. `unpriced_journal` marks a journal out with nothing to price it
/// that day, whose units are valued at nothing.
fn opening_trades_sql(account_ids: &str, start: &str, end: &str) -> String {
    let unpriced = unpriced_journal_out_sql("e", "t", "h", "unheld_day");
    format!(
        "SELECT b.account_id, b.date, a.currency AS account_currency, \
                CASE WHEN h.price IS NOT NULL THEN t.qty * h.price \
                     WHEN t.qty < 0 THEN t.qty * t.price * LEAST(unheld_day.net_qty, 0) / unheld_day.sold_qty \
                END AS local_value, \
                CASE WHEN h.price IS NOT NULL THEN h.currency ELSE COALESCE(e.currency, a.currency) END AS price_currency, \
                CASE WHEN h.price IS NULL AND COALESCE(e.currency, a.currency) <> a.currency \
                     THEN {OPENING_TRADE_RATE_MARKER} END AS stored_rate, \
                {unpriced} AS unpriced_journal \
         FROM balances b \
         JOIN accounts a ON a.id = b.account_id \
         JOIN entries e ON e.account_id = b.account_id AND e.date = b.date AND e.entryable_type = 'Trade' \
         JOIN trades t ON t.id = e.entryable_id \
         LEFT JOIN LATERAL ( \
           SELECT h.price, h.currency \
           FROM holdings h \
           WHERE h.account_id = e.account_id \
             AND h.security_id = t.security_id \
             AND h.date = e.date \
           ORDER BY (h.currency = COALESCE(e.currency, a.currency)) DESC, h.currency \
           LIMIT 1 \
         ) h ON TRUE \
         LEFT JOIN LATERAL ( \
           SELECT SUM(dt.qty) AS net_qty, SUM(dt.qty) FILTER (WHERE dt.qty < 0) AS sold_qty \
           FROM entries de \
           JOIN trades dt ON dt.id = de.entryable_id \
           WHERE h.price IS NULL \
             AND t.qty < 0 \
             AND de.account_id = e.account_id \
             AND de.date = e.date \
             AND de.entryable_type = 'Trade' \
             AND dt.security_id = t.security_id \
             AND NOT EXISTS (SELECT 1 FROM entries c WHERE c.parent_entry_id = de.id) \
         ) unheld_day ON TRUE \
         WHERE b.account_id IN ({account_ids}) \
           AND b.date BETWEEN {start} AND {end} \
           AND {FIRST_ROW_SQL} \
           AND t.qty <> 0 \
           AND NOT EXISTS (SELECT 1 FROM entries c WHERE c.parent_entry_id = e.id)"
    )
}

/// The entry's stored rate, spliced in last (see `entry_custom_rate_sql`).
fn splice_stored_rate(sql: &str) -> String {
    sql.replacen(
        OPENING_TRADE_RATE_MARKER,
        &entry_custom_rate_sql("t.extra"),
        1,
    )
}

impl InvestmentStatement {
    /// `period_return_unconvertible_count`: how many investment accounts `period_return_trend`
    /// leaves out of the period because a balance it reads has no rate into the family currency.
    pub async fn period_return_unconvertible_count(&self, period: &Period) -> sqlx::Result<usize> {
        Ok(self
            .period_return_unconvertible_account_ids(period)
            .await?
            .len())
    }

    /// `period_return_unpriced_count`: how many investment accounts `period_return_trend` leaves
    /// out because what a first row opened holding is unknown: a journal out with nothing to
    /// price it that day. One already counted by `period_return_unconvertible_count` is not
    /// counted again.
    pub async fn period_return_unpriced_count(&self, period: &Period) -> sqlx::Result<usize> {
        let unconvertible = self.period_return_unconvertible_account_ids(period).await?;
        Ok(self
            .period_return_unpriced_journal_account_ids(period)
            .await?
            .into_iter()
            .filter(|id| !unconvertible.contains(id))
            .count())
    }

    /// `period_return_trend(period:)`: the portfolio's value at the start of the period, and that
    /// value plus the period's net market flows. Each balance row converts in SQL on its own
    /// date. An account with a balance in a currency that has no rate into the family currency is
    /// left out of both legs, so the start value and the flows cover the same accounts, and so is
    /// one whose opening is unknown. None without such accounts, or without a balance before the
    /// period.
    pub async fn period_return_trend(&self, period: &Period) -> sqlx::Result<Option<Trend<Money>>> {
        let currency = &self.family.currency;
        let excluded: Vec<Uuid> = self
            .period_return_unconvertible_account_ids(period)
            .await?
            .into_iter()
            .chain(
                self.period_return_unpriced_journal_account_ids(period)
                    .await?,
            )
            .collect();
        let account_ids: Vec<Uuid> = self
            .investment_account_ids()
            .await?
            .into_iter()
            .filter(|id| !excluded.contains(id))
            .collect();
        if account_ids.is_empty() {
            return Ok(None);
        }
        let ids = uuid_list(&account_ids);
        let currency_sql = quote(currency);
        let family_id = quote(&self.family.id.to_string());
        let start = quote(&period.start_date().to_string());
        let end = quote(&period.end_date().to_string());
        let trades = opening_trades_sql(&ids, &start, &end);
        let to_account_currency =
            entry_rate_lookup("ot.price_currency", "ot.date", "ot.account_currency");

        let absolute_sql = splice_stored_rate(&format!(
            "SELECT COALESCE(SUM( \
               CASE WHEN opening.first_row \
                    THEN COALESCE(traded.value, 0) - (b.non_cash_inflows - b.non_cash_outflows) \
                    ELSE b.net_market_flows \
               END * {rate}), 0) \
             FROM balances b \
             JOIN accounts a ON a.id = b.account_id \
             CROSS JOIN LATERAL (SELECT {FIRST_ROW_SQL} AS first_row) opening \
             LEFT JOIN ( \
               SELECT ot.account_id, ot.date, \
                      SUM(ot.local_value * CASE WHEN ot.stored_rate IS NOT NULL \
                                                THEN ot.stored_rate \
                                                ELSE {to_account_currency} \
                                           END) AS value \
               FROM ({trades}) ot \
               GROUP BY ot.account_id, ot.date \
             ) traded ON traded.account_id = b.account_id AND traded.date = b.date \
             WHERE a.id IN ({ids}) \
               AND a.family_id = {family_id} \
               AND a.status IN ('draft', 'active') \
               AND b.date BETWEEN {start} AND {end}",
            rate = rate_sql("b.currency", &currency_sql, "b.date"),
        ));
        let absolute_return: Decimal = sqlx::query_scalar(sqlx::AssertSqlSafe(absolute_sql))
            .fetch_one(&self.db)
            .await?;

        // The latest balance strictly before the period, so the first day's flows count once.
        // Converted in SQL like `absolute_return`, so balance rows whose currency differs from the
        // account's current currency are still picked up.
        let start_sql = format!(
            "SELECT COALESCE(SUM(b.end_balance * {rate}), 0) \
             FROM accounts a \
             INNER JOIN balances b ON b.account_id = a.id \
             INNER JOIN ( \
               SELECT b2.account_id, MAX(b2.date) AS max_date \
               FROM balances b2 \
               WHERE b2.account_id IN ({ids}) \
                 AND b2.date < {start} \
               GROUP BY b2.account_id \
             ) latest ON latest.account_id = b.account_id AND b.date = latest.max_date \
             WHERE a.id IN ({ids}) \
               AND a.family_id = {family_id} \
               AND a.status IN ('draft', 'active')",
            rate = rate_sql("b.currency", &currency_sql, &start),
        );
        let start_value: Decimal = sqlx::query_scalar(sqlx::AssertSqlSafe(start_sql))
            .fetch_one(&self.db)
            .await?;

        if start_value.is_zero() {
            return Ok(None);
        }
        Ok(Some(Trend::new(
            Money::new(start_value + absolute_return, currency),
            Some(Money::new(start_value, currency)),
            None,
        )))
    }

    /// Accounts with a balance `period_return_trend` reads, one in the period or the last one
    /// before it, in a currency with no rate into the family currency. `rate_sql` already leaves
    /// such a row out, but row by row: the two legs read different rows, so the start value could
    /// stay while the flows measured against it go, or the other way round. Also the accounts
    /// whose first-row traded units are worth something and do not convert.
    async fn period_return_unconvertible_account_ids(
        &self,
        period: &Period,
    ) -> sqlx::Result<Vec<Uuid>> {
        let account_ids = self.investment_account_ids().await?;
        if account_ids.is_empty() {
            return Ok(Vec::new());
        }
        let rows: Vec<(Uuid, String)> = sqlx::query_as(
            "SELECT DISTINCT balances.account_id, balances.currency FROM balances \
             WHERE balances.account_id = ANY($1) \
               AND (balances.date BETWEEN $2 AND $3 \
                    OR balances.date = ( \
                      SELECT MAX(b2.date) FROM balances b2 \
                      WHERE b2.account_id = balances.account_id AND b2.date < $2))",
        )
        .bind(&account_ids)
        .bind(period.start_date())
        .bind(period.end_date())
        .fetch_all(&self.db)
        .await?;

        let currencies: Vec<Option<&str>> = rows
            .iter()
            .map(|(_, currency)| Some(currency.as_str()))
            .collect();
        let missing = currencies_without_rate(&self.db, &currencies, &self.family.currency).await?;
        let mut ids: Vec<Uuid> = rows
            .iter()
            .filter(|(_, currency)| missing.contains(currency))
            .map(|(id, _)| *id)
            .collect();
        ids.extend(
            self.period_return_unconvertible_trade_account_ids(period)
                .await?,
        );
        ids.sort();
        ids.dedup();
        Ok(ids)
    }

    /// Accounts whose first-row traded units are worth something and do not convert into the
    /// account's currency: a sale whose stored rate is not positive, or units with no stored rate
    /// and no table rate the balance could have used.
    async fn period_return_unconvertible_trade_account_ids(
        &self,
        period: &Period,
    ) -> sqlx::Result<Vec<Uuid>> {
        let account_ids = self.investment_account_ids().await?;
        if account_ids.is_empty() {
            return Ok(Vec::new());
        }
        let trades = opening_trades_sql(
            &uuid_list(&account_ids),
            &quote(&period.start_date().to_string()),
            &quote(&period.end_date().to_string()),
        );
        let lookup = entry_rate_lookup("ot.price_currency", "ot.date", "ot.account_currency");
        let sql = splice_stored_rate(&format!(
            "SELECT DISTINCT ot.account_id FROM ({trades}) ot \
             WHERE ot.price_currency <> ot.account_currency \
               AND ot.local_value <> 0 \
               AND CASE WHEN ot.stored_rate IS NOT NULL \
                        THEN ot.stored_rate <= 0 \
                        ELSE {lookup} IS NULL \
                   END"
        ));
        sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .fetch_all(&self.db)
            .await
    }

    /// Accounts whose first row journals units out with nothing to price them that day
    /// (`unpriced_journal`): those units count in what the day moved at no value, so what the row
    /// opened holding is short of them.
    async fn period_return_unpriced_journal_account_ids(
        &self,
        period: &Period,
    ) -> sqlx::Result<Vec<Uuid>> {
        let account_ids = self.investment_account_ids().await?;
        if account_ids.is_empty() {
            return Ok(Vec::new());
        }
        let trades = opening_trades_sql(
            &uuid_list(&account_ids),
            &quote(&period.start_date().to_string()),
            &quote(&period.end_date().to_string()),
        );
        let sql = splice_stored_rate(&format!(
            "SELECT DISTINCT ot.account_id FROM ({trades}) ot WHERE ot.unpriced_journal"
        ));
        sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .fetch_all(&self.db)
            .await
    }
}
