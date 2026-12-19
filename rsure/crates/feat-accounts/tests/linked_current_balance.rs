//! Ported from the linked-account tests of `test/models/account/current_balance_manager_test.rb`.
//!
//! Every test sets `BALANCE_REUSE_EXPLAINED_ANCHOR` (Sure stubs `reuse_explained_anchor`), and the
//! tests share one process-wide environment, so they hold one async lock for their whole run.
//!
//! Sure's `travel_to` is replaced by explicit `date` and `now` arguments. Ruby's
//! `ProviderImportAdapter` is not a dependency of this crate, so the transactions it writes are
//! inserted directly, with the same `extra` and timestamps.

use chrono::{Duration, NaiveDate, NaiveDateTime};
use feat_accounts::{
    BalanceAccount, ExplainedAnchor, LinkedOutcome, current_anchor_date, set_linked_current_balance,
};
use kernel::models::AccountableType;
use kernel::test_support::{self, TestDb, identify};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use uuid::Uuid;

const FLAG: &str = "BALANCE_REUSE_EXPLAINED_ANCHOR";
const CHILD: &str = "RSURE_LINKED_BALANCE_CHILD";

/// Runs the calling test in a child process with the reuse flag set to `flag` (`None`: unset), and
/// returns `true` in the parent, which then returns. Returns `false` in the child, which runs the
/// test body.
///
/// The flag is read from the process environment, and changing the environment is `unsafe` in
/// Rust 2024, which this workspace forbids. A child inherits its flag from the spawn, so no test
/// races another for the variable.
fn run_in_child(test: &str, flag: Option<&str>) -> bool {
    if std::env::var_os(CHILD).is_some() {
        return false;
    }
    let mut command = std::process::Command::new(std::env::current_exe().expect("test binary"));
    command
        .args(["--exact", test, "--nocapture"])
        .env(CHILD, "1");
    match flag {
        Some(value) => command.env(FLAG, value),
        None => command.env_remove(FLAG),
    };
    let status = command.status().expect("child test process");
    assert!(status.success(), "{test} failed in its child process");
    true
}

async fn db() -> TestDb {
    let db = test_support::test_db().await;
    test_support::fixtures(&db).await.unwrap();
    db
}

fn today() -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 12, 8).unwrap()
}

fn day(offset: i64) -> NaiveDate {
    today() + Duration::days(offset)
}

fn at(date: NaiveDate, hour: u32, minute: u32) -> NaiveDateTime {
    date.and_hms_opt(hour, minute, 0).unwrap()
}

fn d(text: &str) -> Decimal {
    text.parse().unwrap()
}

/// The fixture depository account, which has no entries and no anchor.
fn connected() -> BalanceAccount {
    BalanceAccount {
        id: identify("connected"),
        currency: "USD".to_string(),
        kind: AccountableType::Depository,
    }
}

fn investment() -> BalanceAccount {
    BalanceAccount {
        id: identify("investment"),
        currency: "USD".to_string(),
        kind: AccountableType::Investment,
    }
}

/// Runs one linked write in its own transaction, committing on success and rolling back otherwise,
/// as Sure's processor does.
async fn set(
    db: &TestDb,
    account: &BalanceAccount,
    balance: &str,
    date: NaiveDate,
    explained: ExplainedAnchor,
    now: NaiveDateTime,
) -> LinkedOutcome {
    let mut tx = db.begin().await.unwrap();
    let outcome = set_linked_current_balance(&mut tx, account, d(balance), date, explained, now)
        .await
        .unwrap();
    if outcome.success {
        tx.commit().await.unwrap();
    } else {
        tx.rollback().await.unwrap();
    }
    outcome
}

/// `set` with the default of Sure's `reuse_explained_anchor: true`.
async fn set_reuse(
    db: &TestDb,
    account: &BalanceAccount,
    balance: &str,
    date: NaiveDate,
    now: NaiveDateTime,
) -> LinkedOutcome {
    set(db, account, balance, date, ExplainedAnchor::Reuse, now).await
}

/// A transaction entry of `amount` dated `date`, written at `written`.
#[allow(clippy::too_many_arguments)]
async fn flow(
    db: &TestDb,
    account_id: Uuid,
    amount: &str,
    currency: &str,
    date: NaiveDate,
    written: NaiveDateTime,
    parent: Option<Uuid>,
    extra: Option<Value>,
) -> Uuid {
    let transaction_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO transactions (id, extra, created_at, updated_at) VALUES ($1, $2, $3, $3)",
    )
    .bind(transaction_id)
    .bind(extra.unwrap_or_else(|| json!({})))
    .bind(written)
    .execute(&**db)
    .await
    .unwrap();
    let entry_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO entries (id, account_id, amount, currency, date, name, entryable_type, \
             entryable_id, parent_entry_id, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, 'Flow', 'Transaction', $6, $7, $8, $8)",
    )
    .bind(entry_id)
    .bind(account_id)
    .bind(d(amount))
    .bind(currency)
    .bind(date)
    .bind(transaction_id)
    .bind(parent)
    .bind(written)
    .execute(&**db)
    .await
    .unwrap();
    entry_id
}

