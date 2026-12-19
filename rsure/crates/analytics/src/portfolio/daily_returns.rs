//! Port of `app/models/portfolio/daily_returns.rb`: the daily return series a set of accounts
//! produced over a period, in the family's currency.
//!
//! Division of labour: the database does the joining, windowing and FX, and returns raw components.
//! The arithmetic that has to be exact and auditable happens here, in `Decimal`. The query is always
//! daily, whatever interval a chart eventually displays: chaining at a coarser interval silently
//! changes the answer whenever a flow lands mid-interval.
//!
//! CURRENCY DECOMPOSITION. Each day's change in family-currency value is split exactly:
//!
//! ```text
//! ΔV(t) = r(t-1)·ΔA(t)  +  A_end(t)·Δr(t)
//!         \___local___/    \____fx_____/
//! ```
//!
//! so every local component (flows, market, revaluations) is converted at the previous day's rate
//! and the fx term is the closing local balance times the rate change. That identity is what lets
//! [`crate::portfolio::drivers`] report a genuine `unexplained` residual instead of defining one
//! away. A journal in another currency takes one step first: into the account's currency at the rate
//! of the row it is valued from, then from the account's currency at the previous day's rate like
//! everything else.
//!
//! The query text is copied from the Ruby class (`templates.rs`) with its comments; the helpers it
//! is built from are in `sql.rs`.

pub(crate) mod sql;
mod templates;

use std::collections::{BTreeMap, HashMap};

use chrono::NaiveDate;
use kernel::db::Db;
use kernel::period::Period;
use rust_decimal::Decimal;
use sqlx::Row as _;
use uuid::Uuid;

use crate::portfolio::flow_classifier::FlowClassifier;
pub use sql::{entry_custom_rate_sql, entry_rate_lookup, journal_sql, unpriced_journal_out_sql};

/// Why a series could not be read.
#[derive(Debug, thiserror::Error)]
pub enum DailyReturnsError {
    /// The levels are multiplied by `flows_factor`, but the flows are not, so on a liability they
    /// would carry the wrong sign against its balance and nothing would flag it.
    #[error("Portfolio::DailyReturns reads asset accounts only; liabilities are not supported")]
    Liability,
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

/// One day. `r` is not here: [`Series::returns`] computes it, so a caller reading rows directly
/// cannot mistake a raw component for a return.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub date: NaiveDate,
    pub value_open: Decimal,
    pub value_close: Decimal,
    pub external_flow: Decimal,
    pub composition_flow: Decimal,
    pub income: Decimal,
    pub fees: Decimal,
    pub market: Decimal,
    pub revaluations: Decimal,
    pub fx_effect: Decimal,
    pub rate_missing: bool,
    pub suppressed: bool,
    /// Says why a day is suppressed when the reason is a journal the series could not value, as
    /// opposed to a non-positive denominator: its flow is missing while its value moved, which
    /// matters to a reader that sums flows (a money-weighted return).
    pub unvalued_journal: bool,
    /// `rate_missing` narrowed to the deposits and withdrawals `external_flow` counts: a reader of
    /// net contributions is not short of anything when an internal move, a dividend or a fee could
    /// not be valued.
    pub contribution_rate_missing: bool,
    pub contribution_journal_unpriced: bool,
}

impl Row {
    /// Flows are start-of-day: the day's start-of-day capital is the opening value plus every flow
    /// that joined it, external flows and the value an account brought into or carried out of the
    /// scope.
    pub fn denominator(&self) -> Decimal {
        self.value_open + self.external_flow + self.composition_flow
    }

    /// Zero or negative denominators are suppressed rather than inverted.
    pub fn is_computable(&self) -> bool {
        !self.suppressed && self.denominator().is_sign_positive() && !self.denominator().is_zero()
    }

    pub fn change(&self) -> Decimal {
        self.value_close - self.value_open
    }

    /// What the named components do not account for. Zero for an ordinary day, and zero when an
    /// account enters or leaves the scope, because that is described as a composition flow.
    pub fn unexplained(&self) -> Decimal {
        self.change()
            - (self.external_flow + self.composition_flow + self.income - self.fees
                + self.market
                + self.revaluations
                + self.fx_effect)
    }
}

/// The rows of one query, with the readings the Ruby class puts on the instance.
#[derive(Debug, Clone, Default)]
pub struct Series {
    pub rows: Vec<Row>,
}

impl Series {
    /// `[[date, r_t], ...]`. Suppressed days contribute a return of zero and stay in the series so
    /// the calendar is unbroken.
    pub fn returns(&self) -> Vec<(NaiveDate, Decimal)> {
        self.rows
            .iter()
            .map(|row| {
                let r = if row.is_computable() {
                    row.value_close / row.denominator() - Decimal::ONE
                } else {
                    Decimal::ZERO
                };
                (row.date, r)
            })
            .collect()
    }

