//! Port of `Account::ProviderImportAdapter#import_holding` with its private helpers, and of
//! `#update_balance`.
//!
//! A holding is matched in order: by the provider's `external_id`, then by the provider security
//! (with a ticker fallback for listings), then by security, date and currency. The write runs in a
//! savepoint, so a unique-index collision on (account, security, date, currency) can be resolved
//! without aborting the caller's transaction.

use chrono::{NaiveDate, NaiveDateTime};
use feat_investments::engine::cost_basis_reconciler::{self, ExistingHolding};
use feat_investments::security::exchange_operating_mic_lookup_values;
use kernel::models::{Holding, Security};
use rust_decimal::Decimal;
use sqlx::{Connection, PgConnection, Postgres, QueryBuilder};
use uuid::Uuid;

use super::{ImportAdapter, ImportError};

/// `Holding::COST_BASIS_SOURCES`.
const COST_BASIS_SOURCES: [&str; 3] = ["manual", "calculated", "provider"];

/// What `import_holding` does with the account's holdings after the day it imports.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FutureHoldings {
    /// Leave later holdings alone.
    #[default]
    Keep,
    /// Delete later holdings of the security (Plaid's behaviour), when the account allows it.
    Delete,
}

/// The arguments of `import_holding`.
#[derive(Debug, Clone)]
pub struct ImportHolding {
    pub security_id: Uuid,
    /// Number of shares or units.
    pub quantity: Decimal,
    /// Total value in the account currency.
    pub amount: Decimal,
    pub currency: String,
    pub date: NaiveDate,
    /// Price per unit. Sure's holdings require one, so a missing price is refused.
    pub price: Option<Decimal>,
    pub cost_basis: Option<Decimal>,
    /// The provider's id for this position. Blank counts as absent.
    pub external_id: Option<String>,
    pub source: String,
    pub account_provider_id: Option<Uuid>,
    pub future_holdings: FutureHoldings,
}

/// `Holding#security_id`, `provider_security_id` and `security_locked` a remapped row carries
/// forward from an earlier day (`corrections_from`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct SecurityCorrection {
    security_id: Uuid,
    provider_security_id: Uuid,
}

/// The cost basis a locked row carries forward.
#[derive(Debug, Clone, PartialEq)]
struct CostBasisCorrection {
    cost_basis: Option<Decimal>,
    source: Option<String>,
}

/// The user's corrections a previous row holds (`corrections_from`).
#[derive(Debug, Clone, Default, PartialEq)]
struct Corrections {
    security: Option<SecurityCorrection>,
    cost_basis: Option<CostBasisCorrection>,
}