/// A `current_anchor` valuation written directly, as a duplicate or a legacy row would be.
async fn anchor_row(
    db: &TestDb,
    account_id: Uuid,
    amount: &str,
    date: NaiveDate,
    written: NaiveDateTime,
) -> Uuid {
    let valuation_id = Uuid::new_v4();
    sqlx::query("INSERT INTO valuations (id, kind, created_at, updated_at) VALUES ($1, 'current_anchor', $2, $2)")
        .bind(valuation_id)
        .bind(written)
        .execute(&**db)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO entries (id, account_id, amount, currency, date, name, entryable_type, \
             entryable_id, created_at, updated_at) \
         VALUES ($1, $2, $3, 'USD', $4, 'Current balance', 'Valuation', $5, $6, $6)",
    )
    .bind(Uuid::new_v4())
    .bind(account_id)
    .bind(d(amount))
    .bind(date)
    .bind(valuation_id)
    .bind(written)
    .execute(&**db)
    .await
    .unwrap();
    valuation_id
}

/// The account's current anchor: valuation id, amount, date, entry currency and name.
#[derive(Debug)]
struct Anchor {
    valuation_id: Uuid,
    amount: Decimal,
    date: NaiveDate,
    currency: Option<String>,
    name: String,
}

async fn current_anchor(db: &TestDb, account_id: Uuid) -> Option<Anchor> {
    let row: Option<(Uuid, Decimal, NaiveDate, Option<String>, String)> = sqlx::query_as(
        "SELECT v.id, e.amount, e.date, e.currency, e.name FROM valuations v \
           JOIN entries e ON e.entryable_id = v.id AND e.entryable_type = 'Valuation' \
          WHERE e.account_id = $1 AND v.kind = 'current_anchor' ORDER BY e.created_at DESC LIMIT 1",
    )
    .bind(account_id)
    .fetch_optional(&**db)
    .await
    .unwrap();
    row.map(|(valuation_id, amount, date, currency, name)| Anchor {
        valuation_id,
        amount,
        date,
        currency,
        name,
    })
}

async fn current_anchor_count(db: &TestDb, account_id: Uuid) -> i64 {
    count_kind(db, account_id, "current_anchor").await
}

async fn reconciliation_count(db: &TestDb, account_id: Uuid) -> i64 {
    count_kind(db, account_id, "reconciliation").await
}

async fn count_kind(db: &TestDb, account_id: Uuid, kind: &str) -> i64 {
    sqlx::query_scalar(
        "SELECT COUNT(*) FROM valuations v \
           JOIN entries e ON e.entryable_id = v.id AND e.entryable_type = 'Valuation' \
          WHERE e.account_id = $1 AND v.kind = $2",
    )
    .bind(account_id)
    .bind(kind)
    .fetch_one(&**db)
    .await
    .unwrap()
}

async fn valuation_count(db: &TestDb, account_id: Uuid) -> i64 {
    sqlx::query_scalar(
        "SELECT COUNT(*) FROM entries WHERE account_id = $1 AND entryable_type = 'Valuation'",
    )
    .bind(account_id)
    .fetch_one(&**db)
    .await
    .unwrap()
}

async fn entry_count(db: &TestDb, account_id: Uuid) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM entries WHERE account_id = $1")
        .bind(account_id)
        .fetch_one(&**db)
        .await
        .unwrap()
}

/// A valuation's kind, amount, date and entry name, read by valuation id.
async fn valuation(db: &TestDb, valuation_id: Uuid) -> (String, Decimal, NaiveDate, String) {
    sqlx::query_as(
        "SELECT v.kind, e.amount, e.date, e.name FROM valuations v \
           JOIN entries e ON e.entryable_id = v.id AND e.entryable_type = 'Valuation' \
          WHERE v.id = $1",
    )
    .bind(valuation_id)
    .fetch_one(&**db)
    .await
    .unwrap()
}

async fn cached_balance(db: &TestDb, account_id: Uuid) -> Decimal {
    sqlx::query_scalar("SELECT balance FROM accounts WHERE id = $1")
        .bind(account_id)
        .fetch_one(&**db)
        .await
        .unwrap()
}

async fn set_currency(db: &TestDb, account_id: Uuid, currency: &str) {
    sqlx::query("UPDATE accounts SET currency = $2 WHERE id = $1")
        .bind(account_id)
        .bind(currency)
        .execute(&**db)
        .await
        .unwrap();
}

