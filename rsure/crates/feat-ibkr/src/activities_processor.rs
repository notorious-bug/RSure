//! Port of `IbkrAccount::ActivitiesProcessor`: the statement's trades and cash transactions, written
//! as entries onto the account through [`ImportAdapter`].
//!
//! Each trade, with the cleanup of its legacy commission entry, runs in one database transaction, as
//! Sure's `Entry.transaction` does. Each cash transaction and each commission written as a
//! transaction of its own runs in one too. A row that fails is recorded and skipped, and the rest
//! still import.

use std::collections::BTreeMap;

use anyhow::{Context, anyhow};
use chrono::{NaiveDate, NaiveDateTime};
use kernel::db::Db;
use kernel::debug_log::{self, DebugLog, Level};
use kernel::models::{Account, Entry, Security, Trade, Transaction};
use kernel::period::today_in_at;
use provider_core::account_provider;
use provider_core::encrypted::EncryptedJson;
use provider_core::import_adapter::{ImportAdapter, ImportTrade, ImportTransaction};
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use serde_json::{Value, json};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::data_helpers::{
    Row, asset_category, big_decimal_string, bond_unit_disagreements, extract_currency, field,
    is_bond, parse_date, parse_decimal, present, price_scale, quantity_multiplier,
    resolve_security, trade_date_for,
};
use crate::models::{IbkrAccount, PROVIDER_TYPE, SOURCE};

/// `IbkrAccount::ActivitiesProcessor::CASH_TRANSACTION_LABELS`: the Flex type, upper-cased, and the
/// label it is booked with. Withholding tax carries the label of the income it was withheld from
/// (see `cash_transaction_label`), so a dividend reads net.
const CASH_TRANSACTION_LABELS: [(&str, &str); 9] = [
    ("DIVIDENDS", "Dividend"),
    ("PAYMENT IN LIEU OF DIVIDENDS", "Dividend"),
    ("WITHHOLDING TAX", "Dividend"),
    ("OTHER FEES", "Fee"),
    ("COMMISSION ADJUSTMENTS", "Fee"),
    ("BROKER INTEREST RECEIVED", "Interest"),
    ("BROKER INTEREST PAID", "Interest"),
    ("BOND INTEREST RECEIVED", "Interest"),
    ("BOND INTEREST PAID", "Interest"),
];

const DEPOSITS_WITHDRAWALS: &str = "DEPOSITS/WITHDRAWALS";
const WITHHOLDING_TAX: &str = "WITHHOLDING TAX";

/// Stocks and ETFs (STK), mutual funds (FUND) and bonds (BOND). Other categories are skipped and
/// reported.
const SUPPORTED_TRADE_ASSET_CATEGORIES: [&str; 3] = ["STK", "FUND", "BOND"];

/// `provider_key` of the debug log entries this processor writes.
const PROVIDER_KEY: &str = "ibkr";
/// `source` of the debug log entries this processor writes (`self.class.name` in Sure).
const LOG_SOURCE: &str = "IbkrAccount::ActivitiesProcessor";

/// What an activities run wrote, and the rows it could not.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ActivitiesOutcome {
    /// Trades imported. A trade counts once, whether or not it carried a commission.
    pub trades: usize,
    /// Cash transactions imported, plus the commissions written as transactions of their own.
    pub transactions: usize,
    /// `trade <id>` or `cash <id>`, one for each row that failed.
    pub failed_rows: Vec<String>,
}

/// Writes the statement's trades and cash transactions as entries onto `account`.
///
/// # Errors
///
/// Any failure; the processor reports it and skips the balance anchor, as Sure does.
pub async fn process(
    db: &Db,
    ibkr_account: &IbkrAccount,
    account: &Account,
    now: NaiveDateTime,
) -> anyhow::Result<()> {
    import_activities(db, ibkr_account, account, now)
        .await
        .map(|_| ())
}