impl ImportAdapter {
    /// Imports or updates a holding of the account: the position of `args.security_id` on
    /// `args.date`, matched and reconciled as Sure's `import_holding` does.
    ///
    /// # Errors
    ///
    /// Returns [`ImportError::Invalid`] when the security does not exist, the source is blank, or
    /// the holding fails Sure's validations (a missing price, a negative quantity, amount or price,
    /// an `external_id` another holding of the account has, an unknown cost basis source). Returns
    /// [`ImportError::Db`] on a database failure.
    pub async fn import_holding(
        &mut self,
        conn: &mut PgConnection,
        args: ImportHolding,
        now: NaiveDateTime,
    ) -> Result<Holding, ImportError> {
        let security = load_security(&mut *conn, args.security_id).await?;
        if args.source.trim().is_empty() {
            return Err(ImportError::Invalid("source is required".into()));
        }

        let account_id = self.account.id;
        let account_provider_id = args.account_provider_id;
        let external_id = present(args.external_id.as_deref());
        let date = args.date;
        let currency = args.currency.clone();

        let found = match external_id {
            Some(external_id) => {
                find_by_external_id(
                    &mut *conn,
                    account_id,
                    external_id,
                    &security,
                    date,
                    &currency,
                    account_provider_id,
                )
                .await?
            }
            None => {
                find_without_external_id(
                    &mut *conn,
                    account_id,
                    &security,
                    date,
                    &currency,
                    account_provider_id,
                )
                .await?
            }
        };

        // A cross-provider composite collision is left to the owner: the existing row is returned
        // untouched rather than claimed.
        if external_id.is_some()
            && let Some(existing) =
                find_composite(&mut *conn, account_id, &security, date, &currency).await?
            && let (Some(incoming), Some(owner)) =
                (account_provider_id, existing.account_provider_id)
            && owner != incoming
        {
            tracing::warn!(
                account = %account_id,
                security = %security.id,
                %date,
                currency = %currency,
                existing = %existing.id,
                "ProviderImportAdapter: cross-provider holding collision; returning existing row"
            );
            return Ok(existing);
        }

        // A new row for a later day starts without the user's corrections, which live on the
        // earlier day's row.
        let carried = match &found {
            Some(_) => None,
            None => {
                previous_holding_for(
                    &mut *conn,
                    account_id,
                    &security,
                    &currency,
                    date,
                    account_provider_id,
                )
                .await?
            }
        };

        let reconciled = cost_basis_reconciler::reconcile(
            found.as_ref().map(to_existing).as_ref(),
            args.cost_basis,
            "provider",
        );

        let corrections = corrections_from(carried.as_ref(), security.id);
        let mut row = match &found {
            Some(existing) => existing.clone(),
            None => new_row(account_id, security.id, date, &currency, now),
        };
        let replaceable_security = found.as_ref().is_none_or(|h| !h.security_locked);
        let existing_provider_security = found.as_ref().and_then(|h| h.provider_security_id);

        row.date = date;
        row.currency = currency.clone();
        row.qty = args.quantity;
        row.price = args.price.unwrap_or_default();
        row.amount = args.amount;
        // The provider's own price replaces any calculated one priced at 1:1.
        row.price_at_parity = false;
        row.account_provider_id = account_provider_id;
        // Stored as given, a blank id included, as Sure does; lookups treat blank as absent.
        row.external_id = args.external_id.clone();

        match &corrections.security {
            Some(correction) => {
                row.security_id = correction.security_id;
                row.provider_security_id = Some(correction.provider_security_id);
                row.security_locked = true;
            }
            None if replaceable_security => {
                row.security_id = security.id;
                if existing_provider_security.is_none() {
                    row.provider_security_id = Some(security.id);
                }
            }
            None => {}
        }

        match &corrections.cost_basis {
            Some(correction) => {
                row.cost_basis = correction.cost_basis;
                row.cost_basis_source = correction.source.clone();
                row.cost_basis_locked = true;
                // A copy of the user's lock, not a new statement of theirs: released with it, and
                // never an anchor the calculators roll forward from.
                row.cost_basis_carried = true;
            }
            None if reconciled.should_update => {
                row.cost_basis = reconciled.cost_basis;
                row.cost_basis_source = reconciled.cost_basis_source.clone();
            }
            None => {}
        }

        validate(&row, args.price.is_none(), &mut *conn).await?;

        let holding = match &found {
            Some(existing) if *existing == row => row,
            _ => match save_in_savepoint(&mut *conn, &row, found.is_some(), now).await? {
                Save::Written => Holding {
                    updated_at: now,
                    ..row
                },
                Save::Collided(source_error) => {
                    resolve_collision(
                        &mut *conn,
                        account_id,
                        &args,
                        &security,
                        external_id,
                        source_error,
                    )
                    .await?
                }
            },
        };

        if args.future_holdings == FutureHoldings::Delete {
            if !can_delete_holdings(&mut *conn, account_id).await? {
                tracing::warn!(
                    account = %account_id,
                    "Skipping future holdings deletion because not all providers allow deletion"
                );
                return Ok(holding);
            }
            delete_future_holdings(
                &mut *conn,
                account_id,
                security.id,
                date,
                account_provider_id,
            )
            .await?;
        }

        Ok(holding)
    }

    /// Updates the account's balance and cash balance. `cash_balance` defaults to `balance`. The
    /// row changes only when a value does, and `updated_at` moves only then, as `update!` does.
    ///
    /// # Errors
    ///
    /// Returns [`ImportError::Db`] on a database failure.
    pub async fn update_balance(
        &self,
        conn: &mut PgConnection,
        balance: Decimal,
        cash_balance: Option<Decimal>,
        now: NaiveDateTime,
    ) -> Result<(), ImportError> {
        let cash_balance = cash_balance.unwrap_or(balance);
        sqlx::query(
            "UPDATE accounts SET balance = $2, cash_balance = $3, updated_at = $4 \
             WHERE id = $1 AND (balance IS DISTINCT FROM $2 OR cash_balance IS DISTINCT FROM $3)",
        )
        .bind(self.account.id)
        .bind(balance)
        .bind(cash_balance)
        .bind(now)
        .execute(&mut *conn)
        .await?;
        Ok(())
    }
}