#[tokio::test]
async fn when_no_existing_anchor_for_linked_account_creates_new_anchor() {
    if run_in_child(
        "when_no_existing_anchor_for_linked_account_creates_new_anchor",
        Some("1"),
    ) {
        return;
    }
    let db = db().await;
    let account = connected();
    let before = entry_count(&db, account.id).await;
    let valuations_before = valuation_count(&db, account.id).await;

    let outcome = set_reuse(&db, &account, "1000", today(), at(today(), 12, 0)).await;

    assert!(outcome.success);
    assert!(outcome.changes_made);
    assert_eq!(None, outcome.error);
    assert_eq!(before + 1, entry_count(&db, account.id).await);
    assert_eq!(
        valuations_before + 1,
        valuation_count(&db, account.id).await
    );

    let anchor = current_anchor(&db, account.id).await.expect("anchor");
    assert_eq!(d("1000"), anchor.amount);
    assert_eq!(today(), anchor.date);
    assert_eq!(
        "Current balance", anchor.name,
        "Depository type returns \"Current balance\""
    );
    assert_eq!(d("1000"), cached_balance(&db, account.id).await);
    let mut conn = db.acquire().await.unwrap();
    assert_eq!(
        Some(today()),
        current_anchor_date(&mut conn, account.id).await.unwrap()
    );
}

#[tokio::test]
async fn anchors_a_linked_account_balance_on_the_date_it_is_given() {
    if run_in_child(
        "anchors_a_linked_account_balance_on_the_date_it_is_given",
        Some("1"),
    ) {
        return;
    }
    let db = db().await;
    let account = connected();
    let statement_date = day(-1);

    let outcome = set_reuse(&db, &account, "1000", statement_date, at(today(), 12, 0)).await;
    assert!(outcome.success);

    let anchor = current_anchor(&db, account.id).await.expect("anchor");
    assert_eq!(statement_date, anchor.date);
    assert_eq!(d("1000"), anchor.amount);
}

#[tokio::test]
async fn a_statement_older_than_the_anchor_is_recorded_on_its_own_date() {
    if run_in_child(
        "a_statement_older_than_the_anchor_is_recorded_on_its_own_date",
        Some("1"),
    ) {
        return;
    }
    let db = db().await;
    let account = connected();
    set_reuse(&db, &account, "2000", today(), at(today(), 12, 0)).await;
    let anchor_id = current_anchor(&db, account.id).await.unwrap().valuation_id;

    let outcome = set_reuse(&db, &account, "1000", day(-1), at(today(), 13, 0)).await;

    assert!(outcome.success);
    assert!(outcome.historical);
    let anchor = current_anchor(&db, account.id).await.expect("anchor");
    assert_eq!(
        anchor_id, anchor.valuation_id,
        "the newer anchor must survive"
    );
    assert_eq!(today(), anchor.date);
    assert_eq!(d("2000"), anchor.amount);
    assert_eq!(
        d("2000"),
        cached_balance(&db, account.id).await,
        "the cached balance must not go backwards"
    );
    assert_eq!(
        Some(d("1000")),
        sqlx::query_scalar::<_, Decimal>(
            "SELECT e.amount FROM entries e WHERE e.account_id = $1 AND e.entryable_type = 'Valuation' AND e.date = $2",
        )
        .bind(account.id)
        .bind(day(-1))
        .fetch_optional(&*db)
        .await
        .unwrap(),
        "the older statement is kept where it belongs"
    );
}

#[tokio::test]
async fn a_repeated_statement_date_updates_the_anchor_in_place() {
    if run_in_child(
        "a_repeated_statement_date_updates_the_anchor_in_place",
        Some("1"),
    ) {
        return;
    }
    let db = db().await;
    let account = connected();
    let statement_date = day(-1);
    set_reuse(&db, &account, "1000", statement_date, at(today(), 12, 0)).await;
    let valuations = valuation_count(&db, account.id).await;

    set_reuse(&db, &account, "1500", statement_date, at(day(1), 12, 0)).await;

    assert_eq!(valuations, valuation_count(&db, account.id).await);
    assert_eq!(1, current_anchor_count(&db, account.id).await);
    let anchor = current_anchor(&db, account.id).await.expect("anchor");
    assert_eq!(statement_date, anchor.date);
    assert_eq!(d("1500"), anchor.amount);
}

/// Writes a day-one anchor of 1000, then a 400 transaction posted after it, dated day one. Returns
/// the anchor's valuation id.
async fn stale_anchor_with_a_flow(db: &TestDb, account: &BalanceAccount) -> Uuid {
    set_reuse(db, account, "1000", today(), at(today(), 12, 0)).await;
    let anchor_id = current_anchor(db, account.id).await.unwrap().valuation_id;
    flow(
        db,
        account.id,
        "400",
        "USD",
        today(),
        at(today(), 13, 0),
        None,
        None,
    )
    .await;
    anchor_id
}