/// [`process`], returning the counts and the failed rows.
///
/// # Errors
///
/// Returns an error when the account's own rows cannot be read. A row that fails is recorded in
/// [`ActivitiesOutcome::failed_rows`] instead.
pub async fn import_activities(
    db: &Db,
    ibkr_account: &IbkrAccount,
    account: &Account,
    now: NaiveDateTime,
) -> anyhow::Result<ActivitiesOutcome> {
    let timezone: Option<Option<String>> =
        sqlx::query_scalar("SELECT timezone FROM families WHERE id = $1")
            .bind(account.family_id)
            .fetch_optional(db)
            .await?;
    let today = today_in_at(
        timezone.flatten().as_deref().unwrap_or("UTC"),
        now.and_utc(),
    );

    let mut run = Run {
        db,
        ibkr_account,
        account,
        adapter: ImportAdapter::new(account.clone()),
        now,
        today,
        holdings: decrypted_rows(ibkr_account.raw_holdings_payload.as_ref(), None),
        trades: decrypted_rows(ibkr_account.raw_activities_payload.as_ref(), Some("trades")),
        cash_transactions: Vec::new(),
        skipped_trade_types: BTreeMap::new(),
        skipped_cash_types: BTreeMap::new(),
        failed_rows: Vec::new(),
    };

    let trades = run.trades.clone();
    let mut trades_count = 0;
    let mut fee_count = 0;
    for row in &trades {
        let outcome = run.trade(row).await;
        if outcome.imported {
            trades_count += 1;
        }
        fee_count += outcome.fees;
    }
    run.capture_skipped_trade_types().await;
    run.capture_bond_unit_disagreements().await;

    run.cash_transactions = decrypted_rows(
        ibkr_account.raw_activities_payload.as_ref(),
        Some("cash_transactions"),
    );
    let cash_rows = run.cash_transactions.clone();
    let mut cash_count = 0;
    for row in &cash_rows {
        if run.cash(row).await {
            cash_count += 1;
        }
    }
    run.capture_skipped_cash_types().await;

    Ok(ActivitiesOutcome {
        trades: trades_count,
        transactions: cash_count + fee_count,
        failed_rows: run.failed_rows,
    })
}

/// What one trade row contributed.
#[derive(Debug, Default)]
struct TradeOutcome {
    imported: bool,
    /// 1 when the commission was written as a transaction of its own.
    fees: usize,
}

/// The state of one activities run: the decrypted statement rows it reads, and what it has
/// recorded so far.
struct Run<'a> {
    db: &'a Db,
    ibkr_account: &'a IbkrAccount,
    account: &'a Account,
    adapter: ImportAdapter,
    now: NaiveDateTime,
    today: NaiveDate,
    /// The open positions, used to find a security's symbol from its conid.
    holdings: Vec<Row>,
    trades: Vec<Row>,
    cash_transactions: Vec<Row>,
    skipped_trade_types: BTreeMap<String, i64>,
    skipped_cash_types: BTreeMap<String, i64>,
    failed_rows: Vec<String>,
}

