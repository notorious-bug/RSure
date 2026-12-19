//! Sure's `Account::OpeningBalanceManager` and the manual-account half of `Account::CurrentBalanceManager`,
//! run inside the caller's transaction so an edit and its balance write commit together. Names
//! follow `Valuation::Name`.
//!
//! The linked-account side of the current-balance manager (the `current_anchor`, ledger explanation,
//! stale-anchor rotation) is in `linked_balance`, and reuses the helpers below.

use chrono::{Duration, Months, NaiveDate, NaiveDateTime};
use kernel::models::AccountableType;
use rust_decimal::Decimal;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::service;

/// Sure's `Account::OpeningBalanceManager#date_error`.
const OPENING_DATE_BEFORE_OLDEST: &str =
    "Opening balance date must be before the oldest entry date";

/// The account a balance write applies to.
pub struct Account {
    pub id: Uuid,
    pub currency: String,
    pub kind: AccountableType,
}

/// The entry a balance write created or changed, so the caller can fire the entry-changed hook.
pub struct Written {
    pub entry_id: Uuid,
    pub date: NaiveDate,
    pub created: bool,
}

/// What a balance write did. `error` is set only when the write was refused and nothing was written.
pub struct Outcome {
    pub changes_made: bool,
    pub error: Option<String>,
    pub written: Option<Written>,
}

/// Sets the opening balance, creating the opening anchor when there is none (Sure's
/// `Account::OpeningBalanceManager#set_opening_balance`).
pub async fn set_opening_balance(
    conn: &mut PgConnection,
    account: &Account,
    balance: Decimal,
    date: Option<NaiveDate>,
    today: NaiveDate,
    now: NaiveDateTime,
) -> anyhow::Result<Outcome> {
    lock_account(conn, account.id).await?;
    if let Some(error) = opening_date_error(conn, account.id, date).await? {
        return Ok(Outcome {
            changes_made: false,
            error: Some(error.to_string()),
            written: None,
        });
    }
    let anchor = opening_anchor(conn, account.id).await?;
    let oldest = oldest_entry_date(conn, account.id, anchor.as_ref().map(|a| a.entry_id)).await?;

    let Some(anchor) = anchor else {
        let date = date.unwrap_or_else(|| default_date(oldest, today));
        let name = service::opening_anchor_name(account.kind);
        let entry_id =
            insert_valuation(conn, account, "opening_anchor", name, balance, date, now).await?;
        return Ok(Outcome {
            changes_made: true,
            error: None,
            written: Some(Written {
                entry_id,
                date,
                created: true,
            }),
        });
    };

    let new_date = date.unwrap_or(anchor.date);
    if anchor.amount == balance && new_date == anchor.date {
        return Ok(Outcome {
            changes_made: false,
            error: None,
            written: None,
        });
    }
    update_entry(conn, anchor.entry_id, balance, new_date, None, now).await?;
    Ok(Outcome {
        changes_made: true,
        error: None,
        written: Some(Written {
            entry_id: anchor.entry_id,
            date: new_date,
            created: false,
        }),
    })
}

/// The error Sure's `OpeningBalanceManager#date_error` reports for `date`, without writing:
/// the date must fall before the oldest entry other than the opening anchor.
pub async fn opening_date_error(
    conn: &mut PgConnection,
    account_id: Uuid,
    date: Option<NaiveDate>,
) -> anyhow::Result<Option<&'static str>> {
    let anchor = opening_anchor(conn, account_id).await?;
    let oldest = oldest_entry_date(conn, account_id, anchor.map(|a| a.entry_id)).await?;
    Ok(is_refused(date, oldest).then_some(OPENING_DATE_BEFORE_OLDEST))
}

/// The earliest purchase date the value step accepts: 30 years before `today` (Sure's
/// `Entry.min_supported_date`), which the date itself must come after.
pub(crate) fn min_supported_date(today: NaiveDate) -> NaiveDate {
    today
        .checked_sub_months(Months::new(360))
        .expect("thirty years before today is a valid date")
}