#[tokio::test]
async fn moves_a_stale_anchor_forward_when_the_imported_ledger_explains_the_balance_change() {
    if run_in_child(
        "moves_a_stale_anchor_forward_when_the_imported_ledger_explains_the_balance_change",
        Some("1"),
    ) {
        return;
    }
    let db = db().await;
    let account = connected();
    let stale_id = stale_anchor_with_a_flow(&db, &account).await;
    let entries = entry_count(&db, account.id).await;
    let valuations = valuation_count(&db, account.id).await;

    let outcome = set_reuse(&db, &account, "600", day(1), at(day(1), 12, 0)).await;

    assert!(outcome.success);
    assert_eq!(
        entries,
        entry_count(&db, account.id).await,
        "the anchor moves in place"
    );
    assert_eq!(valuations, valuation_count(&db, account.id).await);
    let (kind, amount, date, _) = valuation(&db, stale_id).await;
    assert_eq!("current_anchor", kind);
    assert_eq!(d("600"), amount);
    assert_eq!(day(1), date);
    assert_eq!(1, current_anchor_count(&db, account.id).await);
    assert_eq!(0, reconciliation_count(&db, account.id).await);
}

#[tokio::test]
async fn preserves_a_stale_anchor_as_a_waypoint_when_the_explained_anchor_reuse_flag_is_off() {
    if run_in_child(
        "preserves_a_stale_anchor_as_a_waypoint_when_the_explained_anchor_reuse_flag_is_off",
        None,
    ) {
        return;
    }
    let db = db().await;
    let account = connected();
    let stale_id = stale_anchor_with_a_flow(&db, &account).await;

    let outcome = set_reuse(&db, &account, "600", day(1), at(day(1), 12, 0)).await;

    assert!(outcome.success);
    let (kind, amount, date, name) = valuation(&db, stale_id).await;
    assert_eq!("reconciliation", kind);
    assert_eq!(d("1000"), amount);
    assert_eq!(today(), date);
    assert_eq!("Manual balance update", name);
    assert_eq!(1, current_anchor_count(&db, account.id).await);
    let anchor = current_anchor(&db, account.id).await.expect("anchor");
    assert_eq!(d("600"), anchor.amount);
    assert_eq!(day(1), anchor.date);
}

#[tokio::test]
async fn records_a_partial_import_reading_without_reusing_an_explained_anchor() {
    if run_in_child(
        "records_a_partial_import_reading_without_reusing_an_explained_anchor",
        Some("1"),
    ) {
        return;
    }
    let db = db().await;
    let account = connected();
    let stale_id = stale_anchor_with_a_flow(&db, &account).await;

    let outcome = set(
        &db,
        &account,
        "600",
        day(1),
        ExplainedAnchor::Preserve,
        at(day(1), 12, 0),
    )
    .await;

    assert!(outcome.success);
    let (kind, amount, date, _) = valuation(&db, stale_id).await;
    assert_eq!("reconciliation", kind);
    assert_eq!(d("1000"), amount);
    assert_eq!(today(), date);
    assert_eq!(1, current_anchor_count(&db, account.id).await);
    let anchor = current_anchor(&db, account.id).await.expect("anchor");
    assert_eq!(d("600"), anchor.amount);
    assert_eq!(day(1), anchor.date);
}