impl Run<'_> {
    async fn trade(&mut self, row: &Row) -> TradeOutcome {
        match self.import_trade_row(row).await {
            Ok(outcome) => outcome,
            Err(error) => {
                let trade_id = field(row, "trade_id").unwrap_or_default();
                self.failed_rows.push(format!("trade {trade_id}"));
                tracing::error!(
                    "IbkrAccount::ActivitiesProcessor - Failed to process trade {trade_id}: {error:#}"
                );
                TradeOutcome::default()
            }
        }
    }

    async fn cash(&mut self, row: &Row) -> bool {
        match self.import_cash_row(row).await {
            Ok(imported) => imported,
            Err(error) => {
                let transaction_id = field(row, "transaction_id").unwrap_or_default();
                self.failed_rows.push(format!("cash {transaction_id}"));
                tracing::error!(
                    "IbkrAccount::ActivitiesProcessor - Failed to process cash transaction {transaction_id}: {error:#}"
                );
                false
            }
        }
    }

    async fn import_trade_row(&mut self, row: &Row) -> anyhow::Result<TradeOutcome> {
        if !self.supported_trade(row) {
            return Ok(TradeOutcome::default());
        }

        let security = {
            let mut conn = self.db.acquire().await?;
            resolve_security(&mut conn, row, self.now).await?
        };
        let Some(security) = security else {
            return Ok(TradeOutcome::default());
        };

        let (Some(quantity), Some(native_price)) = (
            parse_decimal(field(row, "quantity")),
            parse_decimal(field(row, "trade_price")),
        ) else {
            return Ok(TradeOutcome::default());
        };
        let quantity = product(quantity, quantity_multiplier(row))?;
        let native_price = product(native_price, price_scale(row))?;

        let is_sell = field(row, "buy_sell").unwrap_or_default().to_uppercase() == "SELL";
        let signed_quantity = if is_sell {
            -quantity.abs()
        } else {
            quantity.abs()
        };
        let native_amount = product(native_price, quantity.abs())?;
        let native_amount = if is_sell {
            -native_amount
        } else {
            native_amount
        };
        let currency = extract_currency(row, self.ibkr_account.currency.as_deref())
            .context("trade has no currency")?;
        let date = trade_date_for(row, self.today);
        let trade_id = field(row, "trade_id").unwrap_or_default();
        let external_id = format!("ibkr_trade_{trade_id}");
        let legacy_external_id = format!("ibkr_trade_fee_{trade_id}");
        let account_id = self.account.id;

        // The commission belongs to the trade: `trades.fee` (what the cost basis reads) and the
        // entry's amount (money out is positive, so it adds to a buy and comes off a sell's
        // proceeds). A trade the user edited keeps the fee it has, and its cash follows that fee.
        let (edited_fee, commission) = {
            let mut conn = self.db.acquire().await?;
            let edited_fee = edited_trade_fee(&mut conn, account_id, &external_id).await?;
            let commission = match edited_fee {
                Some(_) => None,
                None => {
                    self.folded_commission(&mut conn, row, &currency, &legacy_external_id)
                        .await?
                }
            };
            (edited_fee, commission)
        };
        let fee = edited_fee.or(commission).unwrap_or(Decimal::ZERO);

        let name = build_trade_name(
            &security.ticker,
            signed_quantity,
            if is_bond(row) { "units" } else { "shares" },
        );

        let mut tx = self.db.begin().await?;
        self.adapter
            .import_trade(
                &mut tx,
                ImportTrade {
                    security_id: security.id,
                    quantity: signed_quantity,
                    price: native_price,
                    amount: native_amount + fee,
                    currency: currency.clone(),
                    date,
                    name: Some(name),
                    external_id: Some(external_id),
                    source: SOURCE.to_string(),
                    activity_label: Some(if is_sell { "Sell" } else { "Buy" }.to_string()),
                    exchange_rate: parse_decimal(field(row, "fx_rate_to_base")),
                    fee: Some(fee),
                },
                self.now,
            )
            .await?;

        // Imported before the commission moved onto the trade, the separate entry would now count
        // it twice.
        if commission.is_some()
            && let Some(legacy) = find_entry(&mut tx, account_id, &legacy_external_id).await?
        {
            destroy_entry(&mut tx, &legacy).await?;
        }
        tx.commit().await?;

        // A commission not on the trade stays a transaction of its own, unless an edited trade
        // already carries a fee, which would count it twice.
        let separate = commission.is_none() && edited_fee.is_none_or(|fee| fee.is_zero());
        let fees = usize::from(
            separate
                && self
                    .import_commission_transaction(row, &security, date)
                    .await?,
        );
        Ok(TradeOutcome {
            imported: true,
            fees,
        })
    }

    async fn import_cash_row(&mut self, row: &Row) -> anyhow::Result<bool> {
        if !self.supported_cash_transaction(row) {
            return Ok(false);
        }
        let Some(amount) = parse_decimal(field(row, "amount")) else {
            return Ok(false);
        };
        if amount.is_zero() {
            return Ok(false);
        }
        let Some((label, signed_amount)) = self.classify_cash_transaction(row, amount) else {
            return Ok(false);
        };
        let currency = extract_currency(row, self.ibkr_account.currency.as_deref())
            .context("cash transaction has no currency")?;
        let security = self.resolve_security_for_cash_transaction(row).await?;
        let date = parse_date(field(row, "report_date"))
            .context("cash transaction has no valid report_date")?;
        let transaction_id = field(row, "transaction_id").unwrap_or_default();
        let name = self.cash_transaction_name(row, label, security.as_ref());

        let extra = json!({
            "exchange_rate": exchange_rate_value(row),
            "security_id": security.as_ref().map(|security| security.id.to_string()),
            "ibkr": ibkr_payload(&[
                ("transaction_id", field(row, "transaction_id")),
                ("type", field(row, "type")),
                ("conid", field(row, "conid")),
                ("amount", field(row, "amount")),
                ("currency", field(row, "currency")),
                ("fx_rate_to_base", field(row, "fx_rate_to_base")),
                ("report_date", field(row, "report_date")),
            ]),
        });

        let mut tx = self.db.begin().await?;
        self.adapter
            .import_transaction(
                &mut tx,
                ImportTransaction::new(
                    format!("ibkr_cash_{transaction_id}"),
                    signed_amount,
                    currency,
                    date,
                    name,
                    SOURCE,
                )
                .with_investment_activity_label(label)
                .with_extra(extra),
                self.now,
            )
            .await?;
        tx.commit().await?;
        Ok(true)
    }

    /// The commission to fold into the trade, as a positive amount in the trade's currency, or
    /// `None` when it stays a transaction of its own. That is the case when there is none, when
    /// IBKR charged it in another currency or named none (`trades.fee` is in the trade's currency,
    /// and the separate entry falls back to the account's), or when the commission entry from an
    /// earlier import belongs to the user.
    async fn folded_commission(
        &self,
        conn: &mut PgConnection,
        row: &Row,
        trade_currency: &str,
        legacy_external_id: &str,
    ) -> anyhow::Result<Option<Decimal>> {
        let Some(commission) =
            parse_decimal(field(row, "ib_commission")).filter(|commission| !commission.is_zero())
        else {
            return Ok(None);
        };
        if field(row, "ib_commission_currency")
            .unwrap_or_default()
            .to_uppercase()
            != trade_currency
        {
            return Ok(None);
        }
        if let Some(legacy) = find_entry(conn, self.account.id, legacy_external_id).await?
            && self.is_users_commission_entry(conn, &legacy).await?
        {
            return Ok(None);
        }
        Ok(Some(commission.abs()))
    }

    /// Whether the user owns an entry: a user-modified, excluded or import-locked one, an entry
    /// with a lock of its own, or a transaction with a receipt or a locked tag. An auto-categorised
    /// lock does not count, since auto-categorisation sets it too.
    async fn is_users_commission_entry(
        &self,
        conn: &mut PgConnection,
        entry: &Entry,
    ) -> anyhow::Result<bool> {
        if protected_from_sync(entry) || is_present_value_opt(entry.locked_attributes.as_ref()) {
            return Ok(true);
        }
        let Some(transaction) = transaction_of(conn, entry).await? else {
            return Ok(false);
        };
        let attached: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM active_storage_attachments \
             WHERE record_type = 'Transaction' AND record_id = $1 AND name = 'attachments')",
        )
        .bind(transaction.id)
        .fetch_one(&mut *conn)
        .await?;
        Ok(attached || has_lock(transaction.locked_attributes.as_ref(), "tag_ids"))
    }

    /// The commission as a transaction of its own, in its own currency when IBKR names one.
    /// Returns `false` when there is no commission to write.
    async fn import_commission_transaction(
        &mut self,
        row: &Row,
        security: &Security,
        date: NaiveDate,
    ) -> anyhow::Result<bool> {
        let Some(commission) =
            parse_decimal(field(row, "ib_commission")).filter(|commission| !commission.is_zero())
        else {
            return Ok(false);
        };
        let currency = present(field(row, "ib_commission_currency"))
            .map(str::to_uppercase)
            .or_else(|| self.ibkr_account.currency.clone())
            .context("commission has no currency")?;
        let trade_id = field(row, "trade_id").unwrap_or_default();

        let extra = json!({
            "exchange_rate": exchange_rate_value(row),
            "security_id": security.id.to_string(),
            "ibkr": ibkr_payload(&[
                ("trade_id", field(row, "trade_id")),
                ("transaction_id", field(row, "transaction_id")),
                ("ib_commission", field(row, "ib_commission")),
                ("ib_commission_currency", field(row, "ib_commission_currency")),
                ("fx_rate_to_base", field(row, "fx_rate_to_base")),
            ]),
        });

        let mut tx = self.db.begin().await?;
        self.adapter
            .import_transaction(
                &mut tx,
                ImportTransaction::new(
                    format!("ibkr_trade_fee_{trade_id}"),
                    commission.abs(),
                    currency,
                    date,
                    format!("Trade Commission for {}", security.ticker),
                    SOURCE,
                )
                .with_investment_activity_label("Fee")
                .with_extra(extra),
                self.now,
            )
            .await?;
        tx.commit().await?;
        Ok(true)
    }

    fn supported_trade(&mut self, row: &Row) -> bool {
        let category = asset_category(row);
        if !SUPPORTED_TRADE_ASSET_CATEGORIES.contains(&category.as_str()) {
            // A currency conversion (CASH) is not a position; its two legs are already in IBKR's
            // cash and balance.
            if category != "CASH" {
                let key = if category.is_empty() {
                    "unknown".to_string()
                } else {
                    category
                };
                *self.skipped_trade_types.entry(key).or_insert(0) += 1;
            }
            return false;
        }

        [
            "buy_sell",
            "conid",
            "currency",
            "quantity",
            "symbol",
            "trade_date",
            "trade_id",
            "trade_price",
            "transaction_id",
        ]
        .iter()
        .all(|key| has_value(row, key))
            && self.fx_rate_available(row)
    }

    fn supported_cash_transaction(&mut self, row: &Row) -> bool {
        let kind = kind_of(row);
        if !is_supported_cash_kind(&kind) {
            if parse_decimal(field(row, "amount")).is_some_and(|amount| !amount.is_zero()) {
                let key = field(row, "type").unwrap_or_default().trim().to_string();
                *self.skipped_cash_types.entry(key).or_insert(0) += 1;
            }
            return false;
        }
        if !["transaction_id", "amount", "currency", "report_date"]
            .iter()
            .all(|key| has_value(row, key))
        {
            return false;
        }
        if !self.fx_rate_available(row) {
            return false;
        }
        // A dividend needs the security it was paid on.
        kind == WITHHOLDING_TAX || cash_label(&kind) != Some("Dividend") || has_value(row, "conid")
    }

    /// Whether the row's amount can be booked in the account's currency: its currency is the
    /// account's, or it carries an FX rate.
    fn fx_rate_available(&self, row: &Row) -> bool {
        let Some(source_currency) = extract_currency(row, None) else {
            return false;
        };
        if Some(&source_currency) == self.ibkr_account.currency.as_ref() {
            return true;
        }
        has_value(row, "fx_rate_to_base")
    }

    /// The label and the signed amount of a supported cash transaction. IBKR's amount is negative
    /// for money out, Sure's is positive. Returns `None` when the row has no label.
    fn classify_cash_transaction(
        &self,
        row: &Row,
        amount: Decimal,
    ) -> Option<(&'static str, Decimal)> {
        let kind = kind_of(row);
        if kind == DEPOSITS_WITHDRAWALS {
            return Some(if amount > Decimal::ZERO {
                ("Contribution", -amount.abs())
            } else {
                ("Withdrawal", amount.abs())
            });
        }
        Some((self.cash_transaction_label(row, &kind)?, -amount))
    }

    /// Tax withheld on a security's dividend reduces that dividend. Without a conid it was withheld
    /// on credit interest, and on a bond it reduces the coupon's interest.
    fn cash_transaction_label(&self, row: &Row, kind: &str) -> Option<&'static str> {
        if kind == WITHHOLDING_TAX && (!has_value(row, "conid") || self.bond_withholding(row)) {
            return Some("Interest");
        }
        cash_label(kind)
    }

    /// The row's asset category says so when the query includes it; otherwise a bond interest row
    /// for the same conid in the statement does.
    fn bond_withholding(&self, row: &Row) -> bool {
        if is_bond(row) {
            return true;
        }
        let conid = field(row, "conid");
        self.cash_transactions.iter().any(|other| {
            field(other, "conid") == conid && kind_of(other).starts_with("BOND INTEREST")
        })
    }

    fn cash_transaction_name(&self, row: &Row, label: &str, security: Option<&Security>) -> String {
        let kind = kind_of(row);
        if kind == DEPOSITS_WITHDRAWALS {
            return label.to_string();
        }

        let ticker = security
            .map(|security| security.ticker.clone())
            .or_else(|| self.symbol_for_conid(field(row, "conid")));
        let type_text = field(row, "type").unwrap_or_default().trim();
        if kind == "DIVIDENDS" {
            let subject = ticker
                .or_else(|| present(field(row, "conid")).map(str::to_string))
                .unwrap_or_default();
            return format!("Dividend from {subject}");
        }
        match ticker {
            Some(ticker) => format!("{type_text} for {ticker}"),
            None => type_text.to_string(),
        }
    }

    /// The security a cash transaction is booked on: the one its conid names in the positions or
    /// trades, so a coupon lands on the bond it was paid on.
    async fn resolve_security_for_cash_transaction(
        &self,
        row: &Row,
    ) -> anyhow::Result<Option<Security>> {
        let Some(source) = self.security_row_for_conid(field(row, "conid")) else {
            return Ok(None);
        };
        let slice: Row = ["symbol", "conid", "asset_category", "description"]
            .iter()
            .filter_map(|key| {
                source
                    .get(*key)
                    .map(|value| ((*key).to_string(), value.clone()))
            })
            .collect();
        let mut conn = self.db.acquire().await?;
        Ok(resolve_security(&mut conn, &slice, self.now).await?)
    }

    fn symbol_for_conid(&self, conid: Option<&str>) -> Option<String> {
        self.security_row_for_conid(conid)
            .and_then(|row| field(row, "symbol").map(str::to_string))
    }

    fn security_row_for_conid(&self, conid: Option<&str>) -> Option<&Row> {
        let conid = present(conid)?;
        self.holdings
            .iter()
            .chain(self.trades.iter())
            .find(|row| field(row, "conid") == Some(conid) && has_value(row, "symbol"))
    }

    async fn capture_skipped_trade_types(&self) {
        if self.skipped_trade_types.is_empty() {
            return;
        }
        self.capture(
            Level::Warn,
            "Skipped IBKR trades of unsupported types",
            json!({
                "ibkr_account_id": self.ibkr_account.id.to_string(),
                "skipped_trade_types": self.skipped_trade_types,
            }),
        )
        .await;
    }

    /// A trade whose price is carried to its proceeds (quoted per unit, or principal-adjusted) is
    /// reported, once per run.
    async fn capture_bond_unit_disagreements(&self) {
        let disagreements = bond_unit_disagreements(&self.trades);
        if disagreements.is_empty() {
            return;
        }
        let bonds: Vec<Value> = disagreements
            .iter()
            .map(|bond| {
                json!({
                    "ticker": bond.ticker,
                    "unit_factor": bond.unit_factor,
                    "differing_rows": bond.differing_rows,
                    "row_price_factors": bond.row_price_factors,
                })
            })
            .collect();
        self.capture(
            Level::Warn,
            "IBKR bond trades priced to their reported value",
            json!({
                "ibkr_account_id": self.ibkr_account.id.to_string(),
                "bonds": bonds,
            }),
        )
        .await;
    }

    async fn capture_skipped_cash_types(&self) {
        if self.skipped_cash_types.is_empty() {
            return;
        }
        self.capture(
            Level::Warn,
            "Skipped IBKR cash transactions of unsupported types",
            json!({
                "ibkr_account_id": self.ibkr_account.id.to_string(),
                "skipped_cash_transaction_types": self.skipped_cash_types,
            }),
        )
        .await;
    }

    /// Writes a support entry for this account, as `DebugLogEntry.capture` does: the family and the
    /// account-provider link are looked up, and a failed write is logged, never raised.
    async fn capture(&self, level: Level, message: &str, metadata: Value) {
        let (family_id, account_provider_id) = self.log_context().await;
        let mut entry = DebugLog::new("provider_sync", level, message, LOG_SOURCE)
            .with_provider_key(PROVIDER_KEY)
            .with_metadata(metadata);
        if let Some(family_id) = family_id {
            entry = entry.with_family_id(family_id);
        }
        if let Some(account_provider_id) = account_provider_id {
            entry = entry.with_account_provider_id(account_provider_id);
        }
        debug_log::capture(self.db, entry).await;
    }

    async fn log_context(&self) -> (Option<Uuid>, Option<Uuid>) {
        let Ok(mut conn) = self.db.acquire().await else {
            return (None, None);
        };
        let family_id: Option<Uuid> =
            sqlx::query_scalar("SELECT family_id FROM ibkr_items WHERE id = $1")
                .bind(self.ibkr_account.ibkr_item_id)
                .fetch_optional(&mut *conn)
                .await
                .ok()
                .flatten();
        let link =
            account_provider::find_for_provider(&mut conn, PROVIDER_TYPE, self.ibkr_account.id)
                .await
                .ok()
                .flatten();
        (family_id, link.map(|link| link.id))
    }
}

