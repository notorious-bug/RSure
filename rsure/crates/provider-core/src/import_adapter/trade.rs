//! Port of `Account::ProviderImportAdapter#import_trade`: a trade entry (an entry plus its trade) is
//! found by `external_id` and `source`, or created, and its trade attributes are rewritten from the
//! provider on every import.

use chrono::{NaiveDate, NaiveDateTime};
use feat_investments::trade::{build_name, exchange_rate_extra};
use kernel::models::{Entry, Trade};
use rust_decimal::Decimal;
use serde_json::{Map, Value};
use sqlx::PgConnection;
use uuid::Uuid;

use super::holding::{load_security, present};
use super::{ImportAdapter, ImportError};

/// The arguments of `import_trade`.
#[derive(Debug, Clone)]
pub struct ImportTrade {
    pub security_id: Uuid,
    /// Shares, negative for a sale.
    pub quantity: Decimal,
    pub price: Decimal,
    /// Cash impact of the trade, fee included, in the entry's currency.
    pub amount: Decimal,
    pub currency: String,
    pub date: NaiveDate,
    /// The entry name. When blank, a name is built from the side, quantity and ticker.
    pub name: Option<String>,
    /// The provider's id for this trade. Blank counts as absent, and then the trade is always new.
    pub external_id: Option<String>,
    pub source: String,
    /// `Trade::investment_activity_label`. Defaults to Buy or Sell from the quantity's sign.
    pub activity_label: Option<String>,
    /// The provider's FX rate into the account currency, kept in the trade's `extra`.
    pub exchange_rate: Option<Decimal>,
    /// A fee the provider reports, already included in `amount`. Omitting it keeps a stored fee.
    pub fee: Option<Decimal>,
}

impl ImportAdapter {
    /// Imports or updates the trade entry for `args`, and returns the entry.
    ///
    /// # Errors
    ///
    /// Returns [`ImportError::Invalid`] when the security does not exist, the source is blank, or
    /// the `external_id` already belongs to a non-trade entry of the same source. Returns
    /// [`ImportError::Db`] on a database failure.
    pub async fn import_trade(
        &mut self,
        conn: &mut PgConnection,
        args: ImportTrade,
        now: NaiveDateTime,
    ) -> Result<Entry, ImportError> {
        let security = load_security(&mut *conn, args.security_id).await?;
        if args.source.trim().is_empty() {
            return Err(ImportError::Invalid("source is required".into()));
        }

        let account_id = self.account.id;
        let external_id = present(args.external_id.as_deref());
        let name = match present(args.name.as_deref()) {
            Some(name) => name.to_string(),
            None => {
                let side = if args.quantity < Decimal::ZERO {
                    "sell"
                } else {
                    "buy"
                };
                build_name(side, args.quantity, &security.ticker)
            }
        };
        let activity_label = args.activity_label.clone().unwrap_or_else(|| {
            if args.quantity > Decimal::ZERO {
                "Buy"
            } else {
                "Sell"
            }
            .to_string()
        });

        let existing: Option<Entry> = match external_id {
            Some(external_id) => sqlx::query_as(
                "SELECT * FROM entries WHERE account_id = $1 AND external_id = $2 AND source = $3 \
                     ORDER BY id LIMIT 1",
            )
            .bind(account_id)
            .bind(external_id)
            .bind(&args.source)
            .fetch_optional(&mut *conn)
            .await?,
            None => None,
        };

        let (entry, trade) = match &existing {
            Some(entry) => {
                if entry.entryable_type.as_deref() != Some("Trade") {
                    return Err(ImportError::Invalid(format!(
                        "Entry with external_id '{}' already exists with different entryable type: {}",
                        external_id.unwrap_or_default(),
                        entry.entryable_type.as_deref().unwrap_or_default(),
                    )));
                }
                let trade_id = entry
                    .entryable_id
                    .ok_or_else(|| ImportError::Invalid("trade entry has no trade".into()))?;
                let trade: Trade = sqlx::query_as("SELECT * FROM trades WHERE id = $1")
                    .bind(trade_id)
                    .fetch_one(&mut *conn)
                    .await?;
                (Some(entry.clone()), trade)
            }
            None => (None, new_trade(now)),
        };

        // A label the user set by editing the trade survives the re-import.
        let activity_label = match (&entry, trade.investment_activity_label.as_deref()) {
            (Some(entry), Some(stored)) if entry.user_modified && !stored.trim().is_empty() => {
                stored.to_string()
            }
            _ => activity_label,
        };
        let mut trade_row = trade.clone();
        trade_row.security_id = security.id;
        trade_row.qty = Some(args.quantity);
        trade_row.price = Some(args.price);
        trade_row.currency = Some(args.currency.clone());
        trade_row.investment_activity_label = Some(activity_label);
        if let Some(rate) = args.exchange_rate {
            trade_row.extra = exchange_rate_extra(&trade_row.extra, Some(&rate.to_string()));
        }
        if let Some(fee) = args.fee {
            trade_row.fee = fee;
        }

        match entry {
            Some(existing_entry) => {
                let mut entry_row = existing_entry.clone();
                entry_row.amount = args.amount;
                entry_row.currency = Some(args.currency.clone());
                entry_row.date = Some(args.date);
                entry_row.name = name;

                if trade_row != trade {
                    trade_row.updated_at = now;
                    update_trade(&mut *conn, &trade_row).await?;
                }
                if entry_row != existing_entry {
                    entry_row.updated_at = now;
                    update_entry(&mut *conn, &entry_row).await?;
                }
                Ok(entry_row)
            }
            None => {
                trade_row.created_at = now;
                trade_row.updated_at = now;
                insert_trade(&mut *conn, &trade_row).await?;
                let entry = insert_entry(
                    &mut *conn,
                    account_id,
                    &args,
                    external_id,
                    &name,
                    trade_row.id,
                    now,
                )
                .await?;
                Ok(entry)
            }
        }
    }
}