/// Sure's `Property::PurchaseValue#valid_date?`: after the earliest supported day, and not in
/// the future.
pub(crate) fn purchase_date_in_range(date: NaiveDate, today: NaiveDate) -> bool {
    date > min_supported_date(today) && date <= today
}

/// Sure's `Property::PurchaseValue#default_date`: the purchase date of the opening anchor when
/// there is one, otherwise the day before the oldest entry (or today), kept within the accepted
/// range.
pub(crate) async fn purchase_default_date(
    conn: &mut PgConnection,
    account_id: Uuid,
    today: NaiveDate,
) -> anyhow::Result<NaiveDate> {
    if let Some(anchor) = opening_anchor(conn, account_id).await? {
        return Ok(anchor.date);
    }
    let oldest = oldest_entry_date(conn, account_id, None).await?;
    let latest = oldest.map_or(today, |date| (date - Duration::days(1)).min(today));
    Ok(latest.max(min_supported_date(today) + Duration::days(1)))
}

fn is_refused(date: Option<NaiveDate>, oldest: Option<NaiveDate>) -> bool {
    matches!((date, oldest), (Some(date), Some(oldest)) if date >= oldest)
}

/// Sets the current balance of a manual account (Sure's
/// `Account::CurrentBalanceManager#set_current_balance` for a manual account).
pub async fn set_manual_current_balance(
    conn: &mut PgConnection,
    account: &Account,
    balance: Decimal,
    today: NaiveDate,
    now: NaiveDateTime,
) -> anyhow::Result<Outcome> {
    let cached = lock_account(conn, account.id).await?;

    // Cash without reconciliations is tracked through transactions: move the opening balance by the
    // change, so the ledger still explains the new balance and no reconciliation resets it.
    // Everything else is tracked by reconciliations: today's balance is recorded as one.
    let outcome = if is_cash(account.kind) && !has_reconciliation(conn, account.id).await? {
        let opening = opening_anchor(conn, account.id)
            .await?
            .map_or(Decimal::ZERO, |anchor| anchor.amount);
        let mut outcome = set_opening_balance(
            conn,
            account,
            opening + (balance - cached),
            None,
            today,
            now,
        )
        .await?;
        outcome.changes_made = true;
        outcome
    } else {
        reconcile_on(conn, account, balance, today, now).await?
    };

    // A refused opening balance writes nothing, the cached balance included.
    if outcome.error.is_some() {
        return Ok(outcome);
    }

    sqlx::query("UPDATE accounts SET balance = $2, updated_at = $3 WHERE id = $1")
        .bind(account.id)
        .bind(balance)
        .bind(now)
        .execute(&mut *conn)
        .await?;
    Ok(outcome)
}

pub(crate) fn is_cash(kind: AccountableType) -> bool {
    matches!(
        kind,
        AccountableType::Depository | AccountableType::CreditCard
    )
}

/// Sure's `Valuation::Name#recon_name`.
pub(crate) fn reconciliation_name(kind: AccountableType) -> &'static str {
    match kind {
        AccountableType::Property
        | AccountableType::Investment
        | AccountableType::Vehicle
        | AccountableType::OtherAsset => "Manual value update",
        AccountableType::Loan => "Manual principal update",
        _ => "Manual balance update",
    }
}

/// Sure's `Account::OpeningBalanceManager#default_date`: the day before the oldest other entry, or two
/// years back, whichever is earlier.
fn default_date(oldest: Option<NaiveDate>, today: NaiveDate) -> NaiveDate {
    let two_years_back = service::default_opening_date(today);
    oldest.map_or(two_years_back, |oldest| {
        (oldest - Duration::days(1)).min(two_years_back)
    })
}