/// `edited_trade_fee`: the fee of an existing trade the user edited, `None` for any other.
async fn edited_trade_fee(
    conn: &mut PgConnection,
    account_id: Uuid,
    external_id: &str,
) -> anyhow::Result<Option<Decimal>> {
    let Some(entry) = find_entry(conn, account_id, external_id).await? else {
        return Ok(None);
    };
    if !protected_from_sync(&entry) || entry.entryable_type.as_deref() != Some("Trade") {
        return Ok(None);
    }
    let Some(trade_id) = entry.entryable_id else {
        return Ok(None);
    };
    let trade: Option<Trade> = sqlx::query_as("SELECT * FROM trades WHERE id = $1")
        .bind(trade_id)
        .fetch_optional(&mut *conn)
        .await?;
    Ok(trade.map(|trade| trade.fee))
}

/// The IBKR-sourced entry on this account with this external id, if there is one.
async fn find_entry(
    conn: &mut PgConnection,
    account_id: Uuid,
    external_id: &str,
) -> sqlx::Result<Option<Entry>> {
    sqlx::query_as(
        "SELECT * FROM entries WHERE account_id = $1 AND external_id = $2 AND source = $3 \
         ORDER BY created_at, id LIMIT 1",
    )
    .bind(account_id)
    .bind(external_id)
    .bind(SOURCE)
    .fetch_optional(&mut *conn)
    .await
}

