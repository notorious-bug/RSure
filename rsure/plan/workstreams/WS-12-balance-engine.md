# WS-12: Balance engine and account sync

| | |
|---|---|
| Wave | 1 (on the critical path: start its test port on day one) |
| Hard deps | WS-00 |
| Owns | `crates/engine-balances/`, `static/js/controllers/sync/` (if needed), `tools/parity/src/checks/ws12.rs` |

## Goal

Turn entries into the daily `balances` rows and the net-worth numbers every page shows, with the same results as Sure to the cent.

## In scope

- **Sync orchestration.**
  - Handle the `sync_account` job registered through `kernel::jobs`:
    - `syncs` row lifecycle: pending → syncing → completed/failed, `window_start_date`, `full_resync_requested`
    - `Account::Syncer` for manual accounts, which has no provider import
  - Family-level sync (`sync_all`): sync every account, then fire `hooks::FamilySynced` (WS-14 and WS-23 listen).
  - `SyncCleanerJob` (hourly) marks stale syncs failed.
  - `syncs_controller`, if Sure exposes cancel or status there.
- **Balance materialisation:** `Balance::Materializer`, `BaseCalculator`, `ForwardCalculator`, `ReverseCalculator`, `BalanceData`, `SyncCache`, `Account::LedgerFlows`.
  - Pick forward vs reverse calculation exactly as the materialiser does. For manual accounts that means forward from the opening anchor.
  - Write every component column of `balances`: `start_cash_balance`, cash and non-cash inflows and outflows, adjustments, `net_market_flows`, `flows_factor`. The `end_*` columns are generated.
  - Purge balances outside the account's date range.
