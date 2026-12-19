//! Ported from `test/models/ibkr_item/importer_history_test.rb`.
//!
//! The Sure test checks entries and balances after `process_accounts`; the processor is not in
//! this crate yet, so the window's rows are checked where the importer hands them to
//! [`FakeActivities`]. The one test that needs balances and the materializer is not ported.

mod common;

#[path = "common/importer_helpers.rs"]
mod importer_helpers;

use chrono::{NaiveDate, TimeDelta};
use common::{IbkrFixtures, fixture_db, load_ibkr_fixtures, now};
use feat_ibkr::flex::FlexError;
use feat_ibkr::importer::{
    HISTORY_TIME_BUDGET, ImportError, ImportResult, Importer, MAX_HISTORY_FAILURES,
    MAX_PARSE_FAILURES,
};
use feat_ibkr::models::IbkrAccount;
use importer_helpers::{
    CURRENT, FakeActivities, FakeClock, FakeFlex, Range, Reply, WindowOpts, combined_xml, date,
    history_clock, history_state, ibkr_account_row, importer_logs, insert_brokerage_account, link,
    reload_item, set_account_status, unlink, window_xml,
};
use provider_core::encrypted::EncryptedJson;
use uuid::Uuid;

const FLEX_STATEMENT: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../test/fixtures/files/ibkr/flex_statement.xml"
);

const MAIN: &str = "U1234567";
const SECONDARY: &str = "U7654321";

/// The windows of Sure's test. IBKR keeps the four previous calendar years.
fn win1() -> (NaiveDate, NaiveDate) {
    (date(2024, 5, 8), date(2025, 5, 7))
}
fn win2() -> (NaiveDate, NaiveDate) {
    (date(2023, 5, 9), date(2024, 5, 7))
}
fn win3() -> (NaiveDate, NaiveDate) {
    (date(2022, 5, 9), date(2023, 5, 8))
}
/// The last window starts at the oldest day IBKR keeps.
fn win4() -> (NaiveDate, NaiveDate) {
    (date(2022, 1, 1), date(2022, 5, 8))
}
fn r(window: (NaiveDate, NaiveDate)) -> Range {
    Some(window)
}

struct Ctx {
    db: kernel::test_support::TestDb,
    fixtures: IbkrFixtures,
    /// The RSure account the main IBKR account is linked to.
    account: Uuid,
    current: String,
    activities: FakeActivities,
    clock: FakeClock,
}

async fn setup() -> Ctx {
    let db = fixture_db().await;
    let fixtures = load_ibkr_fixtures(&db).await;
    let account =
        insert_brokerage_account(&db, "dylan_family", "IBKR Investment", "CHF", now()).await;
    link(&db, fixtures.main_account, account, now()).await;
    Ctx {
        db,
        fixtures,
        account,
        current: std::fs::read_to_string(FLEX_STATEMENT).expect("the flex_statement.xml fixture"),
        activities: FakeActivities::default(),
        clock: history_clock(),
    }
}

/// Sure's `history_provider`: every window answers with its default statement, unless `extra`
/// replaces it.
fn history_provider(ctx: &Ctx, extra: Vec<(Range, Reply)>) -> FakeFlex {
    let (w1_from, w1_to) = win1();
    let (w2_from, w2_to) = win2();
    let (w3_from, w3_to) = win3();
    let (w4_from, w4_to) = win4();
    let base = vec![
        (CURRENT, Reply::Xml(ctx.current.clone())),
        (
            r(win1()),
            Reply::Xml(window_xml(
                w1_from,
                w1_to,
                WindowOpts::default().trade("901", "2024-06-03"),
            )),
        ),
        (
            r(win2()),
            Reply::Xml(window_xml(w2_from, w2_to, WindowOpts::default())),
        ),
        (
            r(win3()),
            Reply::Xml(window_xml(w3_from, w3_to, WindowOpts::default())),
        ),
        (
            r(win4()),
            Reply::Xml(window_xml(w4_from, w4_to, WindowOpts::default())),
        ),
    ];
    FakeFlex::new(base.into_iter().chain(extra))
}