async fn transaction_of(
    conn: &mut PgConnection,
    entry: &Entry,
) -> sqlx::Result<Option<Transaction>> {
    let (Some("Transaction"), Some(id)) = (entry.entryable_type.as_deref(), entry.entryable_id)
    else {
        return Ok(None);
    };
    sqlx::query_as("SELECT * FROM transactions WHERE id = $1")
        .bind(id)
        .fetch_optional(&mut *conn)
        .await
}

/// Removes an entry and the transaction it points at (`Entry#destroy!`).
async fn destroy_entry(conn: &mut PgConnection, entry: &Entry) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM entries WHERE id = $1")
        .bind(entry.id)
        .execute(&mut *conn)
        .await?;
    if let (Some("Transaction"), Some(id)) = (entry.entryable_type.as_deref(), entry.entryable_id) {
        sqlx::query("DELETE FROM transactions WHERE id = $1")
            .bind(id)
            .execute(&mut *conn)
            .await?;
    }
    Ok(())
}

/// `Entry#protected_from_sync?`: excluded, user-modified or import-locked.
fn protected_from_sync(entry: &Entry) -> bool {
    entry.excluded || entry.user_modified || entry.import_locked
}

/// Rails' `present?` for a stored JSON value: not null, blank, `false` or empty.
fn is_present_value(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::String(text) => !text.trim().is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
        Value::Number(_) => true,
    }
}