/// Records `balance` as a reconciliation dated `date`, reusing any valuation already on that day
/// (Sure's `ReconciliationManager#reconcile_balance`).
pub(crate) async fn reconcile_on(
    conn: &mut PgConnection,
    account: &Account,
    balance: Decimal,
    date: NaiveDate,
    now: NaiveDateTime,
) -> anyhow::Result<Outcome> {
    let existing: Option<(Uuid, String)> = sqlx::query_as(
        "SELECT e.id, v.kind FROM entries e JOIN valuations v ON v.id = e.entryable_id \
          WHERE e.account_id = $1 AND e.entryable_type = 'Valuation' AND e.date = $2 LIMIT 1",
    )
    .bind(account.id)
    .bind(date)
    .fetch_optional(&mut *conn)
    .await?;

    let written = match existing {
        Some((entry_id, kind)) => {
            // A reconciliation takes the default name again; other valuation kinds keep theirs.
            let name = (kind == "reconciliation").then(|| reconciliation_name(account.kind));
            update_entry(conn, entry_id, balance, date, name, now).await?;
            Written {
                entry_id,
                date,
                created: false,
            }
        }
        None => {
            let name = reconciliation_name(account.kind);
            let entry_id =
                insert_valuation(conn, account, "reconciliation", name, balance, date, now).await?;
            Written {
                entry_id,
                date,
                created: true,
            }
        }
    };

    Ok(Outcome {
        changes_made: true,
        error: None,
        written: Some(written),
    })
}

/// Row-locks the account for the rest of the transaction and returns its cached balance. Sure
/// serialises balance writes per account the same way.
pub(crate) async fn lock_account(
    conn: &mut PgConnection,
    account_id: Uuid,
) -> anyhow::Result<Decimal> {
    let balance: Decimal =
        sqlx::query_scalar("SELECT balance FROM accounts WHERE id = $1 FOR UPDATE")
            .bind(account_id)
            .fetch_one(&mut *conn)
            .await?;
    Ok(balance)
}

async fn has_reconciliation(conn: &mut PgConnection, account_id: Uuid) -> anyhow::Result<bool> {
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM entries e JOIN valuations v ON v.id = e.entryable_id \
          WHERE e.account_id = $1 AND e.entryable_type = 'Valuation' AND v.kind = 'reconciliation'",
    )
    .bind(account_id)
    .fetch_one(&mut *conn)
    .await?;
    Ok(count > 0)
}

pub(crate) struct Anchor {
    pub(crate) entry_id: Uuid,
    pub(crate) amount: Decimal,
    pub(crate) date: NaiveDate,
}

pub(crate) async fn opening_anchor(
    conn: &mut PgConnection,
    account_id: Uuid,
) -> anyhow::Result<Option<Anchor>> {
    let row: Option<(Uuid, Decimal, NaiveDate)> = sqlx::query_as(
        "SELECT e.id, e.amount, e.date FROM valuations v \
           JOIN entries e ON e.entryable_id = v.id AND e.entryable_type = 'Valuation' \
          WHERE e.account_id = $1 AND v.kind = 'opening_anchor' LIMIT 1",
    )
    .bind(account_id)
    .fetch_optional(&mut *conn)
    .await?;
    Ok(row.map(|(entry_id, amount, date)| Anchor {
        entry_id,
        amount,
        date,
    }))
}

/// The oldest entry date of the account, leaving out `except` (the opening anchor, when there is one).
pub(crate) async fn oldest_entry_date(
    conn: &mut PgConnection,
    account_id: Uuid,
    except: Option<Uuid>,
) -> anyhow::Result<Option<NaiveDate>> {
    let oldest: Option<NaiveDate> = sqlx::query_scalar(
        "SELECT MIN(date) FROM entries WHERE account_id = $1 AND id IS DISTINCT FROM $2",
    )
    .bind(account_id)
    .bind(except)
    .fetch_one(&mut *conn)
    .await?;
    Ok(oldest)
}