// An anchor moved forward in place carries the flows dated on its new date inside its own amount.
// Re-summing that date on the next sync counts them twice and freezes a mid-day reading as a
// waypoint.
#[tokio::test]
async fn an_anchor_already_moved_forward_in_place_is_not_double_counted_on_the_next_sync() {
    if run_in_child(
        "an_anchor_already_moved_forward_in_place_is_not_double_counted_on_the_next_sync",
        Some("1"),
    ) {
        return;
    }
    let db = db().await;
    let account = connected();
    let (day_one, day_two, day_three) = (day(0), day(1), day(2));

    // Day one, 02:22: the provider reports 1000 and nothing has posted yet.
    assert!(
        set_reuse(&db, &account, "1000", day_one, at(day_one, 2, 22))
            .await
            .success
    );
    let anchor_id = current_anchor(&db, account.id).await.unwrap().valuation_id;

    // Day two, 02:22: yesterday's 400 arrives. The ledger explains 1000 -> 600.
    flow(
        &db,
        account.id,
        "400",
        "USD",
        day_one,
        at(day_two, 2, 22),
        None,
        None,
    )
    .await;
    assert!(
        set_reuse(&db, &account, "600", day_two, at(day_two, 2, 22))
            .await
            .success
    );
    assert_eq!("current_anchor", valuation(&db, anchor_id).await.0);
    assert_eq!(day_two, valuation(&db, anchor_id).await.2);

    // Day two, 14:00: 100 posts, dated day two, and the reading drops to 500.
    flow(
        &db,
        account.id,
        "100",
        "USD",
        day_two,
        at(day_two, 14, 0),
        None,
        None,
    )
    .await;
    assert!(
        set_reuse(&db, &account, "500", day_two, at(day_two, 14, 0))
            .await
            .success
    );
    let (_, amount, date, _) = valuation(&db, anchor_id).await;
    assert_eq!(d("500"), amount);
    assert_eq!(day_two, date);

    // Day three, 02:22: a further 50 dated day two. Only it is outside the anchor's 500.
    flow(
        &db,
        account.id,
        "50",
        "USD",
        day_two,
        at(day_three, 2, 22),
        None,
        None,
    )
    .await;
    assert!(
        set_reuse(&db, &account, "450", day_three, at(day_three, 2, 22))
            .await
            .success
    );

    let (kind, amount, date, _) = valuation(&db, anchor_id).await;
    assert_eq!(
        "current_anchor", kind,
        "an explained move must not freeze a waypoint"
    );
    assert_eq!(0, reconciliation_count(&db, account.id).await);
    assert_eq!(1, current_anchor_count(&db, account.id).await);
    assert_eq!(day_three, date);
    assert_eq!(d("450"), amount);
}

// A split replaces a transaction already inside the anchor with child rows created afterwards. The
// children take the parent's write time, so an unchanged reading does not look unexplained.
#[tokio::test]
async fn a_split_of_a_transaction_already_inside_the_anchor_does_not_make_an_unchanged_reading_look_unexplained()
 {
    if run_in_child(
        "a_split_of_a_transaction_already_inside_the_anchor_does_not_make_an_unchanged_reading_look_unexplained",
        Some("1"),
    ) {
        return;
    }
    let db = db().await;
    let account = connected();
    let parent = flow(
        &db,
        account.id,
        "25",
        "USD",
        today(),
        at(today(), 10, 0),
        None,
        None,
    )
    .await;
    assert!(
        set_reuse(&db, &account, "100", today(), at(today(), 10, 30))
            .await
            .success
    );
    let anchor_id = current_anchor(&db, account.id).await.unwrap().valuation_id;

    flow(
        &db,
        account.id,
        "10",
        "USD",
        today(),
        at(day(1), 10, 0),
        Some(parent),
        None,
    )
    .await;
    flow(
        &db,
        account.id,
        "15",
        "USD",
        today(),
        at(day(1), 10, 0),
        Some(parent),
        None,
    )
    .await;

    let outcome = set_reuse(&db, &account, "100", day(1), at(day(1), 10, 0)).await;

    assert!(outcome.success);
    let (kind, amount, date, _) = valuation(&db, anchor_id).await;
    assert_eq!("current_anchor", kind);
    assert_eq!(d("100"), amount);
    assert_eq!(day(1), date);
    assert_eq!(0, reconciliation_count(&db, account.id).await);
    assert_eq!(1, current_anchor_count(&db, account.id).await);
}

// Two anchor rows on the same date: the newer one wins. Read through its effect: writing the newer
// one's amount on the same day changes nothing.
#[tokio::test]
async fn current_anchor_lookup_resolves_a_same_date_duplicate_to_the_newest_row() {
    if run_in_child(
        "current_anchor_lookup_resolves_a_same_date_duplicate_to_the_newest_row",
        Some("1"),
    ) {
        return;
    }
    let db = db().await;
    let account = connected();
    anchor_row(&db, account.id, "100", today(), at(today(), 10, 0)).await;
    anchor_row(&db, account.id, "9999", today(), at(today(), 10, 1)).await;
    assert_eq!(2, current_anchor_count(&db, account.id).await);

    let outcome = set_reuse(&db, &account, "9999", today(), at(today(), 11, 0)).await;

    assert!(outcome.success);
    assert!(
        !outcome.changes_made,
        "with two anchors tied on date the newest row (9999) must win"
    );
}

#[tokio::test]
async fn preserves_a_stale_anchor_when_the_explaining_window_mixes_currencies() {
    if run_in_child(
        "preserves_a_stale_anchor_when_the_explaining_window_mixes_currencies",
        Some("1"),
    ) {
        return;
    }
    let db = db().await;
    let account = connected();
    set_reuse(&db, &account, "1000", today(), at(today(), 12, 0)).await;
    let stale_id = current_anchor(&db, account.id).await.unwrap().valuation_id;
    flow(
        &db,
        account.id,
        "400",
        "EUR",
        today(),
        at(today(), 13, 0),
        None,
        None,
    )
    .await;

    assert!(
        set_reuse(&db, &account, "600", day(1), at(day(1), 12, 0))
            .await
            .success
    );

    assert_eq!("reconciliation", valuation(&db, stale_id).await.0);
    assert_eq!(1, current_anchor_count(&db, account.id).await);
}