fn is_present_value_opt(value: Option<&Value>) -> bool {
    value.is_some_and(is_present_value)
}

/// `locked?(attribute)`: the key is present with a value.
fn has_lock(locks: Option<&Value>, attribute: &str) -> bool {
    locks
        .and_then(|locks| locks.get(attribute))
        .is_some_and(is_present_value)
}

/// `Hash#present?` on a row key: the field is set to something that is not blank.
fn has_value(row: &Row, key: &str) -> bool {
    present(field(row, key)).is_some()
}

/// The upper-cased, stripped Flex type of a cash row.
fn kind_of(row: &Row) -> String {
    field(row, "type").unwrap_or_default().trim().to_uppercase()
}

fn cash_label(kind: &str) -> Option<&'static str> {
    CASH_TRANSACTION_LABELS
        .iter()
        .find(|(known, _)| *known == kind)
        .map(|(_, label)| *label)
}

fn is_supported_cash_kind(kind: &str) -> bool {
    kind == DEPOSITS_WITHDRAWALS || cash_label(kind).is_some()
}

/// `exchange_rate` as Sure stores it: the rate's `to_f`, `null` when the row has none.
fn exchange_rate_value(row: &Row) -> Option<f64> {
    parse_decimal(field(row, "fx_rate_to_base")).and_then(|rate| rate.to_f64())
}