/// `Trade.new`, before anything is stored: no security, qty or price yet, and Sure's defaults.
fn new_trade(now: NaiveDateTime) -> Trade {
    Trade {
        id: Uuid::new_v4(),
        created_at: now,
        currency: None,
        extra: Value::Object(Map::new()),
        fee: Decimal::ZERO,
        investment_activity_label: None,
        locked_attributes: Some(Value::Object(Map::new())),
        lot_source_entry_id: None,
        price: None,
        qty: None,
        security_id: Uuid::nil(),
        updated_at: now,
    }
}

async fn insert_trade(conn: &mut PgConnection, trade: &Trade) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO trades (id, security_id, qty, price, fee, currency, investment_activity_label, \
           extra, locked_attributes, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
    )
    .bind(trade.id)
    .bind(trade.security_id)
    .bind(trade.qty)
    .bind(trade.price)
    .bind(trade.fee)
    .bind(&trade.currency)
    .bind(&trade.investment_activity_label)
    .bind(&trade.extra)
    .bind(&trade.locked_attributes)
    .bind(trade.created_at)
    .bind(trade.updated_at)
    .execute(conn)
    .await?;
    Ok(())
}

async fn update_trade(conn: &mut PgConnection, trade: &Trade) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE trades SET security_id = $2, qty = $3, price = $4, fee = $5, currency = $6, \
           investment_activity_label = $7, extra = $8, updated_at = $9 WHERE id = $1",
    )
    .bind(trade.id)
    .bind(trade.security_id)
    .bind(trade.qty)
    .bind(trade.price)
    .bind(trade.fee)
    .bind(&trade.currency)
    .bind(&trade.investment_activity_label)
    .bind(&trade.extra)
    .bind(trade.updated_at)
    .execute(conn)
    .await?;
    Ok(())
}

async fn insert_entry(
    conn: &mut PgConnection,
    account_id: Uuid,
    args: &ImportTrade,
    external_id: Option<&str>,
    name: &str,
    trade_id: Uuid,
    now: NaiveDateTime,
) -> Result<Entry, ImportError> {
    let entry = sqlx::query_as(
        "INSERT INTO entries (id, account_id, amount, currency, date, name, external_id, source, \
           entryable_type, entryable_id, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'Trade', $9, $10, $10) RETURNING *",
    )
    .bind(Uuid::new_v4())
    .bind(account_id)
    .bind(args.amount)
    .bind(&args.currency)
    .bind(args.date)
    .bind(name)
    .bind(external_id)
    .bind(&args.source)
    .bind(trade_id)
    .bind(now)
    .fetch_one(conn)
    .await?;
    Ok(entry)
}

async fn update_entry(conn: &mut PgConnection, entry: &Entry) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE entries SET amount = $2, currency = $3, date = $4, name = $5, updated_at = $6 WHERE id = $1",
    )
    .bind(entry.id)
    .bind(entry.amount)
    .bind(&entry.currency)
    .bind(entry.date)
    .bind(&entry.name)
    .bind(entry.updated_at)
    .execute(conn)
    .await?;
    Ok(())
}