    /// Days whose return was suppressed, surfaced rather than hidden so the UI can say why a
    /// figure is not what a user expects.
    pub fn suppressed_rows(&self) -> Vec<&Row> {
        self.rows.iter().filter(|row| row.suppressed).collect()
    }

    /// True when an account that actually held a balance, or a flow that feeds a figure, had no
    /// rate to the family currency. Scoped to contributing accounts deliberately: an empty foreign
    /// account a user has added but not yet synced contributes nothing to any figure.
    pub fn rate_missing(&self) -> bool {
        self.rows.iter().any(|row| row.rate_missing)
    }

    pub fn any(&self) -> bool {
        !self.rows.is_empty()
    }
}

/// The accounts, currency and period of one series.
#[derive(Debug, Clone)]
pub struct DailyReturns {
    account_ids: Vec<Uuid>,
    currency: String,
    period: Period,
    active_until_dates: BTreeMap<Uuid, NaiveDate>,
    today: NaiveDate,
}

impl DailyReturns {
    /// The flow classifier's "inside" is `account_ids` itself: a scope is external to everything it
    /// does not contain. Deliberately not a separate, wider set: classifying against accounts the
    /// series does not value makes a transfer to one of them internal, so it leaves the denominator
    /// alone while the money leaves the close, and the source account's drop reads as a loss.
    ///
    /// Tenancy is the caller's: the ids are read as given, with no family filter.
    pub fn new(
        account_ids: impl IntoIterator<Item = Uuid>,
        currency: &str,
        period: Period,
        active_until_dates: BTreeMap<Uuid, NaiveDate>,
        today: NaiveDate,
    ) -> Self {
        let mut ids: Vec<Uuid> = Vec::new();
        for id in account_ids {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        Self {
            account_ids: ids,
            currency: currency.to_string(),
            period,
            active_until_dates,
            today,
        }
    }

    pub fn account_ids(&self) -> &[Uuid] {
        &self.account_ids
    }

    pub fn currency(&self) -> &str {
        &self.currency
    }

    pub fn period(&self) -> &Period {
        &self.period
    }

    pub fn active_until_dates(&self) -> &BTreeMap<Uuid, NaiveDate> {
        &self.active_until_dates
    }

    /// Signed value of external security journals recognised in the period: the journals' part of
    /// what the rows sum as `external_flow`. It reads the journals alone, so it costs a fraction of
    /// the rows on an account with years of trades.
    pub async fn net_security_transfers(&self, db: &Db) -> Result<Decimal, DailyReturnsError> {
        let sql = format!(
            "{ctes} SELECT COALESCE((SELECT SUM(journal_flow) FROM flows_by_account_date), 0) \
             + COALESCE((SELECT SUM(carried_flow) FROM carried_journals_by_date), 0)",
            ctes = templates::daily_ctes(true),
        );
        let sql = self.bind_and_splice(db, &sql).await?;
        let value: Option<Decimal> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .fetch_one(db)
            .await?;
        Ok(value.unwrap_or_default())
    }

    /// Every day in the period, with its raw components. Empty when there are no accounts.
    pub async fn series(&self, db: &Db) -> Result<Series, DailyReturnsError> {
        if self.account_ids.is_empty() {
            return Ok(Series::default());
        }
        let sql = self.bind_and_splice(db, &templates::query()).await?;
        let raw = sqlx::query(sqlx::AssertSqlSafe(sql)).fetch_all(db).await?;

        let mut previous_close: Option<Decimal> = None;
        let mut rows = Vec::with_capacity(raw.len());
        for row in raw {
            let value_close = number(&row, "value_close")?;
            // The opening value is the previous day's close. On the first day of the period there
            // is no previous row, so the balance row's own start_balance is used, converted at the
            // previous day's rate, which is what makes it equal to the prior close by construction.
            let value_open = match previous_close {
                Some(close) => close,
                None => number(&row, "value_open")?,
            };
            previous_close = Some(value_close);

            // A change in what the scope contains is a flow, not a return: an account arriving
            // mid-period appears in value_close with nothing in value_open, and one passing its
            // cut-off drops out of value_close while value_open still carries yesterday's close.
            // Both join the day's start-of-day capital as a deposit or withdrawal would.
            let composition_flow = number(&row, "arrived_value")? - number(&row, "departed_value")?;
            let external_flow = number(&row, "external_flow")?;
            let denominator = value_open + external_flow + composition_flow;
            let journal_unpriced = flag(&row, "journal_unpriced")?;

            rows.push(Row {
                date: row.try_get("date")?,
                value_open,
                value_close,
                external_flow,
                composition_flow,
                income: number(&row, "income")?,
                fees: number(&row, "fees")?,
                market: number(&row, "market")?,
                revaluations: number(&row, "revaluations")?,
                fx_effect: number(&row, "fx_effect")?,
                rate_missing: flag(&row, "rate_missing")?,
                // Same rule as a non-positive denominator: a day carrying a journal that could not
                // be valued is suppressed rather than returned.
                suppressed: !(denominator.is_sign_positive() && !denominator.is_zero())
                    || journal_unpriced,
                unvalued_journal: journal_unpriced,
                contribution_rate_missing: flag(&row, "contribution_rate_missing")?,
                contribution_journal_unpriced: flag(&row, "contribution_journal_unpriced")?,
            });
        }
        Ok(Series { rows })
    }

    /// Income paid in the period by the security that paid it, in the family currency:
    /// `{ "security-uuid" => amount }`. Only income that names a security is here (a trade's column,
    /// or the `extra` keys a transaction's activity security reads); the caller keeps the rest of
    /// the rows' income as an unattributed remainder.
    pub async fn income_by_security(
        &self,
        db: &Db,
    ) -> Result<HashMap<String, Decimal>, DailyReturnsError> {
        if self.account_ids.is_empty() {
            return Ok(HashMap::new());
        }
        let sql = self
            .bind_and_splice(db, &templates::income_by_security_query())
            .await?;
        let raw = sqlx::query(sqlx::AssertSqlSafe(sql)).fetch_all(db).await?;
        let mut amounts = HashMap::new();
        for row in raw {
            let security: Option<String> = row.try_get("security_id")?;
            if let Some(security) = security {
                amounts.insert(security, number(&row, "income")?);
            }
        }
        Ok(amounts)
    }

    /// One classifier for every fragment, built on the accounts this instance values, reading
    /// excluded entries as live (they still moved the balance), the cut-offs (an account past its
    /// cut-off is outside the scope) and strict leg pairing (each row reconciles one day's balances).
    fn flow_classifier(&self) -> FlowClassifier {
        FlowClassifier::new(self.account_ids.iter().copied())
            .include_excluded(true)
            .active_until_dates(self.active_until_dates.clone())
            .strict_leg_pairing(true)
    }

    /// Fill the binds, then splice the fragments. Binds go first, over this class's own template
    /// only, so a fragment (already finished SQL, full of quoted labels) is never scanned.
    async fn bind_and_splice(&self, db: &Db, template: &str) -> Result<String, DailyReturnsError> {
        self.refuse_liabilities(db).await?;

        let ids = self
            .account_ids
            .iter()
            .map(|id| format!("'{id}'"))
            .collect::<Vec<_>>()
            .join(", ");
        let cutoffs: BTreeMap<String, String> = self
            .active_until_dates
            .iter()
            .map(|(id, date)| (id.to_string(), date.to_string()))
            .collect();
        let cutoffs_json = serde_json::to_string(&cutoffs).unwrap_or_else(|_| "{}".to_string());
        let binds = [
            (":account_ids", ids),
            (":target_currency", quote(&self.currency)),
            (":start_date", format!("'{}'", self.period.start_date())),
            (":end_date", format!("'{}'", self.period.end_date())),
            (":today", format!("'{}'", self.today)),
            (":active_until_json", quote(&cutoffs_json)),
        ];
        let mut sql = template.to_string();
        for (name, value) in &binds {
            sql = sql.replace(name, value);
        }

        let classifier = self.flow_classifier();
        let fragments: [(&str, String); 5] = [
            ("flow_class_sql", classifier.sql_case()),
            ("flow_class_joins", classifier.sql_joins()),
            ("journal_predicate", sql::journal_sql("entries", "trades")),
            (
                "unpriced_journal_out",
                sql::unpriced_journal_out_sql(
                    "entries",
                    "trades",
                    "journal_holdings",
                    "unheld_day",
                ),
            ),
            ("entry_custom_rate", sql::entry_custom_rate()),
        ];
        for (name, text) in &fragments {
            sql = sql.replace(&format!("/* fragment {name} */"), text);
        }
        Ok(sql)
    }

    async fn refuse_liabilities(&self, db: &Db) -> Result<(), DailyReturnsError> {
        let liability: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM accounts WHERE id = ANY($1) AND classification = 'liability')",
        )
        .bind(&self.account_ids)
        .fetch_one(db)
        .await?;
        if liability {
            return Err(DailyReturnsError::Liability);
        }
        Ok(())
    }
}

fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

fn number(row: &sqlx::postgres::PgRow, column: &str) -> Result<Decimal, sqlx::Error> {
    Ok(row
        .try_get::<Option<Decimal>, _>(column)?
        .unwrap_or_default())
}

fn flag(row: &sqlx::postgres::PgRow, column: &str) -> Result<bool, sqlx::Error> {
    Ok(row.try_get::<Option<bool>, _>(column)?.unwrap_or(false))
}