/// The `ibkr` payload of an extra: the fields that are present, as `compact` leaves them.
fn ibkr_payload(pairs: &[(&str, Option<&str>)]) -> Value {
    Value::Object(
        pairs
            .iter()
            .filter_map(|(key, value)| {
                value.map(|value| ((*key).to_string(), Value::String(value.to_string())))
            })
            .collect(),
    )
}

/// The rows of a decrypted statement section (`raw_activities_payload[key]`), or the decrypted
/// payload itself when no key is given (`raw_holdings_payload`).
fn decrypted_rows(stored: Option<&Value>, key: Option<&str>) -> Vec<Row> {
    let Some(stored) = stored else {
        return Vec::new();
    };
    let payload = EncryptedJson::from_column(stored);
    let section = match key {
        Some(key) => payload.get(key),
        None => Some(&payload),
    };
    section
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_object().cloned())
                .collect()
        })
        .unwrap_or_default()
}

/// `a * b` for money and quantities, failing rather than panicking when the product overflows.
fn product(a: Decimal, b: Decimal) -> anyhow::Result<Decimal> {
    a.checked_mul(b)
        .ok_or_else(|| anyhow!("trade amount {a} times {b} is out of range"))
}

/// `IbkrAccount::ActivitiesProcessor#build_trade_name`: the side, the quantity and the ticker. A
/// bond's quantity is counted in units.
fn build_trade_name(ticker: &str, signed_quantity: Decimal, unit: &str) -> String {
    let action = if signed_quantity < Decimal::ZERO {
        "Sell"
    } else {
        "Buy"
    };
    format!(
        "{action} {} {unit} of {ticker}",
        big_decimal_string(signed_quantity.abs())
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    #[test]
    fn build_trade_name_writes_quantities_as_decimals() {
        assert_eq!(
            "Buy 2.0 shares of AAPL",
            build_trade_name("AAPL", dec!(2), "shares")
        );
        assert_eq!(
            "Sell 100.0 units of BOND:X:1",
            build_trade_name("BOND:X:1", dec!(-100), "units")
        );
    }

    #[test]
    fn ibkr_payload_drops_absent_fields() {
        let payload = ibkr_payload(&[("type", Some("Dividends")), ("conid", None)]);
        assert_eq!(json!({ "type": "Dividends" }), payload);
    }
}