// The anchor's own entry is in the old currency. Rotating is the only path that replaces it with a
// reading in the account's current currency.
#[tokio::test]
async fn preserves_a_stale_anchor_whose_own_currency_no_longer_matches_the_account() {
    if run_in_child(
        "preserves_a_stale_anchor_whose_own_currency_no_longer_matches_the_account",
        Some("1"),
    ) {
        return;
    }
    let db = db().await;
    let account = connected();
    set_reuse(&db, &account, "1000", today(), at(today(), 12, 0)).await;
    let stale = current_anchor(&db, account.id).await.unwrap();
    assert_eq!(Some("USD".to_string()), stale.currency);

    set_currency(&db, account.id, "EUR").await;
    let eur = BalanceAccount {
        currency: "EUR".to_string(),
        ..connected()
    };
    assert!(
        set_reuse(&db, &eur, "1000", day(1), at(day(1), 12, 0))
            .await
            .success
    );

    assert_eq!("reconciliation", valuation(&db, stale.valuation_id).await.0);
    assert_eq!(1, current_anchor_count(&db, account.id).await);
    let fresh = current_anchor(&db, account.id).await.expect("anchor");
    assert_eq!(Some("EUR".to_string()), fresh.currency);
    assert_eq!(day(1), fresh.date);
}

#[tokio::test]
async fn preserves_a_stale_currency_anchor_even_when_every_flow_matches_the_new_currency() {
    if run_in_child(
        "preserves_a_stale_currency_anchor_even_when_every_flow_matches_the_new_currency",
        Some("1"),
    ) {
        return;
    }
    let db = db().await;
    let account = connected();
    set_reuse(&db, &account, "1000", today(), at(today(), 12, 0)).await;
    let stale_id = current_anchor(&db, account.id).await.unwrap().valuation_id;

    set_currency(&db, account.id, "EUR").await;
    let eur = BalanceAccount {
        currency: "EUR".to_string(),
        ..connected()
    };
    flow(
        &db,
        account.id,
        "20",
        "EUR",
        day(1),
        at(day(1), 11, 0),
        None,
        None,
    )
    .await;

    // 1000 - 20 == 980 satisfies the ledger identity numerically, but the 1000 is USD.
    assert!(
        set_reuse(&db, &eur, "980", day(1), at(day(1), 12, 0))
            .await
            .success
    );

    assert_eq!("reconciliation", valuation(&db, stale_id).await.0);
    assert_eq!(1, current_anchor_count(&db, account.id).await);
    assert_eq!(
        Some("EUR".to_string()),
        current_anchor(&db, account.id).await.unwrap().currency
    );
}

#[tokio::test]
async fn does_not_move_a_stale_anchor_forward_on_an_investment_account() {
    if run_in_child(
        "does_not_move_a_stale_anchor_forward_on_an_investment_account",
        Some("1"),
    ) {
        return;
    }
    let db = db().await;
    let account = investment();
    set_reuse(&db, &account, "1000", today(), at(today(), 12, 0)).await;
    let stale_id = current_anchor(&db, account.id).await.unwrap().valuation_id;
    flow(
        &db,
        account.id,
        "400",
        "USD",
        today(),
        at(today(), 13, 0),
        None,
        None,
    )
    .await;

    assert!(
        set_reuse(&db, &account, "600", day(1), at(day(1), 12, 0))
            .await
            .success
    );

    assert_eq!("reconciliation", valuation(&db, stale_id).await.0);
    assert_eq!(1, current_anchor_count(&db, account.id).await);
}

/// A BHD account with a day-one anchor of 1000 and no flows.
async fn bhd_with_anchor(db: &TestDb) -> (BalanceAccount, Uuid) {
    set_currency(db, connected().id, "BHD").await;
    let account = BalanceAccount {
        currency: "BHD".to_string(),
        ..connected()
    };
    assert!(
        set_reuse(db, &account, "1000", today(), at(today(), 12, 0))
            .await
            .success
    );
    let stale_id = current_anchor(db, account.id).await.unwrap().valuation_id;
    (account, stale_id)
}