async fn update_entry(
    conn: &mut PgConnection,
    entry_id: Uuid,
    amount: Decimal,
    date: NaiveDate,
    name: Option<&str>,
    now: NaiveDateTime,
) -> anyhow::Result<()> {
    sqlx::query("UPDATE entries SET amount = $2, date = $3, name = COALESCE($4::text, name), updated_at = $5 WHERE id = $1")
        .bind(entry_id)
        .bind(amount)
        .bind(date)
        .bind(name)
        .bind(now)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// Writes a valuation of `kind` and the entry that carries it, returning the entry id.
pub(crate) async fn insert_valuation(
    conn: &mut PgConnection,
    account: &Account,
    kind: &str,
    name: &str,
    amount: Decimal,
    date: NaiveDate,
    now: NaiveDateTime,
) -> anyhow::Result<Uuid> {
    let valuation_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO valuations (id, kind, created_at, updated_at) VALUES ($1, $2, $3, $3)",
    )
    .bind(valuation_id)
    .bind(kind)
    .bind(now)
    .execute(&mut *conn)
    .await?;

    let entry_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO entries (id, account_id, amount, currency, date, name, entryable_type, \
             entryable_id, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, 'Valuation', $7, $8, $8)",
    )
    .bind(entry_id)
    .bind(account.id)
    .bind(amount)
    .bind(&account.currency)
    .bind(date)
    .bind(name)
    .bind(valuation_id)
    .bind(now)
    .execute(&mut *conn)
    .await?;
    Ok(entry_id)
}

#[cfg(test)]
mod tests {
    use chrono::{Duration, NaiveDate};
    use kernel::models::AccountableType;
    use kernel::test_support::{self, TestDb};
    use rust_decimal::Decimal;
    use uuid::Uuid;

    use super::{Account, opening_date_error, set_manual_current_balance, set_opening_balance};