/// The provider's ranges as `(from, to)` strings, for readable failure messages.
async fn import(ctx: &Ctx, provider: &FakeFlex) -> Result<ImportResult, ImportError> {
    let item = reload_item(&ctx.db, ctx.fixtures.configured_item).await;
    Importer::new(&ctx.db, &item, provider, &ctx.activities, &ctx.clock)
        .import()
        .await
}

async fn import_ok(ctx: &Ctx, provider: &FakeFlex) -> ImportResult {
    import(ctx, provider).await.expect("the sync does not fail")
}

fn api_error(message: &str, code: Option<&str>) -> Reply {
    Reply::Error(FlexError::Api {
        message: message.into(),
        status_code: None,
        error_code: code.map(str::to_string),
    })
}

/// The `n` syncs of `provider`'s calls: `[CURRENT, window] * n`.
fn repeated(calls: &[Range], n: i64) -> Vec<Range> {
    let n = usize::try_from(n).expect("a count");
    std::iter::repeat_n(calls, n).flatten().copied().collect()
}

async fn main_row(ctx: &Ctx) -> IbkrAccount {
    ibkr_account_row(&ctx.db, ctx.fixtures.configured_item, MAIN).await
}

fn trade_ids(payload: &serde_json::Value) -> Vec<String> {
    EncryptedJson::from_column(payload)["trades"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| row["trade_id"].as_str().map(str::to_string))
        .collect()
}

#[tokio::test]
async fn imports_each_older_window_as_it_is_fetched_back_to_the_oldest_year_ibkr_keeps() {
    let ctx = setup().await;
    let provider = history_provider(&ctx, vec![]);

    import_ok(&ctx, &provider).await;

    assert_eq!(
        provider.calls(),
        vec![CURRENT, r(win1()), r(win2()), r(win3()), r(win4())]
    );
    assert!(ctx.activities.saw(MAIN, "trade 901"));
    // The stored payload and balance stay the current statement's.
    let row = main_row(&ctx).await;
    assert_eq!(
        trade_ids(row.raw_activities_payload.as_ref().expect("payload")),
        ["1001", "1002"]
    );
    assert_eq!(
        row.current_balance,
        Some(rust_decimal::Decimal::from_str_exact("3351.0").expect("decimal"))
    );

    // Once complete, a sync is a single request again.
    import_ok(&ctx, &provider).await;
    assert_eq!(
        provider.calls(),
        vec![CURRENT, r(win1()), r(win2()), r(win3()), r(win4()), CURRENT]
    );
}

#[tokio::test]
async fn a_statement_for_another_range_than_the_one_asked_ends_the_walk() {
    let ctx = setup().await;
    let provider = FakeFlex::new([
        (CURRENT, Reply::Xml(ctx.current.clone())),
        (r(win1()), Reply::Xml(ctx.current.clone())),
    ]);

    import_ok(&ctx, &provider).await;
    import_ok(&ctx, &provider).await;

    assert_eq!(provider.calls(), vec![CURRENT, r(win1()), CURRENT]);
}

#[tokio::test]
async fn a_window_is_imported_in_the_sync_that_fetched_it_even_if_that_sync_stops_before_processing()
 {
    let ctx = setup().await;
    import_ok(&ctx, &history_provider(&ctx, vec![])).await;
    assert!(ctx.activities.saw(MAIN, "trade 901"));

    // The next sync has nothing left to fetch but the current statement.
    let provider = FakeFlex::new([(CURRENT, Reply::Xml(ctx.current.clone()))]);
    import_ok(&ctx, &provider).await;
    assert_eq!(provider.calls(), vec![CURRENT]);
}