/// The value of an optional string that is present (Rails' `present?`): not blank.
pub(super) fn present(value: Option<&str>) -> Option<&str> {
    value.filter(|value| !value.trim().is_empty())
}

/// `Security.find(security_id)`. A security id that matches no row is refused like a missing
/// security, which is what Sure's `security is required` check rejects.
pub(super) async fn load_security(
    conn: &mut PgConnection,
    security_id: Uuid,
) -> Result<Security, ImportError> {
    sqlx::query_as("SELECT * FROM securities WHERE id = $1")
        .bind(security_id)
        .fetch_optional(conn)
        .await?
        .ok_or_else(|| ImportError::Invalid("security is required".into()))
}

fn to_existing(holding: &Holding) -> ExistingHolding {
    ExistingHolding {
        cost_basis: holding.cost_basis,
        cost_basis_source: holding.cost_basis_source.clone(),
        cost_basis_locked: holding.cost_basis_locked,
    }
}

fn new_row(
    account_id: Uuid,
    security_id: Uuid,
    date: NaiveDate,
    currency: &str,
    now: NaiveDateTime,
) -> Holding {
    Holding {
        id: Uuid::new_v4(),
        account_id,
        account_provider_id: None,
        amount: Decimal::ZERO,
        cost_basis: None,
        cost_basis_carried: false,
        cost_basis_locked: false,
        cost_basis_locked_at: None,
        cost_basis_locked_qty: None,
        cost_basis_locked_unit_cost: None,
        cost_basis_source: None,
        created_at: now,
        currency: currency.to_string(),
        date,
        external_id: None,
        price: Decimal::ZERO,
        price_at_parity: false,
        provider_security_id: None,
        qty: Decimal::ZERO,
        security_id,
        security_locked: false,
        updated_at: now,
    }
}

/// The holding matches by `external_id` first; a row without one (or another provider's) is
/// matched by the provider security, then by the security itself.
async fn find_by_external_id(
    conn: &mut PgConnection,
    account_id: Uuid,
    external_id: &str,
    security: &Security,
    date: NaiveDate,
    currency: &str,
    account_provider_id: Option<Uuid>,
) -> Result<Option<Holding>, ImportError> {
    if let Some(holding) = sqlx::query_as(
        "SELECT * FROM holdings WHERE account_id = $1 AND external_id = $2 ORDER BY id LIMIT 1",
    )
    .bind(account_id)
    .bind(external_id)
    .fetch_optional(&mut *conn)
    .await?
    {
        return Ok(Some(holding));
    }

    if let Some(holding) = find_by_provider_security(
        &mut *conn,
        account_id,
        security.id,
        date,
        currency,
        account_provider_id,
    )
    .await?
    {
        return Ok(Some(holding));
    }

    if let Some(holding) = find_by_ticker_listing(
        &mut *conn,
        account_id,
        security,
        date,
        currency,
        account_provider_id,
    )
    .await?
    {
        return Ok(Some(holding));
    }

    find_composite_scoped(
        &mut *conn,
        account_id,
        security.id,
        date,
        currency,
        account_provider_id,
    )
    .await
}

/// A row without an `external_id` is the same position when it is the remapped one, or the one on
/// the incoming security. The second lookup ignores the provider on purpose.
async fn find_without_external_id(
    conn: &mut PgConnection,
    account_id: Uuid,
    security: &Security,
    date: NaiveDate,
    currency: &str,
    account_provider_id: Option<Uuid>,
) -> Result<Option<Holding>, ImportError> {
    if let Some(holding) = find_by_provider_security(
        &mut *conn,
        account_id,
        security.id,
        date,
        currency,
        account_provider_id,
    )
    .await?
    {
        return Ok(Some(holding));
    }
    find_composite(&mut *conn, account_id, security, date, currency).await
}