// The tolerance is the currency's minor unit (BHD: 0.001), not a fixed 0.01.
#[tokio::test]
async fn moves_a_stale_anchor_forward_when_it_is_off_by_exactly_one_bhd_minor_unit() {
    if run_in_child(
        "moves_a_stale_anchor_forward_when_it_is_off_by_exactly_one_bhd_minor_unit",
        Some("1"),
    ) {
        return;
    }
    let db = db().await;
    let (account, stale_id) = bhd_with_anchor(&db).await;
    let entries = entry_count(&db, account.id).await;

    assert!(
        set_reuse(&db, &account, "999.999", day(1), at(day(1), 12, 0))
            .await
            .success
    );

    assert_eq!(entries, entry_count(&db, account.id).await);
    let (kind, amount, _, _) = valuation(&db, stale_id).await;
    assert_eq!("current_anchor", kind);
    assert_eq!(d("999.999"), amount);
    assert_eq!(1, current_anchor_count(&db, account.id).await);
    assert_eq!(0, reconciliation_count(&db, account.id).await);
}

#[tokio::test]
async fn preserves_a_stale_anchor_when_it_is_off_by_just_beyond_one_bhd_minor_unit() {
    if run_in_child(
        "preserves_a_stale_anchor_when_it_is_off_by_just_beyond_one_bhd_minor_unit",
        Some("1"),
    ) {
        return;
    }
    let db = db().await;
    let (account, stale_id) = bhd_with_anchor(&db).await;
    let entries = entry_count(&db, account.id).await;
    let valuations = valuation_count(&db, account.id).await;

    assert!(
        set_reuse(&db, &account, "999.998", day(1), at(day(1), 12, 0))
            .await
            .success
    );

    assert_eq!(entries + 1, entry_count(&db, account.id).await);
    assert_eq!(valuations + 1, valuation_count(&db, account.id).await);
    assert_eq!("reconciliation", valuation(&db, stale_id).await.0);
    assert_eq!(1, current_anchor_count(&db, account.id).await);
}

/// A JPY account with a day-one anchor of 1000 and no flows.
async fn jpy_with_anchor(db: &TestDb) -> (BalanceAccount, Uuid) {
    set_currency(db, connected().id, "JPY").await;
    let account = BalanceAccount {
        currency: "JPY".to_string(),
        ..connected()
    };
    assert!(
        set_reuse(db, &account, "1000", today(), at(today(), 12, 0))
            .await
            .success
    );
    let stale_id = current_anchor(db, account.id).await.unwrap().valuation_id;
    (account, stale_id)
}

#[tokio::test]
async fn moves_a_stale_anchor_forward_when_it_is_off_by_exactly_one_jpy_minor_unit() {
    if run_in_child(
        "moves_a_stale_anchor_forward_when_it_is_off_by_exactly_one_jpy_minor_unit",
        Some("1"),
    ) {
        return;
    }
    let db = db().await;
    let (account, stale_id) = jpy_with_anchor(&db).await;
    let entries = entry_count(&db, account.id).await;

    assert!(
        set_reuse(&db, &account, "999", day(1), at(day(1), 12, 0))
            .await
            .success
    );

    assert_eq!(entries, entry_count(&db, account.id).await);
    let (kind, amount, _, _) = valuation(&db, stale_id).await;
    assert_eq!("current_anchor", kind);
    assert_eq!(d("999"), amount);
    assert_eq!(1, current_anchor_count(&db, account.id).await);
    assert_eq!(0, reconciliation_count(&db, account.id).await);
}

#[tokio::test]
async fn preserves_a_stale_anchor_when_it_is_off_by_just_beyond_one_jpy_minor_unit() {
    if run_in_child(
        "preserves_a_stale_anchor_when_it_is_off_by_just_beyond_one_jpy_minor_unit",
        Some("1"),
    ) {
        return;
    }
    let db = db().await;
    let (account, stale_id) = jpy_with_anchor(&db).await;
    let entries = entry_count(&db, account.id).await;
    let valuations = valuation_count(&db, account.id).await;

    assert!(
        set_reuse(&db, &account, "998", day(1), at(day(1), 12, 0))
            .await
            .success
    );

    assert_eq!(entries + 1, entry_count(&db, account.id).await);
    assert_eq!(valuations + 1, valuation_count(&db, account.id).await);
    assert_eq!("reconciliation", valuation(&db, stale_id).await.0);
    assert_eq!(1, current_anchor_count(&db, account.id).await);
}