#[tokio::test]
async fn a_failing_window_never_fails_the_sync_is_retried_and_is_given_up_only_after_repeated_permanent_errors()
 {
    let ctx = setup().await;
    let provider = FakeFlex::new([
        (CURRENT, Reply::Xml(ctx.current.clone())),
        (
            r(win1()),
            Reply::Xml(window_xml(
                win1().0,
                win1().1,
                WindowOpts::default().trade("901", "2024-06-03"),
            )),
        ),
        (
            r(win2()),
            Reply::Error(FlexError::Api {
                message: "SSL_read: unexpected eof".into(),
                status_code: None,
                error_code: None,
            }),
        ),
    ]);

    assert!(import_ok(&ctx, &provider).await.success);
    assert!(
        ctx.activities.saw(MAIN, "trade 901"),
        "the window before the failure is kept"
    );
    assert!(!importer_logs(&ctx.db).await.is_empty());

    // Busy, "try again shortly", unknown or code-less errors only stop this sync, however often.
    for code in [
        Some("1019"),
        Some("1021"),
        Some("1005"),
        Some("1018"),
        Some("9999"),
        None,
    ] {
        for _ in 0..MAX_HISTORY_FAILURES {
            let provider = FakeFlex::new([
                (CURRENT, Reply::Xml(ctx.current.clone())),
                (r(win2()), api_error("Please try again shortly.", code)),
            ]);
            import_ok(&ctx, &provider).await;
        }
    }

    let provider = FakeFlex::new([
        (CURRENT, Reply::Xml(ctx.current.clone())),
        (
            r(win2()),
            api_error("Statement is not available.", Some("1003")),
        ),
    ]);
    for _ in 0..=MAX_HISTORY_FAILURES {
        import_ok(&ctx, &provider).await;
    }

    let refused = [CURRENT, r(win2())];
    let mut expected = repeated(&refused, MAX_HISTORY_FAILURES);
    expected.push(CURRENT);
    assert_eq!(provider.calls(), expected);
}

#[tokio::test]
async fn a_window_ibkr_answers_without_statements_is_given_up_eventually() {
    let ctx = setup().await;
    let empty = r#"<FlexQueryResponse queryName="Sure Test" type="AF"><FlexStatements count="0" /></FlexQueryResponse>"#;
    let provider = history_provider(&ctx, vec![(r(win1()), Reply::Xml(empty.into()))]);

    for _ in 0..6 {
        import_ok(&ctx, &provider).await;
    }

    let requested = provider.count(r(win1()));
    assert!(
        requested <= usize::try_from(MAX_HISTORY_FAILURES).expect("a count"),
        "window 1 requested {requested} times in 6 syncs"
    );
}

#[tokio::test]
async fn a_cut_off_statement_is_retried_never_counted_as_one_ibkr_has_no_statements_for() {
    let ctx = setup().await;
    let (from, to) = win1();
    let full = window_xml(from, to, WindowOpts::default().trade("901", "2024-06-03"));
    let provider = history_provider(&ctx, vec![(r(win1()), Reply::Xml(full[..200].into()))]);

    let syncs = MAX_HISTORY_FAILURES + 1;
    for _ in 0..syncs {
        import_ok(&ctx, &provider).await;
    }
    assert_eq!(provider.calls(), repeated(&[CURRENT, r(win1())], syncs));

    import_ok(&ctx, &history_provider(&ctx, vec![])).await;
    assert!(ctx.activities.saw(MAIN, "trade 901"));
}

#[tokio::test]
async fn a_window_whose_rows_fail_to_import_is_fetched_again_by_the_next_sync() {
    let ctx = setup().await;
    ctx.activities.fail(MAIN, "trade 901");
    let provider = history_provider(&ctx, vec![]);
    assert!(import_ok(&ctx, &provider).await.success);
    assert_eq!(provider.calls(), vec![CURRENT, r(win1())]);
    assert!(!importer_logs(&ctx.db).await.is_empty());

    ctx.activities.stop_failing(MAIN, "trade 901");
    let provider = history_provider(&ctx, vec![]);
    import_ok(&ctx, &provider).await;

    assert_eq!(
        provider.calls(),
        vec![CURRENT, r(win1()), r(win2()), r(win3()), r(win4())]
    );
    assert!(ctx.activities.saw(MAIN, "trade 901"));
}