/// Fallback 1a: the row recording this provider security, on the same date and currency.
async fn find_by_provider_security(
    conn: &mut PgConnection,
    account_id: Uuid,
    provider_security_id: Uuid,
    date: NaiveDate,
    currency: &str,
    account_provider_id: Option<Uuid>,
) -> Result<Option<Holding>, ImportError> {
    let mut query = QueryBuilder::<Postgres>::new("SELECT * FROM holdings WHERE account_id = ");
    query
        .push_bind(account_id)
        .push(" AND provider_security_id = ")
        .push_bind(provider_security_id)
        .push(" AND date = ")
        .push_bind(date)
        .push(" AND currency = ")
        .push_bind(currency);
    push_provider_scope(&mut query, account_provider_id);
    query.push(" ORDER BY id LIMIT 1");
    Ok(query.build_query_as().fetch_optional(conn).await?)
}

/// Fallback 1b: a row stored without an id, under another security with the same ticker. A known
/// exchange has to agree with the incoming one, and a row without one is only taken when it is the
/// only candidate; two candidates on the same venue, or two without one, leave the holding
/// unmatched.
async fn find_by_ticker_listing(
    conn: &mut PgConnection,
    account_id: Uuid,
    security: &Security,
    date: NaiveDate,
    currency: &str,
    account_provider_id: Option<Uuid>,
) -> Result<Option<Holding>, ImportError> {
    if security.ticker.trim().is_empty() {
        return Ok(None);
    }
    let venues = exchange_operating_mic_lookup_values(security.exchange_operating_mic.as_deref());

    let mut query = QueryBuilder::<Postgres>::new(
        "SELECT h.id, COALESCE(ps.exchange_operating_mic, '') AS provider_mic \
         FROM holdings h INNER JOIN securities ps ON ps.id = h.provider_security_id \
         WHERE h.account_id = ",
    );
    query
        .push_bind(account_id)
        .push(" AND h.date = ")
        .push_bind(date)
        .push(" AND h.currency = ")
        .push_bind(currency)
        .push(" AND (h.external_id IS NULL OR h.external_id = '') AND ps.ticker = ")
        .push_bind(security.ticker.as_str());
    if !venues.is_empty() {
        query
            .push(" AND (COALESCE(ps.exchange_operating_mic, '') = '' OR UPPER(ps.exchange_operating_mic) = ANY(")
            .push_bind(venues.clone())
            .push("))");
    }
    if let Some(provider) = account_provider_id {
        query
            .push(" AND h.account_provider_id = ")
            .push_bind(provider);
    }
    query.push(" ORDER BY COALESCE(ps.exchange_operating_mic, '') = '', h.id LIMIT 2");

    let candidates: Vec<(Uuid, String)> = query.build_query_as().fetch_all(&mut *conn).await?;
    let Some((first_id, first_mic)) = candidates.first() else {
        return Ok(None);
    };
    let matched = match candidates.get(1) {
        None => true,
        Some((_, second_mic)) => {
            !venues.is_empty() && !first_mic.trim().is_empty() && second_mic.trim().is_empty()
        }
    };
    if !matched {
        return Ok(None);
    }
    let holding = sqlx::query_as("SELECT * FROM holdings WHERE id = $1")
        .bind(*first_id)
        .fetch_one(conn)
        .await?;
    Ok(Some(holding))
}

/// Fallback 2: the row on the same security, date and currency, scoped to the provider when one
/// is given.
async fn find_composite_scoped(
    conn: &mut PgConnection,
    account_id: Uuid,
    security_id: Uuid,
    date: NaiveDate,
    currency: &str,
    account_provider_id: Option<Uuid>,
) -> Result<Option<Holding>, ImportError> {
    let mut query = QueryBuilder::<Postgres>::new("SELECT * FROM holdings WHERE account_id = ");
    query
        .push_bind(account_id)
        .push(" AND security_id = ")
        .push_bind(security_id)
        .push(" AND date = ")
        .push_bind(date)
        .push(" AND currency = ")
        .push_bind(currency);
    push_provider_scope(&mut query, account_provider_id);
    query.push(" ORDER BY id LIMIT 1");
    Ok(query.build_query_as().fetch_optional(conn).await?)
}