#[tokio::test]
async fn does_not_preserve_same_day_anchor_as_reconciliation() {
    if run_in_child(
        "does_not_preserve_same_day_anchor_as_reconciliation",
        Some("1"),
    ) {
        return;
    }
    let db = db().await;
    let account = connected();
    let now = at(today(), 12, 0);

    assert!(set_reuse(&db, &account, "1000", today(), now).await.success);
    let original_id = current_anchor(&db, account.id).await.unwrap().valuation_id;

    let entries = entry_count(&db, account.id).await;
    let repeated = set_reuse(&db, &account, "1000", today(), now).await;
    assert!(repeated.success);
    assert!(!repeated.changes_made);
    assert_eq!(entries, entry_count(&db, account.id).await);

    let valuations = valuation_count(&db, account.id).await;
    let changed = set_reuse(&db, &account, "1500", today(), at(today(), 13, 0)).await;
    assert!(changed.success);
    assert!(changed.changes_made);
    assert_eq!(entries, entry_count(&db, account.id).await);
    assert_eq!(valuations, valuation_count(&db, account.id).await);

    let anchor = current_anchor(&db, account.id).await.expect("anchor");
    assert_eq!(original_id, anchor.valuation_id);
    assert_eq!(d("1500"), anchor.amount);
    assert_eq!(today(), anchor.date);
    assert_eq!(d("1500"), cached_balance(&db, account.id).await);
}

// A transaction that posts after the reading, dated the reading's day, arrives in the next sync
// and explains the move. Inserted directly: the import adapter lives in `provider-core`.
#[tokio::test]
async fn a_late_posted_same_day_transaction_explains_the_stale_anchor() {
    if run_in_child(
        "a_late_posted_same_day_transaction_explains_the_stale_anchor",
        Some("1"),
    ) {
        return;
    }
    let db = db().await;
    let account = connected();
    set_reuse(&db, &account, "1000", today(), at(today(), 12, 0)).await;
    let anchor_id = current_anchor(&db, account.id).await.unwrap().valuation_id;

    flow(
        &db,
        account.id,
        "20",
        "USD",
        today(),
        at(day(1), 10, 0),
        None,
        Some(json!({"plaid": {"pending": false}})),
    )
    .await;

    assert!(
        set_reuse(&db, &account, "980", day(1), at(day(1), 10, 0))
            .await
            .success
    );

    let (kind, amount, date, _) = valuation(&db, anchor_id).await;
    assert_eq!("current_anchor", kind);
    assert_eq!(d("980"), amount);
    assert_eq!(day(1), date);
    assert_eq!(0, reconciliation_count(&db, account.id).await);
}

// A pending row exists before the anchor, then the provider claims it in place. Its write time stays
// before the anchor, so the watermark excludes it and the stale anchor is preserved. This pins the
// known limitation; update these assertions when the pending-basis follow-up lands.
#[tokio::test]
async fn a_pending_row_claimed_in_place_keeps_the_stale_anchor_as_a_known_limitation() {
    if run_in_child(
        "a_pending_row_claimed_in_place_keeps_the_stale_anchor_as_a_known_limitation",
        Some("1"),
    ) {
        return;
    }
    let db = db().await;
    let account = connected();
    let pending_id = flow(
        &db,
        account.id,
        "400",
        "USD",
        today(),
        at(today(), 10, 0),
        None,
        Some(json!({"plaid": {"pending": true}})),
    )
    .await;

    set_reuse(&db, &account, "1000", today(), at(today(), 12, 0)).await;
    let stale_id = current_anchor(&db, account.id).await.unwrap().valuation_id;

    // The claim: the posted transaction takes the pending row's place, and keeps its write time.
    sqlx::query("UPDATE transactions SET extra = $2 WHERE id = (SELECT entryable_id FROM entries WHERE id = $1)")
        .bind(pending_id)
        .bind(json!({"plaid": {"pending": false, "pending_transaction_id": "pending-400"}}))
        .execute(&*db)
        .await
        .unwrap();

    assert!(
        set_reuse(&db, &account, "600", day(1), at(day(1), 12, 0))
            .await
            .success
    );

    let (kind, amount, date, _) = valuation(&db, stale_id).await;
    assert_eq!("reconciliation", kind);
    assert_eq!(d("1000"), amount);
    assert_eq!(today(), date);
    assert_eq!(1, current_anchor_count(&db, account.id).await);
    assert_eq!(
        d("600"),
        current_anchor(&db, account.id).await.unwrap().amount
    );
}

#[tokio::test]
async fn current_balance_follows_the_current_anchor() {
    if run_in_child("current_balance_follows_the_current_anchor", Some("1")) {
        return;
    }
    let db = db().await;
    let account = connected();

    assert!(
        set_reuse(&db, &account, "1500", today(), at(today(), 12, 0))
            .await
            .success
    );
    assert_eq!(
        d("1500"),
        current_anchor(&db, account.id).await.unwrap().amount
    );

    assert!(
        set_reuse(&db, &account, "2500", today(), at(today(), 13, 0))
            .await
            .success
    );
    assert_eq!(
        d("2500"),
        current_anchor(&db, account.id).await.unwrap().amount
    );
    assert_eq!(d("2500"), cached_balance(&db, account.id).await);
}