- **Investments hook.** If `kernel::hooks::HoldingsMaterializer` is registered (WS-24), call it during sync and use its holdings values for the non-cash part. Without it, the non-cash part is read from the `holdings` rows already in the database (Sure's own behaviour, and what its tests assume); an account with none has 0.
- **Series and charts:**
  - `Balance::ChartSeriesBuilder`, `SeriesAggregator`, `LinkedInvestmentSeriesNormalizer`, `Account::Chartable`.
  - Output: the series JSON that Sure's `time_series_chart_controller` reads, converted to the family currency with `kernel::fx`.
- **Balance sheet:**
  - `BalanceSheet` with account totals, account and classification groups, and the historical account scope.
  - `NetWorthSeriesBuilder`, `NetWorthBreakdownSeriesBuilder`, `NetWorthVelocity`, `SyncStatusMonitor`.
  - Expose all of it as a read API for WS-10, WS-20 and WS-21.
- **Sync toast:** publish sync start and finish through `kernel::events`, and fill the `LayoutSlots` sync-toast slot. Port `shared/notifications/_sync_toast` behaviour with WS-01's markup.

## Out of scope

- Provider syncs, the sync schedule, `ExchangeRateBalanceRefreshJob` (WS-30)
- Balance anchors from imports and statements
- The page cache (`page_cache_entries`): recompute instead. Add an in-memory cache only if a page is measurably slow.

## Routes

None besides anything in `syncs_controller` that the sync toast uses.

## Contracts

- **Provides:**
  - the `sync_account` job handler
  - `balance_series(account, period, currency)`, `net_worth_series(family, period)`, `balance_sheet(family)`
  - the sync events
- **Uses:**
  - `kernel::fx`, `kernel::hooks::HoldingsMaterializer`, `kernel::period`

## Watch out for

- **Liability accounts** have `flows_factor = -1`. Net worth subtracts them.
- **Valuations reset the balance** on their date. Opening and current anchors are special valuation kinds (`valuations.kind`).
- **Future-dated entries.** Check how Sure treats entries after "today" (`entry_scheduled_sync_job`), and port that behaviour.
- **Speed matters.** Sure's tests include a SQL query-count helper (`sql_query_capture`). Keep the number of queries per sync constant, not one per day.

## Done when

- [x] Every listed calculator, materialiser, series and balance sheet test passes.
- [ ] The parity check `ws12` passes on the copy of your data: after wiping and recomputing, every account's daily `balances` rows (`end_balance`, `end_cash_balance`, `end_non_cash_balance`) and the family net-worth series match Sure within 0.01. Investment accounts are checked once WS-24 lands.
- [ ] Creating a transaction in the UI updates the account's balances, and the sync toast appears and disappears.

> **Status note (WS-12):** `tools/parity/src/checks/ws12.rs` is written (`checks::ws12::run`) and the same comparison runs in `crates/engine-balances/tests/parity.rs` and the ignored Ruby-oracle tests in `tests/oracle.rs`. Calling `checks::ws12::run` from the `parity` binary belongs to WS-02.

## Sure source map

<!-- SOURCE-MAP:START -->
_Generated from Sure `main` on 2026-12-07. Sizes are estimates (bytes ÷ 42)._

**Size:** about 2,690 lines of Ruby/ERB to port (30 files), 0 JS/CSS/asset files to copy (0 KB), 27 test files to port (about 6,994 lines).

### Port (Ruby / ERB)
- `app/controllers/`: syncs_controller.rb
- `app/jobs/`: entry_scheduled_sync_job.rb, sync_all_job.rb, sync_cleaner_job.rb, sync_job.rb
- `app/models/`: balance.rb, balance_sheet.rb
- `app/models/account/`: chartable.rb, ledger_flows.rb, sync_complete_event.rb, syncer.rb
- `app/models/balance/`: balance_data.rb, base_calculator.rb, chart_series_builder.rb, forward_calculator.rb, linked_investment_series_normalizer.rb, materializer.rb, reverse_calculator.rb, search.rb, series_aggregator.rb, sync_cache.rb
- `app/models/balance_sheet/`: account_totals.rb, classification_group.rb, historical_account_scope.rb, net_worth_breakdown_series_builder.rb, net_worth_series_builder.rb, net_worth_velocity.rb, sync_status_monitor.rb
- `app/models/family/`: sync_complete_event.rb, syncer.rb

### Copy as-is (Stimulus, CSS, assets)
- (none)

### Tests to port (behaviour oracle)
- `test/controllers/`: syncs_controller_test.rb
- `test/integration/`: mixed_currency_test.rb
- `test/jobs/`: entry_scheduled_sync_job_test.rb, sync_all_job_test.rb, sync_cleaner_job_test.rb, sync_job_test.rb
- `test/models/`: balance_sheet_test.rb, entry_reconciliation_test.rb, syncable_test.rb
- `test/models/account/`: chartable_test.rb, sync_complete_event_test.rb, syncer_test.rb
- `test/models/balance/`: chart_series_builder_test.rb, forward_calculator_test.rb, linked_investment_series_normalizer_test.rb, materializer_test.rb, reverse_calculator_test.rb, search_test.rb, sync_cache_test.rb, waypoint_gui_breakdown_test.rb
- `test/models/balance_sheet/`: net_worth_breakdown_series_builder_test.rb, net_worth_series_builder_test.rb, net_worth_velocity_test.rb
- `test/models/family/`: sync_complete_event_test.rb, syncer_test.rb
- `test/support/`: balance_test_helper.rb, ledger_testing_helper.rb

### Translations
- (none)
<!-- SOURCE-MAP:END -->

## Verification (2026-12-19)

Checked against `main` at `8e3cfe8a` by reading the code and running the crate's tests on PostgreSQL 19. Boxes above are ticked only where the item holds. Items that need a real Sure database, the Rails reference app or a browser are left open.

- Item 2: the parity code and test pass, but the two oracle tests are `#[ignore]`d and `ws12::run` is not wired into the `parity` binary.
- Item 3: balance update is tested at service level and the sync toast server-side; no UI or browser test of the toast removal.