/// The row on the security, date and currency, whichever provider owns it.
async fn find_composite(
    conn: &mut PgConnection,
    account_id: Uuid,
    security: &Security,
    date: NaiveDate,
    currency: &str,
) -> Result<Option<Holding>, ImportError> {
    find_composite_scoped(conn, account_id, security.id, date, currency, None).await
}

fn push_provider_scope(query: &mut QueryBuilder<Postgres>, account_provider_id: Option<Uuid>) {
    if let Some(provider) = account_provider_id {
        query
            .push(" AND account_provider_id = ")
            .push_bind(provider);
    }
}

/// The latest earlier row of the provider's security, which a remapped row records in
/// `provider_security_id`. A row recording this security as its provider security wins over a
/// correction locked to it on the same day, then `id` settles anything left.
async fn previous_holding_for(
    conn: &mut PgConnection,
    account_id: Uuid,
    security: &Security,
    currency: &str,
    date: NaiveDate,
    account_provider_id: Option<Uuid>,
) -> Result<Option<Holding>, ImportError> {
    let mut query = QueryBuilder::<Postgres>::new("SELECT * FROM holdings WHERE account_id = ");
    query
        .push_bind(account_id)
        .push(" AND currency = ")
        .push_bind(currency)
        .push(" AND date < ")
        .push_bind(date)
        .push(" AND (provider_security_id = ")
        .push_bind(security.id)
        .push(" OR (provider_security_id IS NULL AND security_id = ")
        .push_bind(security.id)
        .push(") OR (security_locked AND security_id = ")
        .push_bind(security.id)
        .push("))");
    push_provider_scope(&mut query, account_provider_id);
    query
        .push(" ORDER BY date DESC, CASE WHEN provider_security_id = ")
        .push_bind(security.id)
        .push(" THEN 0 WHEN provider_security_id IS NULL AND security_id = ")
        .push_bind(security.id)
        .push(" THEN 1 ELSE 2 END, id LIMIT 1");
    Ok(query.build_query_as().fetch_optional(conn).await?)
}

/// The user's corrections a row holds: a remapped security and a locked cost basis.
fn corrections_from(holding: Option<&Holding>, provider_security_id: Uuid) -> Corrections {
    let mut corrections = Corrections::default();
    if let Some(holding) = holding {
        if holding.security_locked {
            corrections.security = Some(SecurityCorrection {
                security_id: holding.security_id,
                provider_security_id: holding.provider_security_id.unwrap_or(provider_security_id),
            });
        }
        if holding.cost_basis_locked {
            corrections.cost_basis = Some(CostBasisCorrection {
                cost_basis: holding.cost_basis,
                source: holding.cost_basis_source.clone(),
            });
        }
    }
    corrections
}

/// The validations of Sure's `Holding`, run before any write. `price_missing` is the presence check
/// on `price`, which the row cannot represent as `None`.
async fn validate(
    row: &Holding,
    price_missing: bool,
    conn: &mut PgConnection,
) -> Result<(), ImportError> {
    let mut errors: Vec<&str> = Vec::new();
    if row.currency.trim().is_empty() {
        errors.push("Currency can't be blank");
    }
    if price_missing {
        errors.push("Price can't be blank");
    }
    if row.qty < Decimal::ZERO {
        errors.push("Qty must be greater than or equal to 0");
    }
    if !price_missing && row.price < Decimal::ZERO {
        errors.push("Price must be greater than or equal to 0");
    }
    if row.amount < Decimal::ZERO {
        errors.push("Amount must be greater than or equal to 0");
    }
    if let Some(source) = row.cost_basis_source.as_deref()
        && !COST_BASIS_SOURCES.contains(&source)
    {
        errors.push("Cost basis source is not included in the list");
    }
    if !errors.is_empty() {
        return Err(ImportError::Invalid(format!(
            "Validation failed: {}",
            errors.join(", ")
        )));
    }

    if let Some(external_id) = present(row.external_id.as_deref()) {
        let taken: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM holdings WHERE account_id = $1 AND external_id = $2 AND id <> $3)",
        )
        .bind(row.account_id)
        .bind(external_id)
        .bind(row.id)
        .fetch_one(conn)
        .await?;
        if taken {
            return Err(ImportError::Invalid(
                "Validation failed: External has already been taken".into(),
            ));
        }
    }
    Ok(())
}