#[tokio::test]
async fn a_row_that_keeps_failing_is_skipped_after_repeated_syncs_and_the_walk_goes_on() {
    let ctx = setup().await;
    let bad = r#"<CashTransaction type="Deposits/Withdrawals" transactionID="77" amount="100" currency="CHF" fxRateToBase="1" reportDate="2024-06-03" />"#;
    ctx.activities.fail(MAIN, "cash 77");
    let (from, to) = win1();
    let provider = history_provider(
        &ctx,
        vec![(
            r(win1()),
            Reply::Xml(window_xml(
                from,
                to,
                WindowOpts::default()
                    .trade("901", "2024-06-03")
                    .cash_row(bad),
            )),
        )],
    );

    for _ in 0..MAX_HISTORY_FAILURES + 2 {
        import_ok(&ctx, &provider).await;
    }

    assert_eq!(
        provider.count(r(win1())),
        usize::try_from(MAX_HISTORY_FAILURES).expect("a count")
    );
    assert_eq!(
        provider.count(r(win4())),
        1,
        "older windows are fetched once the row is skipped"
    );
    assert!(
        ctx.activities.saw(MAIN, "trade 901"),
        "the window's other rows are kept"
    );
    let errors: Vec<_> = importer_logs(&ctx.db)
        .await
        .into_iter()
        .filter(|(level, _)| level == "error")
        .collect();
    assert_eq!(errors.len(), 1);
    assert!(errors[0].1.contains("cash 77"));
}

#[tokio::test]
async fn a_row_that_keeps_failing_in_one_sub_account_holds_the_others_back_only_until_it_is_skipped()
 {
    let ctx = setup().await;
    let other =
        insert_brokerage_account(&ctx.db, "dylan_family", "IBKR Retirement", "USD", now()).await;
    let secondary = ctx.fixtures.secondary_account;
    link(&ctx.db, secondary, other, now()).await;

    let bad = r#"<CashTransaction type="Deposits/Withdrawals" transactionID="77" amount="100" currency="CHF" fxRateToBase="1" reportDate="2024-06-03" />"#;
    ctx.activities.fail(MAIN, "cash 77");
    let (w1_from, w1_to) = win1();
    let (w2_from, w2_to) = win2();
    let w1_main = window_xml(
        w1_from,
        w1_to,
        WindowOpts::default()
            .trade("901", "2024-06-03")
            .cash_row(bad),
    );
    let w1_secondary = window_xml(
        w1_from,
        w1_to,
        WindowOpts::default()
            .trade("902", "2024-06-03")
            .account(SECONDARY),
    );
    let w2_main = window_xml(w2_from, w2_to, WindowOpts::default());
    let w2_secondary = window_xml(
        w2_from,
        w2_to,
        WindowOpts::default()
            .trade("802", "2023-06-01")
            .account(SECONDARY),
    );
    let provider = history_provider(
        &ctx,
        vec![
            (
                r(win1()),
                Reply::Xml(combined_xml(&w1_main, &[&w1_secondary])),
            ),
            (
                r(win2()),
                Reply::Xml(combined_xml(&w2_main, &[&w2_secondary])),
            ),
        ],
    );

    import_ok(&ctx, &provider).await;
    assert!(
        ctx.activities.saw(SECONDARY, "trade 902"),
        "the other sub-account's rows are imported in the first sync"
    );

    for _ in 0..=MAX_HISTORY_FAILURES {
        import_ok(&ctx, &provider).await;
    }

    assert_eq!(
        provider.count(r(win1())),
        usize::try_from(MAX_HISTORY_FAILURES).expect("a count")
    );
    assert!(
        ctx.activities.saw(SECONDARY, "trade 802"),
        "the other sub-account walks back too: {:?}",
        provider.calls()
    );
}

#[tokio::test]
async fn a_window_whose_xml_never_parses_is_skipped_after_more_syncs_than_a_refused_one() {
    let ctx = setup().await;
    let (from, to) = win1();
    let bad = window_xml(from, to, WindowOpts::default().trade("901", "2024-06-03"))
        .replace("<OpenPositions />", "<OpenPositions>&</OpenPositions>");
    let provider = history_provider(&ctx, vec![(r(win1()), Reply::Xml(bad))]);

    for _ in 0..=MAX_PARSE_FAILURES {
        import_ok(&ctx, &provider).await;
    }

    assert_eq!(
        provider.count(r(win1())),
        usize::try_from(MAX_PARSE_FAILURES).expect("a count")
    );
    assert_eq!(
        provider.count(r(win2())),
        1,
        "older windows are fetched once it is skipped: {:?}",
        provider.calls()
    );
}