    /// A fixed "today", so every default date below is exact.
    fn today() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 12, 8).unwrap()
    }

    fn now() -> chrono::NaiveDateTime {
        today().and_hms_opt(12, 0, 0).unwrap()
    }

    async fn db() -> TestDb {
        let db = test_support::test_db().await;
        test_support::fixtures(&db).await.unwrap();
        db
    }

    /// A new, empty account of `kind` with a cached balance of `balance`, in the fixture family.
    async fn account(db: &TestDb, kind: AccountableType, balance: Decimal) -> Account {
        let id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO accounts (id, family_id, accountable_type, name, currency, balance, \
                 cash_balance, status, created_at, updated_at) \
             VALUES ($1, $2, $3, 'Test', 'USD', $4, $4, 'active', now(), now())",
        )
        .bind(id)
        .bind(test_support::identify("dylan_family"))
        .bind(kind.as_str())
        .bind(balance)
        .execute(&**db)
        .await
        .unwrap();
        Account {
            id,
            currency: "USD".to_string(),
            kind,
        }
    }

    /// Writes a valuation entry of `kind` named `name`, dated `date`.
    async fn valuation(
        db: &TestDb,
        account: &Account,
        kind: &str,
        name: &str,
        amount: Decimal,
        date: NaiveDate,
    ) {
        let valuation_id = Uuid::new_v4();
        sqlx::query("INSERT INTO valuations (id, kind, created_at, updated_at) VALUES ($1, $2, now(), now())")
            .bind(valuation_id)
            .bind(kind)
            .execute(&**db)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO entries (id, account_id, amount, currency, date, name, entryable_type, \
                 entryable_id, created_at, updated_at) \
             VALUES ($1, $2, $3, 'USD', $4, $5, 'Valuation', $6, now(), now())",
        )
        .bind(Uuid::new_v4())
        .bind(account.id)
        .bind(amount)
        .bind(date)
        .bind(name)
        .bind(valuation_id)
        .execute(&**db)
        .await
        .unwrap();
    }

    /// Writes an ordinary transaction entry of `amount` dated `date`.
    async fn transaction(db: &TestDb, account: &Account, amount: Decimal, date: NaiveDate) {
        let transaction_id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO transactions (id, created_at, updated_at) VALUES ($1, now(), now())",
        )
        .bind(transaction_id)
        .execute(&**db)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO entries (id, account_id, amount, currency, date, name, entryable_type, \
                 entryable_id, created_at, updated_at) \
             VALUES ($1, $2, $3, 'USD', $4, 'Transaction', 'Transaction', $5, now(), now())",
        )
        .bind(Uuid::new_v4())
        .bind(account.id)
        .bind(amount)
        .bind(date)
        .bind(transaction_id)
        .execute(&**db)
        .await
        .unwrap();
    }

    /// The opening anchor's amount, date and name, when the account has one.
    async fn opening_anchor(
        db: &TestDb,
        account: &Account,
    ) -> Option<(Decimal, NaiveDate, String)> {
        sqlx::query_as(
            "SELECT e.amount, e.date, e.name FROM valuations v \
               JOIN entries e ON e.entryable_id = v.id AND e.entryable_type = 'Valuation' \
              WHERE e.account_id = $1 AND v.kind = 'opening_anchor'",
        )
        .bind(account.id)
        .fetch_optional(&**db)
        .await
        .unwrap()
    }

    async fn entry_count(db: &TestDb, account: &Account) -> i64 {
        sqlx::query_scalar("SELECT COUNT(*) FROM entries WHERE account_id = $1")
            .bind(account.id)
            .fetch_one(&**db)
            .await
            .unwrap()
    }

    async fn reconciliation_count(db: &TestDb, account: &Account) -> i64 {
        sqlx::query_scalar(
            "SELECT COUNT(*) FROM entries e JOIN valuations v ON v.id = e.entryable_id \
              WHERE e.account_id = $1 AND e.entryable_type = 'Valuation' AND v.kind = 'reconciliation'",
        )
        .bind(account.id)
        .fetch_one(&**db)
        .await
        .unwrap()
    }

    async fn cached_balance(db: &TestDb, account: &Account) -> Decimal {
        sqlx::query_scalar("SELECT balance FROM accounts WHERE id = $1")
            .bind(account.id)
            .fetch_one(&**db)
            .await
            .unwrap()
    }

    /// Runs the opening manager in its own transaction.
    async fn opening(
        db: &TestDb,
        account: &Account,
        balance: Decimal,
        date: Option<NaiveDate>,
    ) -> super::Outcome {
        let mut tx = db.begin().await.unwrap();
        let outcome = set_opening_balance(&mut tx, account, balance, date, today(), now())
            .await
            .unwrap();
        tx.commit().await.unwrap();
        outcome
    }

    /// Runs the manual current-balance manager in its own transaction.
    async fn current(db: &TestDb, account: &Account, balance: Decimal) -> super::Outcome {
        let mut tx = db.begin().await.unwrap();
        let outcome = set_manual_current_balance(&mut tx, account, balance, today(), now())
            .await
            .unwrap();
        tx.commit().await.unwrap();
        outcome
    }

    fn years_ago(years: u32) -> NaiveDate {
        today()
            .checked_sub_months(chrono::Months::new(12 * years))
            .unwrap()
    }

    // Opening balance manager, ported from test/models/account/opening_balance_manager_test.rb.

    #[tokio::test]
    async fn when_no_anchor_exists_it_creates_one_named_opening_balance() {
        let db = db().await;
        let acct = account(&db, AccountableType::Depository, Decimal::ZERO).await;
        let date = years_ago(1);

        let outcome = opening(&db, &acct, Decimal::from(1000), Some(date)).await;

        assert!(outcome.error.is_none());
        assert!(outcome.changes_made);
        let (amount, anchor_date, name) = opening_anchor(&db, &acct).await.unwrap();
        assert_eq!(amount, Decimal::from(1000));
        assert_eq!(anchor_date, date);
        assert_eq!(name, "Opening balance");
    }

    #[tokio::test]
    async fn an_existing_anchor_is_updated_in_place() {
        let db = db().await;
        let acct = account(&db, AccountableType::Depository, Decimal::ZERO).await;
        opening(
            &db,
            &acct,
            Decimal::from(1000),
            Some(today() - Duration::days(180)),
        )
        .await;
        let entries_before = entry_count(&db, &acct).await;

        let outcome = opening(
            &db,
            &acct,
            Decimal::from(2000),
            Some(today() - Duration::days(240)),
        )
        .await;

        assert!(outcome.changes_made);
        let (amount, date, _) = opening_anchor(&db, &acct).await.unwrap();
        assert_eq!(amount, Decimal::from(2000));
        assert_eq!(date, today() - Duration::days(240));
        assert_eq!(entry_count(&db, &acct).await, entries_before);
    }

    #[tokio::test]
    async fn an_update_without_a_date_keeps_the_anchor_date() {
        let db = db().await;
        let acct = account(&db, AccountableType::Depository, Decimal::ZERO).await;
        let original = today() - Duration::days(120);
        opening(&db, &acct, Decimal::from(1000), Some(original)).await;

        let outcome = opening(&db, &acct, Decimal::from(2500), None).await;

        assert!(outcome.changes_made);
        let (amount, date, _) = opening_anchor(&db, &acct).await.unwrap();
        assert_eq!(amount, Decimal::from(2500));
        assert_eq!(date, original);
    }

    #[tokio::test]
    async fn a_date_on_or_after_the_oldest_other_entry_is_refused_and_writes_nothing() {
        let db = db().await;
        let acct = account(&db, AccountableType::Depository, Decimal::ZERO).await;
        let oldest = today() - Duration::days(60);
        valuation(
            &db,
            &acct,
            "reconciliation",
            "Manual balance update",
            Decimal::from(100),
            oldest,
        )
        .await;
        let message = "Opening balance date must be before the oldest entry date";

        let on_the_day = opening(&db, &acct, Decimal::from(1000), Some(oldest)).await;
        let after = opening(
            &db,
            &acct,
            Decimal::from(1000),
            Some(oldest + Duration::days(1)),
        )
        .await;

        assert_eq!(on_the_day.error.as_deref(), Some(message));
        assert!(!on_the_day.changes_made);
        assert_eq!(after.error.as_deref(), Some(message));
        assert!(opening_anchor(&db, &acct).await.is_none());
    }

    #[tokio::test]
    async fn repeating_the_same_values_reports_no_change() {
        let db = db().await;
        let acct = account(&db, AccountableType::Depository, Decimal::ZERO).await;
        let date = today() - Duration::days(60);
        opening(&db, &acct, Decimal::from(1000), Some(date)).await;

        let outcome = opening(&db, &acct, Decimal::from(1000), Some(date)).await;

        assert!(outcome.error.is_none());
        assert!(!outcome.changes_made);
    }

    #[tokio::test]
    async fn with_no_other_entries_the_default_date_is_two_years_back() {
        let db = db().await;
        let acct = account(&db, AccountableType::Property, Decimal::ZERO).await;

        opening(&db, &acct, Decimal::from(3000), None).await;

        let (_, date, name) = opening_anchor(&db, &acct).await.unwrap();
        assert_eq!(date, years_ago(2));
        assert_eq!(name, "Original purchase price");
    }

    #[tokio::test]
    async fn the_default_date_is_a_day_before_an_older_entry() {
        let db = db().await;
        let acct = account(&db, AccountableType::Depository, Decimal::ZERO).await;
        valuation(
            &db,
            &acct,
            "reconciliation",
            "Manual balance update",
            Decimal::from(100),
            years_ago(3),
        )
        .await;

        opening(&db, &acct, Decimal::from(5000), None).await;

        let (_, date, _) = opening_anchor(&db, &acct).await.unwrap();
        assert_eq!(date, years_ago(3) - Duration::days(1));
    }

    // Manual-account current balance, ported from test/models/account/current_balance_manager_test.rb.

    #[tokio::test]
    async fn a_manual_account_with_a_reconciliation_appends_one_for_today() {
        let db = db().await;
        let acct = account(&db, AccountableType::Depository, Decimal::from(1200)).await;
        valuation(
            &db,
            &acct,
            "reconciliation",
            "Manual balance update",
            Decimal::from(1200),
            today() - Duration::days(30),
        )
        .await;

        let outcome = current(&db, &acct, Decimal::from(1400)).await;

        assert!(outcome.error.is_none());
        assert!(outcome.changes_made);
        assert_eq!(reconciliation_count(&db, &acct).await, 2);
        let amount: Decimal =
            sqlx::query_scalar("SELECT amount FROM entries WHERE account_id = $1 AND date = $2")
                .bind(acct.id)
                .bind(today())
                .fetch_one(&*db)
                .await
                .unwrap();
        assert_eq!(amount, Decimal::from(1400));
        assert_eq!(cached_balance(&db, &acct).await, Decimal::from(1400));
    }

    #[tokio::test]
    async fn every_non_cash_type_appends_a_reconciliation_for_today() {
        let db = db().await;
        for kind in [
            AccountableType::Property,
            AccountableType::Vehicle,
            AccountableType::OtherAsset,
            AccountableType::OtherLiability,
        ] {
            let acct = account(&db, kind, Decimal::from(1000)).await;
            assert_eq!(reconciliation_count(&db, &acct).await, 0);

            current(&db, &acct, Decimal::from(1400)).await;

            assert_eq!(reconciliation_count(&db, &acct).await, 1, "{kind:?}");
            assert_eq!(
                cached_balance(&db, &acct).await,
                Decimal::from(1400),
                "{kind:?}"
            );
        }
    }

    #[tokio::test]
    async fn a_cash_account_without_reconciliations_adjusts_its_opening_balance_by_the_delta() {
        let db = db().await;
        let acct = account(&db, AccountableType::Depository, Decimal::from(900)).await;
        valuation(
            &db,
            &acct,
            "opening_anchor",
            "Opening balance",
            Decimal::from(1000),
            years_ago(1),
        )
        .await;
        transaction(&db, &acct, Decimal::from(100), today() - Duration::days(10)).await;
        let entries_before = entry_count(&db, &acct).await;

        let outcome = current(&db, &acct, Decimal::from(1000)).await;

        assert!(outcome.changes_made);
        assert_eq!(
            entry_count(&db, &acct).await,
            entries_before,
            "no new entry is appended"
        );
        let (opening, _, _) = opening_anchor(&db, &acct).await.unwrap();
        assert_eq!(opening, Decimal::from(1100));
        assert_eq!(cached_balance(&db, &acct).await, Decimal::from(1000));
    }

    #[tokio::test]
    async fn a_credit_card_adjusts_its_opening_balance_the_other_way() {
        let db = db().await;
        let acct = account(&db, AccountableType::CreditCard, Decimal::from(1100)).await;
        valuation(
            &db,
            &acct,
            "opening_anchor",
            "Opening balance",
            Decimal::from(1000),
            years_ago(1),
        )
        .await;
        transaction(&db, &acct, Decimal::from(100), today() - Duration::days(10)).await;

        current(&db, &acct, Decimal::from(1000)).await;

        let (opening, _, _) = opening_anchor(&db, &acct).await.unwrap();
        assert_eq!(opening, Decimal::from(900));
        assert_eq!(cached_balance(&db, &acct).await, Decimal::from(1000));
    }

    #[tokio::test]
    async fn a_cash_account_with_a_reconciliation_appends_instead_of_adjusting() {
        let db = db().await;
        let acct = account(&db, AccountableType::Depository, Decimal::from(1200)).await;
        valuation(
            &db,
            &acct,
            "reconciliation",
            "Manual balance update",
            Decimal::from(1200),
            today() - Duration::days(30),
        )
        .await;
        let before = reconciliation_count(&db, &acct).await;

        current(&db, &acct, Decimal::from(1400)).await;

        assert_eq!(reconciliation_count(&db, &acct).await, before + 1);
    }

    async fn reconciliation_amount(db: &TestDb, account: &Account) -> Decimal {
        sqlx::query_scalar(
            "SELECT e.amount FROM entries e JOIN valuations v ON v.id = e.entryable_id \
              WHERE e.account_id = $1 AND e.entryable_type = 'Valuation' AND v.kind = 'reconciliation'",
        )
        .bind(account.id)
        .fetch_one(&**db)
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn setting_the_current_balance_twice_on_one_day_updates_todays_reconciliation() {
        let db = db().await;
        let acct = account(&db, AccountableType::Property, Decimal::from(1000)).await;

        current(&db, &acct, Decimal::from(1500)).await;
        current(&db, &acct, Decimal::from(2500)).await;

        assert_eq!(reconciliation_count(&db, &acct).await, 1);
        assert_eq!(reconciliation_amount(&db, &acct).await, Decimal::from(2500));
    }

    fn months_ago(months: u32) -> NaiveDate {
        today()
            .checked_sub_months(chrono::Months::new(months))
            .unwrap()
    }

    #[tokio::test]
    async fn a_later_entry_does_not_move_a_kept_anchor_date() {
        let db = db().await;
        let acct = account(&db, AccountableType::Depository, Decimal::from(1000)).await;
        let original = months_ago(4);
        opening(&db, &acct, Decimal::from(1000), Some(original)).await;
        transaction(&db, &acct, Decimal::from(100), months_ago(2)).await;

        let outcome = opening(&db, &acct, Decimal::ZERO, Some(original)).await;

        assert!(outcome.changes_made);
        let (amount, date, _) = opening_anchor(&db, &acct).await.unwrap();
        assert_eq!(amount, Decimal::ZERO);
        assert_eq!(date, original);
    }

    #[tokio::test]
    async fn older_activity_added_after_a_write_is_checked_on_the_next_write() {
        let db = db().await;
        let acct = account(&db, AccountableType::Depository, Decimal::ZERO).await;
        let oldest = today() - Duration::days(60);
        transaction(&db, &acct, Decimal::from(100), oldest).await;
        let first = opening(
            &db,
            &acct,
            Decimal::from(1000),
            Some(oldest - Duration::days(1)),
        )
        .await;
        assert!(first.changes_made);

        let newly_oldest = oldest - Duration::days(2);
        transaction(&db, &acct, Decimal::from(50), newly_oldest).await;
        let outcome = opening(&db, &acct, Decimal::from(1200), Some(newly_oldest)).await;

        assert!(!outcome.changes_made);
        assert_eq!(
            outcome.error.as_deref(),
            Some("Opening balance date must be before the oldest entry date")
        );
    }

    #[tokio::test]
    async fn a_date_on_or_after_the_oldest_entry_is_reported_without_writing() {
        let db = db().await;
        let acct = account(&db, AccountableType::Depository, Decimal::ZERO).await;
        let oldest = today() - Duration::days(60);
        transaction(&db, &acct, Decimal::from(100), oldest).await;

        let mut tx = db.begin().await.unwrap();
        let no_date = opening_date_error(&mut tx, acct.id, None).await.unwrap();
        let day_before = opening_date_error(&mut tx, acct.id, Some(oldest - Duration::days(1)))
            .await
            .unwrap();
        let same_day = opening_date_error(&mut tx, acct.id, Some(oldest))
            .await
            .unwrap();
        tx.rollback().await.unwrap();

        assert_eq!(no_date, None);
        assert_eq!(day_before, None);
        assert_eq!(
            same_day,
            Some("Opening balance date must be before the oldest entry date")
        );
        assert!(opening_anchor(&db, &acct).await.is_none());
    }

    #[tokio::test]
    async fn the_account_row_is_locked_while_the_opening_balance_is_written() {
        let db = db().await;
        let acct = account(&db, AccountableType::Depository, Decimal::ZERO).await;

        let mut tx = db.begin().await.unwrap();
        set_opening_balance(
            &mut tx,
            &acct,
            Decimal::from(100),
            Some(years_ago(1)),
            today(),
            now(),
        )
        .await
        .unwrap();
        let other: Result<Decimal, sqlx::Error> =
            sqlx::query_scalar("SELECT balance FROM accounts WHERE id = $1 FOR UPDATE NOWAIT")
                .bind(acct.id)
                .fetch_one(&*db)
                .await;
        tx.rollback().await.unwrap();

        let code = other
            .unwrap_err()
            .as_database_error()
            .and_then(|e| e.code().map(|c| c.to_string()));
        assert_eq!(code.as_deref(), Some("55P03"));
    }
}