/// The outcome of a holding write inside its savepoint.
enum Save {
    Written,
    /// The unique index on (account, security, date, currency) refused the row.
    Collided(sqlx::Error),
}

/// Writes the row in a savepoint: an insert for a new row, a full update for a changed one.
async fn save_in_savepoint(
    conn: &mut PgConnection,
    row: &Holding,
    persisted: bool,
    now: NaiveDateTime,
) -> Result<Save, ImportError> {
    let mut savepoint = conn.begin().await?;
    let mut written = row.clone();
    written.updated_at = now;
    let result = if persisted {
        update_full(&mut savepoint, &written).await
    } else {
        insert_full(&mut savepoint, &written).await
    };
    match result {
        Ok(()) => {
            savepoint.commit().await?;
            Ok(Save::Written)
        }
        Err(error) if is_unique_violation(&error) => {
            savepoint.rollback().await?;
            Ok(Save::Collided(error))
        }
        Err(error) => Err(error.into()),
    }
}

fn is_unique_violation(error: &sqlx::Error) -> bool {
    matches!(error, sqlx::Error::Database(db) if db.code().as_deref() == Some("23505"))
}

async fn insert_full(conn: &mut PgConnection, row: &Holding) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO holdings (id, account_id, account_provider_id, amount, cost_basis, cost_basis_locked, \
           cost_basis_source, created_at, currency, date, external_id, price, provider_security_id, qty, \
           security_id, security_locked, updated_at, cost_basis_carried, cost_basis_locked_at, \
           cost_basis_locked_qty, cost_basis_locked_unit_cost, price_at_parity) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19, \
           $20, $21, $22)",
    )
    .bind(row.id)
    .bind(row.account_id)
    .bind(row.account_provider_id)
    .bind(row.amount)
    .bind(row.cost_basis)
    .bind(row.cost_basis_locked)
    .bind(&row.cost_basis_source)
    .bind(row.created_at)
    .bind(&row.currency)
    .bind(row.date)
    .bind(&row.external_id)
    .bind(row.price)
    .bind(row.provider_security_id)
    .bind(row.qty)
    .bind(row.security_id)
    .bind(row.security_locked)
    .bind(row.updated_at)
    .bind(row.cost_basis_carried)
    .bind(row.cost_basis_locked_at)
    .bind(row.cost_basis_locked_qty)
    .bind(row.cost_basis_locked_unit_cost)
    .bind(row.price_at_parity)
    .execute(conn)
    .await?;
    Ok(())
}

async fn update_full(conn: &mut PgConnection, row: &Holding) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE holdings SET account_id = $2, account_provider_id = $3, amount = $4, cost_basis = $5, \
           cost_basis_locked = $6, cost_basis_source = $7, currency = $8, date = $9, external_id = $10, \
           price = $11, provider_security_id = $12, qty = $13, security_id = $14, security_locked = $15, \
           updated_at = $16, cost_basis_carried = $17, cost_basis_locked_at = $18, \
           cost_basis_locked_qty = $19, cost_basis_locked_unit_cost = $20, price_at_parity = $21 \
         WHERE id = $1",
    )
    .bind(row.id)
    .bind(row.account_id)
    .bind(row.account_provider_id)
    .bind(row.amount)
    .bind(row.cost_basis)
    .bind(row.cost_basis_locked)
    .bind(&row.cost_basis_source)
    .bind(&row.currency)
    .bind(row.date)
    .bind(&row.external_id)
    .bind(row.price)
    .bind(row.provider_security_id)
    .bind(row.qty)
    .bind(row.security_id)
    .bind(row.security_locked)
    .bind(row.updated_at)
    .bind(row.cost_basis_carried)
    .bind(row.cost_basis_locked_at)
    .bind(row.cost_basis_locked_qty)
    .bind(row.cost_basis_locked_unit_cost)
    .bind(row.price_at_parity)
    .execute(conn)
    .await?;
    Ok(())
}