#[tokio::test]
async fn the_next_sync_resumes_after_the_last_imported_window() {
    let ctx = setup().await;
    let (w1_from, w1_to) = win1();
    let first = FakeFlex::new([
        (CURRENT, Reply::Xml(ctx.current.clone())),
        (
            r(win1()),
            Reply::Xml(window_xml(
                w1_from,
                w1_to,
                WindowOpts::default().nav("2024-06-03"),
            )),
        ),
        (r(win2()), api_error("Too many requests", Some("1018"))),
    ]);
    import_ok(&ctx, &first).await;

    let (w2_from, w2_to) = win2();
    let (w3_from, w3_to) = win3();
    let (w4_from, w4_to) = win4();
    let provider = FakeFlex::new([
        (CURRENT, Reply::Xml(ctx.current.clone())),
        (
            r(win2()),
            Reply::Xml(window_xml(
                w2_from,
                w2_to,
                WindowOpts::default().trade("801", "2023-06-01"),
            )),
        ),
        (
            r(win3()),
            Reply::Xml(window_xml(w3_from, w3_to, WindowOpts::default())),
        ),
        (
            r(win4()),
            Reply::Xml(window_xml(w4_from, w4_to, WindowOpts::default())),
        ),
    ]);
    import_ok(&ctx, &provider).await;

    assert_eq!(
        provider.calls(),
        vec![CURRENT, r(win2()), r(win3()), r(win4())]
    );
    assert!(ctx.activities.saw(MAIN, "trade 801"));
}

#[tokio::test]
async fn no_new_window_is_started_once_the_time_budget_is_spent() {
    let ctx = setup().await;
    let spent = HISTORY_TIME_BUDGET + TimeDelta::seconds(1);
    let provider = history_provider(
        &ctx,
        vec![(CURRENT, Reply::Advance(spent, ctx.current.clone()))],
    )
    .with_clock(ctx.clock.clone());

    import_ok(&ctx, &provider).await;

    assert_eq!(provider.calls(), vec![CURRENT]);
}

#[tokio::test]
async fn a_disabled_account_is_not_walked_back_until_it_is_enabled_again() {
    let ctx = setup().await;
    set_account_status(&ctx.db, ctx.account, "disabled").await;
    let provider = history_provider(&ctx, vec![]);
    import_ok(&ctx, &provider).await;
    assert_eq!(provider.calls(), vec![CURRENT]);

    set_account_status(&ctx.db, ctx.account, "active").await;
    import_ok(&ctx, &history_provider(&ctx, vec![])).await;

    assert!(ctx.activities.saw(MAIN, "trade 901"));
}

#[tokio::test]
async fn linking_the_ibkr_account_to_another_sure_account_walks_its_history_back_again() {
    let ctx = setup().await;
    import_ok(&ctx, &history_provider(&ctx, vec![])).await;
    let main = main_row(&ctx).await;
    unlink(&ctx.db, main.id).await;
    let fresh =
        insert_brokerage_account(&ctx.db, "dylan_family", "IBKR relinked", "CHF", now()).await;
    link(&ctx.db, main.id, fresh, now()).await;

    let provider = history_provider(&ctx, vec![]);
    import_ok(&ctx, &provider).await;

    assert_eq!(
        provider.calls(),
        vec![CURRENT, r(win1()), r(win2()), r(win3()), r(win4())]
    );
    assert_eq!(
        history_state(&ctx.db, main.id).await["account_id"],
        serde_json::json!(fresh.to_string())
    );
}

#[tokio::test]
async fn accounts_that_are_not_linked_are_not_walked_back() {
    let ctx = setup().await;
    let main = main_row(&ctx).await;
    unlink(&ctx.db, main.id).await;
    let provider = FakeFlex::new([(CURRENT, Reply::Xml(ctx.current.clone()))]);

    import_ok(&ctx, &provider).await;

    assert_eq!(provider.calls(), vec![CURRENT]);
}