/// The collision handler: the row already on the composite key is adopted, unless another provider
/// owns it. Its snapshot columns are written with `update_columns` semantics, so `updated_at` does
/// not move and validations do not run.
async fn resolve_collision(
    conn: &mut PgConnection,
    account_id: Uuid,
    args: &ImportHolding,
    security: &Security,
    external_id: Option<&str>,
    source_error: sqlx::Error,
) -> Result<Holding, ImportError> {
    let currency = args.currency.as_str();
    let Some(existing) =
        find_composite(&mut *conn, account_id, security, args.date, currency).await?
    else {
        return Err(ImportError::Db(source_error));
    };
    let incoming_provider = args.account_provider_id;

    if let (Some(incoming), Some(owner)) = (incoming_provider, existing.account_provider_id)
        && owner != incoming
    {
        tracing::warn!(
            account = %account_id,
            security = %security.id,
            date = %args.date,
            currency = %currency,
            existing = %existing.id,
            "ProviderImportAdapter: cross-provider holding collision; returning existing row"
        );
        return Ok(existing);
    }

    let mut updated = existing.clone();
    updated.qty = args.quantity;
    updated.price = args.price.unwrap_or_default();
    updated.amount = args.amount;
    updated.price_at_parity = false;

    let reconciled = cost_basis_reconciler::reconcile(
        Some(&to_existing(&existing)),
        args.cost_basis,
        "provider",
    );
    if reconciled.should_update
        && let Some(cost_basis) = reconciled.cost_basis
    {
        updated.cost_basis = Some(cost_basis);
        updated.cost_basis_source = reconciled.cost_basis_source;
    }
    if existing.account_provider_id.is_none() && incoming_provider.is_some() {
        updated.account_provider_id = incoming_provider;
    }
    if present(external_id).is_some() && present(existing.external_id.as_deref()).is_none() {
        updated.external_id = external_id.map(str::to_string);
    }

    sqlx::query(
        "UPDATE holdings SET qty = $2, price = $3, amount = $4, cost_basis = $5, \
           cost_basis_source = $6, account_provider_id = $7, external_id = $8, price_at_parity = $9 \
         WHERE id = $1",
    )
    .bind(updated.id)
    .bind(updated.qty)
    .bind(updated.price)
    .bind(updated.amount)
    .bind(updated.cost_basis)
    .bind(&updated.cost_basis_source)
    .bind(updated.account_provider_id)
    .bind(&updated.external_id)
    .bind(updated.price_at_parity)
    .execute(&mut *conn)
    .await?;
    Ok(updated)
}

/// `Account#can_delete_holdings?`. An unlinked account may drop its holdings. A linked one may only
/// if every provider it is linked to allows it. Until a provider registry exists, Trade Republic is
/// the only provider type that allows it, so every other provider type keeps its holdings.
async fn can_delete_holdings(
    conn: &mut PgConnection,
    account_id: Uuid,
) -> Result<bool, ImportError> {
    let provider_types: Vec<String> =
        sqlx::query_scalar("SELECT provider_type FROM account_providers WHERE account_id = $1")
            .bind(account_id)
            .fetch_all(&mut *conn)
            .await?;
    let legacy_linked: bool = sqlx::query_scalar(
        "SELECT plaid_account_id IS NOT NULL OR simplefin_account_id IS NOT NULL FROM accounts WHERE id = $1",
    )
    .bind(account_id)
    .fetch_one(&mut *conn)
    .await?;
    if provider_types.is_empty() && !legacy_linked {
        return Ok(true);
    }
    Ok(provider_types
        .iter()
        .all(|provider_type| provider_type == "TradeRepublicAccount"))
}

/// Deletes the security's holdings after `date`, limited to the provider's rows when one is given.
async fn delete_future_holdings(
    conn: &mut PgConnection,
    account_id: Uuid,
    security_id: Uuid,
    date: NaiveDate,
    account_provider_id: Option<Uuid>,
) -> Result<(), ImportError> {
    let mut query = QueryBuilder::<Postgres>::new("DELETE FROM holdings WHERE account_id = ");
    query
        .push_bind(account_id)
        .push(" AND security_id = ")
        .push_bind(security_id)
        .push(" AND date > ")
        .push_bind(date);
    push_provider_scope(&mut query, account_provider_id);
    query.build().execute(conn).await?;
    Ok(())
}
